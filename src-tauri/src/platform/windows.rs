#![cfg(target_os = "windows")]

use crate::cli::process_util::{augmented_path, configure_no_window};
use crate::error::{QuiverError, QuiverResult};
use crate::models::{Provider, RunningProcessInfo};
use crate::platform::{PlatformAdapter, PlatformPaths, ProcessEntry};
use crate::util::redact::redact_secrets;
use crate::vault::atomic_write_secret;
use core::ffi::c_void;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

type BOOL = i32;
type DWORD = u32;
type HANDLE = *mut c_void;
type LPWSTR = *mut u16;
type LPCWSTR = *const u16;
type LPBYTE = *mut u8;
type ULONG_PTR = usize;

const CRED_TYPE_GENERIC: DWORD = 1;
const CRED_PERSIST_LOCAL_MACHINE: DWORD = 2;
const ERROR_NOT_FOUND: i32 = 1168;

/// Windows `CRED_MAX_CREDENTIAL_BLOB_SIZE` 上限为 2560 字节；
/// 对 Quiver 自有保险箱命名空间采用 2000 字节安全分片，规避长 JWT / 双份 JSON 写入失败。
const WINCRED_SAFE_CHUNK_BYTES: usize = 2000;
const CHUNK_HEADER_PREFIX: &str = "quiver-wincred-chunks:";
const MAX_CHUNKS_CLEANUP: usize = 32;

const INVALID_HANDLE_VALUE: HANDLE = -1isize as HANDLE;
const TH32CS_SNAPPROCESS: DWORD = 0x0000_0002;
const PROCESS_QUERY_LIMITED_INFORMATION: DWORD = 0x1000;
const MAX_PATH: usize = 260;

const DETACHED_PROCESS: u32 = 0x0000_0008;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

#[repr(C)]
struct FILETIME {
    dw_low_date_time: DWORD,
    dw_high_date_time: DWORD,
}

#[repr(C)]
struct CREDENTIALW {
    flags: DWORD,
    cred_type: DWORD,
    target_name: LPWSTR,
    comment: LPWSTR,
    last_written: FILETIME,
    credential_blob_size: DWORD,
    credential_blob: LPBYTE,
    persist: DWORD,
    attribute_count: DWORD,
    attributes: *mut c_void,
    target_alias: LPWSTR,
    user_name: LPWSTR,
}

#[repr(C)]
struct PROCESSENTRY32W {
    dw_size: DWORD,
    cnt_usage: DWORD,
    th32_process_id: DWORD,
    th32_default_heap_id: ULONG_PTR,
    th32_module_id: DWORD,
    cnt_threads: DWORD,
    th32_parent_process_id: DWORD,
    pc_pri_class_base: i32,
    dw_flags: DWORD,
    sz_exe_file: [u16; MAX_PATH],
}

#[link(name = "advapi32")]
extern "system" {
    fn CredReadW(
        target_name: LPCWSTR,
        cred_type: DWORD,
        flags: DWORD,
        credential: *mut *mut CREDENTIALW,
    ) -> BOOL;
    fn CredWriteW(credential: *const CREDENTIALW, flags: DWORD) -> BOOL;
    fn CredDeleteW(target_name: LPCWSTR, cred_type: DWORD, flags: DWORD) -> BOOL;
    fn CredFree(buffer: *mut c_void);
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateToolhelp32Snapshot(dw_flags: DWORD, th32_process_id: DWORD) -> HANDLE;
    fn Process32FirstW(h_snapshot: HANDLE, lppe: *mut PROCESSENTRY32W) -> BOOL;
    fn Process32NextW(h_snapshot: HANDLE, lppe: *mut PROCESSENTRY32W) -> BOOL;
    fn OpenProcess(
        dw_desired_access: DWORD,
        b_inherit_handle: BOOL,
        dw_process_id: DWORD,
    ) -> HANDLE;
    fn QueryFullProcessImageNameW(
        h_process: HANDLE,
        dw_flags: DWORD,
        lp_exe_name: LPWSTR,
        lpdw_size: *mut DWORD,
    ) -> BOOL;
    fn CloseHandle(h_object: HANDLE) -> BOOL;
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn from_wide_slice(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    std::ffi::OsString::from_wide(&buf[..end])
        .to_string_lossy()
        .into_owned()
}

fn decode_credential_blob(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        if !utf8.contains('\0') {
            return utf8.to_string();
        }
    }
    if bytes.len() % 2 == 0 {
        let u16s: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return from_wide_slice(&u16s);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn wincred_read_raw(target: &str) -> QuiverResult<Option<String>> {
    let target_w = to_wide_null(target);
    let mut cred_ptr: *mut CREDENTIALW = std::ptr::null_mut();
    let ok = unsafe { CredReadW(target_w.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred_ptr) };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(ERROR_NOT_FOUND) {
            return Ok(None);
        }
        return Err(QuiverError::Keychain(format!(
            "读取 Windows 凭据管理器 ({target}) 失败: {err}"
        )));
    }
    let result = unsafe {
        let cred = &*cred_ptr;
        let slice = if cred.credential_blob.is_null() || cred.credential_blob_size == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(cred.credential_blob, cred.credential_blob_size as usize)
        };
        decode_credential_blob(slice)
    };
    unsafe {
        CredFree(cred_ptr as *mut c_void);
    }
    if result.is_empty() {
        Ok(None)
    } else {
        Ok(Some(result))
    }
}

fn wincred_write_raw(target: &str, user: &str, secret: &str) -> QuiverResult<()> {
    let mut target_w = to_wide_null(target);
    let mut user_w = to_wide_null(user);
    let blob = secret.as_bytes();
    let cred = CREDENTIALW {
        flags: 0,
        cred_type: CRED_TYPE_GENERIC,
        target_name: target_w.as_mut_ptr(),
        comment: std::ptr::null_mut(),
        last_written: FILETIME {
            dw_low_date_time: 0,
            dw_high_date_time: 0,
        },
        credential_blob_size: blob.len() as DWORD,
        credential_blob: blob.as_ptr() as LPBYTE,
        persist: CRED_PERSIST_LOCAL_MACHINE,
        attribute_count: 0,
        attributes: std::ptr::null_mut(),
        target_alias: std::ptr::null_mut(),
        user_name: user_w.as_mut_ptr(),
    };
    let ok = unsafe { CredWriteW(&cred, 0) };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        return Err(QuiverError::Keychain(format!(
            "写入 Windows 凭据管理器 ({target}) 失败: {err}"
        )));
    }
    Ok(())
}

fn wincred_delete_raw(target: &str) -> QuiverResult<()> {
    let target_w = to_wide_null(target);
    let ok = unsafe { CredDeleteW(target_w.as_ptr(), CRED_TYPE_GENERIC, 0) };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(ERROR_NOT_FOUND) {
            return Ok(());
        }
        return Err(QuiverError::Keychain(format!(
            "删除 Windows 凭据管理器 ({target}) 失败: {err}"
        )));
    }
    Ok(())
}

fn format_target_name(service: &str, account: &str) -> String {
    format!("{service}:{account}")
}

fn chunk_target_name(base_target: &str, idx: usize) -> String {
    format!("{base_target}#chunk{idx}")
}

fn cleanup_old_chunks(base_target: &str, start_idx: usize) {
    for idx in start_idx..MAX_CHUNKS_CLEANUP {
        let ct = chunk_target_name(base_target, idx);
        match wincred_read_raw(&ct) {
            Ok(Some(_)) => {
                let _ = wincred_delete_raw(&ct);
            }
            _ => break,
        }
    }
}

pub struct WindowsPlatformAdapter {
    paths: PlatformPaths,
}

impl WindowsPlatformAdapter {
    pub fn new() -> Self {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("C:\\Users\\Default"));
        let roaming = dirs::data_dir().unwrap_or_else(|| home.join("AppData\\Roaming"));
        let local = dirs::data_local_dir().unwrap_or_else(|| home.join("AppData\\Local"));
        let app_data_dir = roaming.join("com.quiver.desktop");

        let mut cockpit_dirs = Vec::new();
        let mut seen = HashSet::new();
        for candidate in [
            home.join(".antigravity_cockpit"),
            home.join(".cockpit_tools"),
            roaming.join("cockpit-tools"),
            local.join("cockpit-tools"),
        ] {
            if candidate.exists() {
                let canon = candidate.canonicalize().unwrap_or_else(|_| candidate.clone());
                if seen.insert(canon.clone()) {
                    cockpit_dirs.push(canon);
                }
            }
        }

        let paths = PlatformPaths {
            codex_auth: home.join(".codex").join("auth.json"),
            claude_dir: home.join(".claude"),
            claude_json: home.join(".claude.json"),
            cc_switch_dir: home.join(".cc-switch"),
            cockpit_dirs,
            agy_brain_dirs: vec![
                home.join(".gemini").join("antigravity").join("brain"),
                home.join(".gemini").join("antigravity-cli").join("brain"),
            ],
            agy_cli_token_file: home
                .join(".gemini")
                .join("antigravity-cli")
                .join("antigravity-oauth-token"),
            agy_wal_files: vec![
                home.join(".gemini")
                    .join("antigravity")
                    .join("conversation_summaries.db-wal"),
                home.join(".gemini")
                    .join("antigravity-cli")
                    .join("conversation_summaries.db-wal"),
            ],
            home,
            app_data_dir,
        };

        Self { paths }
    }

    fn resolve_in_augmented_path(names: &[&str]) -> Option<PathBuf> {
        let aug = augmented_path();
        for dir in std::env::split_paths(&aug) {
            for name in names {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }

    fn resolve_latest_claude_version(home: &Path) -> Option<PathBuf> {
        let versions_dir = home.join(".local").join("share").join("claude").join("versions");
        let entries = fs::read_dir(&versions_dir).ok()?;
        let mut candidates: Vec<(Vec<u64>, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() {
                let name = entry.file_name().to_string_lossy().to_string();
                let stem = name.strip_suffix(".exe").unwrap_or(&name);
                let parts: Vec<u64> = stem
                    .split('.')
                    .map(|part| part.parse::<u64>().unwrap_or(0))
                    .collect();
                candidates.push((parts, p));
            }
        }
        candidates.sort_by(|a, b| a.0.cmp(&b.0));
        candidates.pop().map(|(_, p)| p)
    }

    fn claude_credentials_file(&self, config_dir: Option<&Path>) -> PathBuf {
        match config_dir {
            Some(dir) => dir.join(".credentials.json"),
            None => self.paths.claude_dir.join(".credentials.json"),
        }
    }

    fn filter_alive_pids(&self, target_pids: &[u32]) -> QuiverResult<Vec<u32>> {
        let current: HashSet<u32> = self.list_processes()?.into_iter().map(|e| e.pid).collect();
        Ok(target_pids
            .iter()
            .copied()
            .filter(|pid| current.contains(pid))
            .collect())
    }
}

fn query_process_image_path(pid: u32) -> Option<String> {
    if pid == 0 || pid == 4 {
        return None;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let mut size = buf.len() as DWORD;
        let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut size);
        CloseHandle(handle);
        if ok != 0 && size > 0 {
            Some(
                std::ffi::OsString::from_wide(&buf[..size as usize])
                    .to_string_lossy()
                    .into_owned(),
            )
        } else {
            None
        }
    }
}

/// 当存在 `node.exe` / `bun.exe` / `cmd.exe` 时，补充查询完整命令行以便识别 npm 安装的 CLI 脚本。
fn query_script_host_command_lines() -> HashMap<u32, String> {
    let mut map = HashMap::new();
    let ps_script = "Get-CimInstance Win32_Process -Filter \"Name='node.exe' OR Name='bun.exe' OR Name='cmd.exe'\" | Select-Object ProcessId,CommandLine | ConvertTo-Json -Compress";
    let mut cmd = Command::new("powershell.exe");
    configure_no_window(&mut cmd);
    let Ok(out) = cmd
        .args(["-NoProfile", "-NonInteractive", "-Command", ps_script])
        .stdin(Stdio::null())
        .output()
    else {
        return map;
    };
    if !out.status.success() {
        return map;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return map;
    }
    let Ok(parsed) = serde_json::from_str::<Value>(trimmed) else {
        return map;
    };
    let items: Vec<&Value> = match &parsed {
        Value::Array(arr) => arr.iter().collect(),
        obj @ Value::Object(_) => vec![obj],
        _ => Vec::new(),
    };
    for item in items {
        let pid_opt = item.get("ProcessId").and_then(Value::as_u64);
        let cmd_opt = item.get("CommandLine").and_then(Value::as_str);
        if let (Some(pid), Some(cmdline)) = (pid_opt, cmd_opt) {
            let c = cmdline.trim();
            if !c.is_empty() {
                map.insert(pid as u32, c.to_string());
            }
        }
    }
    map
}

fn summarize_args(args: &str) -> String {
    let trimmed = args.trim();
    if trimmed.chars().count() > 100 {
        let short: String = trimmed.chars().take(97).collect();
        format!("{short}...")
    } else {
        trimmed.to_string()
    }
}

fn executable_token(args: &str) -> &str {
    let trimmed = args.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return &rest[..end];
        }
    }
    trimmed.split_whitespace().next().unwrap_or("")
}

fn win_basename(path_str: &str) -> &str {
    path_str
        .rsplit(&['\\', '/'][..])
        .next()
        .unwrap_or(path_str)
}

pub(crate) fn classify_windows_provider_process(
    provider: Provider,
    args: &str,
) -> Option<(String, bool)> {
    let lower = args.to_ascii_lowercase();
    if lower.contains("crashpad_handler") || lower.contains("squirrel.exe") {
        return None;
    }
    let exe = executable_token(args);
    let base = win_basename(exe).to_ascii_lowercase();
    let is_electron_helper = lower.contains("--type=");

    match provider {
        Provider::Agy => {
            if base == "antigravity.exe" {
                if is_electron_helper {
                    Some(("Antigravity 子进程".to_string(), true))
                } else {
                    Some(("Antigravity 客户端".to_string(), true))
                }
            } else if base == "agy.exe"
                || base == "agy.cmd"
                || base == "agy"
                || lower.contains("\\antigravity-cli\\")
                || lower.contains("\\antigravity\\resources\\app\\bin\\agy")
            {
                Some((format!("agy CLI ({})", summarize_args(args)), false))
            } else {
                None
            }
        }
        Provider::Codex => {
            if base == "codex.exe"
                && (lower.contains("\\programs\\codex\\")
                    || lower.contains("\\windowsapps\\")
                    || is_electron_helper)
            {
                if is_electron_helper {
                    Some(("Codex 子进程".to_string(), true))
                } else {
                    Some(("Codex Desktop".to_string(), true))
                }
            } else if base == "codex.exe"
                || base == "codex.cmd"
                || base == "codex"
                || lower.contains("@openai\\codex")
                || lower.contains("@openai/codex")
                || lower.contains("\\codex.js")
            {
                Some((format!("codex CLI ({})", summarize_args(args)), false))
            } else {
                None
            }
        }
        Provider::Claude => {
            if base == "claude.exe"
                && (lower.contains("\\anthropicclaude\\")
                    || lower.contains("\\windowsapps\\claude_")
                    || is_electron_helper)
            {
                if is_electron_helper {
                    Some(("Claude 子进程".to_string(), true))
                } else {
                    Some(("Claude Desktop".to_string(), true))
                }
            } else if base == "claude.exe"
                || base == "claude.cmd"
                || base == "claude"
                || lower.contains("\\.local\\share\\claude\\versions\\")
                || lower.contains("@anthropic-ai\\claude-code")
                || lower.contains("@anthropic-ai/claude-code")
            {
                Some((format!("claude CLI ({})", summarize_args(args)), false))
            } else {
                None
            }
        }
    }
}

impl PlatformAdapter for WindowsPlatformAdapter {
    fn os_name(&self) -> &'static str {
        "windows"
    }

    fn keychain_read(&self, service: &str, account: &str) -> QuiverResult<Option<String>> {
        let base_target = format_target_name(service, account);
        let Some(raw) = wincred_read_raw(&base_target)? else {
            return Ok(None);
        };
        if let Some(count_str) = raw.strip_prefix(CHUNK_HEADER_PREFIX) {
            let count: usize = count_str.trim().parse().map_err(|_| {
                QuiverError::Keychain("Windows 凭据分片头格式无效".to_string())
            })?;
            let mut combined = String::new();
            for idx in 0..count {
                let ct = chunk_target_name(&base_target, idx);
                let part = wincred_read_raw(&ct)?.ok_or_else(|| {
                    QuiverError::Keychain(format!("Windows 凭据分片缺失 ({ct})"))
                })?;
                combined.push_str(&part);
            }
            return Ok(Some(combined));
        }
        Ok(Some(raw))
    }

    fn keychain_write(&self, service: &str, account: &str, secret: &str) -> QuiverResult<()> {
        let base_target = format_target_name(service, account);
        let allow_chunking = service.starts_with("com.quiver.vault.");

        if !allow_chunking || secret.len() <= WINCRED_SAFE_CHUNK_BYTES {
            wincred_write_raw(&base_target, account, secret)?;
            if allow_chunking {
                cleanup_old_chunks(&base_target, 0);
            }
            return Ok(());
        }

        // 按 UTF-8 字符边界切分为 <= WINCRED_SAFE_CHUNK_BYTES 的分片
        let mut chunks: Vec<&str> = Vec::new();
        let mut start = 0usize;
        while start < secret.len() {
            let mut end = (start + WINCRED_SAFE_CHUNK_BYTES).min(secret.len());
            while !secret.is_char_boundary(end) {
                end -= 1;
            }
            chunks.push(&secret[start..end]);
            start = end;
        }

        for (idx, part) in chunks.iter().enumerate() {
            let ct = chunk_target_name(&base_target, idx);
            wincred_write_raw(&ct, account, part)?;
        }
        let header = format!("{CHUNK_HEADER_PREFIX}{}", chunks.len());
        wincred_write_raw(&base_target, account, &header)?;
        cleanup_old_chunks(&base_target, chunks.len());
        Ok(())
    }

    fn keychain_delete(&self, service: &str, account: &str) -> QuiverResult<()> {
        let base_target = format_target_name(service, account);
        if service.starts_with("com.quiver.vault.") {
            cleanup_old_chunks(&base_target, 0);
        }
        wincred_delete_raw(&base_target)
    }

    fn claude_cli_oauth_read(&self, config_dir: Option<&Path>) -> QuiverResult<Option<String>> {
        let cred_file = self.claude_credentials_file(config_dir);
        if cred_file.is_file() {
            let content = fs::read_to_string(&cred_file)?;
            let trimmed = content.trim().to_string();
            if !trimmed.is_empty() {
                return Ok(Some(trimmed));
            }
        }
        Ok(None)
    }

    fn claude_cli_oauth_write(
        &self,
        config_dir: Option<&Path>,
        oauth_compact_json: &str,
    ) -> QuiverResult<()> {
        let cred_file = self.claude_credentials_file(config_dir);
        let formatted = serde_json::from_str::<Value>(oauth_compact_json)
            .ok()
            .and_then(|v| serde_json::to_string_pretty(&v).ok())
            .unwrap_or_else(|| oauth_compact_json.to_string());
        atomic_write_secret(&cred_file, &formatted)
    }

    fn claude_cli_oauth_delete(&self, config_dir: Option<&Path>) -> QuiverResult<()> {
        let cred_file = self.claude_credentials_file(config_dir);
        if cred_file.exists() {
            let _ = fs::remove_file(&cred_file);
        }
        Ok(())
    }

    fn resolve_cli(&self, provider: Provider) -> Option<PathBuf> {
        let home = &self.paths.home;
        let roaming = dirs::data_dir().unwrap_or_else(|| home.join("AppData\\Roaming"));
        let local = dirs::data_local_dir().unwrap_or_else(|| home.join("AppData\\Local"));

        match provider {
            Provider::Claude => {
                for candidate in [
                    home.join(".local\\bin\\claude.exe"),
                    home.join(".claude\\local\\claude.exe"),
                    local.join("Programs\\claude\\claude.exe"),
                    roaming.join("npm\\claude.cmd"),
                ] {
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
                if let Some(p) =
                    Self::resolve_in_augmented_path(&["claude.exe", "claude.cmd", "claude.bat"])
                {
                    // 避免误匹配 AnthropicClaude 桌面端本体
                    let lower = p.to_string_lossy().to_ascii_lowercase();
                    if !lower.contains("\\anthropicclaude\\") {
                        return Some(p);
                    }
                }
                Self::resolve_latest_claude_version(home)
            }
            Provider::Codex => {
                for candidate in [
                    roaming.join("npm\\codex.cmd"),
                    home.join(".local\\bin\\codex.exe"),
                    home.join(".cargo\\bin\\codex.exe"),
                    home.join(".bun\\bin\\codex.exe"),
                    local.join("Programs\\Codex\\resources\\codex.exe"),
                ] {
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
                Self::resolve_in_augmented_path(&["codex.exe", "codex.cmd", "codex.bat"])
            }
            Provider::Agy => {
                for candidate in [
                    local.join("Programs\\Antigravity\\resources\\app\\bin\\agy.cmd"),
                    local.join("Programs\\Antigravity\\bin\\agy.exe"),
                    local.join("Programs\\Antigravity\\bin\\agy.cmd"),
                    home.join(".local\\bin\\agy.exe"),
                    home.join(".gemini\\antigravity\\bin\\agy.exe"),
                    roaming.join("npm\\agy.cmd"),
                ] {
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
                Self::resolve_in_augmented_path(&["agy.exe", "agy.cmd", "agy.bat"])
            }
        }
    }

    fn cli_version(&self, provider: Provider) -> Option<String> {
        let bin = self.resolve_cli(provider)?;
        let mut cmd = Command::new(bin);
        configure_no_window(&mut cmd);
        let out = cmd
            .arg("--version")
            .env("PATH", augmented_path())
            .stdin(Stdio::null())
            .output()
            .ok()?;
        let combined = if !out.stdout.is_empty() {
            String::from_utf8_lossy(&out.stdout).to_string()
        } else {
            String::from_utf8_lossy(&out.stderr).to_string()
        };
        let line = combined.lines().next()?.trim().to_string();
        if line.is_empty() {
            None
        } else {
            Some(line)
        }
    }

    fn paths(&self) -> PlatformPaths {
        self.paths.clone()
    }

    fn list_processes(&self) -> QuiverResult<Vec<ProcessEntry>> {
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot.is_null() || snapshot == INVALID_HANDLE_VALUE {
            return Err(QuiverError::Message(format!(
                "创建 Windows 进程快照失败: {}",
                std::io::Error::last_os_error()
            )));
        }

        let mut raw_entries: Vec<(u32, u32, String)> = Vec::new();
        let mut has_script_host = false;

        unsafe {
            let mut pe: PROCESSENTRY32W = std::mem::zeroed();
            pe.dw_size = std::mem::size_of::<PROCESSENTRY32W>() as DWORD;
            if Process32FirstW(snapshot, &mut pe) != 0 {
                loop {
                    let pid = pe.th32_process_id;
                    let ppid = pe.th32_parent_process_id;
                    let exe_name = from_wide_slice(&pe.sz_exe_file);
                    let lower_name = exe_name.to_ascii_lowercase();
                    if lower_name == "node.exe"
                        || lower_name == "bun.exe"
                        || lower_name == "cmd.exe"
                    {
                        has_script_host = true;
                    }
                    let full_path = query_process_image_path(pid).unwrap_or(exe_name);
                    raw_entries.push((pid, ppid, full_path));

                    if Process32NextW(snapshot, &mut pe) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snapshot);
        }

        let script_cmdlines = if has_script_host {
            query_script_host_command_lines()
        } else {
            HashMap::new()
        };

        let entries = raw_entries
            .into_iter()
            .map(|(pid, ppid, full_path)| {
                let args = match script_cmdlines.get(&pid) {
                    Some(cmdline) => cmdline.clone(),
                    None => {
                        if full_path.contains(' ') && !full_path.starts_with('"') {
                            format!("\"{full_path}\"")
                        } else {
                            full_path
                        }
                    }
                };
                ProcessEntry { pid, ppid, args }
            })
            .collect();

        Ok(entries)
    }

    fn detect_provider_processes(
        &self,
        provider: Provider,
    ) -> QuiverResult<Vec<RunningProcessInfo>> {
        let entries = self.list_processes()?;
        let self_pid = std::process::id();

        let parent_map: HashMap<u32, u32> = entries.iter().map(|e| (e.pid, e.ppid)).collect();
        let is_own_descendant = |mut pid: u32| -> bool {
            for _ in 0..8 {
                if pid == self_pid {
                    return true;
                }
                match parent_map.get(&pid) {
                    Some(&ppid) if ppid > 0 && ppid != pid => pid = ppid,
                    _ => break,
                }
            }
            false
        };

        let mut matched = Vec::new();
        for entry in entries {
            if is_own_descendant(entry.pid) {
                continue;
            }
            if let Some((name, is_desktop_app)) =
                classify_windows_provider_process(provider, &entry.args)
            {
                matched.push(RunningProcessInfo {
                    pid: entry.pid,
                    name,
                    command: redact_secrets(&summarize_args(&entry.args)),
                    is_desktop_app,
                });
            }
        }
        Ok(matched)
    }

    fn terminate_processes(
        &self,
        processes: &[RunningProcessInfo],
        timeout: Duration,
    ) -> QuiverResult<()> {
        if processes.is_empty() {
            return Ok(());
        }

        let target_pids: Vec<u32> = processes.iter().map(|p| p.pid).collect();

        // 先尝试优雅关闭（不带 /F）
        for &pid in &target_pids {
            let mut cmd = Command::new("taskkill.exe");
            configure_no_window(&mut cmd);
            let _ = cmd
                .args(["/PID", &pid.to_string(), "/T"])
                .stdin(Stdio::null())
                .output();
        }

        let start = Instant::now();
        let grace = timeout.min(Duration::from_secs(3));
        while start.elapsed() < grace {
            if self.filter_alive_pids(&target_pids)?.is_empty() {
                std::thread::sleep(Duration::from_millis(400));
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(200));
        }

        // 超时后强制终止残留进程树
        for pid in self.filter_alive_pids(&target_pids)? {
            let mut cmd = Command::new("taskkill.exe");
            configure_no_window(&mut cmd);
            let _ = cmd
                .args(["/F", "/PID", &pid.to_string(), "/T"])
                .stdin(Stdio::null())
                .output();
        }

        let kill_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < kill_deadline {
            if self.filter_alive_pids(&target_pids)?.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(150));
        }

        std::thread::sleep(Duration::from_millis(400));
        Ok(())
    }

    fn launch_app(&self, app_path: &str) -> QuiverResult<()> {
        let trimmed = app_path.trim().trim_matches('"');
        let mut cmd = Command::new(trimmed);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
        cmd.spawn()
            .map_err(|e| QuiverError::Message(format!("启动应用失败: {e}")))?;
        Ok(())
    }

    fn encode_agy_keychain_secret(&self, payload_json: &str) -> String {
        payload_json.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use uuid::Uuid;

    #[test]
    fn test_wincred_small_and_chunked_roundtrip() {
        let adapter = WindowsPlatformAdapter::new();
        let svc = "com.quiver.vault.unit_test";
        let acct = format!("acc-{}", Uuid::new_v4());

        // 1. 短凭据读写删除
        assert_eq!(adapter.keychain_read(svc, &acct).unwrap(), None);
        adapter
            .keychain_write(svc, &acct, r#"{"token":"short-secret-123"}"#)
            .unwrap();
        assert_eq!(
            adapter.keychain_read(svc, &acct).unwrap().as_deref(),
            Some(r#"{"token":"short-secret-123"}"#)
        );

        // 2. 超过 Windows 2560 字节上限的长凭据自动分片读写
        let large_payload = format!("{{\"jwt\":\"{}\",\"note\":\"中文分片边界校验\"}}", "A".repeat(6200));
        adapter.keychain_write(svc, &acct, &large_payload).unwrap();
        assert_eq!(
            adapter.keychain_read(svc, &acct).unwrap().as_deref(),
            Some(large_payload.as_str())
        );

        // 3. 覆写回短凭据后旧分片自动清理并正常读取
        adapter.keychain_write(svc, &acct, "back-to-small").unwrap();
        assert_eq!(
            adapter.keychain_read(svc, &acct).unwrap().as_deref(),
            Some("back-to-small")
        );

        // 4. 删除幂等
        adapter.keychain_delete(svc, &acct).unwrap();
        assert_eq!(adapter.keychain_read(svc, &acct).unwrap(), None);
        adapter.keychain_delete(svc, &acct).unwrap();
    }

    #[test]
    fn test_windows_claude_credentials_file_roundtrip() {
        let adapter = WindowsPlatformAdapter::new();
        let dir = tempdir().unwrap();
        let sample = r#"{"claudeAiOauth":{"accessToken":"at","refreshToken":"rt","expiresAt":1800000000000}}"#;

        assert_eq!(adapter.claude_cli_oauth_read(Some(dir.path())).unwrap(), None);
        adapter
            .claude_cli_oauth_write(Some(dir.path()), sample)
            .unwrap();
        assert!(dir.path().join(".credentials.json").is_file());

        let loaded = adapter
            .claude_cli_oauth_read(Some(dir.path()))
            .unwrap()
            .unwrap();
        let parsed: Value = serde_json::from_str(&loaded).unwrap();
        assert_eq!(parsed["claudeAiOauth"]["refreshToken"], "rt");

        adapter.claude_cli_oauth_delete(Some(dir.path())).unwrap();
        assert!(!dir.path().join(".credentials.json").exists());
    }

    #[test]
    fn test_windows_list_processes_finds_self() {
        let adapter = WindowsPlatformAdapter::new();
        let list = adapter.list_processes().unwrap();
        assert!(!list.is_empty());
        assert!(list.iter().any(|p| p.pid == std::process::id()));
    }

    #[test]
    fn test_classify_windows_provider_process_distinguishes_desktop_and_cli() {
        // Claude Desktop vs Claude Code CLI
        assert_eq!(
            classify_windows_provider_process(
                Provider::Claude,
                r#""C:\Users\Alice\AppData\Local\AnthropicClaude\app-0.9.0\claude.exe""#
            ),
            Some(("Claude Desktop".to_string(), true))
        );
        let (_, is_desktop_cli) = classify_windows_provider_process(
            Provider::Claude,
            r#""C:\Users\Alice\.local\bin\claude.exe""#,
        )
        .unwrap();
        assert!(!is_desktop_cli);

        // Antigravity Desktop vs agy CLI
        assert_eq!(
            classify_windows_provider_process(
                Provider::Agy,
                r#""C:\Users\Alice\AppData\Local\Programs\Antigravity\Antigravity.exe""#
            ),
            Some(("Antigravity 客户端".to_string(), true))
        );
        let (_, agy_desktop) = classify_windows_provider_process(
            Provider::Agy,
            r#""C:\Users\Alice\AppData\Local\Programs\Antigravity\resources\app\bin\agy.cmd" usage --json"#,
        )
        .unwrap();
        assert!(!agy_desktop);

        // Node-based Codex CLI
        let (_, codex_desktop) = classify_windows_provider_process(
            Provider::Codex,
            r#""C:\Program Files\nodejs\node.exe" "C:\Users\Alice\AppData\Roaming\npm\node_modules\@openai\codex\bin\codex.js""#,
        )
        .unwrap();
        assert!(!codex_desktop);
    }
}

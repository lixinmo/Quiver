use crate::error::{QuiverError, QuiverResult};
use crate::models::{Provider, RunningProcessInfo};
use crate::platform::{PlatformAdapter, PlatformPaths, ProcessEntry};
use crate::util::redact::redact_secrets;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

pub struct MacOsPlatformAdapter {
    paths: PlatformPaths,
}

impl MacOsPlatformAdapter {
    pub fn new() -> Self {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
        let app_data_dir = dirs::data_dir()
            .unwrap_or_else(|| home.join("Library/Application Support"))
            .join("com.quiver.desktop");

        let mut cockpit_dirs = Vec::new();
        let mut seen = HashSet::new();
        for candidate in [
            home.join(".antigravity_cockpit"),
            home.join(".cockpit_tools"),
            home.join("Library/Application Support/cockpit-tools"),
        ] {
            if candidate.exists() {
                let canon = candidate.canonicalize().unwrap_or_else(|_| candidate.clone());
                if seen.insert(canon.clone()) {
                    cockpit_dirs.push(canon);
                }
            }
        }

        let paths = PlatformPaths {
            codex_auth: home.join(".codex/auth.json"),
            claude_dir: home.join(".claude"),
            claude_json: home.join(".claude.json"),
            cc_switch_dir: home.join(".cc-switch"),
            cockpit_dirs,
            agy_brain_dirs: vec![
                home.join(".gemini/antigravity/brain"),
                home.join(".gemini/antigravity-cli/brain"),
            ],
            agy_cli_token_file: home.join(".gemini/antigravity-cli/antigravity-oauth-token"),
            agy_wal_files: vec![
                home.join(".gemini/antigravity/conversation_summaries.db-wal"),
                home.join(".gemini/antigravity-cli/conversation_summaries.db-wal"),
            ],
            home,
            app_data_dir,
        };

        Self { paths }
    }

    fn run_security_with_timeout(args: &[&str], timeout: Duration) -> QuiverResult<std::process::Output> {
        let mut child = Command::new("/usr/bin/security")
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| QuiverError::Keychain(format!("无法启动 macOS security 命令: {}", e)))?;

        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(_)) => {
                    return child.wait_with_output().map_err(|e| {
                        QuiverError::Keychain(format!("读取 security 输出失败: {}", e))
                    });
                }
                Ok(None) => {
                    if start.elapsed() > timeout {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(QuiverError::Keychain(
                            "访问 macOS Keychain 超时，请检查钥匙串是否已解锁".to_string(),
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(30));
                }
                Err(e) => {
                    return Err(QuiverError::Keychain(format!("等待 security 退出失败: {}", e)));
                }
            }
        }
    }

    fn resolve_in_path(bin_name: &str) -> Option<PathBuf> {
        let path_var = std::env::var_os("PATH")?;
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(bin_name);
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
        None
    }

    fn resolve_latest_claude_version(home: &Path) -> Option<PathBuf> {
        let versions_dir = home.join(".local/share/claude/versions");
        let entries = std::fs::read_dir(&versions_dir).ok()?;
        let mut candidates: Vec<(Vec<u64>, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let p = entry.path();
            if is_executable(&p) {
                let name = entry.file_name().to_string_lossy().to_string();
                let parts: Vec<u64> = name
                    .split('.')
                    .map(|part| part.parse::<u64>().unwrap_or(0))
                    .collect();
                candidates.push((parts, p));
            }
        }
        candidates.sort_by(|a, b| a.0.cmp(&b.0));
        candidates.pop().map(|(_, p)| p)
    }
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::metadata(path) {
        Ok(meta) => meta.is_file() && (meta.permissions().mode() & 0o111 != 0),
        Err(_) => false,
    }
}

fn decode_maybe_hex_keychain(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 4
        && trimmed.len() % 2 == 0
        && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
    {
        if let Ok(bytes) = hex::decode(trimmed) {
            if let Ok(s) = String::from_utf8(bytes) {
                if s.trim_start().starts_with('{') || s.starts_with("go-keyring-base64:") || s.starts_with("quiver-b64:") {
                    return s;
                }
            }
        }
    }
    trimmed.to_string()
}

fn executable_token(args: &str) -> &str {
    let trimmed = args.trim();
    if trimmed.starts_with('"') {
        if let Some(end) = trimmed[1..].find('"') {
            return &trimmed[1..1 + end];
        }
    }
    trimmed.split_whitespace().next().unwrap_or("")
}

fn basename(path_str: &str) -> &str {
    path_str.rsplit('/').next().unwrap_or(path_str)
}

impl PlatformAdapter for MacOsPlatformAdapter {
    fn os_name(&self) -> &'static str {
        "macos"
    }

    fn keychain_read(&self, service: &str, account: &str) -> QuiverResult<Option<String>> {
        let output = Self::run_security_with_timeout(
            &["find-generic-password", "-s", service, "-a", account, "-w"],
            Duration::from_secs(15),
        )?;
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let decoded = decode_maybe_hex_keychain(&stdout);
            if decoded.is_empty() {
                Ok(None)
            } else {
                Ok(Some(decoded))
            }
        } else {
            let code = output.status.code().unwrap_or(-1);
            let stderr = String::from_utf8_lossy(&output.stderr);
            if code == 44 || stderr.contains("could not be found") {
                Ok(None)
            } else {
                Err(QuiverError::Keychain(format!(
                    "读取钥匙串条目 ({service}/{account}) 失败: {}",
                    redact_secrets(stderr.trim())
                )))
            }
        }
    }

    fn keychain_write(&self, service: &str, account: &str, secret: &str) -> QuiverResult<()> {
        // 不传 -A/-T 以保留现有访问控制列表，避免重复弹 macOS 授权框。
        let output = Self::run_security_with_timeout(
            &[
                "add-generic-password",
                "-U",
                "-s",
                service,
                "-a",
                account,
                "-w",
                secret,
            ],
            Duration::from_secs(15),
        )?;
        if output.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            Err(QuiverError::Keychain(format!(
                "写入钥匙串条目 ({service}/{account}) 失败: {}",
                redact_secrets(stderr.trim())
            )))
        }
    }

    fn keychain_delete(&self, service: &str, account: &str) -> QuiverResult<()> {
        let output = Self::run_security_with_timeout(
            &["delete-generic-password", "-s", service, "-a", account],
            Duration::from_secs(15),
        )?;
        if output.status.success() {
            Ok(())
        } else {
            let code = output.status.code().unwrap_or(-1);
            let stderr = String::from_utf8_lossy(&output.stderr);
            if code == 44 || stderr.contains("could not be found") {
                Ok(())
            } else {
                Err(QuiverError::Keychain(format!(
                    "删除钥匙串条目 ({service}/{account}) 失败: {}",
                    redact_secrets(stderr.trim())
                )))
            }
        }
    }

    fn resolve_cli(&self, provider: Provider) -> Option<PathBuf> {
        let home = &self.paths.home;
        match provider {
            Provider::Claude => {
                if let Some(p) = Self::resolve_in_path("claude") {
                    return Some(p);
                }
                for candidate in [
                    home.join(".local/bin/claude"),
                    PathBuf::from("/opt/homebrew/bin/claude"),
                    PathBuf::from("/usr/local/bin/claude"),
                    home.join(".claude/local/claude"),
                ] {
                    if is_executable(&candidate) {
                        return Some(candidate);
                    }
                }
                Self::resolve_latest_claude_version(home)
            }
            Provider::Codex => {
                for candidate in [
                    PathBuf::from("/usr/local/bin/codex"),
                    PathBuf::from("/opt/homebrew/bin/codex"),
                    home.join(".local/bin/codex"),
                ] {
                    if is_executable(&candidate) {
                        return Some(candidate);
                    }
                }
                if let Some(p) = Self::resolve_in_path("codex") {
                    return Some(p);
                }
                let chatgpt_codex = PathBuf::from(
                    "/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex",
                );
                if is_executable(&chatgpt_codex) {
                    return Some(chatgpt_codex);
                }
                None
            }
            Provider::Agy => {
                for candidate in [
                    home.join(".local/bin/agy"),
                    home.join(".gemini/antigravity/bin/agy"),
                    PathBuf::from("/opt/homebrew/bin/agy"),
                    PathBuf::from("/usr/local/bin/agy"),
                ] {
                    if is_executable(&candidate) {
                        return Some(candidate);
                    }
                }
                Self::resolve_in_path("agy")
            }
        }
    }

    fn cli_version(&self, provider: Provider) -> Option<String> {
        let bin = self.resolve_cli(provider)?;
        let out = Command::new(bin)
            .arg("--version")
            .env("PATH", crate::cli::process_util::augmented_path())
            .stdin(std::process::Stdio::null())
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
        let output = Command::new("/bin/ps")
            .args(["-axo", "pid=,ppid=,args="])
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| QuiverError::Message(format!("读取进程表失败: {}", e)))?;
        if !output.status.success() {
            return Err(QuiverError::Message("执行 ps 命令失败".to_string()));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut entries = Vec::new();
        for line in stdout.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let mut parts = trimmed.split_whitespace();
            let Some(pid_s) = parts.next() else { continue };
            let Some(ppid_s) = parts.next() else { continue };
            let (Ok(pid), Ok(ppid)) = (pid_s.parse::<u32>(), ppid_s.parse::<u32>()) else {
                continue;
            };
            // Extract remaining args string faithfully
            let after_pid = trimmed[pid_s.len()..].trim_start();
            let args = after_pid[ppid_s.len()..].trim_start().to_string();
            entries.push(ProcessEntry { pid, ppid, args });
        }
        Ok(entries)
    }

    fn detect_provider_processes(&self, provider: Provider) -> QuiverResult<Vec<RunningProcessInfo>> {
        let entries = self.list_processes()?;
        let self_pid = std::process::id();

        // Exclude self and any descendant processes of Quiver (e.g. short-lived probes)
        let parent_map: HashMap<u32, u32> = entries.iter().map(|e| (e.pid, e.ppid)).collect();
        let is_own_descendant = |mut pid: u32| -> bool {
            for _ in 0..8 {
                if pid == self_pid {
                    return true;
                }
                match parent_map.get(&pid) {
                    Some(&ppid) if ppid > 1 && ppid != pid => pid = ppid,
                    _ => break,
                }
            }
            false
        };

        let chatgpt_embeds_codex = if provider == Provider::Codex {
            entries_indicate_chatgpt_embeds_codex(&entries)
        } else {
            false
        };

        let mut matched = Vec::new();
        for entry in entries {
            if is_own_descendant(entry.pid) {
                continue;
            }
            let args = &entry.args;
            let hit = classify_provider_process(provider, args, chatgpt_embeds_codex);

            if let Some((name, is_desktop_app)) = hit {
                matched.push(RunningProcessInfo {
                    pid: entry.pid,
                    name,
                    command: redact_secrets(&summarize_args(args)),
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

        // Request graceful quit for macOS GUI apps first
        let mut quit_apps: Vec<&'static str> = Vec::new();
        let mut push_unique = |app: &'static str| {
            if !quit_apps.contains(&app) {
                quit_apps.push(app);
            }
        };
        for proc_info in processes {
            if proc_info.is_desktop_app {
                if proc_info.command.contains("/Antigravity.app/")
                    || proc_info.name.contains("Antigravity")
                {
                    push_unique("Antigravity");
                } else if proc_info.command.contains("/Claude.app/")
                    || proc_info.name.contains("Claude")
                {
                    push_unique("Claude");
                } else if proc_info.command.contains("/ChatGPT.app/")
                    || proc_info.name.starts_with("ChatGPT")
                {
                    push_unique("ChatGPT");
                } else if proc_info.command.contains("/Codex.app/")
                    || proc_info.name.contains("Codex")
                {
                    push_unique("Codex");
                }
            }
        }
        for app_name in &quit_apps {
            let script = format!(
                "with timeout of 3 seconds\ntell application \"{app_name}\" to quit\nend timeout"
            );
            let _ = Command::new("/usr/bin/osascript")
                .args(["-e", &script])
                .stdin(std::process::Stdio::null())
                .output();
        }

        let target_pids: Vec<u32> = processes.iter().map(|p| p.pid).collect();
        let cli_pids: Vec<u32> = processes
            .iter()
            .filter(|p| !p.is_desktop_app)
            .map(|p| p.pid)
            .collect();

        // Terminate standalone CLI processes immediately
        for &pid in &cli_pids {
            let _ = Command::new("/bin/kill")
                .args(["-TERM", &pid.to_string()])
                .output();
        }

        let start = Instant::now();

        // Give GUI apps a brief grace window to exit cleanly from AppleScript `quit`
        // before sending SIGTERM directly to their helper/daemon children.
        if !quit_apps.is_empty() {
            let grace = timeout.min(Duration::from_secs(2));
            while start.elapsed() < grace {
                if self.filter_alive_pids(&target_pids)?.is_empty() {
                    std::thread::sleep(Duration::from_millis(500));
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(150));
            }
        }

        for pid in self.filter_alive_pids(&target_pids)? {
            let _ = Command::new("/bin/kill")
                .args(["-TERM", &pid.to_string()])
                .output();
        }

        loop {
            let alive = self.filter_alive_pids(&target_pids)?;
            if alive.is_empty() {
                break;
            }
            if start.elapsed() >= timeout {
                for pid in alive {
                    let _ = Command::new("/bin/kill")
                        .args(["-KILL", &pid.to_string()])
                        .output();
                }
                let kill_deadline = Instant::now() + Duration::from_secs(2);
                while Instant::now() < kill_deadline {
                    if self.filter_alive_pids(&target_pids)?.is_empty() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(150));
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }

        // Wait briefly for OS keychain / file locks to settle
        std::thread::sleep(Duration::from_millis(500));
        Ok(())
    }

    fn launch_app(&self, app_path: &str) -> QuiverResult<()> {
        let output = Command::new("/usr/bin/open")
            .args(["-g", app_path])
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| QuiverError::Message(format!("启动应用失败: {e}")))?;
        if output.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            Err(QuiverError::Message(format!(
                "启动应用失败: {}",
                redact_secrets(stderr.trim())
            )))
        }
    }
}

impl MacOsPlatformAdapter {
    fn filter_alive_pids(&self, target_pids: &[u32]) -> QuiverResult<Vec<u32>> {
        let current: HashSet<u32> = self.list_processes()?.into_iter().map(|e| e.pid).collect();
        Ok(target_pids
            .iter()
            .copied()
            .filter(|pid| current.contains(pid))
            .collect())
    }
}

fn is_ignorable_app_helper(args: &str) -> bool {
    args.contains("crashpad_handler")
        || args.contains("/Sparkle.framework/")
        || args.contains("org.sparkle-project.Sparkle")
}

/// 判断该进程的自身可执行文件是否位于 `<bundle_name>/Contents/` 内（排除将 `.app` 路径作为参数传给其他命令的情况）。
fn extract_running_bundle_path<'a>(args: &'a str, bundle_name: &str) -> Option<&'a str> {
    let trimmed = args.trim().trim_start_matches('"');
    let needle = format!("/{bundle_name}/Contents/");
    let idx = trimmed.find(&needle)?;
    let prefix = &trimmed[..idx];
    if !prefix.starts_with('/') || prefix.contains(" /") || prefix.contains(" -") {
        return None;
    }
    let bundle_end = idx + 1 + bundle_name.len();
    Some(&trimmed[..bundle_end])
}

fn chatgpt_bundle_embeds_codex_on_disk(bundle_path: &str) -> bool {
    let root = Path::new(bundle_path);
    root.join("Contents/Frameworks/Codex Framework.framework")
        .exists()
        || root.join("Contents/Resources/codex-cli").exists()
}

fn entries_indicate_chatgpt_embeds_codex(entries: &[ProcessEntry]) -> bool {
    for entry in entries {
        if is_ignorable_app_helper(&entry.args) {
            continue;
        }
        if let Some(bundle_path) = extract_running_bundle_path(&entry.args, "ChatGPT.app") {
            if entry
                .args
                .contains("/ChatGPT.app/Contents/Frameworks/Codex Framework.framework/")
                || entry
                    .args
                    .contains("/ChatGPT.app/Contents/Resources/codex-cli/")
                || chatgpt_bundle_embeds_codex_on_disk(bundle_path)
            {
                return true;
            }
        }
    }
    false
}

fn classify_provider_process(
    provider: Provider,
    args: &str,
    chatgpt_embeds_codex: bool,
) -> Option<(String, bool)> {
    if is_ignorable_app_helper(args) {
        return None;
    }
    let exe = executable_token(args);
    let base = basename(exe);

    match provider {
        Provider::Agy => {
            if extract_running_bundle_path(args, "Antigravity.app").is_some() {
                if args.contains("/Antigravity.app/Contents/MacOS/Antigravity") {
                    Some(("Antigravity 客户端".to_string(), true))
                } else {
                    Some(("Antigravity 子进程".to_string(), true))
                }
            } else if base == "agy" {
                Some((format!("agy CLI ({})", summarize_args(args)), false))
            } else {
                None
            }
        }
        Provider::Codex => {
            if extract_running_bundle_path(args, "Codex.app").is_some() {
                if args.contains("/Codex.app/Contents/MacOS/") {
                    Some(("Codex Desktop".to_string(), true))
                } else {
                    Some(("Codex 子进程".to_string(), true))
                }
            } else if extract_running_bundle_path(args, "ChatGPT.app").is_some() {
                if args.contains("/ChatGPT.app/Contents/MacOS/ChatGPT") && chatgpt_embeds_codex {
                    Some(("ChatGPT 客户端 (Codex)".to_string(), true))
                } else if args.contains("/ChatGPT.app/Contents/Resources/codex-cli/") {
                    Some(("ChatGPT 内置 Codex 服务".to_string(), true))
                } else if chatgpt_embeds_codex {
                    Some(("ChatGPT 子进程".to_string(), true))
                } else {
                    None
                }
            } else if base == "codex" {
                Some((format!("codex CLI ({})", summarize_args(args)), false))
            } else {
                None
            }
        }
        Provider::Claude => {
            if extract_running_bundle_path(args, "Claude.app").is_some() {
                if args.contains("/Claude.app/Contents/MacOS/Claude") {
                    Some(("Claude Desktop".to_string(), true))
                } else {
                    Some(("Claude 子进程".to_string(), true))
                }
            } else if base == "claude" || args.contains("/.local/share/claude/versions/") {
                Some((format!("claude CLI ({})", summarize_args(args)), false))
            } else {
                None
            }
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_detects_unified_chatgpt_desktop_and_ignores_crashpad_or_sparkle() {
        let main_args = "/Applications/ChatGPT.app/Contents/MacOS/ChatGPT";
        let helper_args = "/Applications/ChatGPT.app/Contents/Frameworks/Codex Framework.framework/Versions/159.0.8154.113/Helpers/Codex (Aperitif).app/Contents/MacOS/Codex (Aperitif) --type=gpu-process";
        let bundled_cli = "/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex -c features.code_mode_host=true app-server";
        let crashpad = "/Applications/ChatGPT.app/Contents/Frameworks/Codex Framework.framework/Versions/159.0.8154.113/Helpers/browser_crashpad_handler --monitor-self";
        let sparkle = "/Applications/ChatGPT.app/Contents/Frameworks/Sparkle.framework/Versions/B/Autoupdate com.openai.codex";
        let sparkle_updater = "/Users/test/Library/Caches/com.openai.codex/org.sparkle-project.Sparkle/Launcher/x/Updater.app/Contents/MacOS/Updater /Applications/ChatGPT.app 0";
        let chrome_bridge = "/Users/test/.codex/plugins/cache/openai-bundled/chrome/latest/extension-host/macos/x64/ChatGPT for Chrome chrome-extension://abc/";
        let plutil_cmd = "/usr/bin/plutil -p /Applications/ChatGPT.app/Contents/Info.plist";
        let standalone_cli = "/opt/homebrew/bin/codex --model o4-mini";

        assert_eq!(
            classify_provider_process(Provider::Codex, main_args, true),
            Some(("ChatGPT 客户端 (Codex)".to_string(), true))
        );
        assert_eq!(
            classify_provider_process(Provider::Codex, helper_args, true),
            Some(("ChatGPT 子进程".to_string(), true))
        );
        assert_eq!(
            classify_provider_process(Provider::Codex, bundled_cli, true),
            Some(("ChatGPT 内置 Codex 服务".to_string(), true))
        );
        assert_eq!(classify_provider_process(Provider::Codex, crashpad, true), None);
        assert_eq!(classify_provider_process(Provider::Codex, sparkle, true), None);
        assert_eq!(
            classify_provider_process(Provider::Codex, sparkle_updater, true),
            None
        );
        assert_eq!(
            classify_provider_process(Provider::Codex, chrome_bridge, true),
            None
        );
        assert_eq!(
            classify_provider_process(Provider::Codex, plutil_cmd, true),
            None
        );
        assert_eq!(
            classify_provider_process(Provider::Codex, standalone_cli, true),
            Some((format!("codex CLI ({standalone_cli})"), false))
        );
    }

    #[test]
    fn non_codex_chatgpt_app_is_not_flagged() {
        let main_args = "/Applications/ChatGPT.app/Contents/MacOS/ChatGPT";
        assert_eq!(
            classify_provider_process(Provider::Codex, main_args, false),
            None
        );
    }
}

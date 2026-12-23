use crate::cli::agy_tx::detect_agy_conflicts_with_platform;
use crate::error::{QuiverError, QuiverResult};
use crate::importers::local::{read_global_agy_credential, read_global_claude_credential};
use crate::models::{
    ActionOutcome, ActiveConversationInfo, ConflictReport, CredentialSource, Provider,
    RecentWriteInfo, RunningProcessInfo, SwitchResult,
};
use crate::platform::PlatformAdapter;
use crate::util::jwt::extract_openai_jwt_info;
use crate::vault::{
    atomic_write_secret, VaultStore, AGY_GLOBAL_KEYCHAIN_ACCOUNT, AGY_GLOBAL_KEYCHAIN_SERVICE,
};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const CODEX_ACTIVE_ROLLOUT_WINDOW_SECS: u64 = 600;
const CLAUDE_RECENT_WRITE_WINDOW_SECS: u64 = 60;
const ROLLOUT_TAIL_READ_BYTES: u64 = 65_536;

/// 铁律 B：仅在存在真实运行中的活跃会话或独立终端 CLI 时弹窗确认；
/// 若仅桌面客户端空闲挂在后台，则静默退出并在切号完成后自动后台重开。
pub fn check_switch_conflicts(
    platform: &dyn PlatformAdapter,
    provider: Provider,
) -> QuiverResult<ConflictReport> {
    if provider == Provider::Agy {
        return detect_agy_conflicts_with_platform(platform);
    }

    let processes = platform.detect_provider_processes(provider)?;
    let (desktop_process_count, desktop_app_path, cli_sessions) =
        split_desktop_and_cli_processes(&processes);
    let desktop_running = desktop_process_count > 0;

    let (active_conversations, recent_writes) = if processes.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        match provider {
            Provider::Codex => {
                if let Some(codex_dir) = platform.paths().codex_auth.parent() {
                    detect_codex_active_sessions(codex_dir)
                } else {
                    (Vec::new(), Vec::new())
                }
            }
            Provider::Claude => (
                Vec::new(),
                scan_recent_claude_writes(&platform.paths().claude_dir),
            ),
            Provider::Agy => (Vec::new(), Vec::new()),
        }
    };

    let mut report = ConflictReport {
        provider,
        processes,
        desktop_running,
        desktop_process_count,
        desktop_app_path,
        cli_sessions,
        active_conversations,
        recent_writes,
        message: String::new(),
    };

    if report.requires_confirmation() {
        let client_label = desktop_client_display_name(provider, report.desktop_app_path.as_deref());
        report.message = if report.desktop_running {
            format!(
                "检测到 {} 有正在进行的会话。继续切号将中断当前任务并临时重启 {}，是否继续？",
                provider.display_name(),
                client_label
            )
        } else {
            format!(
                "检测到 {} 有正在进行的命令行会话或任务。继续切号将关闭上述进程，以防止旧 Token 反向覆盖新凭证。",
                provider.display_name()
            )
        };
    }

    Ok(report)
}

fn extract_outer_app_bundle_path(command: &str) -> Option<String> {
    let trimmed = command.trim().trim_start_matches('"');
    let idx = trimmed.find(".app/Contents/")?;
    let end = idx + ".app".len();
    let candidate = trimmed[..end].trim();
    if candidate.starts_with('/') {
        Some(candidate.to_string())
    } else {
        None
    }
}

fn extract_windows_desktop_exe_path(command: &str) -> Option<String> {
    let trimmed = command.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        let end = rest.find('"')?;
        let candidate = rest[..end].trim();
        if candidate.to_ascii_lowercase().ends_with(".exe") && candidate.contains(":\\") {
            return Some(candidate.to_string());
        }
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let idx = lower.find(".exe")?;
    let end = idx + ".exe".len();
    let candidate = trimmed[..end].trim();
    if candidate.contains(":\\") {
        Some(candidate.to_string())
    } else {
        None
    }
}

fn split_desktop_and_cli_processes(
    processes: &[RunningProcessInfo],
) -> (usize, Option<String>, Vec<RunningProcessInfo>) {
    let mut desktop_count = 0usize;
    let mut main_app_path: Option<String> = None;
    let mut fallback_app_path: Option<String> = None;
    let mut cli_sessions = Vec::new();

    for p in processes {
        if p.is_desktop_app {
            desktop_count += 1;
            if let Some(bundle) = extract_outer_app_bundle_path(&p.command) {
                if p.command.contains("/Contents/MacOS/")
                    && !p.command.contains("/Contents/Frameworks/")
                    && !p.command.contains("/Contents/Resources/")
                {
                    if main_app_path.is_none() {
                        main_app_path = Some(bundle);
                    }
                } else if fallback_app_path.is_none() {
                    fallback_app_path = Some(bundle);
                }
            } else if let Some(exe_path) = extract_windows_desktop_exe_path(&p.command) {
                if !p.command.contains("--type=") {
                    if main_app_path.is_none() {
                        main_app_path = Some(exe_path);
                    }
                } else if fallback_app_path.is_none() {
                    fallback_app_path = Some(exe_path);
                }
            }
        } else {
            cli_sessions.push(p.clone());
        }
    }

    (
        desktop_count,
        main_app_path.or(fallback_app_path),
        cli_sessions,
    )
}

fn desktop_client_display_name(provider: Provider, app_path: Option<&str>) -> &'static str {
    if let Some(path) = app_path {
        let lower = path.to_ascii_lowercase();
        if path.ends_with("/ChatGPT.app") || lower.ends_with("\\chatgpt.exe") {
            return "ChatGPT 客户端";
        }
        if path.ends_with("/Codex.app") || lower.ends_with("\\codex.exe") {
            return "Codex 客户端";
        }
        if path.ends_with("/Claude.app") || lower.ends_with("\\claude.exe") {
            return "Claude 客户端";
        }
        if path.ends_with("/Antigravity.app") || lower.ends_with("\\antigravity.exe") {
            return "Antigravity 客户端";
        }
    }
    match provider {
        Provider::Agy => "Antigravity 客户端",
        Provider::Codex => "Codex 客户端",
        Provider::Claude => "Claude 客户端",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RolloutTurnState {
    InProgress,
    Completed,
    IdleOrUnknown,
}

fn inspect_codex_rollout_tail(path: &Path) -> RolloutTurnState {
    let Ok(mut file) = File::open(path) else {
        return RolloutTurnState::IdleOrUnknown;
    };
    let Ok(meta) = file.metadata() else {
        return RolloutTurnState::IdleOrUnknown;
    };
    let len = meta.len();
    if len == 0 {
        return RolloutTurnState::IdleOrUnknown;
    }

    let offset = len.saturating_sub(ROLLOUT_TAIL_READ_BYTES);
    if file.seek(SeekFrom::Start(offset)).is_err() {
        return RolloutTurnState::IdleOrUnknown;
    }
    let mut buf = Vec::with_capacity((len - offset) as usize);
    if file.read_to_end(&mut buf).is_err() {
        return RolloutTurnState::IdleOrUnknown;
    }

    let slice = if offset > 0 {
        match buf.iter().position(|&b| b == b'\n') {
            Some(pos) => &buf[pos + 1..],
            None => &buf[..],
        }
    } else {
        &buf[..]
    };

    let text = String::from_utf8_lossy(slice);
    let mut last_lifecycle: Option<&str> = None;
    let mut saw_turn_output = false;

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        match val.get("type").and_then(Value::as_str) {
            Some("response_item") => {
                saw_turn_output = true;
            }
            Some("event_msg") => {
                if let Some(ptype) = val
                    .get("payload")
                    .and_then(|p| p.get("type"))
                    .and_then(Value::as_str)
                {
                    match ptype {
                        "task_started" => last_lifecycle = Some("task_started"),
                        "task_complete" | "turn_aborted" => {
                            last_lifecycle = Some("task_complete")
                        }
                        "item_completed" | "token_count" => saw_turn_output = true,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    match last_lifecycle {
        Some("task_complete") => RolloutTurnState::Completed,
        Some("task_started") => RolloutTurnState::InProgress,
        _ if offset > 0 && saw_turn_output => RolloutTurnState::InProgress,
        _ => RolloutTurnState::IdleOrUnknown,
    }
}

fn extract_codex_thread_id_from_filename(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    // 标准格式：rollout-YYYY-MM-DDTHH-MM-SS-<36位UUID>[_<子UUID>]
    let rest = stem.strip_prefix("rollout-")?;
    if rest.len() >= 20 + 36 {
        let candidate = &rest[20..20 + 36];
        if candidate.chars().filter(|&c| c == '-').count() == 4 {
            return Some(candidate.to_string());
        }
    }
    if stem.len() >= 36 {
        let tail = &stem[stem.len() - 36..];
        if tail.chars().filter(|&c| c == '-').count() == 4 {
            return Some(tail.to_string());
        }
    }
    None
}

fn sorted_subdirs_desc(dir: &Path, take: usize) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    dirs.truncate(take);
    dirs
}

fn collect_recent_codex_rollout_candidates(
    sessions_dir: &Path,
    extra_paths: impl IntoIterator<Item = PathBuf>,
) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();

    for p in extra_paths {
        if p.is_file() && seen.insert(p.clone()) {
            out.push(p);
        }
    }

    if !sessions_dir.is_dir() {
        return out;
    }

    if let Ok(root_entries) = fs::read_dir(sessions_dir) {
        for entry in root_entries.flatten() {
            let p = entry.path();
            if p.is_file()
                && p.extension().and_then(|e| e.to_str()) == Some("jsonl")
                && seen.insert(p.clone())
            {
                out.push(p);
            }
        }
    }

    for year_dir in sorted_subdirs_desc(sessions_dir, 2) {
        for month_dir in sorted_subdirs_desc(&year_dir, 2) {
            for day_dir in sorted_subdirs_desc(&month_dir, 7) {
                let Ok(files) = fs::read_dir(&day_dir) else {
                    continue;
                };
                for entry in files.flatten() {
                    let p = entry.path();
                    if p.is_file()
                        && p.extension().and_then(|e| e.to_str()) == Some("jsonl")
                        && seen.insert(p.clone())
                    {
                        out.push(p);
                    }
                }
            }
        }
    }

    out
}

fn open_readonly_sqlite(path: &Path) -> Option<Connection> {
    if !path.is_file() {
        return None;
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(150));
    Some(conn)
}

fn detect_codex_active_sessions(
    codex_dir: &Path,
) -> (Vec<ActiveConversationInfo>, Vec<RecentWriteInfo>) {
    let now_sys = SystemTime::now();
    let now_secs = Utc::now().timestamp();
    let now_ms = Utc::now().timestamp_millis();

    let mut thread_titles: HashMap<String, String> = HashMap::new();
    let mut thread_rollouts: HashMap<String, PathBuf> = HashMap::new();
    let mut path_to_thread: HashMap<PathBuf, String> = HashMap::new();

    if let Some(conn) = open_readonly_sqlite(&codex_dir.join("state_5.sqlite")) {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT id, title, rollout_path FROM threads WHERE updated_at >= ?1 ORDER BY updated_at DESC LIMIT 30",
        ) {
            if let Ok(rows) = stmt.query_map([now_secs - 1800], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            }) {
                for row in rows.flatten() {
                    let (id, title, rollout_str) = row;
                    if !title.trim().is_empty() {
                        thread_titles.insert(id.clone(), title.trim().to_string());
                    }
                    if !rollout_str.trim().is_empty() {
                        let pb = PathBuf::from(rollout_str);
                        path_to_thread.insert(pb.clone(), id.clone());
                        thread_rollouts.insert(id, pb);
                    }
                }
            }
        }
    }

    let mut active_conversations: Vec<ActiveConversationInfo> = Vec::new();
    let mut active_ids: HashSet<String> = HashSet::new();

    // 1. 检查 ChatGPT/Codex 桌面端维护的 active_chat_turns 与运行中的 automation_runs
    if let Some(conn) = open_readonly_sqlite(&codex_dir.join("sqlite/codex.db")) {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT thread_id FROM active_chat_turns WHERE observed_at_ms >= ?1",
        ) {
            if let Ok(rows) = stmt.query_map([now_ms - 30 * 60 * 1000], |row| {
                row.get::<_, String>(0)
            }) {
                for tid in rows.flatten() {
                    if let Some(rp) = thread_rollouts.get(&tid) {
                        if inspect_codex_rollout_tail(rp) == RolloutTurnState::Completed {
                            continue;
                        }
                    }
                    if active_ids.insert(tid.clone()) {
                        let title = thread_titles
                            .get(&tid)
                            .cloned()
                            .unwrap_or_else(|| "进行中的 Codex 会话".to_string());
                        active_conversations.push(ActiveConversationInfo {
                            id: tid,
                            status: "running".to_string(),
                            title,
                        });
                    }
                }
            }
        }

        if let Ok(mut stmt) = conn.prepare(
            "SELECT thread_id, COALESCE(NULLIF(thread_title, ''), NULLIF(inbox_title, ''), 'Codex 自动化任务')
             FROM automation_runs
             WHERE LOWER(status) IN ('running', 'in_progress')
               AND (CASE WHEN updated_at > 1000000000000 THEN updated_at / 1000 ELSE updated_at END) >= ?1",
        ) {
            if let Ok(rows) = stmt.query_map([now_secs - 1800], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            }) {
                for (tid, title) in rows.flatten() {
                    if active_ids.insert(tid.clone()) {
                        active_conversations.push(ActiveConversationInfo {
                            id: tid,
                            status: "running".to_string(),
                            title,
                        });
                    }
                }
            }
        }
    }

    // 2. 检查最近更新的 rollout JSONL 是否处于 task_started 且尚未 task_complete / turn_aborted
    let candidates = collect_recent_codex_rollout_candidates(
        &codex_dir.join("sessions"),
        thread_rollouts.values().cloned(),
    );

    let mut recent_writes: Vec<RecentWriteInfo> = Vec::new();
    for path in candidates {
        let Some(secs_ago) = file_modified_within(&path, now_sys, CODEX_ACTIVE_ROLLOUT_WINDOW_SECS)
        else {
            continue;
        };
        if inspect_codex_rollout_tail(&path) != RolloutTurnState::InProgress {
            continue;
        }
        let tid_opt = path_to_thread
            .get(&path)
            .cloned()
            .or_else(|| extract_codex_thread_id_from_filename(&path));

        if let Some(ref tid) = tid_opt {
            if active_ids.contains(tid) {
                continue;
            }
            if let Some(title) = thread_titles.get(tid) {
                active_ids.insert(tid.clone());
                active_conversations.push(ActiveConversationInfo {
                    id: tid.clone(),
                    status: format!("{secs_ago} 秒前仍有活动"),
                    title: title.clone(),
                });
                continue;
            }
            active_ids.insert(tid.clone());
        }

        recent_writes.push(RecentWriteInfo {
            path: path.to_string_lossy().to_string(),
            seconds_ago: secs_ago,
            conversation_id: tid_opt,
        });
    }

    recent_writes.sort_by_key(|w| w.seconds_ago);
    (active_conversations, recent_writes)
}

fn scan_recent_claude_writes(claude_dir: &Path) -> Vec<RecentWriteInfo> {
    let projects_dir = claude_dir.join("projects");
    let Ok(proj_entries) = fs::read_dir(&projects_dir) else {
        return Vec::new();
    };
    let now = SystemTime::now();
    let mut hits = Vec::new();

    for proj in proj_entries.flatten() {
        let proj_path = proj.path();
        if !proj_path.is_dir() {
            continue;
        }
        let Ok(files) = fs::read_dir(&proj_path) else {
            continue;
        };
        for file in files.flatten() {
            let fp = file.path();
            if fp.is_file() && fp.extension().and_then(|e| e.to_str()) == Some("jsonl") {
                if let Some(secs_ago) =
                    file_modified_within(&fp, now, CLAUDE_RECENT_WRITE_WINDOW_SECS)
                {
                    let conv_id = fp
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string());
                    hits.push(RecentWriteInfo {
                        path: fp.to_string_lossy().to_string(),
                        seconds_ago: secs_ago,
                        conversation_id: conv_id,
                    });
                }
            }
        }
    }

    hits.sort_by_key(|w| w.seconds_ago);
    hits
}

fn file_modified_within(path: &Path, now: SystemTime, window_secs: u64) -> Option<u64> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?;
    let elapsed = now.duration_since(mtime).ok().unwrap_or(Duration::ZERO);
    if elapsed.as_secs() <= window_secs {
        Some(elapsed.as_secs())
    } else {
        None
    }
}

/// 铁律 A（先回存、再覆盖）：把官方默认全局位置里的最新续期凭证回存至保险箱。
/// 返回被回存账号的邮箱（若全局为空则返回 None）。
pub fn save_back_current_global(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    provider: Provider,
) -> QuiverResult<Option<String>> {
    match provider {
        Provider::Codex => {
            let auth_path = platform.paths().codex_auth;
            if !auth_path.exists() {
                return Ok(None);
            }
            let content = fs::read_to_string(&auth_path)?;
            let Ok(auth_json) = serde_json::from_str::<Value>(&content) else {
                return Ok(None);
            };
            let has_rt = auth_json
                .get("tokens")
                .and_then(|t| t.get("refresh_token"))
                .and_then(Value::as_str)
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false);
            if !has_rt {
                return Ok(None);
            }
            let id_token = auth_json
                .get("tokens")
                .and_then(|t| t.get("id_token"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let info = extract_openai_jwt_info(id_token);
            let email = info
                .email
                .or_else(|| {
                    auth_json
                        .get("tokens")
                        .and_then(|t| t.get("account_id"))
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                })
                .or_else(|| store.find_active(Provider::Codex).ok().flatten().map(|a| a.email));
            let Some(email) = email else {
                return Ok(None);
            };
            let observed_at = info.iat.and_then(|ts| DateTime::from_timestamp(ts, 0));
            store.upsert_codex_account(
                &email,
                None,
                info.plan_type,
                observed_at,
                CredentialSource::LocalCapture,
                &auth_json,
                true,
                false,
            )?;
            Ok(Some(email))
        }
        Provider::Agy => {
            let Some((cred, email_opt)) = read_global_agy_credential(platform)? else {
                return Ok(None);
            };
            let email = email_opt
                .or_else(|| store.find_active(Provider::Agy).ok().flatten().map(|a| a.email));
            let Some(email) = email else {
                return Ok(None);
            };
            store.upsert_agy_account(
                platform,
                &email,
                None,
                None,
                None,
                CredentialSource::LocalCapture,
                &cred,
                true,
                false,
            )?;
            Ok(Some(email))
        }
        Provider::Claude => {
            let Some((cred, email_opt, plan)) = read_global_claude_credential(platform)? else {
                return Ok(None);
            };
            let email = email_opt
                .or_else(|| store.find_active(Provider::Claude).ok().flatten().map(|a| a.email));
            let Some(email) = email else {
                return Ok(None);
            };
            store.upsert_claude_account(
                platform,
                &email,
                None,
                plan,
                None,
                CredentialSource::LocalCapture,
                &cred,
                true,
                false,
            )?;
            Ok(Some(email))
        }
    }
}

/// 严格遵守铁律 A（先回存再覆盖）与铁律 B（防开着的客户端回写）的切换流程。
pub fn switch_account(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    account_id: &str,
    force_close: bool,
) -> QuiverResult<ActionOutcome<SwitchResult>> {
    let target = store.get_account(account_id)?;

    // 铁律 B：检测冲突（仅在存在真实运行中的会话或终端 CLI 时弹窗；桌面客户端空闲则静默退出并在切号后自动后台重开）
    let report = check_switch_conflicts(platform, target.provider)?;
    if report.requires_confirmation() && !force_close {
        return Ok(ActionOutcome::Conflict { report });
    }
    let relaunch_desktop = if report.desktop_running {
        report.desktop_app_path.clone()
    } else {
        None
    };
    if !report.processes.is_empty() {
        platform.terminate_processes(&report.processes, Duration::from_secs(8))?;
    }

    // 铁律 A：先把当前全局默认位置的最新凭证回存至原账号保险箱
    let saved_back_email = save_back_current_global(store, platform, target.provider)?;

    // 写入目标账号凭证至官方默认全局位置
    match target.provider {
        Provider::Codex => {
            let auth_json = store.read_codex_credential(&target.id)?;
            let serialized = serde_json::to_string_pretty(&auth_json)?;
            atomic_write_secret(&platform.paths().codex_auth, &serialized)?;
        }
        Provider::Claude => {
            let cred = store.read_claude_credential(platform, &target.id)?;
            let oauth_compact = serde_json::to_string(&cred.oauth_json)?;
            platform.claude_cli_oauth_write(None, &oauth_compact)?;

            // 合并写入 ~/.claude.json 中的 oauthAccount，保留其他字段
            let claude_json_path = platform.paths().claude_json;
            if let Some(oa) = &cred.oauth_account {
                let mut doc = fs::read_to_string(&claude_json_path)
                    .ok()
                    .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                    .unwrap_or_else(|| serde_json::json!({}));
                if let Some(obj) = doc.as_object_mut() {
                    obj.insert("oauthAccount".to_string(), oa.clone());
                }
                atomic_write_secret(&claude_json_path, &serde_json::to_string_pretty(&doc)?)?;
            }
        }
        Provider::Agy => {
            let cred = store.read_agy_credential(platform, &target.id)?;
            write_agy_global_credential(platform, &cred.keychain_json, cred.cli_file_json.as_deref())?;
        }
    }

    store.set_active(target.provider, &target.id, true)?;

    // 切号后基于官方本地凭证顺带刷新套餐标签（不触发任何联网或 CLI 调用）
    match target.provider {
        Provider::Codex => {
            if let Ok(auth_json) = store.read_codex_credential(&target.id) {
                if let Some(id_token) = auth_json
                    .get("tokens")
                    .and_then(|t| t.get("id_token"))
                    .and_then(Value::as_str)
                {
                    let info = extract_openai_jwt_info(id_token);
                    let observed = info.iat.and_then(|ts| DateTime::from_timestamp(ts, 0));
                    let _ = store.set_plan_if_newer(&target.id, info.plan_type.as_deref(), observed);
                }
            }
        }
        Provider::Claude => {
            if let Ok(cred) = store.read_claude_credential(platform, &target.id) {
                let sub = cred
                    .oauth_json
                    .get("claudeAiOauth")
                    .and_then(|o| o.get("subscriptionType"))
                    .and_then(Value::as_str);
                let _ = store.set_plan_if_newer(&target.id, sub, None);
            }
        }
        Provider::Agy => {}
    }

    let updated = store.get_account(&target.id)?;
    let mut msg = match &saved_back_email {
        Some(prev) if prev.eq_ignore_ascii_case(&updated.email) => {
            format!("已重新同步 {} 为当前激活账号", updated.email)
        }
        Some(prev) => format!(
            "已先将原账号 {} 的最新凭证回存至保险箱，并切换当前账号为 {}",
            prev, updated.email
        ),
        None => format!("已切换当前账号为 {}", updated.email),
    };

    if let Some(app_path) = relaunch_desktop {
        let client_label = desktop_client_display_name(target.provider, Some(&app_path));
        if platform.launch_app(&app_path).is_ok() {
            msg.push_str(&format!("，已重新打开 {client_label}"));
        } else {
            msg.push_str(&format!("，请手动重新打开 {client_label}"));
        }
    }

    Ok(ActionOutcome::Ok {
        data: SwitchResult {
            switched_to: updated,
            saved_back_email,
            message: msg,
        },
    })
}

/// 写入 Antigravity 全局官方位置（Keychain `gemini/antigravity` + 若已存在则同步 CLI 会话文件）。
/// 严禁触碰 `~/.gemini/jetski-standalone-oauth-token`。
pub fn write_agy_global_credential(
    platform: &dyn PlatformAdapter,
    keychain_json: &str,
    cli_file_json: Option<&str>,
) -> QuiverResult<()> {
    let encoded = platform.encode_agy_keychain_secret(keychain_json);
    let kc_res = platform.keychain_write(
        AGY_GLOBAL_KEYCHAIN_SERVICE,
        AGY_GLOBAL_KEYCHAIN_ACCOUNT,
        &encoded,
    );

    let cli_path = platform.paths().agy_cli_token_file;
    if cli_path.exists() || (platform.os_name() == "windows" && kc_res.is_err()) {
        let content = cli_file_json.unwrap_or(keychain_json);
        atomic_write_secret(&cli_path, content).map_err(|e| {
            QuiverError::Io(format!("同步 agy CLI 会话文件失败: {}", e.safe_message()))
        })?;
        if platform.os_name() == "windows" && kc_res.is_err() {
            return Ok(());
        }
    }
    kc_res
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn codex_rollout_tail_distinguishes_in_progress_completed_and_idle() {
        let dir = tempdir().unwrap();
        let sessions_dir = dir.path().join("sessions/2026/12/21");
        fs::create_dir_all(&sessions_dir).unwrap();

        // 1. 仅打开空白会话，未发送消息 -> 空闲，不阻塞切号
        let empty_chat = sessions_dir
            .join("rollout-2026-12-21T10-00-00-01a29467-1111-7000-8000-000000000001.jsonl");
        fs::write(
            &empty_chat,
            "{\"type\":\"session_meta\",\"payload\":{}}\n{\"type\":\"event_msg\",\"payload\":{\"type\":\"thread_settings_applied\"}}\n",
        )
        .unwrap();
        assert_eq!(
            inspect_codex_rollout_tail(&empty_chat),
            RolloutTurnState::IdleOrUnknown
        );

        // 2. 已完成的会话（即使刚刚写完） -> Completed，不阻塞切号
        let finished_chat = sessions_dir
            .join("rollout-2026-12-21T10-01-00-01a29467-2222-7000-8000-000000000002.jsonl");
        fs::write(
            &finished_chat,
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\"}}\n{\"type\":\"response_item\",\"payload\":{\"type\":\"message\"}}\n{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_complete\"}}\n",
        )
        .unwrap();
        assert_eq!(
            inspect_codex_rollout_tail(&finished_chat),
            RolloutTurnState::Completed
        );

        let (active_convs, recent_writes) = detect_codex_active_sessions(dir.path());
        assert!(active_convs.is_empty());
        assert!(recent_writes.is_empty());

        // 3. 正在运行中的会话（task_started 后尚未 task_complete / turn_aborted） -> InProgress，触发保护弹窗
        let running_chat = sessions_dir
            .join("rollout-2026-12-21T10-02-00-01a29467-3333-7000-8000-000000000003.jsonl");
        fs::write(
            &running_chat,
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\"}}\n{\"type\":\"response_item\",\"payload\":{\"type\":\"reasoning\"}}\n",
        )
        .unwrap();
        assert_eq!(
            inspect_codex_rollout_tail(&running_chat),
            RolloutTurnState::InProgress
        );

        let (active_convs2, recent_writes2) = detect_codex_active_sessions(dir.path());
        assert_eq!(active_convs2.len() + recent_writes2.len(), 1);
        assert_eq!(
            recent_writes2[0].conversation_id.as_deref(),
            Some("01a29467-3333-7000-8000-000000000003")
        );
    }
}

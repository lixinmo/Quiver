use crate::cli::agy_runner::{AgyCliOps, RealAgyCliOps};
use crate::error::QuiverResult;
use crate::importers::local::read_global_agy_credential;
use crate::models::{
    AccountRecord, ActionOutcome, AgyBatchProgressEvent, BatchItemResult, BatchRefreshResult,
    ConflictReport, Provider, QuotaSnapshot, RecentWriteInfo,
};
use crate::platform::PlatformAdapter;
use crate::switcher::write_agy_global_credential;
use crate::vault::{
    atomic_write_secret, AgyTxRollback, AgyVaultCredential, VaultStore,
    AGY_GLOBAL_KEYCHAIN_ACCOUNT, AGY_GLOBAL_KEYCHAIN_SERVICE,
};
use chrono::Utc;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

const RECENT_WRITE_WINDOW_SECS: u64 = 120;

#[derive(Debug, Clone)]
pub enum AgyOperation {
    QueryUsage,
}

pub struct AgyTxCoordinator {
    lock: tokio::sync::Mutex<()>,
    stop_flag: Arc<AtomicBool>,
}

impl AgyTxCoordinator {
    pub fn new() -> Self {
        Self {
            lock: tokio::sync::Mutex::new(()),
            stop_flag: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn request_stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
    }

    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stop_flag)
    }

    pub fn lock(&self) -> &tokio::sync::Mutex<()> {
        &self.lock
    }
}

/// 辅助函数：构造默认真实 CLI 的 agy 冲突检测（供 switcher 等复用）。
pub fn detect_agy_conflicts_with_platform(
    platform: &dyn PlatformAdapter,
) -> QuiverResult<ConflictReport> {
    let processes = platform.detect_provider_processes(Provider::Agy)?;
    let active_conversations = match platform.resolve_cli(Provider::Agy) {
        Some(_) => {
            let tmp = platform.paths().app_data_dir.join("tmp");
            let _ = fs::create_dir_all(&tmp);
            // 直接调用纯 CLI 命令避免循环 Arc
            let bin = platform.resolve_cli(Provider::Agy).unwrap();
            crate::cli::process_util::run_cli_command(
                &bin,
                &["conversations", "list", "--limit", "0"],
                &[],
                Some(&tmp),
                Duration::from_secs(15),
            )
            .ok()
            .filter(|o| o.status_code == 0)
            .map(|o| crate::cli::agy_runner::parse_agy_conversations_list(&o.stdout))
            .unwrap_or_default()
        }
        None => Vec::new(),
    };
    let recent_writes = scan_recent_agy_writes(platform);

    Ok(build_conflict_report(
        processes,
        active_conversations,
        recent_writes,
    ))
}

/// 第 1 步：完整三维度检测（进程 + `agy conversations list` + 最近 15 秒 brain/WAL 写入）。
pub fn detect_agy_conflicts(
    platform: &dyn PlatformAdapter,
    cli_ops: &dyn AgyCliOps,
) -> QuiverResult<ConflictReport> {
    let processes = platform.detect_provider_processes(Provider::Agy)?;
    let active_conversations = cli_ops.list_active_conversations().unwrap_or_default();
    let recent_writes = scan_recent_agy_writes(platform);

    Ok(build_conflict_report(
        processes,
        active_conversations,
        recent_writes,
    ))
}

fn extract_app_bundle_path(command: &str) -> Option<String> {
    let trimmed = command.trim().trim_start_matches('"');
    if let Some(idx) = trimmed.find(".app") {
        let end = idx + ".app".len();
        let candidate = trimmed[..end].trim();
        if !candidate.is_empty() {
            return Some(candidate.to_string());
        }
    }
    let raw = command.trim();
    if let Some(rest) = raw.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            let candidate = rest[..end].trim();
            if candidate.to_ascii_lowercase().ends_with(".exe") && candidate.contains(":\\") {
                return Some(candidate.to_string());
            }
        }
    } else {
        let lower = raw.to_ascii_lowercase();
        if let Some(idx) = lower.find(".exe") {
            let candidate = raw[..idx + 4].trim();
            if candidate.contains(":\\") {
                return Some(candidate.to_string());
            }
        }
    }
    None
}

fn build_conflict_report(
    processes: Vec<crate::models::RunningProcessInfo>,
    active_conversations: Vec<crate::models::ActiveConversationInfo>,
    recent_writes: Vec<RecentWriteInfo>,
) -> ConflictReport {
    let mut desktop_process_count = 0usize;
    let mut desktop_app_path: Option<String> = None;
    let mut fallback_desktop_path: Option<String> = None;
    let mut cli_sessions = Vec::new();

    for p in &processes {
        if p.is_desktop_app {
            desktop_process_count += 1;
            if desktop_app_path.is_none()
                && (p.command.contains("/Antigravity.app/Contents/MacOS/Antigravity")
                    || (p.command.to_ascii_lowercase().contains("antigravity.exe")
                        && !p.command.contains("--type=")))
            {
                desktop_app_path = extract_app_bundle_path(&p.command);
            } else if fallback_desktop_path.is_none() {
                fallback_desktop_path = extract_app_bundle_path(&p.command);
            }
        } else {
            cli_sessions.push(p.clone());
        }
    }

    let desktop_app_path = desktop_app_path.or(fallback_desktop_path);
    let desktop_running = desktop_process_count > 0;
    let mut report = ConflictReport {
        provider: Provider::Agy,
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
        report.message = if report.desktop_running {
            "检测到 Antigravity 有正在进行的会话。继续将中断这些会话，完成后会自动切回原账号并重新打开客户端。是否继续？".to_string()
        } else {
            "检测到 Antigravity 有正在进行的会话。继续将中断这些会话，完成后会自动切回原账号。是否继续？".to_string()
        };
    }

    report
}

fn scan_recent_agy_writes(platform: &dyn PlatformAdapter) -> Vec<RecentWriteInfo> {
    let paths = platform.paths();
    let now = SystemTime::now();
    let mut hits = Vec::new();

    for brain_dir in &paths.agy_brain_dirs {
        let Ok(entries) = fs::read_dir(brain_dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let conv_dir = entry.path();
            if !conv_dir.is_dir() {
                continue;
            }
            let conv_id = entry.file_name().to_string_lossy().to_string();
            let mut latest_secs: Option<u64> = None;

            let transcript = conv_dir.join(".system_generated/logs/transcript.jsonl");
            if let Some(secs) = modified_within(&transcript, now, RECENT_WRITE_WINDOW_SECS) {
                latest_secs = Some(latest_secs.map_or(secs, |cur| cur.min(secs)));
            }

            let tasks_dir = conv_dir.join(".system_generated/tasks");
            if let Ok(task_entries) = fs::read_dir(&tasks_dir) {
                for task_entry in task_entries.flatten() {
                    let tp = task_entry.path();
                    if tp.is_file() {
                        if let Some(secs) = modified_within(&tp, now, RECENT_WRITE_WINDOW_SECS) {
                            latest_secs = Some(latest_secs.map_or(secs, |cur| cur.min(secs)));
                        }
                    }
                }
            }

            if let Some(secs) = latest_secs {
                hits.push(RecentWriteInfo {
                    path: conv_dir.to_string_lossy().to_string(),
                    seconds_ago: secs,
                    conversation_id: Some(conv_id),
                });
            }
        }
    }

    hits.sort_by_key(|h| h.seconds_ago);
    hits
}

fn modified_within(path: &Path, now: SystemTime, window_secs: u64) -> Option<u64> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?;
    let elapsed = now.duration_since(mtime).ok()?;
    if elapsed.as_secs() <= window_secs {
        Some(elapsed.as_secs())
    } else {
        None
    }
}

/// RAII 守卫：确保即使在轮换过程中途发生 panic 或提前 return，也必定把原激活账号恢复至全局钥匙串。
struct AgyRestoreGuard<'a> {
    store: &'a VaultStore,
    platform: &'a dyn PlatformAdapter,
    rollback: AgyTxRollback,
    restored: bool,
}

impl<'a> AgyRestoreGuard<'a> {
    fn restore_raw(&self) -> QuiverResult<()> {
        let cli_path = self.platform.paths().agy_cli_token_file;
        if self.rollback.had_global_credential {
            if let Some(raw) = &self.rollback.keychain_raw {
                self.platform.keychain_write(
                    AGY_GLOBAL_KEYCHAIN_SERVICE,
                    AGY_GLOBAL_KEYCHAIN_ACCOUNT,
                    raw,
                )?;
            }
            if let Some(cli_json) = &self.rollback.cli_file_json {
                if cli_path.exists() {
                    let _ = atomic_write_secret(&cli_path, cli_json);
                }
            }
        } else {
            let _ = self.platform.keychain_delete(
                AGY_GLOBAL_KEYCHAIN_SERVICE,
                AGY_GLOBAL_KEYCHAIN_ACCOUNT,
            );
        }
        let _ = self.store.clear_agy_rollback(self.platform);
        Ok(())
    }

    /// 显式 `finally` 收尾：写回原账号凭证 + 调用 `agy login --status` 校验恢复结果。
    fn finish_and_verify(mut self, cli_ops: &dyn AgyCliOps) -> (Option<String>, Option<bool>) {
        let write_ok = self.restore_raw().is_ok();
        self.restored = true;

        if !self.rollback.had_global_credential {
            return (None, Some(write_ok));
        }

        let expected_email = self.rollback.original_email.clone();
        let verified = if !write_ok {
            false
        } else {
            match cli_ops.login_status_email() {
                Ok(Some(actual)) => match &expected_email {
                    Some(exp) => actual.eq_ignore_ascii_case(exp),
                    None => true,
                },
                Ok(None) => false,
                Err(_) => false,
            }
        };
        (expected_email, Some(verified))
    }
}

impl Drop for AgyRestoreGuard<'_> {
    fn drop(&mut self) {
        if !self.restored {
            let _ = self.restore_raw();
            self.restored = true;
        }
    }
}

/// 执行 `agy` 四步事务状态机（用于非激活单卡查询/唤醒，以及分组批量刷新全部 `agy` 账号）。
pub fn run_agy_rotation_transaction<FProg, FUpd>(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    cli_ops: &dyn AgyCliOps,
    targets: &[AccountRecord],
    op: AgyOperation,
    confirmed_interrupt: bool,
    stop_flag: &AtomicBool,
    mut on_progress: FProg,
    mut on_account_updated: FUpd,
) -> QuiverResult<ActionOutcome<BatchRefreshResult>>
where
    FProg: FnMut(AgyBatchProgressEvent),
    FUpd: FnMut(&AccountRecord),
{
    // 第 1 & 2 & 3 步：仅检测真实活跃会话决定是否弹窗；空闲客户端则静默关闭并在完成后自动重开
    let conflict = detect_agy_conflicts(platform, cli_ops)?;
    if conflict.requires_confirmation() && !confirmed_interrupt {
        return Ok(ActionOutcome::Conflict { report: conflict });
    }

    let relaunch_path = if conflict.desktop_running {
        conflict.desktop_app_path.clone()
    } else {
        None
    };

    if !conflict.processes.is_empty() {
        on_progress(AgyBatchProgressEvent {
            index: 0,
            total: targets.len(),
            email: String::new(),
            original_email: None,
            status: "正在临时关闭 Antigravity 客户端...".to_string(),
            done: false,
        });
        platform.terminate_processes(&conflict.processes, Duration::from_secs(8))?;
    }

    stop_flag.store(false, Ordering::SeqCst);

    // 第 4 步：记录原激活账号 A 并先将最新全局凭证回存至 A 的保险箱与崩溃回滚标记
    let orig_keychain_raw = platform.keychain_read(
        AGY_GLOBAL_KEYCHAIN_SERVICE,
        AGY_GLOBAL_KEYCHAIN_ACCOUNT,
    )?;
    let cli_file_path = platform.paths().agy_cli_token_file;
    let orig_cli_file_json = fs::read_to_string(&cli_file_path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let mut orig_email: Option<String> = None;
    let mut orig_account_id: Option<String> = None;

    if let Some((cred, email_opt)) = read_global_agy_credential(platform)? {
        orig_email = email_opt
            .or_else(|| store.find_active(Provider::Agy).ok().flatten().map(|a| a.email));
        if let Some(ref em) = orig_email {
            if let Ok(Some(acc)) = store.find_by_provider_email(Provider::Agy, em) {
                let _ = store.write_agy_credential(platform, &acc.id, &cred);
                orig_account_id = Some(acc.id);
            }
        }
    }

    let rollback = AgyTxRollback {
        original_account_id: orig_account_id.clone(),
        original_email: orig_email.clone(),
        had_global_credential: orig_keychain_raw.is_some(),
        keychain_raw: orig_keychain_raw,
        cli_file_json: orig_cli_file_json,
        created_at: Utc::now().to_rfc3339(),
    };
    store.write_agy_rollback(platform, &rollback)?;

    // 注册 RAII 回滚守卫
    let guard = AgyRestoreGuard {
        store,
        platform,
        rollback,
        restored: false,
    };

    let total = targets.len();
    let mut results = Vec::with_capacity(total);
    let mut stopped_early = false;
    let mut currently_loaded_id: Option<String> = orig_account_id.clone();

    for (idx, target) in targets.iter().enumerate() {
        if stop_flag.load(Ordering::SeqCst) {
            stopped_early = true;
            break;
        }

        let action_verb = match &op {
            AgyOperation::QueryUsage => "正在查询",
        };
        on_progress(AgyBatchProgressEvent {
            index: idx + 1,
            total,
            email: target.email.clone(),
            original_email: orig_email.clone(),
            status: format!(
                "{}第 {}/{} 个账号（{}），全部完成后统一切回 {}",
                action_verb,
                idx + 1,
                total,
                target.email,
                orig_email.as_deref().unwrap_or("原激活账号")
            ),
            done: false,
        });

        let step_result: QuiverResult<QuotaSnapshot> = (|| {
            // 若目标账号不是当前已加载在全局钥匙串里的账号，则写入全局钥匙串
            let already_loaded = currently_loaded_id.as_deref() == Some(target.id.as_str());
            if !already_loaded {
                let cred = store.read_agy_credential(platform, &target.id)?;
                write_agy_global_credential(
                    platform,
                    &cred.keychain_json,
                    cred.cli_file_json.as_deref(),
                )?;
                currently_loaded_id = Some(target.id.clone());
            }

            let snap = match &op {
                AgyOperation::QueryUsage => cli_ops.query_usage()?,
            };

            // CLI 执行完后读回全局钥匙串，保存可能已续期的新 Token 回保险箱
            if let Ok(Some(fresh_raw)) = platform.keychain_read(
                AGY_GLOBAL_KEYCHAIN_SERVICE,
                AGY_GLOBAL_KEYCHAIN_ACCOUNT,
            ) {
                if let Ok(fresh_json) = platform.decode_agy_keychain_secret(&fresh_raw) {
                    let fresh_cli = fs::read_to_string(&cli_file_path)
                        .ok()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                    let _ = store.write_agy_credential(
                        platform,
                        &target.id,
                        &AgyVaultCredential {
                            keychain_json: fresh_json,
                            cli_file_json: fresh_cli,
                        },
                    );
                }
            }

            Ok(snap)
        })();

        match step_result {
            Ok(snap) => {
                let updated = store.save_quota_snapshot(&target.id, &snap)?;
                on_account_updated(&updated);
                results.push(BatchItemResult {
                    account_id: target.id.clone(),
                    email: target.email.clone(),
                    ok: true,
                    error: None,
                    account: Some(updated),
                });
            }
            Err(err) => {
                results.push(BatchItemResult {
                    account_id: target.id.clone(),
                    email: target.email.clone(),
                    ok: false,
                    error: Some(err.safe_message()),
                    account: None,
                });
            }
        }
    }

    // 显式 finally：强制把原激活账号 A 写回全局钥匙串并调用 `agy login --status` 校验
    on_progress(AgyBatchProgressEvent {
        index: total,
        total,
        email: orig_email.clone().unwrap_or_default(),
        original_email: orig_email.clone(),
        status: format!(
            "正在切回原激活账号 {} 并校验登录状态...",
            orig_email.as_deref().unwrap_or("默认账号")
        ),
        done: false,
    });

    let (restored_original, restore_verified) = guard.finish_and_verify(cli_ops);

    let client_relaunched = if let Some(ref app_path) = relaunch_path {
        on_progress(AgyBatchProgressEvent {
            index: total,
            total,
            email: restored_original.clone().unwrap_or_default(),
            original_email: restored_original.clone(),
            status: "正在重新打开 Antigravity 客户端...".to_string(),
            done: false,
        });
        Some(platform.launch_app(app_path).is_ok())
    } else {
        None
    };

    let done_suffix = match client_relaunched {
        Some(true) => "，已重新打开客户端",
        Some(false) => "，请手动重新打开客户端",
        None => "",
    };

    on_progress(AgyBatchProgressEvent {
        index: total,
        total,
        email: restored_original.clone().unwrap_or_default(),
        original_email: restored_original.clone(),
        status: if stopped_early {
            format!("已停止批量查询并恢复原激活账号{done_suffix}")
        } else {
            format!("全部处理完成，已恢复原激活账号{done_suffix}")
        },
        done: true,
    });

    Ok(ActionOutcome::Ok {
        data: BatchRefreshResult {
            results,
            restored_original,
            restore_verified,
            client_relaunched,
            stopped_early,
        },
    })
}

pub fn make_real_agy_cli_ops(
    platform: Arc<dyn PlatformAdapter>,
    store: &VaultStore,
) -> QuiverResult<RealAgyCliOps> {
    let tmp = store.tmp_work_dir()?;
    Ok(RealAgyCliOps::new(platform, tmp))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::QuiverError;
    use crate::models::{
        ActiveConversationInfo, CredentialSource, QuotaPool, QuotaWindow, RunningProcessInfo,
    };
    use crate::platform::{encode_go_keyring_base64, PlatformPaths, ProcessEntry};
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use tempfile::tempdir;

    struct MockPlatform {
        root: PathBuf,
        kc: Mutex<HashMap<(String, String), String>>,
        processes: Mutex<Vec<RunningProcessInfo>>,
        terminated: AtomicBool,
        launched: Mutex<Vec<String>>,
    }

    impl MockPlatform {
        fn new(root: PathBuf) -> Self {
            Self {
                root,
                kc: Mutex::new(HashMap::new()),
                processes: Mutex::new(Vec::new()),
                terminated: AtomicBool::new(false),
                launched: Mutex::new(Vec::new()),
            }
        }
    }

    impl PlatformAdapter for MockPlatform {
        fn os_name(&self) -> &'static str { "macos" }
        fn keychain_read(&self, s: &str, a: &str) -> QuiverResult<Option<String>> {
            Ok(self.kc.lock().unwrap().get(&(s.into(), a.into())).cloned())
        }
        fn keychain_write(&self, s: &str, a: &str, v: &str) -> QuiverResult<()> {
            self.kc.lock().unwrap().insert((s.into(), a.into()), v.into());
            Ok(())
        }
        fn keychain_delete(&self, s: &str, a: &str) -> QuiverResult<()> {
            self.kc.lock().unwrap().remove(&(s.into(), a.into()));
            Ok(())
        }
        fn resolve_cli(&self, _: Provider) -> Option<PathBuf> { None }
        fn cli_version(&self, _: Provider) -> Option<String> { None }
        fn paths(&self) -> PlatformPaths {
            PlatformPaths {
                home: self.root.clone(),
                app_data_dir: self.root.join("quiver"),
                codex_auth: self.root.join(".codex/auth.json"),
                claude_dir: self.root.join(".claude"),
                claude_json: self.root.join(".claude.json"),
                cc_switch_dir: self.root.join(".cc-switch"),
                cockpit_dirs: vec![],
                agy_brain_dirs: vec![],
                agy_cli_token_file: self.root.join("agy-cli-token"),
                agy_wal_files: vec![],
            }
        }
        fn list_processes(&self) -> QuiverResult<Vec<ProcessEntry>> { Ok(vec![]) }
        fn detect_provider_processes(&self, _: Provider) -> QuiverResult<Vec<RunningProcessInfo>> {
            Ok(self.processes.lock().unwrap().clone())
        }
        fn terminate_processes(&self, _: &[RunningProcessInfo], _: Duration) -> QuiverResult<()> {
            self.terminated.store(true, Ordering::SeqCst);
            self.processes.lock().unwrap().clear();
            Ok(())
        }
        fn launch_app(&self, app_path: &str) -> QuiverResult<()> {
            self.launched.lock().unwrap().push(app_path.to_string());
            Ok(())
        }
    }

    struct MockAgyCli {
        platform: Arc<MockPlatform>,
        fail_on_email: Option<String>,
        stop_after_first: Option<Arc<AtomicBool>>,
    }

    impl AgyCliOps for MockAgyCli {
        fn query_usage(&self) -> QuiverResult<QuotaSnapshot> {
            let current_email = self.login_status_email()?.unwrap_or_default();
            if self.fail_on_email.as_deref() == Some(current_email.as_str()) {
                return Err(QuiverError::Cli("模拟查询失败".to_string()));
            }
            if let Some(flag) = &self.stop_after_first {
                flag.store(true, Ordering::SeqCst);
            }
            Ok(QuotaSnapshot {
                windows: vec![],
                pools: vec![QuotaPool {
                    id: "gemini".into(),
                    name: "Gemini 模型池".into(),
                    windows: vec![QuotaWindow {
                        id: "gemini-5h".into(),
                        label: "5 小时窗口".into(),
                        window_kind: "5h".into(),
                        remaining_percent: 95.0,
                        used_percent: 5.0,
                        reset_at: None,
                        reset_text: None,
                    }],
                }],
                plan: None,
                queried_at: Utc::now().to_rfc3339(),
                last_wake_at: None,
                error: None,
            })
        }

        fn login_status_email(&self) -> QuiverResult<Option<String>> {
            let Some(raw) = self.platform.keychain_read(
                AGY_GLOBAL_KEYCHAIN_SERVICE,
                AGY_GLOBAL_KEYCHAIN_ACCOUNT,
            )? else {
                return Ok(None);
            };
            let decoded = self.platform.decode_agy_keychain_secret(&raw)?;
            let v: serde_json::Value = serde_json::from_str(&decoded)?;
            Ok(v.get("id_token_email").and_then(|s| s.as_str()).map(ToOwned::to_owned))
        }

        fn list_active_conversations(&self) -> QuiverResult<Vec<ActiveConversationInfo>> {
            Ok(vec![])
        }
    }

    fn make_agy_json(email: &str, rt: &str) -> String {
        serde_json::json!({
            "token": {
                "access_token": "at",
                "token_type": "Bearer",
                "refresh_token": rt,
                "expiry": "2026-12-30T00:00:00Z"
            },
            "auth_method": "consumer",
            "id_token_email": email
        })
        .to_string()
    }

    #[test]
    fn test_agy_tx_conflict_blocks_without_mutating_keychain() {
        let dir = tempdir().unwrap();
        let platform = Arc::new(MockPlatform::new(dir.path().to_path_buf()));
        let orig_json = make_agy_json("orig@gmail.com", "rt-orig");
        let orig_encoded = encode_go_keyring_base64(&orig_json);
        platform
            .keychain_write(AGY_GLOBAL_KEYCHAIN_SERVICE, AGY_GLOBAL_KEYCHAIN_ACCOUNT, &orig_encoded)
            .unwrap();
        platform.processes.lock().unwrap().push(RunningProcessInfo {
            pid: 9999,
            name: "agy CLI (agy -p)".into(),
            command: "/Users/test/.local/bin/agy -p hi".into(),
            is_desktop_app: false,
        });

        let store = VaultStore::open(dir.path().join("quiver")).unwrap();
        let (acc_b, _) = store
            .upsert_agy_account(
                platform.as_ref(),
                "b@gmail.com",
                None,
                None,
                None,
                CredentialSource::CockpitTools,
                &AgyVaultCredential { keychain_json: make_agy_json("b@gmail.com", "rt-b"), cli_file_json: None },
                true,
                false,
            )
            .unwrap();

        let cli = MockAgyCli { platform: Arc::clone(&platform), fail_on_email: None, stop_after_first: None };
        let stop = AtomicBool::new(false);
        let res = run_agy_rotation_transaction(
            &store,
            platform.as_ref(),
            &cli,
            &[acc_b],
            AgyOperation::QueryUsage,
            false,
            &stop,
            |_| {},
            |_| {},
        )
        .unwrap();

        assert!(matches!(res, ActionOutcome::Conflict { .. }));
        assert!(!platform.terminated.load(Ordering::SeqCst));
        // Original keychain payload untouched
        assert_eq!(
            platform.keychain_read(AGY_GLOBAL_KEYCHAIN_SERVICE, AGY_GLOBAL_KEYCHAIN_ACCOUNT).unwrap(),
            Some(orig_encoded)
        );
    }

    #[test]
    fn test_agy_tx_idle_desktop_silently_closes_and_relaunches() {
        let dir = tempdir().unwrap();
        let platform = Arc::new(MockPlatform::new(dir.path().to_path_buf()));
        let orig_json = make_agy_json("orig@gmail.com", "rt-orig");
        let orig_encoded = encode_go_keyring_base64(&orig_json);
        platform
            .keychain_write(AGY_GLOBAL_KEYCHAIN_SERVICE, AGY_GLOBAL_KEYCHAIN_ACCOUNT, &orig_encoded)
            .unwrap();

        platform.processes.lock().unwrap().push(RunningProcessInfo {
            pid: 81517,
            name: "Antigravity 客户端".into(),
            command: "/Applications/Antigravity.app/Contents/MacOS/Antigravity --x".into(),
            is_desktop_app: true,
        });
        platform.processes.lock().unwrap().push(RunningProcessInfo {
            pid: 3406,
            name: "Antigravity 子进程".into(),
            command: "/Applications/Antigravity.app/Contents/Frameworks/Antigravity Helper.app/Contents/MacOS/Antigravity Helper".into(),
            is_desktop_app: true,
        });

        let store = VaultStore::open(dir.path().join("quiver")).unwrap();
        let (acc_b, _) = store
            .upsert_agy_account(
                platform.as_ref(),
                "b@gmail.com",
                None,
                None,
                None,
                CredentialSource::CockpitTools,
                &AgyVaultCredential { keychain_json: make_agy_json("b@gmail.com", "rt-b"), cli_file_json: None },
                true,
                false,
            )
            .unwrap();

        let cli = MockAgyCli { platform: Arc::clone(&platform), fail_on_email: None, stop_after_first: None };
        let stop = AtomicBool::new(false);
        let res = run_agy_rotation_transaction(
            &store,
            platform.as_ref(),
            &cli,
            &[acc_b],
            AgyOperation::QueryUsage,
            false,
            &stop,
            |_| {},
            |_| {},
        )
        .unwrap();

        let ActionOutcome::Ok { data } = res else { panic!("expected idle desktop to proceed without conflict") };
        assert!(platform.terminated.load(Ordering::SeqCst));
        assert_eq!(data.client_relaunched, Some(true));
        assert_eq!(
            platform.launched.lock().unwrap().as_slice(),
            &["/Applications/Antigravity.app".to_string()]
        );
        assert_eq!(
            platform.keychain_read(AGY_GLOBAL_KEYCHAIN_SERVICE, AGY_GLOBAL_KEYCHAIN_ACCOUNT).unwrap(),
            Some(orig_encoded)
        );
    }

    #[test]
    fn test_agy_tx_finally_restores_on_error_and_stop() {
        let dir = tempdir().unwrap();
        let platform = Arc::new(MockPlatform::new(dir.path().to_path_buf()));
        let orig_json = make_agy_json("orig@gmail.com", "rt-orig");
        let orig_encoded = encode_go_keyring_base64(&orig_json);
        platform
            .keychain_write(AGY_GLOBAL_KEYCHAIN_SERVICE, AGY_GLOBAL_KEYCHAIN_ACCOUNT, &orig_encoded)
            .unwrap();

        let store = VaultStore::open(dir.path().join("quiver")).unwrap();
        store
            .upsert_agy_account(
                platform.as_ref(),
                "orig@gmail.com",
                None,
                None,
                None,
                CredentialSource::LocalCapture,
                &AgyVaultCredential { keychain_json: orig_json.clone(), cli_file_json: None },
                true,
                true,
            )
            .unwrap();
        let (acc_b, _) = store
            .upsert_agy_account(
                platform.as_ref(),
                "b@gmail.com",
                None,
                None,
                None,
                CredentialSource::CockpitTools,
                &AgyVaultCredential { keychain_json: make_agy_json("b@gmail.com", "rt-b"), cli_file_json: None },
                true,
                false,
            )
            .unwrap();
        let (acc_c, _) = store
            .upsert_agy_account(
                platform.as_ref(),
                "c@gmail.com",
                None,
                None,
                None,
                CredentialSource::CockpitTools,
                &AgyVaultCredential { keychain_json: make_agy_json("c@gmail.com", "rt-c"), cli_file_json: None },
                true,
                false,
            )
            .unwrap();

        // Case 1: error on b@gmail.com, c@gmail.com succeeds, finally restores orig@gmail.com
        let cli_err = MockAgyCli {
            platform: Arc::clone(&platform),
            fail_on_email: Some("b@gmail.com".into()),
            stop_after_first: None,
        };
        let stop = AtomicBool::new(false);
        let out = run_agy_rotation_transaction(
            &store,
            platform.as_ref(),
            &cli_err,
            &[acc_b.clone(), acc_c.clone()],
            AgyOperation::QueryUsage,
            true,
            &stop,
            |_| {},
            |_| {},
        )
        .unwrap();

        let ActionOutcome::Ok { data } = out else { panic!("expected ok") };
        assert_eq!(data.results.len(), 2);
        assert!(!data.results[0].ok);
        assert!(data.results[1].ok);
        assert_eq!(data.restored_original.as_deref(), Some("orig@gmail.com"));
        assert_eq!(data.restore_verified, Some(true));
        assert_eq!(
            platform.keychain_read(AGY_GLOBAL_KEYCHAIN_SERVICE, AGY_GLOBAL_KEYCHAIN_ACCOUNT).unwrap(),
            Some(orig_encoded.clone())
        );

        // Case 2: stop triggered after first account -> stops early and still restores orig@gmail.com
        let stop2 = Arc::new(AtomicBool::new(false));
        let cli_stop = MockAgyCli {
            platform: Arc::clone(&platform),
            fail_on_email: None,
            stop_after_first: Some(Arc::clone(&stop2)),
        };
        let out2 = run_agy_rotation_transaction(
            &store,
            platform.as_ref(),
            &cli_stop,
            &[acc_b, acc_c],
            AgyOperation::QueryUsage,
            true,
            &stop2,
            |_| {},
            |_| {},
        )
        .unwrap();
        let ActionOutcome::Ok { data: d2 } = out2 else { panic!("expected ok") };
        assert!(d2.stopped_early);
        assert_eq!(d2.results.len(), 1);
        assert_eq!(d2.restore_verified, Some(true));
        assert_eq!(
            platform.keychain_read(AGY_GLOBAL_KEYCHAIN_SERVICE, AGY_GLOBAL_KEYCHAIN_ACCOUNT).unwrap(),
            Some(orig_encoded)
        );
    }
}

use crate::cli::agy_tx::AgyTxCoordinator;
use crate::importers::local::{read_global_agy_credential, read_global_claude_credential};
use crate::models::{AccountRecord, Provider, RenewalSettings};
use crate::platform::PlatformAdapter;
use crate::util::jwt::extract_openai_jwt_info;
use crate::vault::store::{AgyVaultCredential, ClaudeVaultCredential, VaultStore};
use chrono::{DateTime, Duration, Utc};
use serde_json::Value;
use std::fs;
use std::sync::Arc;
use tauri::{AppHandle, Emitter};
use tokio::sync::mpsc::{self, UnboundedSender};

pub const CLAUDE_ACCESS_TTL_HOURS: i64 = 8;
pub const AGY_ACCESS_TTL_HOURS: i64 = 1;
pub const CODEX_MIN_WARN_DAYS: u32 = 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckFilter {
    All,
    Provider(Provider),
    DueOnly,
}

#[derive(Debug, Clone, Copy)]
pub enum RenewalEvent {
    Recheck(Option<Provider>),
    SettingsChanged,
}

#[derive(Clone)]
pub struct RenewalHandle {
    tx: UnboundedSender<RenewalEvent>,
}

impl RenewalHandle {
    pub fn recheck(&self, provider: Option<Provider>) {
        let _ = self.tx.send(RenewalEvent::Recheck(provider));
    }

    pub fn settings_changed(&self) {
        let _ = self.tx.send(RenewalEvent::SettingsChanged);
    }
}

fn extract_codex_renewed_at(val: &Value) -> Option<DateTime<Utc>> {
    if let Some(lr) = val.get("last_refresh").and_then(Value::as_str) {
        if let Ok(dt) = DateTime::parse_from_rfc3339(lr.trim()) {
            return Some(dt.with_timezone(&Utc));
        }
    }
    let id_token = val
        .get("tokens")
        .and_then(|t| t.get("id_token"))
        .and_then(Value::as_str)?;
    let info = extract_openai_jwt_info(id_token);
    info.iat.and_then(|ts| DateTime::from_timestamp(ts, 0))
}

fn extract_claude_renewed_at(cred: &ClaudeVaultCredential) -> Option<DateTime<Utc>> {
    let expires_ms = cred
        .oauth_json
        .get("claudeAiOauth")
        .and_then(|o| o.get("expiresAt"))
        .and_then(Value::as_i64)?;
    let exp = DateTime::from_timestamp_millis(expires_ms)?;
    Some(exp - Duration::hours(CLAUDE_ACCESS_TTL_HOURS))
}

fn extract_agy_renewed_at(cred: &AgyVaultCredential) -> Option<DateTime<Utc>> {
    let parsed = serde_json::from_str::<Value>(&cred.keychain_json).ok()?;
    let expiry_str = parsed
        .get("token")
        .and_then(|t| t.get("expiry"))
        .and_then(Value::as_str)?;
    let exp = DateTime::parse_from_rfc3339(expiry_str.trim())
        .ok()?
        .with_timezone(&Utc);
    Some(exp - Duration::hours(AGY_ACCESS_TTL_HOURS))
}

/// 仅从本地文件或钥匙串读取凭证时间，绝不执行任何 CLI 或联网请求，也不打印任何凭证明文。
pub fn observe_renewed_at(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    account: &AccountRecord,
    allow_agy_global: bool,
) -> Option<(DateTime<Utc>, bool)> {
    match account.provider {
        Provider::Codex => {
            let mut best: Option<DateTime<Utc>> = None;
            if let Ok(vault_auth) = store.read_codex_credential(&account.id) {
                if let Some(dt) = extract_codex_renewed_at(&vault_auth) {
                    best = Some(best.map_or(dt, |b| b.max(dt)));
                }
            }
            if account.is_active {
                let global_path = platform.paths().codex_auth;
                if let Ok(content) = fs::read_to_string(&global_path) {
                    if let Ok(global_auth) = serde_json::from_str::<Value>(&content) {
                        let id_token = global_auth
                            .get("tokens")
                            .and_then(|t| t.get("id_token"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let info = extract_openai_jwt_info(id_token);
                        let email_matches = info
                            .email
                            .as_deref()
                            .map(|e| e.trim().eq_ignore_ascii_case(account.email.trim()))
                            .unwrap_or(false);
                        if email_matches {
                            if let Some(dt) = extract_codex_renewed_at(&global_auth) {
                                best = Some(best.map_or(dt, |b| b.max(dt)));
                            }
                        }
                    }
                }
            }
            best.map(|dt| (dt, false))
        }
        Provider::Claude => {
            let mut best: Option<DateTime<Utc>> = None;
            if let Ok(vault_cred) = store.read_claude_credential(platform, &account.id) {
                if let Some(dt) = extract_claude_renewed_at(&vault_cred) {
                    best = Some(best.map_or(dt, |b| b.max(dt)));
                }
            }
            if account.is_active {
                if let Ok(Some((global_cred, email_opt, _))) =
                    read_global_claude_credential(platform)
                {
                    let email_matches = email_opt
                        .as_deref()
                        .map(|e| e.trim().eq_ignore_ascii_case(account.email.trim()))
                        .unwrap_or(true);
                    if email_matches {
                        if let Some(dt) = extract_claude_renewed_at(&global_cred) {
                            best = Some(best.map_or(dt, |b| b.max(dt)));
                        }
                    }
                }
            }
            best.map(|dt| (dt, true))
        }
        Provider::Agy => {
            let mut best: Option<DateTime<Utc>> = None;
            if let Ok(vault_cred) = store.read_agy_credential(platform, &account.id) {
                if let Some(dt) = extract_agy_renewed_at(&vault_cred) {
                    best = Some(best.map_or(dt, |b| b.max(dt)));
                }
            }
            if account.is_active && allow_agy_global {
                if let Ok(Some((global_cred, email_opt))) = read_global_agy_credential(platform) {
                    let email_matches = email_opt
                        .as_deref()
                        .map(|e| e.trim().eq_ignore_ascii_case(account.email.trim()))
                        .unwrap_or(false);
                    if email_matches {
                        if let Some(dt) = extract_agy_renewed_at(&global_cred) {
                            best = Some(best.map_or(dt, |b| b.max(dt)));
                        }
                    }
                }
            }
            best.map(|dt| (dt, true))
        }
    }
}

pub fn evaluate(
    provider: Provider,
    renewed_at: Option<DateTime<Utc>>,
    settings: &RenewalSettings,
    now: DateTime<Utc>,
) -> &'static str {
    let Some(dt) = renewed_at else {
        return "unknown";
    };
    let (warn_days, expire_days) = settings.days_for(provider);
    let age = now.signed_duration_since(dt);
    if age >= Duration::days(expire_days as i64) {
        "expired"
    } else if age >= Duration::days(warn_days as i64) {
        "warn"
    } else {
        "ok"
    }
}

fn parse_rfc3339_utc(s: Option<&str>) -> Option<DateTime<Utc>> {
    s.and_then(|v| DateTime::parse_from_rfc3339(v).ok())
        .map(|dt| dt.with_timezone(&Utc))
}

pub fn check_accounts(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    agy_tx: &AgyTxCoordinator,
    filter: CheckFilter,
) -> Vec<AccountRecord> {
    check_accounts_at(store, platform, agy_tx, filter, Utc::now())
}

pub fn check_accounts_at(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    agy_tx: &AgyTxCoordinator,
    filter: CheckFilter,
    now: DateTime<Utc>,
) -> Vec<AccountRecord> {
    let Ok(settings) = store.get_renewal_settings() else {
        return Vec::new();
    };
    let accounts = match filter {
        CheckFilter::All | CheckFilter::DueOnly => match store.list_accounts() {
            Ok(list) => list,
            Err(_) => return Vec::new(),
        },
        CheckFilter::Provider(p) => match store.list_accounts_by_provider(p) {
            Ok(list) => list,
            Err(_) => return Vec::new(),
        },
    };

    let mut changed = Vec::new();

    for acc in accounts {
        let stored_dt = parse_rfc3339_utc(acc.renewed_at.as_deref());
        let stored_status = acc.renewal_status.as_deref();

        if filter == CheckFilter::DueOnly {
            if stored_dt.is_some() {
                let time_status = evaluate(acc.provider, stored_dt, &settings, now);
                if Some(time_status) == stored_status {
                    continue;
                }
                // 若因用户调大阈值导致状态回到 ok，无需重读本地凭证，直接更新状态即可
                if time_status == "ok" {
                    if store
                        .set_renewal_state(
                            &acc.id,
                            stored_dt,
                            acc.renewal_estimated,
                            time_status,
                            now,
                        )
                        .is_ok()
                    {
                        if let Ok(updated) = store.get_account(&acc.id) {
                            changed.push(updated);
                        }
                    }
                    continue;
                }
            }
        }

        let allow_agy_global = agy_tx.lock().try_lock().is_ok();
        let observed = observe_renewed_at(store, platform, &acc, allow_agy_global);

        let (final_dt, final_est) = match (stored_dt, observed) {
            (Some(s_dt), Some((o_dt, o_est))) => {
                if o_dt > s_dt {
                    (Some(o_dt), o_est)
                } else {
                    (Some(s_dt), acc.renewal_estimated)
                }
            }
            (None, Some((o_dt, o_est))) => (Some(o_dt), o_est),
            (Some(s_dt), None) => (Some(s_dt), acc.renewal_estimated),
            (None, None) => (None, acc.renewal_estimated),
        };

        let new_status = evaluate(acc.provider, final_dt, &settings, now);
        if store
            .set_renewal_state(&acc.id, final_dt, final_est, new_status, now)
            .is_ok()
        {
            let final_iso = final_dt.map(|dt| dt.to_rfc3339());
            let dt_changed = final_iso != acc.renewed_at;
            let status_changed = Some(new_status) != stored_status;
            if dt_changed || status_changed {
                if let Ok(updated) = store.get_account(&acc.id) {
                    changed.push(updated);
                }
            }
        }
    }

    changed
}

pub fn next_due(
    store: &VaultStore,
    settings: &RenewalSettings,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let accounts = store.list_accounts().ok()?;
    let mut earliest: Option<DateTime<Utc>> = None;

    for acc in accounts {
        let Some(dt) = parse_rfc3339_utc(acc.renewed_at.as_deref()) else {
            continue;
        };
        let (warn_days, expire_days) = settings.days_for(acc.provider);
        let status = acc
            .renewal_status
            .as_deref()
            .unwrap_or_else(|| evaluate(acc.provider, Some(dt), settings, now));
        let candidate = match status {
            "ok" => Some(dt + Duration::days(warn_days as i64)),
            "warn" => Some(dt + Duration::days(expire_days as i64)),
            _ => None,
        };
        if let Some(c) = candidate {
            earliest = Some(earliest.map_or(c, |e| e.min(c)));
        }
    }

    earliest
}

pub fn spawn(
    app: AppHandle,
    store: Arc<VaultStore>,
    platform: Arc<dyn PlatformAdapter>,
    agy_tx: Arc<AgyTxCoordinator>,
) -> RenewalHandle {
    let (tx, mut rx) = mpsc::unbounded_channel::<RenewalEvent>();

    tauri::async_runtime::spawn(async move {
        let emit_changed = |app: &AppHandle, list: Vec<AccountRecord>| {
            for rec in list {
                let _ = app.emit("account-updated", &rec);
            }
        };

        // 启动时先回填缺失记录并检查已到提醒点的账号（纯本地只读）
        {
            let s = Arc::clone(&store);
            let p = Arc::clone(&platform);
            let a = Arc::clone(&agy_tx);
            if let Ok(changed) = tokio::task::spawn_blocking(move || {
                check_accounts(&s, p.as_ref(), &a, CheckFilter::DueOnly)
            })
            .await
            {
                emit_changed(&app, changed);
            }
        }

        loop {
            let wait_std = {
                let s = Arc::clone(&store);
                tokio::task::spawn_blocking(move || {
                    let settings = s.get_renewal_settings().unwrap_or_default();
                    let now = Utc::now();
                    let max_secs = 3600i64;
                    let secs = match next_due(&s, &settings, now) {
                        Some(due) => (due - now).num_seconds().clamp(1, max_secs),
                        None => max_secs,
                    };
                    std::time::Duration::from_secs(secs as u64)
                })
                .await
                .unwrap_or_else(|_| std::time::Duration::from_secs(3600))
            };

            let filter = tokio::select! {
                _ = tokio::time::sleep(wait_std) => CheckFilter::DueOnly,
                evt = rx.recv() => match evt {
                    Some(RenewalEvent::Recheck(None)) => CheckFilter::All,
                    Some(RenewalEvent::Recheck(Some(p))) => CheckFilter::Provider(p),
                    Some(RenewalEvent::SettingsChanged) => CheckFilter::DueOnly,
                    None => break,
                }
            };

            let s = Arc::clone(&store);
            let p = Arc::clone(&platform);
            let a = Arc::clone(&agy_tx);
            if let Ok(changed) =
                tokio::task::spawn_blocking(move || check_accounts(&s, p.as_ref(), &a, filter))
                    .await
            {
                emit_changed(&app, changed);
            }
        }
    });

    RenewalHandle { tx }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::QuiverResult;
    use crate::models::{CredentialSource, RunningProcessInfo};
    use crate::platform::{PlatformPaths, ProcessEntry};
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use tempfile::tempdir;

    struct MockPlatform {
        root: PathBuf,
        kc: Mutex<HashMap<(String, String), String>>,
    }

    impl MockPlatform {
        fn new(root: PathBuf) -> Self {
            Self {
                root,
                kc: Mutex::new(HashMap::new()),
            }
        }
    }

    impl PlatformAdapter for MockPlatform {
        fn os_name(&self) -> &'static str {
            "macos"
        }
        fn keychain_read(&self, s: &str, a: &str) -> QuiverResult<Option<String>> {
            Ok(self.kc.lock().unwrap().get(&(s.into(), a.into())).cloned())
        }
        fn keychain_write(&self, s: &str, a: &str, v: &str) -> QuiverResult<()> {
            self.kc
                .lock()
                .unwrap()
                .insert((s.into(), a.into()), v.into());
            Ok(())
        }
        fn keychain_delete(&self, s: &str, a: &str) -> QuiverResult<()> {
            self.kc.lock().unwrap().remove(&(s.into(), a.into()));
            Ok(())
        }
        fn resolve_cli(&self, _: Provider) -> Option<PathBuf> {
            None
        }
        fn cli_version(&self, _: Provider) -> Option<String> {
            None
        }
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
                agy_cli_token_file: self.root.join("cli-tok"),
                agy_wal_files: vec![],
            }
        }
        fn list_processes(&self) -> QuiverResult<Vec<ProcessEntry>> {
            Ok(vec![])
        }
        fn detect_provider_processes(&self, _: Provider) -> QuiverResult<Vec<RunningProcessInfo>> {
            Ok(vec![])
        }
        fn terminate_processes(
            &self,
            _: &[RunningProcessInfo],
            _: std::time::Duration,
        ) -> QuiverResult<()> {
            Ok(())
        }
    }

    #[test]
    fn test_evaluate_boundaries() {
        let s = RenewalSettings::default();
        let now = Utc::now();

        assert_eq!(evaluate(Provider::Codex, None, &s, now), "unknown");
        assert_eq!(
            evaluate(Provider::Codex, Some(now - Duration::days(19)), &s, now),
            "ok"
        );
        assert_eq!(
            evaluate(Provider::Codex, Some(now - Duration::days(20)), &s, now),
            "warn"
        );
        assert_eq!(
            evaluate(Provider::Codex, Some(now - Duration::days(29)), &s, now),
            "warn"
        );
        assert_eq!(
            evaluate(Provider::Codex, Some(now - Duration::days(30)), &s, now),
            "expired"
        );

        assert_eq!(
            evaluate(Provider::Claude, Some(now - Duration::days(4)), &s, now),
            "ok"
        );
        assert_eq!(
            evaluate(Provider::Claude, Some(now - Duration::days(5)), &s, now),
            "warn"
        );
        assert_eq!(
            evaluate(Provider::Claude, Some(now - Duration::days(14)), &s, now),
            "expired"
        );

        assert_eq!(
            evaluate(Provider::Agy, Some(now - Duration::days(149)), &s, now),
            "ok"
        );
        assert_eq!(
            evaluate(Provider::Agy, Some(now - Duration::days(150)), &s, now),
            "warn"
        );
        assert_eq!(
            evaluate(Provider::Agy, Some(now - Duration::days(180)), &s, now),
            "expired"
        );
    }

    #[test]
    fn test_codex_observe_and_check() {
        let dir = tempdir().unwrap();
        let store = VaultStore::open(dir.path().to_path_buf()).unwrap();
        let platform = MockPlatform::new(dir.path().to_path_buf());
        let agy_tx = AgyTxCoordinator::new();
        let now = Utc::now();

        let make_auth = |days_ago: i64| {
            serde_json::json!({
                "OPENAI_API_KEY": null,
                "auth_mode": "chatgpt",
                "last_refresh": (now - Duration::days(days_ago)).to_rfc3339(),
                "tokens": { "access_token": "at", "refresh_token": "rt", "id_token": "", "account_id": "a1" }
            })
        };

        let (acc_warn, _) = store
            .upsert_codex_account(
                "warn@example.com",
                None,
                Some("pro".into()),
                None,
                CredentialSource::LocalCapture,
                &make_auth(25),
                true,
                false,
            )
            .unwrap();
        let (acc_exp, _) = store
            .upsert_codex_account(
                "exp@example.com",
                None,
                Some("pro".into()),
                None,
                CredentialSource::LocalCapture,
                &make_auth(31),
                true,
                false,
            )
            .unwrap();
        let (acc_ok, _) = store
            .upsert_codex_account(
                "ok@example.com",
                None,
                Some("plus".into()),
                None,
                CredentialSource::LocalCapture,
                &make_auth(3),
                true,
                false,
            )
            .unwrap();

        let changed = check_accounts_at(&store, &platform, &agy_tx, CheckFilter::DueOnly, now);
        assert_eq!(changed.len(), 3);

        let r_warn = store.get_account(&acc_warn.id).unwrap();
        assert_eq!(r_warn.renewal_status.as_deref(), Some("warn"));
        assert!(!r_warn.renewal_estimated);
        assert!(r_warn.renewed_at.is_some());

        let r_exp = store.get_account(&acc_exp.id).unwrap();
        assert_eq!(r_exp.renewal_status.as_deref(), Some("expired"));
        assert!(!r_exp.renewal_estimated);

        let r_ok = store.get_account(&acc_ok.id).unwrap();
        assert_eq!(r_ok.renewal_status.as_deref(), Some("ok"));
        assert!(!r_ok.renewal_estimated);

        // Running DueOnly again immediately produces no changes
        let changed2 = check_accounts_at(&store, &platform, &agy_tx, CheckFilter::DueOnly, now);
        assert!(changed2.is_empty());
    }

    #[test]
    fn test_agy_observe_estimates_renewed_at() {
        let dir = tempdir().unwrap();
        let store = VaultStore::open(dir.path().to_path_buf()).unwrap();
        let platform = MockPlatform::new(dir.path().to_path_buf());
        let agy_tx = AgyTxCoordinator::new();
        let now = Utc::now();

        let expiry = now + Duration::minutes(30);
        let cred = AgyVaultCredential {
            keychain_json: serde_json::json!({
                "token": {
                    "access_token": "at",
                    "refresh_token": "rt",
                    "expiry": expiry.to_rfc3339()
                }
            })
            .to_string(),
            cli_file_json: None,
        };

        let (acc, _) = store
            .upsert_agy_account(
                &platform,
                "agy@example.com",
                None,
                Some("g1-ultra-tier".into()),
                None,
                CredentialSource::CockpitTools,
                &cred,
                true,
                false,
            )
            .unwrap();

        let changed = check_accounts_at(&store, &platform, &agy_tx, CheckFilter::DueOnly, now);
        assert_eq!(changed.len(), 1);
        let after = store.get_account(&acc.id).unwrap();
        assert_eq!(after.renewal_status.as_deref(), Some("ok"));
        assert!(after.renewal_estimated);
        let renewed = parse_rfc3339_utc(after.renewed_at.as_deref()).unwrap();
        let diff_secs = (renewed - (now - Duration::minutes(30))).num_seconds().abs();
        assert!(diff_secs <= 2);
    }
}

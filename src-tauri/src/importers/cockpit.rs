use crate::error::{QuiverError, QuiverResult};
use crate::models::{CredentialSource, ImportReport, Provider};
use crate::platform::PlatformAdapter;
use crate::util::jwt::extract_openai_jwt_info;
use crate::vault::{AgyVaultCredential, ClaudeVaultCredential, UpsertOutcome, VaultStore};
use aes_gcm::aead::Aead;
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

/// 严格忽略的历史降级/遗留文件列表（绝不读取或写入）。
pub const IGNORED_LEGACY_FILES: &[&str] = &["jetski-standalone-oauth-token"];

const KEY_FILE: &str = "secure-account-storage.key";

#[derive(Debug, Deserialize)]
struct SecureAccountEnvelope {
    version: u32,
    #[allow(dead_code)]
    kind: String,
    algorithm: String,
    nonce: String,
    ciphertext: String,
}

pub fn import_from_cockpit(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
) -> QuiverResult<ImportReport> {
    let mut total = ImportReport::default();
    for dir in platform.paths().cockpit_dirs {
        let sub = import_from_cockpit_dir(store, platform, &dir)?;
        total.merge(sub);
    }
    Ok(total)
}

pub fn import_from_cockpit_dir(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    root: &Path,
) -> QuiverResult<ImportReport> {
    let mut report = ImportReport::default();
    if !root.exists() {
        return Ok(report);
    }

    let key = read_cockpit_key(&root.join(KEY_FILE)).ok();

    // 1. 导入 Antigravity 现代标准账号（仅读 accounts/*.json，跳过 recycle_bin / .bak / .lock）
    let agy_dir = root.join("accounts");
    if agy_dir.is_dir() {
        for path in list_json_account_files(&agy_dir) {
            match read_cockpit_account_json(&path, key.as_ref()) {
                Ok(val) => import_cockpit_agy_value(store, platform, &val, &mut report),
                Err(_) => report.record_skipped(Provider::Agy),
            }
        }
    }

    // 2. 导入 Codex 现代标准订阅账号（仅读 codex_accounts/*.json，跳过 API_KEY 与 recycle_bin）
    let codex_dir = root.join("codex_accounts");
    if codex_dir.is_dir() {
        for path in list_json_account_files(&codex_dir) {
            match read_cockpit_account_json(&path, key.as_ref()) {
                Ok(val) => import_cockpit_codex_value(store, &val, &mut report),
                Err(_) => report.record_skipped(Provider::Codex),
            }
        }
    }

    // 3. 如未来存在 claude_accounts/*.json，一并兼容导入有效 OAuth 订阅账号
    let claude_dir = root.join("claude_accounts");
    if claude_dir.is_dir() {
        for path in list_json_account_files(&claude_dir) {
            match read_cockpit_account_json(&path, key.as_ref()) {
                Ok(val) => import_cockpit_claude_value(store, platform, &val, &mut report),
                Err(_) => report.record_skipped(Provider::Claude),
            }
        }
    }

    Ok(report)
}

fn list_json_account_files(dir: &Path) -> Vec<std::path::PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if IGNORED_LEGACY_FILES.contains(&name) {
            continue;
        }
        // 只导入严格以 .json 结尾的文件，自动跳过 .bak / .lock / .atomic
        if name.ends_with(".json") && !name.starts_with('.') {
            files.push(path);
        }
    }
    files.sort();
    files
}

fn read_cockpit_key(path: &Path) -> QuiverResult<[u8; 32]> {
    let raw = fs::read_to_string(path)?;
    let bytes = STANDARD
        .decode(raw.trim())
        .map_err(|_| QuiverError::Message("Cockpit 存储密钥编码无效".to_string()))?;
    bytes
        .try_into()
        .map_err(|_| QuiverError::Message("Cockpit 存储密钥长度无效".to_string()))
}

pub(crate) fn read_cockpit_account_json(path: &Path, key: Option<&[u8; 32]>) -> QuiverResult<Value> {
    let content = fs::read_to_string(path)?;
    let trimmed = content.trim_start_matches('\u{feff}').trim();

    if let Ok(env) = serde_json::from_str::<SecureAccountEnvelope>(trimmed) {
        if env.version != 1 || env.algorithm != "AES-256-GCM" {
            return Err(QuiverError::Message("不支持的 Cockpit 加密版本".to_string()));
        }
        let key_bytes = key.ok_or_else(|| {
            QuiverError::Message("缺少 Cockpit 本地密钥文件 secure-account-storage.key".to_string())
        })?;
        let cipher = Aes256Gcm::new_from_slice(key_bytes)
            .map_err(|_| QuiverError::Message("初始化 AES-256-GCM 解密器失败".to_string()))?;
        let nonce_bytes = STANDARD
            .decode(env.nonce.trim())
            .map_err(|_| QuiverError::Message("Cockpit 存档 nonce 编码无效".to_string()))?;
        if nonce_bytes.len() != 12 {
            return Err(QuiverError::Message("Cockpit 存档 nonce 长度无效".to_string()));
        }
        let ct = STANDARD
            .decode(env.ciphertext.trim())
            .map_err(|_| QuiverError::Message("Cockpit 存档密文编码无效".to_string()))?;
        let plaintext = cipher
            .decrypt(Nonce::from_slice(&nonce_bytes), ct.as_ref())
            .map_err(|_| QuiverError::Message("解密 Cockpit 账号存档失败".to_string()))?;
        return Ok(serde_json::from_slice(&plaintext)?);
    }

    Ok(serde_json::from_str(trimmed)?)
}

fn import_cockpit_agy_value(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    val: &Value,
    report: &mut ImportReport,
) {
    // 过滤未完成 OAuth 或已禁用记录
    if val.get("pending_oauth").and_then(Value::as_bool).unwrap_or(false)
        || val.get("disabled").and_then(Value::as_bool).unwrap_or(false)
    {
        report.record_skipped(Provider::Agy);
        return;
    }

    // 跳过仅含旧版 token_encrypted 而无现代 token 的历史记录
    let Some(token) = val.get("token") else {
        report.record_skipped(Provider::Agy);
        return;
    };
    let refresh_token = token
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if refresh_token.is_empty() {
        report.record_skipped(Provider::Agy);
        return;
    }
    let email = val
        .get("email")
        .and_then(Value::as_str)
        .or_else(|| token.get("email").and_then(Value::as_str))
        .map(str::trim)
        .unwrap_or("");
    if email.is_empty() {
        report.record_skipped(Provider::Agy);
        return;
    }

    let expiry_ts = token
        .get("expiry_timestamp")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let expiry_rfc3339 = DateTime::from_timestamp(expiry_ts, 0)
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(SecondsFormat::Micros, true);

    let access_token = token
        .get("access_token")
        .and_then(Value::as_str)
        .unwrap_or("");

    let mut payload = json!({
        "token": {
            "access_token": access_token,
            "token_type": "Bearer",
            "refresh_token": refresh_token,
            "expiry": expiry_rfc3339,
        },
        "auth_method": "consumer",
        "id_token_email": email,
    });
    if let Some(id_token) = token.get("id_token").and_then(Value::as_str) {
        if !id_token.trim().is_empty() {
            payload["id_token"] = Value::String(id_token.to_string());
        }
    }

    let Ok(payload_str) = serde_json::to_string(&payload) else {
        report.record_skipped(Provider::Agy);
        return;
    };

    let name = val
        .get("name")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let plan_type = val
        .get("quota")
        .and_then(|q| q.get("subscription_tier"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("unknown"));

    let plan_observed_at = val
        .get("quota")
        .and_then(|q| q.get("last_updated"))
        .and_then(Value::as_i64)
        .and_then(parse_unix_epoch);

    let cred = AgyVaultCredential {
        keychain_json: payload_str.clone(),
        cli_file_json: Some(payload_str),
    };

    match store.upsert_agy_account(
        platform,
        email,
        name,
        plan_type,
        plan_observed_at,
        CredentialSource::CockpitTools,
        &cred,
        false,
        false,
    ) {
        Ok((_, UpsertOutcome::Added)) => report.record_added(Provider::Agy),
        Ok((_, UpsertOutcome::Updated)) => report.record_updated(Provider::Agy),
        Ok((_, UpsertOutcome::Skipped)) => report.record_skipped(Provider::Agy),
        Err(_) => report.record_skipped(Provider::Agy),
    }
}

fn import_cockpit_codex_value(store: &VaultStore, val: &Value, report: &mut ImportReport) {
    let auth_mode = val
        .get("auth_mode")
        .and_then(Value::as_str)
        .unwrap_or("oauth")
        .to_lowercase();
    if auth_mode == "apikey" {
        report.record_skipped(Provider::Codex);
        return;
    }
    if val
        .get("requires_reauth")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        report.record_skipped(Provider::Codex);
        return;
    }

    let Some(tokens) = val.get("tokens") else {
        report.record_skipped(Provider::Codex);
        return;
    };
    let refresh_token = tokens
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if refresh_token.is_empty() {
        report.record_skipped(Provider::Codex);
        return;
    }

    let id_token = tokens.get("id_token").and_then(Value::as_str).unwrap_or("");
    let access_token = tokens
        .get("access_token")
        .and_then(Value::as_str)
        .unwrap_or("");
    let jwt_info = extract_openai_jwt_info(id_token);

    let email = val
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or(jwt_info.email);

    let Some(email) = email else {
        report.record_skipped(Provider::Codex);
        return;
    };

    let account_id = val
        .get("account_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or(jwt_info.account_id)
        .unwrap_or_default();

    let plan_type = val
        .get("plan_type")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or(jwt_info.plan_type);

    let last_refresh = val
        .get("token_updated_at")
        .and_then(Value::as_i64)
        .and_then(|ts| DateTime::from_timestamp(ts, 0))
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(SecondsFormat::Secs, true);

    let auth_json = json!({
        "OPENAI_API_KEY": null,
        "auth_mode": "chatgpt",
        "last_refresh": last_refresh,
        "tokens": {
            "id_token": id_token,
            "access_token": access_token,
            "refresh_token": refresh_token,
            "account_id": account_id,
        }
    });

    let display_name = val
        .get("account_name")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let plan_observed_at = val
        .get("token_updated_at")
        .and_then(Value::as_i64)
        .and_then(parse_unix_epoch);

    match store.upsert_codex_account(
        &email,
        display_name,
        plan_type,
        plan_observed_at,
        CredentialSource::CockpitTools,
        &auth_json,
        false,
        false,
    ) {
        Ok((_, UpsertOutcome::Added)) => report.record_added(Provider::Codex),
        Ok((_, UpsertOutcome::Updated)) => report.record_updated(Provider::Codex),
        Ok((_, UpsertOutcome::Skipped)) => report.record_skipped(Provider::Codex),
        Err(_) => report.record_skipped(Provider::Codex),
    }
}

fn import_cockpit_claude_value(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    val: &Value,
    report: &mut ImportReport,
) {
    let email = val
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let oauth = val
        .get("claude_ai_oauth")
        .or_else(|| val.get("claudeAiOauth"));
    let Some(oauth_obj) = oauth else {
        report.record_skipped(Provider::Claude);
        return;
    };
    let rt = oauth_obj
        .get("refreshToken")
        .or_else(|| oauth_obj.get("refresh_token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if email.is_empty() || rt.is_empty() {
        report.record_skipped(Provider::Claude);
        return;
    }

    let cred = ClaudeVaultCredential {
        oauth_json: json!({ "claudeAiOauth": oauth_obj }),
        oauth_account: Some(json!({
            "emailAddress": email,
        })),
    };
    let plan = oauth_obj
        .get("subscriptionType")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);

    match store.upsert_claude_account(
        platform,
        email,
        None,
        plan,
        None,
        CredentialSource::CockpitTools,
        &cred,
        false,
        false,
    ) {
        Ok((_, UpsertOutcome::Added)) => report.record_added(Provider::Claude),
        Ok((_, UpsertOutcome::Updated)) => report.record_updated(Provider::Claude),
        Ok((_, UpsertOutcome::Skipped)) => report.record_skipped(Provider::Claude),
        Err(_) => report.record_skipped(Provider::Claude),
    }
}

fn parse_unix_epoch(ts: i64) -> Option<DateTime<Utc>> {
    if ts <= 0 {
        return None;
    }
    if ts > 1_000_000_000_000 {
        DateTime::from_timestamp_millis(ts)
    } else {
        DateTime::from_timestamp(ts, 0)
    }
}

/// 启动时只读回填缺失套餐等级的 Antigravity 账号（仅读取 Cockpit 本地存档，不碰任何凭证，不联网）。
pub fn backfill_agy_tiers(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
) -> QuiverResult<usize> {
    let missing: std::collections::HashMap<String, String> = store
        .list_accounts_by_provider(Provider::Agy)?
        .into_iter()
        .filter(|a| a.plan_type.is_none() || a.plan_updated_at.is_none())
        .map(|a| (a.email.trim().to_lowercase(), a.id))
        .collect();
    if missing.is_empty() {
        return Ok(0);
    }

    let mut updated = 0usize;
    for root in platform.paths().cockpit_dirs {
        let agy_dir = root.join("accounts");
        if !agy_dir.is_dir() {
            continue;
        }
        let key = read_cockpit_key(&root.join(KEY_FILE)).ok();
        for path in list_json_account_files(&agy_dir) {
            let Ok(val) = read_cockpit_account_json(&path, key.as_ref()) else {
                continue;
            };
            let email = val
                .get("email")
                .and_then(Value::as_str)
                .or_else(|| val.get("token").and_then(|t| t.get("email")).and_then(Value::as_str))
                .map(|s| s.trim().to_lowercase())
                .unwrap_or_default();
            let Some(account_id) = missing.get(&email) else {
                continue;
            };
            let tier = val
                .get("quota")
                .and_then(|q| q.get("subscription_tier"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("unknown"));
            if tier.is_none() {
                continue;
            }
            let observed = val
                .get("quota")
                .and_then(|q| q.get("last_updated"))
                .and_then(Value::as_i64)
                .and_then(parse_unix_epoch);
            if store.set_plan_if_newer(account_id, tier, observed).is_ok() {
                updated += 1;
            }
        }
    }
    Ok(updated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::RunningProcessInfo;
    use crate::platform::{PlatformPaths, ProcessEntry};
    use rand::RngCore;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::time::Duration;
    use tempfile::tempdir;

    struct DummyPlatform {
        root: PathBuf,
        kc: Mutex<HashMap<(String, String), String>>,
    }

    impl PlatformAdapter for DummyPlatform {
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
                cockpit_dirs: vec![self.root.join("cockpit")],
                agy_brain_dirs: vec![],
                agy_cli_token_file: self.root.join("cli-tok"),
                agy_wal_files: vec![],
            }
        }
        fn list_processes(&self) -> QuiverResult<Vec<ProcessEntry>> { Ok(vec![]) }
        fn detect_provider_processes(&self, _: Provider) -> QuiverResult<Vec<RunningProcessInfo>> { Ok(vec![]) }
        fn terminate_processes(&self, _: &[RunningProcessInfo], _: Duration) -> QuiverResult<()> { Ok(()) }
    }

    fn seal(key: &[u8; 32], kind: &str, val: &Value) -> String {
        let cipher = Aes256Gcm::new_from_slice(key).unwrap();
        let mut nonce = [0u8; 12];
        rand::thread_rng().fill_bytes(&mut nonce);
        let ct = cipher
            .encrypt(Nonce::from_slice(&nonce), serde_json::to_vec(val).unwrap().as_ref())
            .unwrap();
        serde_json::to_string(&json!({
            "version": 1,
            "kind": kind,
            "algorithm": "AES-256-GCM",
            "key_id": "local-secure-account-storage-v1",
            "nonce": STANDARD.encode(nonce),
            "ciphertext": STANDARD.encode(ct),
            "encrypted_at": 1790000000
        }))
        .unwrap()
    }

    #[test]
    fn test_cockpit_decrypt_and_filter() {
        let dir = tempdir().unwrap();
        let ck_root = dir.path().join("cockpit");
        fs::create_dir_all(ck_root.join("accounts")).unwrap();
        fs::create_dir_all(ck_root.join("codex_accounts")).unwrap();

        let mut key = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut key);
        fs::write(ck_root.join(KEY_FILE), STANDARD.encode(key)).unwrap();

        // Valid encrypted agy account
        let agy_ok = json!({
            "id": "a1",
            "email": "ok@gmail.com",
            "pending_oauth": false,
            "disabled": false,
            "token": {
                "access_token": "at1",
                "refresh_token": "rt1",
                "expires_in": 3600,
                "expiry_timestamp": 1799000000,
                "token_type": "Bearer"
            }
        });
        fs::write(ck_root.join("accounts/a1.json"), seal(&key, "antigravity", &agy_ok)).unwrap();
        // Backup file should be ignored
        fs::write(ck_root.join("accounts/a1.json.bak"), seal(&key, "antigravity", &agy_ok)).unwrap();
        // Pending oauth should be skipped
        let agy_pending = json!({
            "id": "a2",
            "email": "pending@gmail.com",
            "pending_oauth": true,
            "token": { "access_token": "", "refresh_token": "rt2", "expiry_timestamp": 1799000000 }
        });
        fs::write(ck_root.join("accounts/a2.json"), seal(&key, "antigravity", &agy_pending)).unwrap();

        // Valid encrypted codex oauth account
        let codex_ok = json!({
            "id": "c1",
            "email": "codex@example.com",
            "auth_mode": "oauth",
            "plan_type": "pro",
            "account_id": "acc-1",
            "tokens": { "id_token": "", "access_token": "cat1", "refresh_token": "crt1" }
        });
        fs::write(ck_root.join("codex_accounts/c1.json"), seal(&key, "codex", &codex_ok)).unwrap();

        // API key codex account should be skipped
        let codex_api = json!({
            "id": "c2",
            "email": "api@example.com",
            "auth_mode": "apikey",
            "tokens": { "id_token": "", "access_token": "", "refresh_token": null }
        });
        fs::write(ck_root.join("codex_accounts/c2.json"), seal(&key, "codex", &codex_api)).unwrap();

        let store = VaultStore::open(dir.path().join("quiver")).unwrap();
        let platform = DummyPlatform {
            root: dir.path().to_path_buf(),
            kc: Mutex::new(HashMap::new()),
        };

        let rep = import_from_cockpit_dir(&store, &platform, &ck_root).unwrap();
        assert_eq!(rep.added, 2);
        assert_eq!(rep.skipped, 2);
        assert_eq!(store.list_accounts_by_provider(Provider::Agy).unwrap().len(), 1);
        assert_eq!(store.list_accounts_by_provider(Provider::Codex).unwrap().len(), 1);
    }
}

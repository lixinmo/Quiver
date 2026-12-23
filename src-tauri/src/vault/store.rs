use crate::error::{QuiverError, QuiverResult};
use crate::models::{
    AccountRecord, AutoRefreshSettings, CredentialSource, Provider, QuotaSnapshot, RenewalSettings,
};
use crate::platform::{decode_quiver_secret, encode_quiver_secret, PlatformAdapter};
use crate::util::jwt::{extract_jwt_exp, extract_openai_login_method};
use crate::wake::types::{WakeHistoryEntry, WakeStateRow};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use uuid::Uuid;

pub const AGY_GLOBAL_KEYCHAIN_SERVICE: &str = "gemini";
pub const AGY_GLOBAL_KEYCHAIN_ACCOUNT: &str = "antigravity";

pub const QUIVER_AGY_VAULT_SERVICE: &str = "com.quiver.vault.agy";
pub const QUIVER_CLAUDE_VAULT_SERVICE: &str = "com.quiver.vault.claude";
pub const QUIVER_AGY_ROLLBACK_SERVICE: &str = "com.quiver.vault.agy.tx_rollback";
pub const QUIVER_AGY_ROLLBACK_ACCOUNT: &str = "original";

const ACCOUNT_COLUMNS: &str =
    "id, provider, email, display_name, custom_label, plan_type, source,
     is_active, created_at, updated_at, last_switched_at, quota_json, login_method, plan_updated_at,
     renewed_at, renewal_estimated, renewal_status, renewal_checked_at, tags";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgyVaultCredential {
    pub keychain_json: String,
    pub cli_file_json: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaudeVaultCredential {
    pub oauth_json: Value,
    pub oauth_account: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgyTxRollback {
    pub original_account_id: Option<String>,
    pub original_email: Option<String>,
    pub had_global_credential: bool,
    pub keychain_raw: Option<String>,
    pub cli_file_json: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpsertOutcome {
    Added,
    Updated,
    Skipped,
}

pub struct VaultStore {
    app_data_dir: PathBuf,
    conn: Mutex<Connection>,
}

impl VaultStore {
    pub fn open(app_data_dir: PathBuf) -> QuiverResult<Self> {
        ensure_private_dir(&app_data_dir)?;
        ensure_private_dir(&app_data_dir.join("vault/claude"))?;
        ensure_private_dir(&app_data_dir.join("vault/codex"))?;
        ensure_private_dir(&app_data_dir.join("tmp"))?;

        let db_path = app_data_dir.join("quiver.db");
        let conn = Connection::open(&db_path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS accounts (
                id TEXT PRIMARY KEY,
                provider TEXT NOT NULL,
                email TEXT NOT NULL,
                email_key TEXT NOT NULL,
                display_name TEXT,
                custom_label TEXT,
                plan_type TEXT,
                source TEXT NOT NULL,
                is_active INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                last_switched_at TEXT,
                quota_json TEXT,
                login_method TEXT,
                plan_updated_at TEXT,
                renewed_at TEXT,
                renewal_estimated INTEGER NOT NULL DEFAULT 0,
                renewal_status TEXT,
                renewal_checked_at TEXT,
                tags TEXT
             );
             CREATE UNIQUE INDEX IF NOT EXISTS idx_accounts_provider_email
                ON accounts(provider, email_key);
             CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS wake_state (
                plan_id TEXT NOT NULL,
                account_id TEXT NOT NULL,
                next_check_at TEXT,
                last_wake_at TEXT,
                last_slot_at TEXT,
                last_error TEXT,
                PRIMARY KEY(plan_id, account_id)
             );
             CREATE TABLE IF NOT EXISTS wake_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                at TEXT NOT NULL,
                provider TEXT NOT NULL,
                account_id TEXT NOT NULL,
                email TEXT NOT NULL,
                plan_id TEXT,
                plan_name TEXT,
                trigger TEXT NOT NULL,
                action TEXT NOT NULL,
                model TEXT,
                agy_pool TEXT,
                ok INTEGER NOT NULL,
                message TEXT NOT NULL
             );",
        )?;

        for col_sql in [
            "ALTER TABLE accounts ADD COLUMN login_method TEXT",
            "ALTER TABLE accounts ADD COLUMN plan_updated_at TEXT",
            "ALTER TABLE accounts ADD COLUMN renewed_at TEXT",
            "ALTER TABLE accounts ADD COLUMN renewal_estimated INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE accounts ADD COLUMN renewal_status TEXT",
            "ALTER TABLE accounts ADD COLUMN renewal_checked_at TEXT",
            "ALTER TABLE accounts ADD COLUMN tags TEXT",
        ] {
            if let Err(err) = conn.execute(col_sql, []) {
                let msg = err.to_string().to_lowercase();
                if !msg.contains("duplicate column") {
                    return Err(err.into());
                }
            }
        }

        // 一次性清理历史上写入的 "Google OAuth" 占位套餐
        conn.execute(
            "UPDATE accounts SET plan_type = NULL, plan_updated_at = NULL WHERE lower(plan_type) = 'google oauth'",
            [],
        )?;

        let store = Self {
            app_data_dir,
            conn: Mutex::new(conn),
        };

        // 对存量 Codex 账号做一次 login_method / plan_updated_at 回填（先释放锁再逐个刷新）
        let pending_ids: Vec<String> = {
            let conn = store
                .conn
                .lock()
                .map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
            let mut stmt = conn.prepare(
                "SELECT id FROM accounts WHERE provider = 'codex' AND (login_method IS NULL OR plan_updated_at IS NULL)",
            )?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            rows.filter_map(Result::ok).collect()
        };
        for id in pending_ids {
            let _ = store.refresh_codex_login_method(&id);
            let _ = store.refresh_codex_plan_from_vault(&id);
        }

        Ok(store)
    }

    pub fn app_data_dir(&self) -> &Path {
        &self.app_data_dir
    }

    pub fn tmp_work_dir(&self) -> QuiverResult<PathBuf> {
        let dir = self.app_data_dir.join("tmp");
        ensure_private_dir(&dir)?;
        Ok(dir)
    }

    pub fn codex_vault_dir(&self, account_id: &str) -> PathBuf {
        self.app_data_dir.join("vault/codex").join(account_id)
    }

    pub fn codex_vault_auth_path(&self, account_id: &str) -> PathBuf {
        self.codex_vault_dir(account_id).join("auth.json")
    }

    pub fn claude_vault_dir(&self, account_id: &str) -> PathBuf {
        self.app_data_dir.join("vault/claude").join(account_id)
    }

    /// 清理 vault/codex/* 与 vault/claude/* 下除凭证文件外的所有 CLI 缓存、日志和插件，幂等执行。
    pub fn prune_vault_caches(&self) -> u64 {
        let mut freed = 0u64;
        for (subdir, keep) in [
            ("vault/codex", &["auth.json"][..]),
            ("vault/claude", &[".claude.json"][..]),
        ] {
            let root = self.app_data_dir.join(subdir);
            let Ok(entries) = fs::read_dir(&root) else {
                continue;
            };
            for entry in entries.flatten() {
                let p = entry.path();
                if fs::symlink_metadata(&p)
                    .map(|m| m.is_dir())
                    .unwrap_or(false)
                {
                    freed += prune_dir_except(&p, keep);
                }
            }
        }
        freed
    }

    pub fn list_accounts(&self) -> QuiverResult<Vec<AccountRecord>> {
        let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
        let sql = format!(
            "SELECT {ACCOUNT_COLUMNS} FROM accounts ORDER BY is_active DESC, provider ASC, email ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], map_account_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_accounts_by_provider(&self, provider: Provider) -> QuiverResult<Vec<AccountRecord>> {
        let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
        let sql = format!(
            "SELECT {ACCOUNT_COLUMNS} FROM accounts WHERE provider = ?1 ORDER BY is_active DESC, email ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![provider.as_str()], map_account_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn get_account(&self, id: &str) -> QuiverResult<AccountRecord> {
        let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
        let sql = format!("SELECT {ACCOUNT_COLUMNS} FROM accounts WHERE id = ?1");
        conn.query_row(&sql, params![id], map_account_row)
            .optional()?
            .ok_or_else(|| QuiverError::NotFound(id.to_string()))
    }

    pub fn find_by_provider_email(
        &self,
        provider: Provider,
        email: &str,
    ) -> QuiverResult<Option<AccountRecord>> {
        let email_key = normalize_email_key(email);
        let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
        let sql = format!(
            "SELECT {ACCOUNT_COLUMNS} FROM accounts WHERE provider = ?1 AND email_key = ?2"
        );
        conn.query_row(&sql, params![provider.as_str(), email_key], map_account_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn find_active(&self, provider: Provider) -> QuiverResult<Option<AccountRecord>> {
        let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
        let sql = format!(
            "SELECT {ACCOUNT_COLUMNS} FROM accounts WHERE provider = ?1 AND is_active = 1 LIMIT 1"
        );
        conn.query_row(&sql, params![provider.as_str()], map_account_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn set_active(&self, provider: Provider, account_id: &str, record_switch_time: bool) -> QuiverResult<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
        conn.execute(
            "UPDATE accounts SET is_active = 0 WHERE provider = ?1",
            params![provider.as_str()],
        )?;
        if record_switch_time {
            conn.execute(
                "UPDATE accounts SET is_active = 1, last_switched_at = ?2, updated_at = ?2 WHERE id = ?1",
                params![account_id, now],
            )?;
        } else {
            conn.execute(
                "UPDATE accounts SET is_active = 1, updated_at = ?2 WHERE id = ?1",
                params![account_id, now],
            )?;
        }
        Ok(())
    }

    pub fn update_custom_label(&self, account_id: &str, label: Option<String>) -> QuiverResult<AccountRecord> {
        let cleaned = label
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let now = Utc::now().to_rfc3339();
        {
            let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
            let changed = conn.execute(
                "UPDATE accounts SET custom_label = ?2, updated_at = ?3 WHERE id = ?1",
                params![account_id, cleaned, now],
            )?;
            if changed == 0 {
                return Err(QuiverError::NotFound(account_id.to_string()));
            }
        }
        self.get_account(account_id)
    }

    pub fn update_tags(
        &self,
        account_id: &str,
        tags: Vec<String>,
    ) -> QuiverResult<AccountRecord> {
        let normalized = normalize_tags(&tags);
        let serialized = serde_json::to_string(&normalized)?;
        let now = Utc::now().to_rfc3339();
        {
            let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
            let changed = conn.execute(
                "UPDATE accounts SET tags = ?2, updated_at = ?3 WHERE id = ?1",
                params![account_id, serialized, now],
            )?;
            if changed == 0 {
                return Err(QuiverError::NotFound(account_id.to_string()));
            }
        }
        self.get_account(account_id)
    }

    /// 仅当新观测时间不早于现有快照时间（或原快照为空）时更新套餐等级，同时忽略空值和 "Google OAuth" 占位符。
    pub fn set_plan_if_newer(
        &self,
        account_id: &str,
        plan: Option<&str>,
        observed_at: Option<DateTime<Utc>>,
    ) -> QuiverResult<()> {
        let Some(cleaned) = plan.map(str::trim).filter(|s| {
            !s.is_empty() && !s.eq_ignore_ascii_case("google oauth")
        }) else {
            return Ok(());
        };
        let observed = observed_at.unwrap_or_else(Utc::now);
        let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
        let existing_ts: Option<String> = conn
            .query_row(
                "SELECT plan_updated_at FROM accounts WHERE id = ?1",
                params![account_id],
                |row| row.get(0),
            )
            .optional()?
            .flatten();

        let should_update = match existing_ts
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc))
        {
            None => true,
            Some(prev) => observed >= prev,
        };

        if should_update {
            conn.execute(
                "UPDATE accounts SET plan_type = ?2, plan_updated_at = ?3 WHERE id = ?1",
                params![account_id, cleaned, observed.to_rfc3339()],
            )?;
        }
        Ok(())
    }

    pub fn set_renewal_state(
        &self,
        account_id: &str,
        renewed_at: Option<DateTime<Utc>>,
        estimated: bool,
        status: &str,
        checked_at: DateTime<Utc>,
    ) -> QuiverResult<()> {
        let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
        let renewed_iso = renewed_at.map(|dt| dt.to_rfc3339());
        let checked_iso = checked_at.to_rfc3339();
        let est_i: i64 = if estimated { 1 } else { 0 };
        conn.execute(
            "UPDATE accounts
             SET renewed_at = ?2,
                 renewal_estimated = ?3,
                 renewal_status = ?4,
                 renewal_checked_at = ?5
             WHERE id = ?1",
            params![account_id, renewed_iso, est_i, status, checked_iso],
        )?;
        Ok(())
    }

    pub fn get_renewal_settings(&self) -> QuiverResult<RenewalSettings> {
        let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM settings WHERE key = 'renewal_settings'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let Some(json_str) = raw else {
            return Ok(RenewalSettings::default());
        };
        Ok(serde_json::from_str::<RenewalSettings>(&json_str).unwrap_or_default())
    }

    pub fn set_renewal_settings(&self, settings: &RenewalSettings) -> QuiverResult<()> {
        let json_str = serde_json::to_string(settings)?;
        self.set_setting_json("renewal_settings", &json_str)
    }

    pub fn get_auto_refresh_settings(&self) -> QuiverResult<AutoRefreshSettings> {
        let Some(json_str) = self.get_setting_json("auto_refresh_settings")? else {
            return Ok(AutoRefreshSettings::default());
        };
        Ok(serde_json::from_str::<AutoRefreshSettings>(&json_str).unwrap_or_default())
    }

    pub fn set_auto_refresh_settings(&self, settings: &AutoRefreshSettings) -> QuiverResult<()> {
        let json_str = serde_json::to_string(settings)?;
        self.set_setting_json("auto_refresh_settings", &json_str)
    }

    pub fn get_setting_json(&self, key: &str) -> QuiverResult<Option<String>> {
        let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
        conn.query_row(
            "SELECT value FROM settings WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn set_setting_json(&self, key: &str, value: &str) -> QuiverResult<()> {
        let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn get_wake_state(
        &self,
        plan_id: &str,
        account_id: &str,
    ) -> QuiverResult<Option<WakeStateRow>> {
        let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
        conn.query_row(
            "SELECT plan_id, account_id, next_check_at, last_wake_at, last_slot_at, last_error
             FROM wake_state WHERE plan_id = ?1 AND account_id = ?2",
            params![plan_id, account_id],
            |row| {
                Ok(WakeStateRow {
                    plan_id: row.get(0)?,
                    account_id: row.get(1)?,
                    next_check_at: row.get(2)?,
                    last_wake_at: row.get(3)?,
                    last_slot_at: row.get(4)?,
                    last_error: row.get(5)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_wake_states_for_plan(&self, plan_id: &str) -> QuiverResult<Vec<WakeStateRow>> {
        let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
        let mut stmt = conn.prepare(
            "SELECT plan_id, account_id, next_check_at, last_wake_at, last_slot_at, last_error
             FROM wake_state WHERE plan_id = ?1",
        )?;
        let rows = stmt.query_map(params![plan_id], |row| {
            Ok(WakeStateRow {
                plan_id: row.get(0)?,
                account_id: row.get(1)?,
                next_check_at: row.get(2)?,
                last_wake_at: row.get(3)?,
                last_slot_at: row.get(4)?,
                last_error: row.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn upsert_wake_state(&self, state: &WakeStateRow) -> QuiverResult<()> {
        let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
        conn.execute(
            "INSERT INTO wake_state (plan_id, account_id, next_check_at, last_wake_at, last_slot_at, last_error)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(plan_id, account_id) DO UPDATE SET
                next_check_at = excluded.next_check_at,
                last_wake_at = excluded.last_wake_at,
                last_slot_at = excluded.last_slot_at,
                last_error = excluded.last_error",
            params![
                state.plan_id,
                state.account_id,
                state.next_check_at,
                state.last_wake_at,
                state.last_slot_at,
                state.last_error,
            ],
        )?;
        Ok(())
    }

    pub fn delete_wake_state_for_plan(&self, plan_id: &str) -> QuiverResult<()> {
        let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
        conn.execute("DELETE FROM wake_state WHERE plan_id = ?1", params![plan_id])?;
        Ok(())
    }

    pub fn insert_wake_history(&self, entry: &WakeHistoryEntry) -> QuiverResult<i64> {
        let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
        let ok_i: i64 = if entry.ok { 1 } else { 0 };
        conn.execute(
            "INSERT INTO wake_history
             (at, provider, account_id, email, plan_id, plan_name, trigger, action, model, agy_pool, ok, message)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                entry.at,
                entry.provider.as_str(),
                entry.account_id,
                entry.email,
                entry.plan_id,
                entry.plan_name,
                entry.trigger,
                entry.action,
                entry.model,
                entry.agy_pool,
                ok_i,
                entry.message,
            ],
        )?;
        let id = conn.last_insert_rowid();
        conn.execute(
            "DELETE FROM wake_history WHERE id NOT IN (SELECT id FROM wake_history ORDER BY id DESC LIMIT 500)",
            [],
        )?;
        Ok(id)
    }

    pub fn list_wake_history(
        &self,
        provider: Provider,
        limit: usize,
    ) -> QuiverResult<Vec<WakeHistoryEntry>> {
        let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
        let mut stmt = conn.prepare(
            "SELECT id, at, provider, account_id, email, plan_id, plan_name, trigger, action, model, agy_pool, ok, message
             FROM wake_history
             WHERE provider = ?1
             ORDER BY id DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![provider.as_str(), limit as i64], |row| {
            let prov_s: String = row.get(2)?;
            let ok_i: i64 = row.get(11)?;
            Ok(WakeHistoryEntry {
                id: row.get(0)?,
                at: row.get(1)?,
                provider: Provider::from_db(&prov_s).unwrap_or(provider),
                account_id: row.get(3)?,
                email: row.get(4)?,
                plan_id: row.get(5)?,
                plan_name: row.get(6)?,
                trigger: row.get(7)?,
                action: row.get(8)?,
                model: row.get(9)?,
                agy_pool: row.get(10)?,
                ok: ok_i != 0,
                message: row.get(12)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    fn apply_agy_tier_inference(
        &self,
        account_id: &str,
        snapshot: &QuotaSnapshot,
    ) -> QuiverResult<()> {
        if snapshot.error.is_some() || snapshot.pools.is_empty() {
            return Ok(());
        }

        let has_paid_shape = snapshot.pools.iter().any(|p| {
            p.id == "third_party" || p.windows.iter().any(|w| w.window_kind == "5h")
        });
        let is_free_shape = !has_paid_shape && !snapshot.pools.is_empty();

        let current = self.get_account(account_id)?;
        let cur_plan = current
            .plan_type
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase());

        if is_free_shape {
            if cur_plan.as_deref() != Some("free-tier") {
                self.set_plan_if_newer(account_id, Some("free-tier"), None)?;
            }
        } else if has_paid_shape {
            if matches!(cur_plan.as_deref(), None | Some("") | Some("free-tier")) {
                self.set_plan_if_newer(account_id, Some("paid-tier"), None)?;
            }
        }
        Ok(())
    }

    pub fn save_quota_snapshot(
        &self,
        account_id: &str,
        snapshot: &QuotaSnapshot,
    ) -> QuiverResult<AccountRecord> {
        let mut to_save = snapshot.clone();
        let now = Utc::now().to_rfc3339();
        {
            let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
            if to_save.last_wake_at.is_none() {
                let existing_json: Option<String> = conn
                    .query_row(
                        "SELECT quota_json FROM accounts WHERE id = ?1",
                        params![account_id],
                        |row| row.get(0),
                    )
                    .optional()?
                    .flatten();
                if let Some(prev) = existing_json
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<QuotaSnapshot>(s).ok())
                {
                    to_save.last_wake_at = prev.last_wake_at;
                }
            }
            let json_str = serde_json::to_string(&to_save)?;
            let changed = conn.execute(
                "UPDATE accounts SET quota_json = ?2, updated_at = ?3 WHERE id = ?1",
                params![account_id, json_str, now],
            )?;
            if changed == 0 {
                return Err(QuiverError::NotFound(account_id.to_string()));
            }
        }
        let _ = self.set_plan_if_newer(account_id, to_save.plan.as_deref(), None);
        let current = self.get_account(account_id)?;
        if current.provider == Provider::Agy {
            let _ = self.apply_agy_tier_inference(account_id, &to_save);
        }
        self.get_account(account_id)
    }

    pub fn delete_account(
        &self,
        account_id: &str,
        platform: &dyn PlatformAdapter,
    ) -> QuiverResult<()> {
        let record = self.get_account(account_id)?;
        match record.provider {
            Provider::Codex => {
                let dir = self.codex_vault_dir(account_id);
                if dir.exists() {
                    let _ = fs::remove_dir_all(&dir);
                }
            }
            Provider::Claude => {
                let dir = self.claude_vault_dir(account_id);
                let svc = platform.claude_keychain_service(Some(&dir));
                let acct = platform.claude_keychain_account();
                let _ = platform.keychain_delete(&svc, &acct);
                let _ = platform.keychain_delete(QUIVER_CLAUDE_VAULT_SERVICE, account_id);
                if dir.exists() {
                    let _ = fs::remove_dir_all(&dir);
                }
            }
            Provider::Agy => {
                let _ = platform.keychain_delete(QUIVER_AGY_VAULT_SERVICE, account_id);
            }
        }
        let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
        conn.execute("DELETE FROM wake_state WHERE account_id = ?1", params![account_id])?;
        conn.execute("DELETE FROM accounts WHERE id = ?1", params![account_id])?;
        Ok(())
    }

    // ==================== Codex Vault ====================

    pub fn upsert_codex_account(
        &self,
        email: &str,
        display_name: Option<String>,
        plan_type: Option<String>,
        plan_observed_at: Option<DateTime<Utc>>,
        source: CredentialSource,
        auth_json: &Value,
        force_overwrite: bool,
        mark_active: bool,
    ) -> QuiverResult<(AccountRecord, UpsertOutcome)> {
        let email_key = normalize_email_key(email);
        let now = Utc::now().to_rfc3339();
        let existing = self.find_by_provider_email(Provider::Codex, email)?;

        let (account_id, outcome) = if let Some(acc) = existing {
            let existing_auth = self.read_codex_credential(&acc.id).ok();
            let should_write = force_overwrite
                || existing_auth.is_none()
                || codex_auth_freshness(auth_json) > codex_auth_freshness(existing_auth.as_ref().unwrap());
            if should_write {
                self.write_codex_credential(&acc.id, auth_json)?;
                let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
                conn.execute(
                    "UPDATE accounts
                     SET display_name = COALESCE(?2, display_name),
                         updated_at = ?3
                     WHERE id = ?1",
                    params![acc.id, display_name, now],
                )?;
                (acc.id, UpsertOutcome::Updated)
            } else {
                (acc.id, UpsertOutcome::Skipped)
            }
        } else {
            let new_id = Uuid::new_v4().to_string();
            self.write_codex_credential(&new_id, auth_json)?;
            let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
            conn.execute(
                "INSERT INTO accounts
                 (id, provider, email, email_key, display_name, custom_label, plan_type, source, is_active, created_at, updated_at)
                 VALUES (?1, 'codex', ?2, ?3, ?4, NULL, NULL, ?5, 0, ?6, ?6)",
                params![
                    new_id,
                    email.trim(),
                    email_key,
                    display_name,
                    source.as_db(),
                    now
                ],
            )?;
            (new_id, UpsertOutcome::Added)
        };

        let _ = self.set_plan_if_newer(&account_id, plan_type.as_deref(), plan_observed_at);
        let _ = self.refresh_codex_login_method(&account_id);

        if mark_active {
            self.set_active(Provider::Codex, &account_id, false)?;
        }
        Ok((self.get_account(&account_id)?, outcome))
    }

    pub fn refresh_codex_login_method(&self, account_id: &str) -> QuiverResult<()> {
        let Ok(auth) = self.read_codex_credential(account_id) else {
            return Ok(());
        };
        let Some(id_token) = auth
            .get("tokens")
            .and_then(|t| t.get("id_token"))
            .and_then(Value::as_str)
        else {
            return Ok(());
        };
        let Some(method) = extract_openai_login_method(id_token) else {
            return Ok(());
        };
        let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
        conn.execute(
            "UPDATE accounts SET login_method = ?2 WHERE id = ?1",
            params![account_id, method],
        )?;
        Ok(())
    }

    pub fn refresh_codex_plan_from_vault(&self, account_id: &str) -> QuiverResult<()> {
        let Ok(auth) = self.read_codex_credential(account_id) else {
            return Ok(());
        };
        let Some(id_token) = auth
            .get("tokens")
            .and_then(|t| t.get("id_token"))
            .and_then(Value::as_str)
        else {
            return Ok(());
        };
        let info = crate::util::jwt::extract_openai_jwt_info(id_token);
        let observed = info.iat.and_then(|ts| DateTime::from_timestamp(ts, 0));
        self.set_plan_if_newer(account_id, info.plan_type.as_deref(), observed)
    }

    pub fn write_codex_credential(&self, account_id: &str, auth_json: &Value) -> QuiverResult<()> {
        let dir = self.codex_vault_dir(account_id);
        ensure_private_dir(&dir)?;
        let path = dir.join("auth.json");
        let serialized = serde_json::to_string_pretty(auth_json)?;
        atomic_write_secret(&path, &serialized)
    }

    pub fn read_codex_credential(&self, account_id: &str) -> QuiverResult<Value> {
        let path = self.codex_vault_auth_path(account_id);
        let content = fs::read_to_string(&path).map_err(|_| {
            QuiverError::NotFound(format!("未找到 Codex 保险箱凭证 ({account_id})"))
        })?;
        Ok(serde_json::from_str(&content)?)
    }

    // ==================== Claude Vault ====================

    pub fn upsert_claude_account(
        &self,
        platform: &dyn PlatformAdapter,
        email: &str,
        display_name: Option<String>,
        plan_type: Option<String>,
        plan_observed_at: Option<DateTime<Utc>>,
        source: CredentialSource,
        cred: &ClaudeVaultCredential,
        force_overwrite: bool,
        mark_active: bool,
    ) -> QuiverResult<(AccountRecord, UpsertOutcome)> {
        let email_key = normalize_email_key(email);
        let now = Utc::now().to_rfc3339();
        let existing = self.find_by_provider_email(Provider::Claude, email)?;

        let (account_id, outcome) = if let Some(acc) = existing {
            let existing_cred = self.read_claude_credential(platform, &acc.id).ok();
            let should_write = force_overwrite
                || existing_cred.is_none()
                || claude_cred_freshness(&cred.oauth_json)
                    > claude_cred_freshness(&existing_cred.as_ref().unwrap().oauth_json);
            if should_write {
                self.write_claude_credential(platform, &acc.id, cred)?;
                let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
                conn.execute(
                    "UPDATE accounts
                     SET display_name = COALESCE(?2, display_name),
                         updated_at = ?3
                     WHERE id = ?1",
                    params![acc.id, display_name, now],
                )?;
                (acc.id, UpsertOutcome::Updated)
            } else {
                (acc.id, UpsertOutcome::Skipped)
            }
        } else {
            let new_id = Uuid::new_v4().to_string();
            self.write_claude_credential(platform, &new_id, cred)?;
            let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
            conn.execute(
                "INSERT INTO accounts
                 (id, provider, email, email_key, display_name, custom_label, plan_type, source, is_active, created_at, updated_at)
                 VALUES (?1, 'claude', ?2, ?3, ?4, NULL, NULL, ?5, 0, ?6, ?6)",
                params![
                    new_id,
                    email.trim(),
                    email_key,
                    display_name,
                    source.as_db(),
                    now
                ],
            )?;
            (new_id, UpsertOutcome::Added)
        };

        let _ = self.set_plan_if_newer(&account_id, plan_type.as_deref(), plan_observed_at);

        if mark_active {
            self.set_active(Provider::Claude, &account_id, false)?;
        }
        Ok((self.get_account(&account_id)?, outcome))
    }

    pub fn write_claude_credential(
        &self,
        platform: &dyn PlatformAdapter,
        account_id: &str,
        cred: &ClaudeVaultCredential,
    ) -> QuiverResult<()> {
        let dir = self.claude_vault_dir(account_id);
        ensure_private_dir(&dir)?;

        // Write isolated .claude.json with oauthAccount metadata (no tokens on disk)
        let claude_json_path = dir.join(".claude.json");
        let mut doc = fs::read_to_string(&claude_json_path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .unwrap_or_else(|| serde_json::json!({}));
        if let (Some(obj), Some(oa)) = (doc.as_object_mut(), &cred.oauth_account) {
            obj.insert("oauthAccount".to_string(), oa.clone());
        }
        atomic_write_secret(&claude_json_path, &serde_json::to_string_pretty(&doc)?)?;

        // Write scoped Claude CLI credential (`CLAUDE_CONFIG_DIR=<dir> claude`)
        let oauth_compact = serde_json::to_string(&cred.oauth_json)?;
        platform.claude_cli_oauth_write(Some(&dir), &oauth_compact)?;

        // Also store backup envelope in Quiver's own vault keychain namespace
        let backup_json = serde_json::to_string(cred)?;
        platform.keychain_write(
            QUIVER_CLAUDE_VAULT_SERVICE,
            account_id,
            &encode_quiver_secret(&backup_json),
        )?;
        Ok(())
    }

    pub fn read_claude_credential(
        &self,
        platform: &dyn PlatformAdapter,
        account_id: &str,
    ) -> QuiverResult<ClaudeVaultCredential> {
        let dir = self.claude_vault_dir(account_id);

        let backup = platform
            .keychain_read(QUIVER_CLAUDE_VAULT_SERVICE, account_id)?
            .and_then(|raw| decode_quiver_secret(&raw).ok())
            .and_then(|s| serde_json::from_str::<ClaudeVaultCredential>(&s).ok());

        if let Some(scoped_raw) = platform.claude_cli_oauth_read(Some(&dir))? {
            if let Ok(scoped_oauth) = serde_json::from_str::<Value>(&scoped_raw) {
                return Ok(ClaudeVaultCredential {
                    oauth_json: scoped_oauth,
                    oauth_account: backup.and_then(|b| b.oauth_account),
                });
            }
        }

        backup.ok_or_else(|| {
            QuiverError::NotFound(format!("未找到 Claude 保险箱凭证 ({account_id})"))
        })
    }

    // ==================== Antigravity (agy) Vault ====================

    pub fn upsert_agy_account(
        &self,
        platform: &dyn PlatformAdapter,
        email: &str,
        display_name: Option<String>,
        plan_type: Option<String>,
        plan_observed_at: Option<DateTime<Utc>>,
        source: CredentialSource,
        cred: &AgyVaultCredential,
        force_overwrite: bool,
        mark_active: bool,
    ) -> QuiverResult<(AccountRecord, UpsertOutcome)> {
        let email_key = normalize_email_key(email);
        let now = Utc::now().to_rfc3339();
        let existing = self.find_by_provider_email(Provider::Agy, email)?;

        let (account_id, outcome) = if let Some(acc) = existing {
            let existing_cred = self.read_agy_credential(platform, &acc.id).ok();
            let should_write = force_overwrite
                || existing_cred.is_none()
                || agy_cred_freshness(&cred.keychain_json)
                    > agy_cred_freshness(&existing_cred.as_ref().unwrap().keychain_json);
            if should_write {
                self.write_agy_credential(platform, &acc.id, cred)?;
                let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
                conn.execute(
                    "UPDATE accounts
                     SET display_name = COALESCE(?2, display_name),
                         updated_at = ?3
                     WHERE id = ?1",
                    params![acc.id, display_name, now],
                )?;
                (acc.id, UpsertOutcome::Updated)
            } else {
                (acc.id, UpsertOutcome::Skipped)
            }
        } else {
            let new_id = Uuid::new_v4().to_string();
            self.write_agy_credential(platform, &new_id, cred)?;
            let conn = self.conn.lock().map_err(|_| QuiverError::Db("数据库锁异常".to_string()))?;
            conn.execute(
                "INSERT INTO accounts
                 (id, provider, email, email_key, display_name, custom_label, plan_type, source, is_active, created_at, updated_at)
                 VALUES (?1, 'agy', ?2, ?3, ?4, NULL, NULL, ?5, 0, ?6, ?6)",
                params![
                    new_id,
                    email.trim(),
                    email_key,
                    display_name,
                    source.as_db(),
                    now
                ],
            )?;
            (new_id, UpsertOutcome::Added)
        };

        let _ = self.set_plan_if_newer(&account_id, plan_type.as_deref(), plan_observed_at);

        if mark_active {
            self.set_active(Provider::Agy, &account_id, false)?;
        }
        Ok((self.get_account(&account_id)?, outcome))
    }

    pub fn write_agy_credential(
        &self,
        platform: &dyn PlatformAdapter,
        account_id: &str,
        cred: &AgyVaultCredential,
    ) -> QuiverResult<()> {
        let payload = serde_json::to_string(cred)?;
        platform.keychain_write(
            QUIVER_AGY_VAULT_SERVICE,
            account_id,
            &encode_quiver_secret(&payload),
        )
    }

    pub fn read_agy_credential(
        &self,
        platform: &dyn PlatformAdapter,
        account_id: &str,
    ) -> QuiverResult<AgyVaultCredential> {
        let raw = platform
            .keychain_read(QUIVER_AGY_VAULT_SERVICE, account_id)?
            .ok_or_else(|| {
                QuiverError::NotFound(format!("未找到 Antigravity 保险箱凭证 ({account_id})"))
            })?;
        let decoded = decode_quiver_secret(&raw)?;
        Ok(serde_json::from_str(&decoded)?)
    }

    // ==================== Agy Crash-Recovery Rollback Marker ====================

    pub fn write_agy_rollback(
        &self,
        platform: &dyn PlatformAdapter,
        rollback: &AgyTxRollback,
    ) -> QuiverResult<()> {
        let json = serde_json::to_string(rollback)?;
        platform.keychain_write(
            QUIVER_AGY_ROLLBACK_SERVICE,
            QUIVER_AGY_ROLLBACK_ACCOUNT,
            &encode_quiver_secret(&json),
        )
    }

    pub fn read_agy_rollback(
        &self,
        platform: &dyn PlatformAdapter,
    ) -> QuiverResult<Option<AgyTxRollback>> {
        let Some(raw) =
            platform.keychain_read(QUIVER_AGY_ROLLBACK_SERVICE, QUIVER_AGY_ROLLBACK_ACCOUNT)?
        else {
            return Ok(None);
        };
        let decoded = decode_quiver_secret(&raw)?;
        Ok(Some(serde_json::from_str(&decoded)?))
    }

    pub fn clear_agy_rollback(&self, platform: &dyn PlatformAdapter) -> QuiverResult<()> {
        platform.keychain_delete(QUIVER_AGY_ROLLBACK_SERVICE, QUIVER_AGY_ROLLBACK_ACCOUNT)
    }

    /// 启动自检恢复：若上次 agy 临时轮换事务异常中断，立即把原激活账号恢复回全局位置。
    pub fn recover_pending_agy_rollback(
        &self,
        platform: &dyn PlatformAdapter,
    ) -> QuiverResult<bool> {
        let Some(rb) = self.read_agy_rollback(platform)? else {
            return Ok(false);
        };
        let cli_file = platform.paths().agy_cli_token_file;
        if rb.had_global_credential {
            if let Some(raw) = &rb.keychain_raw {
                platform.keychain_write(
                    AGY_GLOBAL_KEYCHAIN_SERVICE,
                    AGY_GLOBAL_KEYCHAIN_ACCOUNT,
                    raw,
                )?;
            }
            if let Some(cli_json) = &rb.cli_file_json {
                if cli_file.exists() {
                    let _ = atomic_write_secret(&cli_file, cli_json);
                }
            }
        } else {
            let _ =
                platform.keychain_delete(AGY_GLOBAL_KEYCHAIN_SERVICE, AGY_GLOBAL_KEYCHAIN_ACCOUNT);
        }
        self.clear_agy_rollback(platform)?;
        Ok(true)
    }
}

fn map_account_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AccountRecord> {
    let provider_s: String = row.get(1)?;
    let source_s: String = row.get(6)?;
    let is_active_i: i64 = row.get(7)?;
    let quota_raw: Option<String> = row.get(11)?;
    let quota_snapshot = quota_raw
        .as_deref()
        .and_then(|s| serde_json::from_str::<QuotaSnapshot>(s).ok());
    let renewal_estimated_i: i64 = row.get(15)?;
    let tags_raw: Option<String> = row.get(18)?;
    let tags = tags_raw
        .as_deref()
        .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
        .unwrap_or_default();

    Ok(AccountRecord {
        id: row.get(0)?,
        provider: Provider::from_db(&provider_s).unwrap_or(Provider::Codex),
        email: row.get(2)?,
        display_name: row.get(3)?,
        custom_label: row.get(4)?,
        plan_type: row.get(5)?,
        plan_updated_at: row.get(13)?,
        source: CredentialSource::from_db(&source_s),
        login_method: row.get(12)?,
        is_active: is_active_i != 0,
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
        last_switched_at: row.get(10)?,
        quota_snapshot,
        renewed_at: row.get(14)?,
        renewal_estimated: renewal_estimated_i != 0,
        renewal_status: row.get(16)?,
        renewal_checked_at: row.get(17)?,
        tags,
    })
}

/// 清洗并去重自定义标签：trim、去空、按字符截断到 20 字、忽略大小写去重保留首次写法、最多保留 10 个。
pub fn normalize_tags(input: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for raw in input {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let truncated: String = trimmed.chars().take(20).collect();
        let truncated_trimmed = truncated.trim();
        if truncated_trimmed.is_empty() {
            continue;
        }
        let key = truncated_trimmed.to_lowercase();
        if seen.insert(key) {
            out.push(truncated_trimmed.to_string());
            if out.len() >= 10 {
                break;
            }
        }
    }
    out
}

pub fn normalize_email_key(email: &str) -> String {
    email.trim().to_lowercase()
}

pub fn codex_auth_freshness(auth: &Value) -> i64 {
    let mut ts = 0i64;
    if let Some(lr) = auth.get("last_refresh").and_then(Value::as_str) {
        if let Ok(dt) = DateTime::parse_from_rfc3339(lr) {
            ts = ts.max(dt.timestamp());
        }
    }
    if let Some(at) = auth
        .get("tokens")
        .and_then(|t| t.get("access_token"))
        .and_then(Value::as_str)
    {
        if let Some(exp) = extract_jwt_exp(at) {
            ts = ts.max(exp);
        }
    }
    ts
}

pub fn claude_cred_freshness(oauth_json: &Value) -> i64 {
    oauth_json
        .get("claudeAiOauth")
        .and_then(|o| o.get("expiresAt"))
        .and_then(Value::as_i64)
        .unwrap_or(0)
}

pub fn agy_cred_freshness(keychain_json: &str) -> i64 {
    let Ok(val) = serde_json::from_str::<Value>(keychain_json) else {
        return 0;
    };
    val.get("token")
        .and_then(|t| t.get("expiry"))
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.timestamp())
        .unwrap_or(0)
}

pub fn ensure_private_dir(dir: &Path) -> QuiverResult<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

pub fn atomic_write_secret(path: &Path, content: &str) -> QuiverResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_name = format!(
        ".{}.tmp.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("quiver"),
        Uuid::new_v4()
    );
    let tmp_path = path.with_file_name(tmp_name);

    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp_path)?
    };
    #[cfg(not(unix))]
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)?;

    file.write_all(content.as_bytes())?;
    file.sync_all()?;
    drop(file);
    if let Err(_first_err) = fs::rename(&tmp_path, path) {
        #[cfg(windows)]
        {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let _ = fs::remove_file(path);
        }
        if let Err(err) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err.into());
        }
    }
    Ok(())
}

fn dir_size_no_follow(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    let ft = meta.file_type();
    if ft.is_symlink() || ft.is_file() {
        return meta.len();
    }
    if ft.is_dir() {
        let mut total = 0u64;
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                total += dir_size_no_follow(&entry.path());
            }
        }
        return total;
    }
    0
}

/// 删除 `dir` 下所有不在 `keep` 名单中的条目（不跟随符号链接），返回释放的字节数。
pub fn prune_dir_except(dir: &Path, keep: &[&str]) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut freed = 0u64;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if keep.iter().any(|k| *k == name_str.as_ref()) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        let ft = meta.file_type();
        let size = dir_size_no_follow(&path);
        let removed = if ft.is_symlink() || !ft.is_dir() {
            fs::remove_file(&path).is_ok()
        } else {
            fs::remove_dir_all(&path).is_ok()
        };
        if removed {
            freed += size;
        }
    }
    freed
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_prune_dir_except() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("auth.json"), "{\"ok\":true}").unwrap();
        fs::write(root.join("logs_2.sqlite"), vec![b'x'; 2048]).unwrap();
        fs::create_dir_all(root.join("plugins/sub")).unwrap();
        fs::write(root.join("plugins/sub/big.bin"), vec![b'y'; 4096]).unwrap();

        let freed = prune_dir_except(root, &["auth.json"]);
        assert!(freed >= 2048 + 4096);
        assert!(root.join("auth.json").exists());
        assert!(!root.join("logs_2.sqlite").exists());
        assert!(!root.join("plugins").exists());

        // Second pass is idempotent and frees 0
        assert_eq!(prune_dir_except(root, &["auth.json"]), 0);
    }

    #[test]
    fn test_normalize_tags() {
        let raw: Vec<String> = vec![
            "  ".into(),
            " Pro ".into(),
            "pro".into(),
            "主号".into(),
            "12345678901234567890EXTRA".into(),
            "t4".into(),
            "t5".into(),
            "t6".into(),
            "t7".into(),
            "t8".into(),
            "t9".into(),
            "t10".into(),
            "t11".into(),
            "t12".into(),
        ];
        let got = normalize_tags(&raw);
        assert_eq!(got.len(), 10);
        assert_eq!(got[0], "Pro");
        assert_eq!(got[1], "主号");
        assert_eq!(got[2], "12345678901234567890");
        assert_eq!(got[9], "t10");
    }

    #[test]
    fn test_codex_dedup_and_freshness_merge() {
        let dir = tempdir().unwrap();
        let store = VaultStore::open(dir.path().to_path_buf()).unwrap();

        let older = serde_json::json!({
            "OPENAI_API_KEY": null,
            "auth_mode": "chatgpt",
            "last_refresh": "2026-10-01T00:00:00Z",
            "tokens": { "access_token": "old_at", "refresh_token": "old_rt", "id_token": "old_id", "account_id": "acc1" }
        });
        let newer = serde_json::json!({
            "OPENAI_API_KEY": null,
            "auth_mode": "chatgpt",
            "last_refresh": "2026-12-01T00:00:00Z",
            "tokens": { "access_token": "new_at", "refresh_token": "new_rt", "id_token": "new_id", "account_id": "acc1" }
        });

        let (rec1, o1) = store
            .upsert_codex_account("User@Example.com", None, Some("plus".into()), None, CredentialSource::CcSwitch, &older, false, false)
            .unwrap();
        assert_eq!(o1, UpsertOutcome::Added);
        store.update_custom_label(&rec1.id, Some("主力号".into())).unwrap();

        // Newer overwrites credential and preserves custom label
        let (rec2, o2) = store
            .upsert_codex_account("user@example.com", None, Some("pro".into()), None, CredentialSource::CockpitTools, &newer, false, false)
            .unwrap();
        assert_eq!(o2, UpsertOutcome::Updated);
        assert_eq!(rec2.id, rec1.id);
        assert_eq!(rec2.custom_label.as_deref(), Some("主力号"));
        assert_eq!(rec2.plan_type.as_deref(), Some("pro"));

        // Older re-import is skipped
        let (_rec3, o3) = store
            .upsert_codex_account("user@example.com", None, None, None, CredentialSource::CcSwitch, &older, false, false)
            .unwrap();
        assert_eq!(o3, UpsertOutcome::Skipped);
        let saved = store.read_codex_credential(&rec1.id).unwrap();
        assert_eq!(saved["tokens"]["refresh_token"], "new_rt");
    }

    #[test]
    fn test_set_plan_if_newer() {
        let dir = tempdir().unwrap();
        let store = VaultStore::open(dir.path().to_path_buf()).unwrap();
        let auth = serde_json::json!({
            "OPENAI_API_KEY": null,
            "auth_mode": "chatgpt",
            "last_refresh": "2026-12-01T00:00:00Z",
            "tokens": { "access_token": "at", "refresh_token": "rt", "id_token": "", "account_id": "a1" }
        });
        let (rec, _) = store
            .upsert_codex_account("plan@example.com", None, None, None, CredentialSource::LocalCapture, &auth, true, false)
            .unwrap();

        let t_new = DateTime::from_timestamp(1798000000, 0).unwrap();
        let t_old = DateTime::from_timestamp(1797000000, 0).unwrap();

        store.set_plan_if_newer(&rec.id, Some("pro"), Some(t_new)).unwrap();
        store.set_plan_if_newer(&rec.id, Some("plus"), Some(t_old)).unwrap();
        store.set_plan_if_newer(&rec.id, Some("Google OAuth"), None).unwrap();

        let after = store.get_account(&rec.id).unwrap();
        assert_eq!(after.plan_type.as_deref(), Some("pro"));
        assert_eq!(after.plan_updated_at.as_deref(), Some(t_new.to_rfc3339().as_str()));
    }

    struct MockPlatform {
        root: PathBuf,
        kc: Mutex<std::collections::HashMap<(String, String), String>>,
    }

    impl PlatformAdapter for MockPlatform {
        fn os_name(&self) -> &'static str {
            "macos"
        }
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
        fn resolve_cli(&self, _: Provider) -> Option<PathBuf> {
            None
        }
        fn cli_version(&self, _: Provider) -> Option<String> {
            None
        }
        fn paths(&self) -> crate::platform::PlatformPaths {
            crate::platform::PlatformPaths {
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
        fn list_processes(&self) -> QuiverResult<Vec<crate::platform::ProcessEntry>> {
            Ok(vec![])
        }
        fn detect_provider_processes(
            &self,
            _: Provider,
        ) -> QuiverResult<Vec<crate::models::RunningProcessInfo>> {
            Ok(vec![])
        }
        fn terminate_processes(
            &self,
            _: &[crate::models::RunningProcessInfo],
            _: std::time::Duration,
        ) -> QuiverResult<()> {
            Ok(())
        }
    }

    #[test]
    fn test_agy_tier_inference() {
        use crate::models::{QuotaPool, QuotaWindow};

        let dir = tempdir().unwrap();
        let store = VaultStore::open(dir.path().to_path_buf()).unwrap();
        let platform = MockPlatform {
            root: dir.path().to_path_buf(),
            kc: Mutex::new(std::collections::HashMap::new()),
        };

        let cred = AgyVaultCredential {
            keychain_json: r#"{"token":{"access_token":"at","refresh_token":"rt","expiry":"2026-12-30T00:00:00Z"}}"#.to_string(),
            cli_file_json: None,
        };

        let free_snapshot = QuotaSnapshot {
            windows: vec![],
            pools: vec![QuotaPool {
                id: "gemini".to_string(),
                name: "Gemini 模型池".to_string(),
                windows: vec![QuotaWindow {
                    id: "gemini-weekly".to_string(),
                    label: "7天周限额".to_string(),
                    window_kind: "7d".to_string(),
                    remaining_percent: 100.0,
                    used_percent: 0.0,
                    reset_at: None,
                    reset_text: None,
                }],
            }],
            plan: None,
            queried_at: Utc::now().to_rfc3339(),
            last_wake_at: None,
            error: None,
        };

        let paid_snapshot = QuotaSnapshot {
            windows: vec![],
            pools: vec![
                QuotaPool {
                    id: "gemini".to_string(),
                    name: "Gemini 模型池".to_string(),
                    windows: vec![
                        QuotaWindow {
                            id: "gemini-5h".to_string(),
                            label: "5小时窗口".to_string(),
                            window_kind: "5h".to_string(),
                            remaining_percent: 100.0,
                            used_percent: 0.0,
                            reset_at: None,
                            reset_text: None,
                        },
                        QuotaWindow {
                            id: "gemini-weekly".to_string(),
                            label: "7天周限额".to_string(),
                            window_kind: "7d".to_string(),
                            remaining_percent: 100.0,
                            used_percent: 0.0,
                            reset_at: None,
                            reset_text: None,
                        },
                    ],
                },
                QuotaPool {
                    id: "third_party".to_string(),
                    name: "Claude / GPT 第三方池".to_string(),
                    windows: vec![
                        QuotaWindow {
                            id: "3p-5h".to_string(),
                            label: "5小时窗口".to_string(),
                            window_kind: "5h".to_string(),
                            remaining_percent: 100.0,
                            used_percent: 0.0,
                            reset_at: None,
                            reset_text: None,
                        },
                        QuotaWindow {
                            id: "3p-weekly".to_string(),
                            label: "7天周限额".to_string(),
                            window_kind: "7d".to_string(),
                            remaining_percent: 100.0,
                            used_percent: 0.0,
                            reset_at: None,
                            reset_text: None,
                        },
                    ],
                },
            ],
            plan: None,
            queried_at: Utc::now().to_rfc3339(),
            last_wake_at: None,
            error: None,
        };

        // Case 1: Account A has plan_type = None; saving free-shape sets free-tier
        let (acc_a, _) = store
            .upsert_agy_account(&platform, "a@example.com", None, None, None, CredentialSource::LocalCapture, &cred, true, false)
            .unwrap();
        assert_eq!(acc_a.plan_type, None);
        let acc_a_after = store.save_quota_snapshot(&acc_a.id, &free_snapshot).unwrap();
        assert_eq!(acc_a_after.plan_type.as_deref(), Some("free-tier"));
        assert!(acc_a_after.plan_updated_at.is_some());

        // Case 2: Account B has specific paid tier (g1-ultra-tier) with older_ts; saving paid-shape keeps it untouched
        let older_ts = DateTime::from_timestamp(1790000000, 0).unwrap();
        let (acc_b, _) = store
            .upsert_agy_account(&platform, "b@example.com", None, None, None, CredentialSource::CockpitTools, &cred, true, false)
            .unwrap();
        store.set_plan_if_newer(&acc_b.id, Some("g1-ultra-tier"), Some(older_ts)).unwrap();
        let acc_b_paid = store.save_quota_snapshot(&acc_b.id, &paid_snapshot).unwrap();
        assert_eq!(acc_b_paid.plan_type.as_deref(), Some("g1-ultra-tier"));
        assert_eq!(
            acc_b_paid.plan_updated_at.as_deref(),
            Some(older_ts.to_rfc3339().as_str())
        );

        // Case 3: Account C has free-tier; saving paid-shape upgrades to paid-tier
        let (acc_c, _) = store
            .upsert_agy_account(&platform, "c@example.com", None, Some("free-tier".into()), Some(older_ts), CredentialSource::CockpitTools, &cred, true, false)
            .unwrap();
        let acc_c_after = store.save_quota_snapshot(&acc_c.id, &paid_snapshot).unwrap();
        assert_eq!(acc_c_after.plan_type.as_deref(), Some("paid-tier"));

        // Case 4: Account B (was g1-ultra-tier) now returns free-shape -> downgraded to free-tier
        let acc_b_downgraded = store.save_quota_snapshot(&acc_b.id, &free_snapshot).unwrap();
        assert_eq!(acc_b_downgraded.plan_type.as_deref(), Some("free-tier"));
        assert_ne!(
            acc_b_downgraded.plan_updated_at.as_deref(),
            Some(older_ts.to_rfc3339().as_str())
        );
    }
}

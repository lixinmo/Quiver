use crate::error::QuiverResult;
use crate::models::{CredentialSource, ImportReport, Provider};
use crate::platform::PlatformAdapter;
use crate::util::jwt::{extract_google_jwt_email, extract_openai_jwt_info};
use crate::vault::{AgyVaultCredential, UpsertOutcome, VaultStore};
use chrono::DateTime;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

pub fn import_from_cc_switch(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
) -> QuiverResult<ImportReport> {
    let cc_dir = platform.paths().cc_switch_dir;
    import_from_cc_switch_dir(store, platform, &cc_dir)
}

pub fn import_from_cc_switch_dir(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    cc_dir: &Path,
) -> QuiverResult<ImportReport> {
    let mut report = ImportReport::default();
    if !cc_dir.exists() {
        return Ok(report);
    }

    // 1. 只读打开 cc-switch.db 读取 providers 表中的 Codex OAuth 记录
    let db_path = cc_dir.join("cc-switch.db");
    if db_path.exists() {
        if let Ok(conn) = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY) {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT app_type, settings_config FROM providers WHERE settings_config IS NOT NULL",
            ) {
                let rows = stmt.query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                });
                if let Ok(iter) = rows {
                    for row in iter.flatten() {
                        let (app_type, sc_raw) = row;
                        if app_type == "codex" {
                            if let Ok(sc) = serde_json::from_str::<Value>(&sc_raw) {
                                if let Some(auth) = sc.get("auth") {
                                    import_codex_auth_value(
                                        store,
                                        auth,
                                        CredentialSource::CcSwitch,
                                        &mut report,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 2. 读取 codex-login-stash.json
    let codex_stash = cc_dir.join("codex-login-stash.json");
    if codex_stash.exists() {
        if let Ok(text) = fs::read_to_string(&codex_stash) {
            if let Ok(val) = serde_json::from_str::<Value>(&text) {
                if let Some(logins) = val.get("logins").and_then(Value::as_object) {
                    for (_key, auth) in logins {
                        import_codex_auth_value(
                            store,
                            auth,
                            CredentialSource::CcSwitch,
                            &mut report,
                        );
                    }
                }
            }
        }
    }

    // 3. 读取 agy_accounts.json
    let agy_accounts = cc_dir.join("agy_accounts.json");
    if agy_accounts.exists() {
        if let Ok(text) = fs::read_to_string(&agy_accounts) {
            if let Ok(val) = serde_json::from_str::<Value>(&text) {
                if let Some(accounts) = val.get("accounts").and_then(Value::as_object) {
                    for (_sub, item) in accounts {
                        if item
                            .get("requires_reauth")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                        {
                            report.record_skipped(Provider::Agy);
                            continue;
                        }
                        let cred = item.get("credential");
                        let token = cred.and_then(|c| c.get("token"));
                        let refresh_token = token
                            .and_then(|t| t.get("refresh_token"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .unwrap_or("");
                        if refresh_token.is_empty() {
                            report.record_skipped(Provider::Agy);
                            continue;
                        }
                        let email = item
                            .get("email")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned)
                            .or_else(|| {
                                cred.and_then(|c| c.get("id_token"))
                                    .and_then(Value::as_str)
                                    .and_then(extract_google_jwt_email)
                            });
                        let Some(email) = email else {
                            report.record_skipped(Provider::Agy);
                            continue;
                        };
                        let name = item
                            .get("name")
                            .and_then(Value::as_str)
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty());

                        let mut payload = json!({
                            "token": {
                                "access_token": token.and_then(|t| t.get("access_token")).and_then(Value::as_str).unwrap_or(""),
                                "token_type": token.and_then(|t| t.get("token_type")).and_then(Value::as_str).unwrap_or("Bearer"),
                                "refresh_token": refresh_token,
                                "expiry": token.and_then(|t| t.get("expiry")).and_then(Value::as_str).unwrap_or("2026-01-01T00:00:00Z")
                            },
                            "auth_method": cred.and_then(|c| c.get("auth_method")).and_then(Value::as_str).unwrap_or("consumer"),
                            "id_token_email": email,
                        });
                        if let Some(id_tok) = cred.and_then(|c| c.get("id_token")).and_then(Value::as_str) {
                            payload["id_token"] = Value::String(id_tok.to_string());
                        }
                        let Ok(payload_str) = serde_json::to_string(&payload) else {
                            report.record_skipped(Provider::Agy);
                            continue;
                        };
                        let vault_cred = AgyVaultCredential {
                            keychain_json: payload_str.clone(),
                            cli_file_json: Some(payload_str),
                        };
                        match store.upsert_agy_account(
                            platform,
                            &email,
                            name,
                            None,
                            None,
                            CredentialSource::CcSwitch,
                            &vault_cred,
                            false,
                            false,
                        ) {
                            Ok((_, UpsertOutcome::Added)) => report.record_added(Provider::Agy),
                            Ok((_, UpsertOutcome::Updated)) => report.record_updated(Provider::Agy),
                            Ok((_, UpsertOutcome::Skipped)) => report.record_skipped(Provider::Agy),
                            Err(_) => report.record_skipped(Provider::Agy),
                        }
                    }
                }
            }
        }
    }

    // 4. 读取 agy-login-stash.json
    let agy_stash = cc_dir.join("agy-login-stash.json");
    if agy_stash.exists() {
        if let Ok(text) = fs::read_to_string(&agy_stash) {
            if let Ok(val) = serde_json::from_str::<Value>(&text) {
                if let Some(raw) = val.get("raw").and_then(Value::as_str) {
                    if let Ok(decoded_json) = platform.decode_agy_keychain_secret(raw) {
                        if let Ok(parsed) = serde_json::from_str::<Value>(&decoded_json) {
                            let has_rt = parsed
                                .get("token")
                                .and_then(|t| t.get("refresh_token"))
                                .and_then(Value::as_str)
                                .map(|s| !s.trim().is_empty())
                                .unwrap_or(false);
                            let email = parsed
                                .get("id_token_email")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToOwned::to_owned)
                                .or_else(|| {
                                    parsed
                                        .get("id_token")
                                        .and_then(Value::as_str)
                                        .and_then(extract_google_jwt_email)
                                });
                            if has_rt {
                                if let Some(email) = email {
                                    let vault_cred = AgyVaultCredential {
                                        keychain_json: decoded_json.clone(),
                                        cli_file_json: Some(decoded_json),
                                    };
                                    match store.upsert_agy_account(
                                        platform,
                                        &email,
                                        None,
                                        None,
                                        None,
                                        CredentialSource::CcSwitch,
                                        &vault_cred,
                                        false,
                                        false,
                                    ) {
                                        Ok((_, UpsertOutcome::Added)) => report.record_added(Provider::Agy),
                                        Ok((_, UpsertOutcome::Updated)) => report.record_updated(Provider::Agy),
                                        Ok((_, UpsertOutcome::Skipped)) => report.record_skipped(Provider::Agy),
                                        Err(_) => report.record_skipped(Provider::Agy),
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(report)
}

pub(crate) fn import_codex_auth_value(
    store: &VaultStore,
    auth: &Value,
    source: CredentialSource,
    report: &mut ImportReport,
) {
    let Some(tokens) = auth.get("tokens") else {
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
    let info = extract_openai_jwt_info(id_token);
    let email = info
        .email
        .or_else(|| {
            tokens
                .get("account_id")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        });
    let Some(email) = email else {
        report.record_skipped(Provider::Codex);
        return;
    };

    let observed_at = info.iat.and_then(|ts| DateTime::from_timestamp(ts, 0));
    match store.upsert_codex_account(
        &email,
        None,
        info.plan_type,
        observed_at,
        source,
        auth,
        false,
        false,
    ) {
        Ok((_, UpsertOutcome::Added)) => report.record_added(Provider::Codex),
        Ok((_, UpsertOutcome::Updated)) => report.record_updated(Provider::Codex),
        Ok((_, UpsertOutcome::Skipped)) => report.record_skipped(Provider::Codex),
        Err(_) => report.record_skipped(Provider::Codex),
    }
}

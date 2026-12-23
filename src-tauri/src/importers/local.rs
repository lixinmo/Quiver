use crate::error::QuiverResult;
use crate::models::{CredentialSource, ImportReport, Provider};
use crate::platform::PlatformAdapter;
use crate::util::jwt::{extract_google_jwt_email, extract_openai_jwt_info};
use crate::vault::{
    AgyVaultCredential, ClaudeVaultCredential, UpsertOutcome, VaultStore,
    AGY_GLOBAL_KEYCHAIN_ACCOUNT, AGY_GLOBAL_KEYCHAIN_SERVICE,
};
use chrono::DateTime;
use serde_json::Value;
use std::fs;
use std::process::Command;

pub fn capture_current_accounts(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    only_provider: Option<Provider>,
) -> QuiverResult<ImportReport> {
    let mut report = ImportReport::default();

    let providers = match only_provider {
        Some(p) => vec![p],
        None => vec![Provider::Claude, Provider::Codex, Provider::Agy],
    };

    for provider in providers {
        match provider {
            Provider::Codex => capture_current_codex(store, platform, &mut report)?,
            Provider::Agy => capture_current_agy(store, platform, &mut report)?,
            Provider::Claude => capture_current_claude(store, platform, &mut report)?,
        }
    }

    Ok(report)
}

fn capture_current_codex(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    report: &mut ImportReport,
) -> QuiverResult<()> {
    let auth_path = platform.paths().codex_auth;
    if !auth_path.exists() {
        return Ok(());
    }
    let Ok(content) = fs::read_to_string(&auth_path) else {
        return Ok(());
    };
    let Ok(auth_json) = serde_json::from_str::<Value>(&content) else {
        return Ok(());
    };
    let Some(tokens) = auth_json.get("tokens") else {
        return Ok(());
    };
    let has_rt = tokens
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    if !has_rt {
        return Ok(());
    }

    let id_token = tokens.get("id_token").and_then(Value::as_str).unwrap_or("");
    let info = extract_openai_jwt_info(id_token);
    let email = info.email.or_else(|| {
        tokens
            .get("account_id")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    });
    let Some(email) = email else {
        return Ok(());
    };

    let observed_at = info.iat.and_then(|ts| DateTime::from_timestamp(ts, 0));
    let (_, outcome) = store.upsert_codex_account(
        &email,
        None,
        info.plan_type,
        observed_at,
        CredentialSource::LocalCapture,
        &auth_json,
        true,
        true,
    )?;
    record_outcome(report, Provider::Codex, outcome);
    Ok(())
}

/// 读取当前全局 Antigravity 凭证（优先 Keychain `gemini/antigravity`，其次官方 CLI 会话文件；绝不读取 jetski 遗留文件）。
pub fn read_global_agy_credential(
    platform: &dyn PlatformAdapter,
) -> QuiverResult<Option<(AgyVaultCredential, Option<String>)>> {
    let cli_file_path = platform.paths().agy_cli_token_file;
    let cli_file_json = fs::read_to_string(&cli_file_path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let raw_keychain = platform.keychain_read(
        AGY_GLOBAL_KEYCHAIN_SERVICE,
        AGY_GLOBAL_KEYCHAIN_ACCOUNT,
    )?;

    let keychain_json = if let Some(raw) = raw_keychain {
        Some(platform.decode_agy_keychain_secret(&raw)?)
    } else {
        cli_file_json.clone()
    };

    let Some(kc_json) = keychain_json else {
        return Ok(None);
    };

    let parsed = serde_json::from_str::<Value>(&kc_json).ok();
    let has_rt = parsed
        .as_ref()
        .and_then(|v| v.get("token"))
        .and_then(|t| t.get("refresh_token"))
        .and_then(Value::as_str)
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    if !has_rt {
        return Ok(None);
    }

    let mut email = parsed
        .as_ref()
        .and_then(|v| v.get("id_token_email"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            parsed
                .as_ref()
                .and_then(|v| v.get("id_token"))
                .and_then(Value::as_str)
                .and_then(extract_google_jwt_email)
        })
        .or_else(|| {
            cli_file_json
                .as_deref()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .and_then(|v| v.get("id_token").and_then(Value::as_str).map(ToOwned::to_owned))
                .and_then(|jwt| extract_google_jwt_email(&jwt))
        });

    if email.is_none() {
        email = query_agy_login_status_email(platform);
    }

    Ok(Some((
        AgyVaultCredential {
            keychain_json: kc_json,
            cli_file_json,
        },
        email,
    )))
}

pub fn query_agy_login_status_email(platform: &dyn PlatformAdapter) -> Option<String> {
    let bin = platform.resolve_cli(Provider::Agy)?;
    let out = Command::new(bin)
        .args(["login", "--status"])
        .env("PATH", crate::cli::process_util::augmented_path())
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_agy_login_status(&text)
}

pub fn parse_agy_login_status(text: &str) -> Option<String> {
    // e.g. "Signed in as user@example.com (Google OAuth)."
    for token in text.split_whitespace() {
        let cleaned = token.trim_matches(|c: char| !c.is_alphanumeric() && c != '@' && c != '.' && c != '_' && c != '-' && c != '+');
        if cleaned.contains('@') && cleaned.contains('.') {
            return Some(cleaned.to_string());
        }
    }
    None
}

fn capture_current_agy(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    report: &mut ImportReport,
) -> QuiverResult<()> {
    let Some((cred, email_opt)) = read_global_agy_credential(platform)? else {
        return Ok(());
    };
    let Some(email) = email_opt else {
        report
            .warnings
            .push("检测到本机 Antigravity 凭据，但未能解析出邮箱标识".to_string());
        return Ok(());
    };

    let (_, outcome) = store.upsert_agy_account(
        platform,
        &email,
        None,
        None,
        None,
        CredentialSource::LocalCapture,
        &cred,
        true,
        true,
    )?;
    record_outcome(report, Provider::Agy, outcome);
    Ok(())
}

pub fn read_global_claude_credential(
    platform: &dyn PlatformAdapter,
) -> QuiverResult<Option<(ClaudeVaultCredential, Option<String>, Option<String>)>> {
    let svc = platform.claude_keychain_service(None);
    let acct = platform.claude_keychain_account();
    let Some(raw) = platform.keychain_read(&svc, &acct)? else {
        return Ok(None);
    };
    let Ok(oauth_json) = serde_json::from_str::<Value>(&raw) else {
        return Ok(None);
    };
    let oauth_obj = oauth_json.get("claudeAiOauth");
    let has_rt = oauth_obj
        .and_then(|o| o.get("refreshToken"))
        .and_then(Value::as_str)
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    if !has_rt {
        return Ok(None);
    }

    let claude_json_path = platform.paths().claude_json;
    let oauth_account = fs::read_to_string(&claude_json_path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("oauthAccount").cloned());

    let email = oauth_account
        .as_ref()
        .and_then(|oa| oa.get("emailAddress").and_then(Value::as_str))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let plan = oauth_obj
        .and_then(|o| o.get("subscriptionType").and_then(Value::as_str))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    Ok(Some((
        ClaudeVaultCredential {
            oauth_json,
            oauth_account,
        },
        email,
        plan,
    )))
}

fn capture_current_claude(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    report: &mut ImportReport,
) -> QuiverResult<()> {
    let Some((cred, email_opt, plan)) = read_global_claude_credential(platform)? else {
        return Ok(());
    };
    let email = email_opt.unwrap_or_else(|| "claude-current@local".to_string());
    let (_, outcome) = store.upsert_claude_account(
        platform,
        &email,
        None,
        plan,
        None,
        CredentialSource::LocalCapture,
        &cred,
        true,
        true,
    )?;
    record_outcome(report, Provider::Claude, outcome);
    Ok(())
}

fn record_outcome(report: &mut ImportReport, provider: Provider, outcome: UpsertOutcome) {
    match outcome {
        UpsertOutcome::Added => report.record_added(provider),
        UpsertOutcome::Updated => report.record_updated(provider),
        UpsertOutcome::Skipped => report.record_skipped(provider),
    }
}

use crate::cli::agy_runner::parse_agy_usage_json;
use crate::cli::claude_runner::{parse_claude_print_rate_limits, query_claude_quota_at};
use crate::cli::codex_runner::query_codex_quota_at;
use crate::cli::process_util::run_cli_command_ex;
use crate::error::{QuiverError, QuiverResult};
use crate::importers::local::{
    parse_agy_login_status, read_global_agy_credential, read_global_claude_credential,
};
use crate::models::{AccountRecord, Provider, QuotaSnapshot};
use crate::platform::PlatformAdapter;
use crate::switcher::check_switch_conflicts;
use crate::util::jwt::{extract_google_jwt_email, extract_jwt_exp, extract_openai_jwt_info};
use crate::util::redact::redact_secrets;
use crate::vault::store::{
    agy_cred_freshness, atomic_write_secret, claude_cred_freshness, codex_auth_freshness,
    ensure_private_dir, AgyVaultCredential, ClaudeVaultCredential, VaultStore,
};
use crate::wake::types::{load_agy_models_cache, WakeModelOption};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

const AGY_REMOVE_ENVS: &[&str] = &[
    "GEMINI_HOME",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GOOGLE_CLOUD_PROJECT",
    "GOOGLE_CLOUD_LOCATION",
    "GOOGLE_CLOUD_QUOTA_PROJECT",
    "GOOGLE_GENAI_USE_VERTEXAI",
    "GCLOUD_PROJECT",
    "CLOUDSDK_CORE_PROJECT",
    "AGY_ACP_CCPA_PROJECT",
    "AGY_ADC_AUTH",
];

const DEFERRED_MSG: &str = "当前激活账号凭证即将刷新，且检测到官方客户端正在运行；为避免两处同时刷新导致登录失效，本次已推迟，稍后自动重试（手动操作可稍后再试或先退出官方客户端）";
const DEFERRED_STALE_CLI_MSG: &str = "当前激活账号凭证已过期，且检测到命令行或活跃会话仍在运行但未续期；为避免后台刷新导致该会话掉线，请在对应终端/客户端发送一次请求触发续期，或先退出对应进程后再刷新";

const NEAR_REFRESH_WINDOW_MINS: i64 = 15;
const STALE_EXPIRED_GRACE_MINS: i64 = 15;
const CODEX_FALLBACK_REFRESH_DAYS: i64 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshProximity {
    /// 凭证剩余有效期充足，本次沙盒执行不会触发 refresh_token 轮换
    Fresh,
    /// 处于临界刷新窗口内（距到期 < 15 分钟，或刚过期 <= 15 分钟）
    Imminent,
    /// 凭证已过期超过 15 分钟，本地存储仍未更新（说明运行中的客户端处于闲置未续期状态）
    StaleExpired,
}

#[derive(Debug, Clone)]
pub enum SandboxAction {
    Query,
    Wake {
        model: Option<String>,
        agy_pool: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct SandboxOutcome {
    pub snapshot: QuotaSnapshot,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SandboxMeta {
    provider: Provider,
    account_id: String,
    email: String,
    created_at: String,
}

struct Sandbox<'a> {
    dir: PathBuf,
    work_dir: PathBuf,
    tmp_dir: PathBuf,
    claude_kc: Option<(String, String)>,
    keep: bool,
    platform: &'a dyn PlatformAdapter,
}

impl<'a> Sandbox<'a> {
    fn create(
        store: &VaultStore,
        platform: &'a dyn PlatformAdapter,
        account: &AccountRecord,
    ) -> QuiverResult<Self> {
        let dir = store
            .tmp_work_dir()?
            .join(format!("wake-{}", Uuid::new_v4()));
        let work_dir = dir.join("work");
        let tmp_dir = dir.join("tmp");
        ensure_private_dir(&dir)?;
        ensure_private_dir(&work_dir)?;
        ensure_private_dir(&tmp_dir)?;

        let meta = SandboxMeta {
            provider: account.provider,
            account_id: account.id.clone(),
            email: account.email.clone(),
            created_at: Utc::now().to_rfc3339(),
        };
        let meta_json = serde_json::to_string_pretty(&meta)?;
        atomic_write_secret(&dir.join("meta.json"), &meta_json)?;

        Ok(Self {
            dir,
            work_dir,
            tmp_dir,
            claude_kc: None,
            keep: false,
            platform,
        })
    }
}

impl Drop for Sandbox<'_> {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        if let Some((ref svc, ref acct)) = self.claude_kc {
            let _ = self.platform.keychain_delete(svc, acct);
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn classify_expiry_proximity(exp_dt: DateTime<Utc>, now: DateTime<Utc>) -> RefreshProximity {
    let remaining = exp_dt - now;
    if remaining >= ChronoDuration::minutes(NEAR_REFRESH_WINDOW_MINS) {
        RefreshProximity::Fresh
    } else if remaining >= -ChronoDuration::minutes(STALE_EXPIRED_GRACE_MINS) {
        RefreshProximity::Imminent
    } else {
        RefreshProximity::StaleExpired
    }
}

/// 纯函数：对齐官方 `openai/codex` (`proactive_refresh_reason`) 判断凭证刷新阶段：
/// 1. 只要 `access_token` 能解析出 JWT `exp`，就仅按 `exp` 判断（不再看 `last_refresh`）；
/// 2. 仅当 `access_token` 无法解析出 `exp` 时，才回退按 `last_refresh + 8 天` 判断。
pub fn codex_refresh_proximity(auth: &Value, now: DateTime<Utc>) -> RefreshProximity {
    if let Some(at) = auth
        .get("tokens")
        .and_then(|t| t.get("access_token"))
        .and_then(Value::as_str)
    {
        if let Some(exp) = extract_jwt_exp(at) {
            if let Some(exp_dt) = DateTime::from_timestamp(exp, 0) {
                return classify_expiry_proximity(exp_dt, now);
            }
        }
    }
    if let Some(lr) = auth.get("last_refresh").and_then(Value::as_str) {
        if let Ok(lr_dt) = DateTime::parse_from_rfc3339(lr.trim()) {
            let due_dt =
                lr_dt.with_timezone(&Utc) + ChronoDuration::days(CODEX_FALLBACK_REFRESH_DAYS);
            return classify_expiry_proximity(due_dt, now);
        }
    }
    RefreshProximity::Fresh
}

/// 纯函数：判断 Codex 凭证是否已进入刷新区间（`Imminent` 或 `StaleExpired`）。
pub fn codex_near_refresh(auth: &Value, now: DateTime<Utc>) -> bool {
    !matches!(codex_refresh_proximity(auth, now), RefreshProximity::Fresh)
}

/// 纯函数：判断 Claude 凭证刷新阶段（基于 `claudeAiOauth.expiresAt`）。
pub fn claude_refresh_proximity(oauth: &Value, now: DateTime<Utc>) -> RefreshProximity {
    let Some(exp_ms) = oauth
        .get("claudeAiOauth")
        .and_then(|o| o.get("expiresAt"))
        .and_then(Value::as_i64)
    else {
        return RefreshProximity::Fresh;
    };
    let Some(exp_dt) = DateTime::from_timestamp_millis(exp_ms) else {
        return RefreshProximity::Fresh;
    };
    classify_expiry_proximity(exp_dt, now)
}

/// 纯函数：判断 Claude 凭证是否已进入刷新区间（`Imminent` 或 `StaleExpired`）。
pub fn claude_near_refresh(oauth: &Value, now: DateTime<Utc>) -> bool {
    !matches!(
        claude_refresh_proximity(oauth, now),
        RefreshProximity::Fresh
    )
}

/// 纯函数：决定 Codex 激活账号是否需要推迟沙盒操作。
/// - `Imminent` 且任意官方进程在跑：推迟（防临界并发刷新撞车）；
/// - `StaleExpired`（已过期 > 15 分钟）：若仅有空闲桌面端（无独立终端 CLI、无进行中会话），
///   允许沙盒刷新并原子写回 `~/.codex/auth.json`（官方 Codex 具备 Guarded Reload，会自动采纳新文件）；
///   若有独立终端 CLI 或活跃会话在跑，则提示用户触发续期或退出进程。
pub fn decide_codex_deferral(
    proximity: RefreshProximity,
    has_any_process: bool,
    has_active_cli_or_session: bool,
) -> Option<&'static str> {
    if proximity == RefreshProximity::Fresh || !has_any_process {
        return None;
    }
    match proximity {
        RefreshProximity::Fresh => None,
        RefreshProximity::Imminent => Some(DEFERRED_MSG),
        RefreshProximity::StaleExpired => {
            if has_active_cli_or_session {
                Some(DEFERRED_STALE_CLI_MSG)
            } else {
                None
            }
        }
    }
}

/// 纯函数：决定 Claude 激活账号是否需要推迟沙盒操作。
/// `Claude.app` 桌面端本体不使用 `"Claude Code-credentials"` 钥匙串，仅真实 `claude` CLI 进程会冲突。
pub fn decide_claude_deferral(
    proximity: RefreshProximity,
    has_claude_cli: bool,
) -> Option<&'static str> {
    if proximity == RefreshProximity::Fresh || !has_claude_cli {
        return None;
    }
    match proximity {
        RefreshProximity::Fresh => None,
        RefreshProximity::Imminent => Some(DEFERRED_MSG),
        RefreshProximity::StaleExpired => Some(DEFERRED_STALE_CLI_MSG),
    }
}

/// 纯函数：从多份候选 Antigravity OAuth JSON 中挑选邮箱匹配且 `expiry` 最新的一份（新鲜度相同时保留列表靠前项）。
fn select_best_agy_token_json(candidates: &[Option<&str>], expected_email: &str) -> Option<String> {
    let expected_trimmed = expected_email.trim();
    let mut best: Option<(i64, bool, &str)> = None;

    for raw_opt in candidates {
        let Some(raw) = raw_opt.map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let Ok(parsed) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        let has_rt = parsed
            .get("token")
            .and_then(|t| t.get("refresh_token"))
            .and_then(Value::as_str)
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        if !has_rt {
            continue;
        }
        let cand_email = parsed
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
        if let Some(ref em) = cand_email {
            if !em.eq_ignore_ascii_case(expected_trimmed) {
                continue;
            }
        }
        let freshness = agy_cred_freshness(raw);
        let has_id_meta = cand_email.is_some();
        let replace = match best {
            None => true,
            Some((best_fresh, best_has_id, _)) => {
                freshness > best_fresh || (freshness == best_fresh && has_id_meta && !best_has_id)
            }
        };
        if replace {
            best = Some((freshness, has_id_meta, raw));
        }
    }

    best.map(|(_, _, s)| s.to_string())
}

/// 获取固定设备标识：优先复用本机官方配置中的真实标识；读不到则在 settings 里持久化一份固定标识。
fn stable_install_id(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    provider: Provider,
) -> String {
    let paths = platform.paths();
    let from_host: Option<String> = match provider {
        Provider::Codex => paths
            .codex_auth
            .parent()
            .and_then(|p| fs::read_to_string(p.join("installation_id")).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        Provider::Agy => paths
            .agy_cli_token_file
            .parent()
            .and_then(|p| fs::read_to_string(p.join("installation_id")).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        Provider::Claude => fs::read_to_string(&paths.claude_json)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .and_then(|v| {
                v.get("machineID")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string())
            })
            .filter(|s| !s.is_empty()),
    };
    if let Some(id) = from_host {
        return id;
    }

    let key = format!("sandbox_install_id_{}", provider.as_str());
    if let Ok(Some(saved)) = store.get_setting_json(&key) {
        let trimmed = saved.trim().to_string();
        if !trimmed.is_empty() {
            return trimmed;
        }
    }

    let generated = match provider {
        Provider::Codex | Provider::Agy => Uuid::new_v4().to_string(),
        Provider::Claude => {
            let digest = Sha256::digest(Uuid::new_v4().as_bytes());
            hex::encode(digest)
        }
    };
    let _ = store.set_setting_json(&key, &generated);
    generated
}

fn delete_sandbox_artifacts(path: &Path, platform: &dyn PlatformAdapter) {
    let claude_cfg = path.join("claude-config");
    if claude_cfg.exists() {
        let svc = platform.claude_keychain_service(Some(&claude_cfg));
        let acct = platform.claude_keychain_account();
        let _ = platform.keychain_delete(&svc, &acct);
    }
    let _ = fs::remove_dir_all(path);
}

fn rescue_sandbox_dir(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    dir: &Path,
    meta: &SandboxMeta,
) -> QuiverResult<bool> {
    let account_opt = store.get_account(&meta.account_id).ok();
    let is_active = account_opt.as_ref().map(|a| a.is_active).unwrap_or(false);

    match meta.provider {
        Provider::Codex => {
            let auth_path = dir.join("codex-home/auth.json");
            let Ok(raw) = fs::read_to_string(&auth_path) else {
                return Ok(false);
            };
            let Ok(new_json) = serde_json::from_str::<Value>(&raw) else {
                return Ok(false);
            };
            let new_fresh = codex_auth_freshness(&new_json);
            let mut rescued = false;

            let vault_fresh = store
                .read_codex_credential(&meta.account_id)
                .ok()
                .map(|v| codex_auth_freshness(&v));
            if vault_fresh.map(|vf| new_fresh > vf).unwrap_or(true) {
                store.write_codex_credential(&meta.account_id, &new_json)?;
                rescued = true;
            }

            if is_active {
                let global_path = platform.paths().codex_auth;
                if let Ok(g_raw) = fs::read_to_string(&global_path) {
                    if let Ok(g_json) = serde_json::from_str::<Value>(&g_raw) {
                        let id_tok = g_json
                            .get("tokens")
                            .and_then(|t| t.get("id_token"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let info = extract_openai_jwt_info(id_tok);
                        let email_ok = info
                            .email
                            .as_deref()
                            .map(|e| e.trim().eq_ignore_ascii_case(meta.email.trim()))
                            .unwrap_or(false);
                        if email_ok && new_fresh > codex_auth_freshness(&g_json) {
                            let pretty = serde_json::to_string_pretty(&new_json)?;
                            atomic_write_secret(&global_path, &pretty)?;
                            rescued = true;
                        }
                    }
                }
            }
            Ok(rescued)
        }
        Provider::Claude => {
            let cfg_dir = dir.join("claude-config");
            let scoped_svc = platform.claude_keychain_service(Some(&cfg_dir));
            let acct = platform.claude_keychain_account();
            let Some(new_raw) = platform.keychain_read(&scoped_svc, &acct)? else {
                return Ok(false);
            };
            let Ok(new_oauth) = serde_json::from_str::<Value>(&new_raw) else {
                return Ok(false);
            };
            let new_fresh = claude_cred_freshness(&new_oauth);
            let mut rescued = false;

            let vault_cred = store.read_claude_credential(platform, &meta.account_id).ok();
            let vault_fresh = vault_cred
                .as_ref()
                .map(|v| claude_cred_freshness(&v.oauth_json));
            if vault_fresh.map(|vf| new_fresh > vf).unwrap_or(true) {
                let updated = ClaudeVaultCredential {
                    oauth_json: new_oauth.clone(),
                    oauth_account: vault_cred.and_then(|v| v.oauth_account),
                };
                store.write_claude_credential(platform, &meta.account_id, &updated)?;
                rescued = true;
            }

            if is_active {
                if let Ok(Some((g_cred, email_opt, _))) = read_global_claude_credential(platform) {
                    let email_ok = email_opt
                        .as_deref()
                        .map(|e| e.trim().eq_ignore_ascii_case(meta.email.trim()))
                        .unwrap_or(true);
                    if email_ok && new_fresh > claude_cred_freshness(&g_cred.oauth_json) {
                        let global_svc = platform.claude_keychain_service(None);
                        platform.keychain_write(&global_svc, &acct, &new_raw)?;
                        rescued = true;
                    }
                }
            }
            Ok(rescued)
        }
        Provider::Agy => {
            let tok_path = dir.join("home/.gemini/antigravity-cli/antigravity-oauth-token");
            let Ok(raw) = fs::read_to_string(&tok_path) else {
                return Ok(false);
            };
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok(false);
            }
            let email_ok = serde_json::from_str::<Value>(trimmed)
                .ok()
                .map(|v| {
                    v.get("id_token_email")
                        .and_then(Value::as_str)
                        .map(|e| e.trim().eq_ignore_ascii_case(meta.email.trim()))
                        .unwrap_or(true)
                })
                .unwrap_or(false);
            if !email_ok {
                return Ok(false);
            }
            let new_fresh = agy_cred_freshness(trimmed);
            let vault_fresh = store
                .read_agy_credential(platform, &meta.account_id)
                .ok()
                .map(|v| agy_cred_freshness(&v.keychain_json));
            if vault_fresh.map(|vf| new_fresh > vf).unwrap_or(true) {
                store.write_agy_credential(
                    platform,
                    &meta.account_id,
                    &AgyVaultCredential {
                        keychain_json: trimmed.to_string(),
                        cli_file_json: Some(trimmed.to_string()),
                    },
                )?;
                return Ok(true);
            }
            Ok(false)
        }
    }
}

/// 启动自检：扫描残留的 `tmp/wake-*` 沙盒，先按新鲜度抢救可能已刷新的凭证，再清理目录与临时钥匙串。
pub fn recover_and_cleanup_sandboxes(store: &VaultStore, platform: &dyn PlatformAdapter) {
    let Ok(tmp_root) = store.tmp_work_dir() else {
        return;
    };
    let Ok(entries) = fs::read_dir(&tmp_root) else {
        return;
    };
    let now = Utc::now();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.starts_with("wake-") {
            continue;
        }
        let meta = fs::read_to_string(path.join("meta.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<SandboxMeta>(&s).ok());
        let Some(meta) = meta else {
            delete_sandbox_artifacts(&path, platform);
            continue;
        };

        match rescue_sandbox_dir(store, platform, &path, &meta) {
            Ok(rescued) => {
                if rescued {
                    println!(
                        "[quiver] 已从残留沙盒抢救 {} 账号 ({}) 的最新凭证",
                        meta.provider.display_name(),
                        meta.email
                    );
                }
                delete_sandbox_artifacts(&path, platform);
            }
            Err(err) => {
                let expired = DateTime::parse_from_rfc3339(meta.created_at.trim())
                    .ok()
                    .map(|dt| now.signed_duration_since(dt.with_timezone(&Utc)) > ChronoDuration::days(7))
                    .unwrap_or(false);
                if expired {
                    println!(
                        "[quiver] 残留沙盒已超过 7 天且恢复失败（{}），已强制清理",
                        err.safe_message()
                    );
                    delete_sandbox_artifacts(&path, platform);
                } else {
                    println!(
                        "[quiver] 抢救残留沙盒 ({}) 凭证失败，已保留待下次启动重试: {}",
                        meta.email,
                        err.safe_message()
                    );
                }
            }
        }
    }
}

/// 在一次性无痕沙盒中执行查额度或唤醒操作；结束或异常时通过 Drop 彻底删除沙盒（写回失败或 panic 时保留待下次启动抢救）。
pub fn run_sandboxed(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    account: &AccountRecord,
    action: &SandboxAction,
) -> QuiverResult<SandboxOutcome> {
    match account.provider {
        Provider::Codex => run_codex_sandboxed(store, platform, account, action),
        Provider::Claude => run_claude_sandboxed(store, platform, account, action),
        Provider::Agy => run_agy_sandboxed(store, platform, account, action),
    }
}

fn finalize_sandbox_result(
    sandbox: &mut Sandbox<'_>,
    cli_result: QuiverResult<QuotaSnapshot>,
    mut warnings: Vec<String>,
    wb_result: QuiverResult<Vec<String>>,
) -> QuiverResult<SandboxOutcome> {
    let wb_note = match wb_result {
        Ok(wb_warnings) => {
            sandbox.keep = false;
            warnings.extend(wb_warnings);
            None
        }
        Err(wb_err) => {
            let note = format!(
                "凭证写回失败，已保留沙盒，下次启动自动恢复：{}",
                wb_err.safe_message()
            );
            warnings.push(note.clone());
            Some(note)
        }
    };

    match cli_result {
        Ok(snapshot) => Ok(SandboxOutcome { snapshot, warnings }),
        Err(cli_err) => {
            if let Some(note) = wb_note {
                Err(QuiverError::Cli(format!(
                    "{}；{}",
                    cli_err.safe_message(),
                    note
                )))
            } else {
                Err(cli_err)
            }
        }
    }
}

fn run_codex_sandboxed(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    account: &AccountRecord,
    action: &SandboxAction,
) -> QuiverResult<SandboxOutcome> {
    let bin = platform
        .resolve_cli(Provider::Codex)
        .ok_or_else(|| QuiverError::Cli("未检测到本机 codex 官方 CLI".to_string()))?;

    let mut sandbox = Sandbox::create(store, platform, account)?;
    let home = sandbox.dir.join("codex-home");
    ensure_private_dir(&home)?;

    let global_path = platform.paths().codex_auth;
    let mut global_original_raw: Option<String> = None;
    let source_json: Value = if account.is_active {
        let mut from_global: Option<Value> = None;
        if let Ok(raw) = fs::read_to_string(&global_path) {
            if let Ok(parsed) = serde_json::from_str::<Value>(&raw) {
                let id_token = parsed
                    .get("tokens")
                    .and_then(|t| t.get("id_token"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let info = extract_openai_jwt_info(id_token);
                let email_ok = info
                    .email
                    .as_deref()
                    .map(|e| e.trim().eq_ignore_ascii_case(account.email.trim()))
                    .unwrap_or(false);
                if email_ok {
                    global_original_raw = Some(raw);
                    from_global = Some(parsed);
                }
            }
        }
        match from_global {
            Some(v) => v,
            None => store.read_codex_credential(&account.id)?,
        }
    } else {
        store.read_codex_credential(&account.id)?
    };

    // 激活账号过期预检：临近刷新时避让运行中的客户端；若已过期 >15 分钟且仅剩空闲桌面端则放行代刷
    if account.is_active && global_original_raw.is_some() {
        let proximity = codex_refresh_proximity(&source_json, Utc::now());
        if proximity != RefreshProximity::Fresh {
            let conflict = check_switch_conflicts(platform, Provider::Codex)?;
            let has_any = !conflict.processes.is_empty();
            let has_active_cli_or_session = conflict.requires_confirmation();
            if let Some(msg) =
                decide_codex_deferral(proximity, has_any, has_active_cli_or_session)
            {
                return Err(QuiverError::Deferred(msg.to_string()));
            }
        }
    }

    let home_auth = home.join("auth.json");
    atomic_write_secret(&home_auth, &serde_json::to_string_pretty(&source_json)?)?;

    let install_id = stable_install_id(store, platform, Provider::Codex);
    let install_id_path = home.join("installation_id");
    atomic_write_secret(&install_id_path, &install_id)?;

    let home_str = home.to_string_lossy().to_string();
    let is_wake = matches!(action, SandboxAction::Wake { .. });

    // 执行 CLI 前置 keep=true：任何错误或 panic 都不会提前销毁可能已刷新的凭证
    sandbox.keep = true;

    let cli_result: QuiverResult<QuotaSnapshot> = (|| {
        if let SandboxAction::Wake { model, .. } = action {
            let mut args: Vec<&str> = vec![
                "exec",
                "--json",
                "--skip-git-repo-check",
                "--ephemeral",
                "-s",
                "read-only",
            ];
            let trimmed_model = model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(m) = trimmed_model {
                args.push("-m");
                args.push(m);
            }
            args.push("-c");
            args.push("cli_auth_credentials_store=\"file\"");
            args.push("hi");

            let out = run_cli_command_ex(
                &bin,
                &args,
                &[("CODEX_HOME", &home_str)],
                &[],
                Some(&sandbox.work_dir),
                Duration::from_secs(180),
            )?;

            if out.status_code != 0 {
                let detail = if !out.stderr.trim().is_empty() {
                    out.stderr.trim()
                } else {
                    out.stdout.trim()
                };
                return Err(QuiverError::Cli(format!(
                    "codex exec 唤醒失败 (exit {}): {}",
                    out.status_code,
                    redact_secrets(detail)
                )));
            }
        }

        let mut snap = query_codex_quota_at(&bin, Some(&home), &sandbox.work_dir)?;
        if is_wake {
            snap.last_wake_at = Some(Utc::now().to_rfc3339());
        }
        Ok(snap)
    })();

    let mut warnings = Vec::new();
    let after_id = fs::read_to_string(&install_id_path)
        .ok()
        .map(|s| s.trim().to_string());
    if after_id.as_deref() != Some(install_id.as_str()) {
        warnings.push("CLI 重新生成了设备标识".to_string());
    }

    let wb_result: QuiverResult<Vec<String>> = (|| {
        let mut wb_warnings = Vec::new();
        if let Ok(new_raw) = fs::read_to_string(&home_auth) {
            if let Ok(new_json) = serde_json::from_str::<Value>(&new_raw) {
                if new_json != source_json {
                    store.write_codex_credential(&account.id, &new_json)?;
                    if account.is_active {
                        if let Some(ref orig_raw) = global_original_raw {
                            let cur_global = fs::read_to_string(&global_path).ok();
                            if cur_global.as_deref() == Some(orig_raw.as_str()) {
                                let pretty = serde_json::to_string_pretty(&new_json)?;
                                atomic_write_secret(&global_path, &pretty)?;
                            } else {
                                wb_warnings.push(
                                    "全局 auth.json 在唤醒期间被其他程序更新，未覆盖".to_string(),
                                );
                            }
                        }
                    }
                }
            }
        }
        Ok(wb_warnings)
    })();

    finalize_sandbox_result(&mut sandbox, cli_result, warnings, wb_result)
}

fn run_claude_sandboxed(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    account: &AccountRecord,
    action: &SandboxAction,
) -> QuiverResult<SandboxOutcome> {
    let bin = platform
        .resolve_cli(Provider::Claude)
        .ok_or_else(|| QuiverError::Cli("未检测到本机 claude 官方 CLI".to_string()))?;

    let mut sandbox = Sandbox::create(store, platform, account)?;
    let cfg = sandbox.dir.join("claude-config");
    ensure_private_dir(&cfg)?;

    let global_svc = platform.claude_keychain_service(None);
    let acct = platform.claude_keychain_account();
    let mut global_kc_orig: Option<String> = None;

    let cred: ClaudeVaultCredential = if account.is_active {
        let mut from_global: Option<ClaudeVaultCredential> = None;
        if let Ok(Some((g_cred, email_opt, _))) = read_global_claude_credential(platform) {
            let email_ok = email_opt
                .as_deref()
                .map(|e| e.trim().eq_ignore_ascii_case(account.email.trim()))
                .unwrap_or(true);
            if email_ok {
                global_kc_orig = platform.keychain_read(&global_svc, &acct).ok().flatten();
                from_global = Some(g_cred);
            }
        }
        match from_global {
            Some(c) => c,
            None => store.read_claude_credential(platform, &account.id)?,
        }
    } else {
        store.read_claude_credential(platform, &account.id)?
    };

    // 激活账号过期预检：仅当真实 `claude` CLI 进程在运行时避让（`Claude.app` 桌面端不使用该钥匙串）
    if account.is_active && global_kc_orig.is_some() {
        let proximity = claude_refresh_proximity(&cred.oauth_json, Utc::now());
        if proximity != RefreshProximity::Fresh {
            let processes = platform.detect_provider_processes(Provider::Claude)?;
            let has_claude_cli = processes.iter().any(|p| !p.is_desktop_app);
            if let Some(msg) = decide_claude_deferral(proximity, has_claude_cli) {
                return Err(QuiverError::Deferred(msg.to_string()));
            }
        }
    }

    let install_id = stable_install_id(store, platform, Provider::Claude);
    let claude_json_path = cfg.join(".claude.json");
    let mut claude_doc = json!({
        "hasCompletedOnboarding": true,
        "machineID": install_id,
    });
    if let (Some(obj), Some(oa)) = (claude_doc.as_object_mut(), &cred.oauth_account) {
        obj.insert("oauthAccount".to_string(), oa.clone());
    }
    atomic_write_secret(
        &claude_json_path,
        &serde_json::to_string_pretty(&claude_doc)?,
    )?;

    let scoped_svc = platform.claude_keychain_service(Some(&cfg));
    let oauth_compact = serde_json::to_string(&cred.oauth_json)?;
    platform.keychain_write(&scoped_svc, &acct, &oauth_compact)?;
    sandbox.claude_kc = Some((scoped_svc.clone(), acct.clone()));

    let cfg_str = cfg.to_string_lossy().trim_end_matches('/').to_string();

    sandbox.keep = true;

    let cli_result: QuiverResult<QuotaSnapshot> = (|| match action {
        SandboxAction::Query => query_claude_quota_at(&bin, Some(&cfg), &sandbox.work_dir),
        SandboxAction::Wake { model, .. } => {
            let target_model = model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("haiku");
            let out = run_cli_command_ex(
                &bin,
                &[
                    "-p",
                    "hi",
                    "--output-format",
                    "json",
                    "--model",
                    target_model,
                ],
                &[("CLAUDE_CONFIG_DIR", &cfg_str)],
                &[],
                Some(&sandbox.work_dir),
                Duration::from_secs(120),
            )?;

            if out.status_code != 0 {
                let detail = if !out.stderr.trim().is_empty() {
                    out.stderr.trim()
                } else {
                    out.stdout.trim()
                };
                return Err(QuiverError::Cli(format!(
                    "claude 唤醒失败 (exit {}): {}",
                    out.status_code,
                    redact_secrets(detail)
                )));
            }

            let now = Utc::now().to_rfc3339();
            if let Some(windows) = parse_claude_print_rate_limits(&out.stdout) {
                Ok(QuotaSnapshot {
                    windows,
                    pools: Vec::new(),
                    plan: account.plan_type.clone(),
                    queried_at: now.clone(),
                    last_wake_at: Some(now),
                    error: None,
                })
            } else {
                let mut queried = query_claude_quota_at(&bin, Some(&cfg), &sandbox.work_dir)?;
                queried.last_wake_at = Some(now);
                Ok(queried)
            }
        }
    })();

    let mut warnings = Vec::new();
    let after_id = fs::read_to_string(&claude_json_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| {
            v.get("machineID")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string())
        });
    if after_id.as_deref() != Some(install_id.as_str()) {
        warnings.push("CLI 重新生成了设备标识".to_string());
    }

    let wb_result: QuiverResult<Vec<String>> = (|| {
        let mut wb_warnings = Vec::new();
        if let Some(new_raw) = platform.keychain_read(&scoped_svc, &acct)? {
            if new_raw != oauth_compact {
                let new_oauth = serde_json::from_str::<Value>(&new_raw)?;
                let updated = ClaudeVaultCredential {
                    oauth_json: new_oauth,
                    oauth_account: cred.oauth_account.clone(),
                };
                store.write_claude_credential(platform, &account.id, &updated)?;
                if account.is_active {
                    if let Some(ref orig_global) = global_kc_orig {
                        let cur_global = platform.keychain_read(&global_svc, &acct)?;
                        if cur_global.as_deref() == Some(orig_global.as_str()) {
                            platform.keychain_write(&global_svc, &acct, &new_raw)?;
                        } else {
                            wb_warnings.push(
                                "全局 Claude 钥匙串凭证在唤醒期间被其他程序更新，未覆盖"
                                    .to_string(),
                            );
                        }
                    }
                }
            }
        }
        Ok(wb_warnings)
    })();

    finalize_sandbox_result(&mut sandbox, cli_result, warnings, wb_result)
}

fn prepare_agy_sandbox<'a>(
    store: &VaultStore,
    platform: &'a dyn PlatformAdapter,
    account: &AccountRecord,
) -> QuiverResult<(Sandbox<'a>, PathBuf, PathBuf, String, PathBuf, String)> {
    let sandbox = Sandbox::create(store, platform, account)?;
    let home = sandbox.dir.join("home");
    let cli_dir = home.join(".gemini/antigravity-cli");
    ensure_private_dir(&home)?;
    ensure_private_dir(&home.join(".gemini"))?;
    ensure_private_dir(&cli_dir)?;

    let vault_cred_opt = store.read_agy_credential(platform, &account.id).ok();
    let global_cred_opt: Option<AgyVaultCredential> = if account.is_active {
        read_global_agy_credential(platform)
            .ok()
            .flatten()
            .and_then(|(g_cred, email_opt)| {
                let email_ok = email_opt
                    .as_deref()
                    .map(|e| e.trim().eq_ignore_ascii_case(account.email.trim()))
                    .unwrap_or(false);
                if email_ok {
                    Some(g_cred)
                } else {
                    None
                }
            })
    } else {
        None
    };

    let fallback_cred = match (&global_cred_opt, &vault_cred_opt) {
        (Some(g), _) => g.clone(),
        (None, Some(v)) => v.clone(),
        (None, None) => store.read_agy_credential(platform, &account.id)?,
    };

    let candidates: Vec<Option<&str>> = if account.is_active {
        vec![
            global_cred_opt
                .as_ref()
                .and_then(|c| c.cli_file_json.as_deref()),
            global_cred_opt.as_ref().map(|c| c.keychain_json.as_str()),
            vault_cred_opt
                .as_ref()
                .and_then(|c| c.cli_file_json.as_deref()),
            vault_cred_opt.as_ref().map(|c| c.keychain_json.as_str()),
        ]
    } else {
        vec![
            vault_cred_opt
                .as_ref()
                .and_then(|c| c.cli_file_json.as_deref()),
            vault_cred_opt.as_ref().map(|c| c.keychain_json.as_str()),
        ]
    };

    let token_orig = select_best_agy_token_json(&candidates, &account.email).unwrap_or_else(|| {
        fallback_cred
            .cli_file_json
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| fallback_cred.keychain_json.clone())
    });
    let token_path = cli_dir.join("antigravity-oauth-token");
    atomic_write_secret(&token_path, &token_orig)?;

    let install_id = stable_install_id(store, platform, Provider::Agy);
    let install_id_path = cli_dir.join("installation_id");
    atomic_write_secret(&install_id_path, &install_id)?;

    Ok((sandbox, home, token_path, token_orig, install_id_path, install_id))
}

pub fn resolve_agy_model(store: &VaultStore, pool: &str, explicit: Option<&str>) -> String {
    if let Some(m) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return m.to_string();
    }
    let is_gemini = pool.eq_ignore_ascii_case("gemini");
    if let Ok(Some(cache)) = load_agy_models_cache(store) {
        if let Some(opt) = cache.models.iter().find(|m| {
            let matches_pool = if is_gemini {
                m.id.starts_with("gemini-")
            } else {
                !m.id.starts_with("gemini-")
            };
            matches_pool && m.id.ends_with("-low")
        }) {
            return opt.id.clone();
        }
        if let Some(opt) = cache.models.iter().find(|m| {
            if is_gemini {
                m.id.starts_with("gemini-")
            } else {
                !m.id.starts_with("gemini-")
            }
        }) {
            return opt.id.clone();
        }
    }
    if is_gemini {
        "gemini-helium-low".to_string()
    } else {
        "claude-sonnet-5-5-low".to_string()
    }
}

fn run_agy_sandboxed(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    account: &AccountRecord,
    action: &SandboxAction,
) -> QuiverResult<SandboxOutcome> {
    let bin = platform
        .resolve_cli(Provider::Agy)
        .ok_or_else(|| QuiverError::Cli("未检测到本机 agy 官方 CLI".to_string()))?;

    let (mut sandbox, home, token_path, token_orig, install_id_path, install_id) =
        prepare_agy_sandbox(store, platform, account)?;
    let home_str = home.to_string_lossy().to_string();
    let tmp_str = sandbox.tmp_dir.to_string_lossy().to_string();
    let envs = [
        ("HOME", home_str.as_str()),
        ("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "true"),
        ("AGY_CLI_DISABLE_AUTO_UPDATE", "1"),
        ("AGY_CLI_NONINTERACTIVE_HEADLESS", "1"),
        ("TMPDIR", tmp_str.as_str()),
    ];

    sandbox.keep = true;

    let cli_result: QuiverResult<QuotaSnapshot> = (|| {
        // 校验沙盒登录身份，杜绝错用其他账号凭证
        let status_out = run_cli_command_ex(
            &bin,
            &["login", "--status"],
            &envs,
            AGY_REMOVE_ENVS,
            Some(&sandbox.work_dir),
            Duration::from_secs(15),
        )?;
        if status_out.status_code != 0 {
            let detail = if !status_out.stderr.trim().is_empty() {
                status_out.stderr.trim()
            } else {
                status_out.stdout.trim()
            };
            return Err(QuiverError::Cli(format!(
                "agy 沙盒身份校验失败: {}",
                redact_secrets(detail)
            )));
        }
        let logged_email = parse_agy_login_status(&status_out.stdout);
        let matches_account = logged_email
            .as_deref()
            .map(|e| e.trim().eq_ignore_ascii_case(account.email.trim()))
            .unwrap_or(false);
        if !matches_account {
            return Err(QuiverError::Cli("沙盒凭证与账号不一致".to_string()));
        }

        let is_wake = matches!(action, SandboxAction::Wake { .. });
        if let SandboxAction::Wake { model, agy_pool } = action {
            let pool = agy_pool.as_deref().unwrap_or("gemini");
            let resolved_model = resolve_agy_model(store, pool, model.as_deref());
            let wake_out = run_cli_command_ex(
                &bin,
                &[
                    "-p",
                    "hi",
                    "--model",
                    &resolved_model,
                    "--output-format",
                    "json",
                    "--print-timeout",
                    "120s",
                    "--no-server",
                    "--disable-slash-commands",
                ],
                &envs,
                AGY_REMOVE_ENVS,
                Some(&sandbox.work_dir),
                Duration::from_secs(135),
            )?;
            if wake_out.status_code != 0 {
                let detail = if !wake_out.stderr.trim().is_empty() {
                    wake_out.stderr.trim()
                } else {
                    wake_out.stdout.trim()
                };
                return Err(QuiverError::Cli(format!(
                    "agy 唤醒模型 ({resolved_model}) 失败: {}",
                    redact_secrets(detail)
                )));
            }
        }

        let usage_out = run_cli_command_ex(
            &bin,
            &["usage", "--json"],
            &envs,
            AGY_REMOVE_ENVS,
            Some(&sandbox.work_dir),
            Duration::from_secs(30),
        )?;
        if usage_out.status_code != 0 {
            let detail = if !usage_out.stderr.trim().is_empty() {
                usage_out.stderr.trim()
            } else {
                usage_out.stdout.trim()
            };
            return Err(QuiverError::Cli(format!(
                "agy usage 执行失败: {}",
                redact_secrets(detail)
            )));
        }

        let mut snap = parse_agy_usage_json(&usage_out.stdout)?;
        if is_wake {
            snap.last_wake_at = Some(Utc::now().to_rfc3339());
        }
        Ok(snap)
    })();

    let mut warnings = Vec::new();
    let after_id = fs::read_to_string(&install_id_path)
        .ok()
        .map(|s| s.trim().to_string());
    if after_id.as_deref() != Some(install_id.as_str()) {
        warnings.push("CLI 重新生成了设备标识".to_string());
    }

    // 写回可能已刷新的 token（不动全局钥匙串）
    let wb_result: QuiverResult<Vec<String>> = (|| {
        if let Ok(new_tok) = fs::read_to_string(&token_path) {
            let trimmed = new_tok.trim();
            if !trimmed.is_empty() && trimmed != token_orig.trim() {
                let email_ok = serde_json::from_str::<Value>(trimmed)
                    .ok()
                    .map(|v| {
                        v.get("id_token_email")
                            .and_then(Value::as_str)
                            .map(|e| e.trim().eq_ignore_ascii_case(account.email.trim()))
                            .unwrap_or(true)
                    })
                    .unwrap_or(false);
                if email_ok {
                    store.write_agy_credential(
                        platform,
                        &account.id,
                        &AgyVaultCredential {
                            keychain_json: trimmed.to_string(),
                            cli_file_json: Some(trimmed.to_string()),
                        },
                    )?;
                }
            }
        }
        Ok(Vec::new())
    })();

    finalize_sandbox_result(&mut sandbox, cli_result, warnings, wb_result)
}

/// 在沙盒中运行 `agy models` 获取模型列表。
pub fn agy_list_models_sandboxed(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    account: &AccountRecord,
) -> QuiverResult<Vec<WakeModelOption>> {
    let bin = platform
        .resolve_cli(Provider::Agy)
        .ok_or_else(|| QuiverError::Cli("未检测到本机 agy 官方 CLI".to_string()))?;

    let (sandbox, home, _token_path, _token_orig, _install_id_path, _install_id) =
        prepare_agy_sandbox(store, platform, account)?;
    let home_str = home.to_string_lossy().to_string();
    let tmp_str = sandbox.tmp_dir.to_string_lossy().to_string();
    let envs = [
        ("HOME", home_str.as_str()),
        ("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "true"),
        ("AGY_CLI_DISABLE_AUTO_UPDATE", "1"),
        ("AGY_CLI_NONINTERACTIVE_HEADLESS", "1"),
        ("TMPDIR", tmp_str.as_str()),
    ];

    let out = run_cli_command_ex(
        &bin,
        &["models"],
        &envs,
        AGY_REMOVE_ENVS,
        Some(&sandbox.work_dir),
        Duration::from_secs(30),
    )?;
    if out.status_code != 0 {
        let detail = if !out.stderr.trim().is_empty() {
            out.stderr.trim()
        } else {
            out.stdout.trim()
        };
        return Err(QuiverError::Cli(format!(
            "agy models 执行失败: {}",
            redact_secrets(detail)
        )));
    }

    let mut models = Vec::new();
    for line in out.stdout.lines() {
        let Some((id, label)) = line.split_once('\t') else {
            continue;
        };
        let id = id.trim();
        let label = label.trim();
        if !id.is_empty() {
            models.push(WakeModelOption {
                id: id.to_string(),
                label: if label.is_empty() {
                    id.to_string()
                } else {
                    label.to_string()
                },
            });
        }
    }
    Ok(models)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    fn make_jwt_with_exp(exp_secs: i64) -> String {
        let header = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"alg":"none"}"#);
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(format!(r#"{{"exp":{exp_secs}}}"#));
        format!("{header}.{payload}.sig")
    }

    #[test]
    fn test_codex_near_refresh() {
        let now = Utc::now();

        // 1. access_token exp < 15min -> Imminent / true
        let near_exp = json!({
            "tokens": { "access_token": make_jwt_with_exp((now + ChronoDuration::minutes(10)).timestamp()) },
            "last_refresh": (now - ChronoDuration::hours(1)).to_rfc3339(),
        });
        assert_eq!(codex_refresh_proximity(&near_exp, now), RefreshProximity::Imminent);
        assert!(codex_near_refresh(&near_exp, now));

        // 2. access_token has valid JWT exp (> 15min), even if last_refresh > 7d or > 8d -> Fresh / false
        //    （对齐官方 proactive_refresh_reason：有 JWT exp 时直接按 exp 返回，不看 last_refresh）
        let day_7_5_valid_jwt = json!({
            "tokens": { "access_token": make_jwt_with_exp((now + ChronoDuration::days(2)).timestamp()) },
            "last_refresh": (now - ChronoDuration::hours(180)).to_rfc3339(),
        });
        assert_eq!(codex_refresh_proximity(&day_7_5_valid_jwt, now), RefreshProximity::Fresh);
        assert!(!codex_near_refresh(&day_7_5_valid_jwt, now));

        // 3. access_token 无 JWT exp 时才走 last_refresh + 8d 兜底
        let opaque_7_5d = json!({
            "tokens": { "access_token": "opaque-token-without-jwt-exp" },
            "last_refresh": (now - ChronoDuration::hours(180)).to_rfc3339(),
        });
        assert_eq!(codex_refresh_proximity(&opaque_7_5d, now), RefreshProximity::Fresh);
        assert!(!codex_near_refresh(&opaque_7_5d, now));

        let opaque_near_8d = json!({
            "tokens": { "access_token": "opaque-token-without-jwt-exp" },
            "last_refresh": (now - ChronoDuration::days(8) + ChronoDuration::minutes(10)).to_rfc3339(),
        });
        assert_eq!(codex_refresh_proximity(&opaque_near_8d, now), RefreshProximity::Imminent);
        assert!(codex_near_refresh(&opaque_near_8d, now));

        // 4. access_token 已过期超过 15 分钟 -> StaleExpired / true
        let stale_exp = json!({
            "tokens": { "access_token": make_jwt_with_exp((now - ChronoDuration::minutes(30)).timestamp()) },
            "last_refresh": (now - ChronoDuration::days(10)).to_rfc3339(),
        });
        assert_eq!(codex_refresh_proximity(&stale_exp, now), RefreshProximity::StaleExpired);
        assert!(codex_near_refresh(&stale_exp, now));

        // 5. fields missing -> Fresh / false
        assert_eq!(codex_refresh_proximity(&json!({}), now), RefreshProximity::Fresh);
        assert!(!codex_near_refresh(&json!({}), now));
    }

    #[test]
    fn test_claude_near_refresh() {
        let now = Utc::now();

        // 1. expiresAt < 15min -> Imminent / true
        let near = json!({
            "claudeAiOauth": { "expiresAt": (now + ChronoDuration::minutes(10)).timestamp_millis() }
        });
        assert_eq!(claude_refresh_proximity(&near, now), RefreshProximity::Imminent);
        assert!(claude_near_refresh(&near, now));

        // 2. just expired (1 min ago) -> Imminent / true
        let just_expired = json!({
            "claudeAiOauth": { "expiresAt": (now - ChronoDuration::minutes(1)).timestamp_millis() }
        });
        assert_eq!(claude_refresh_proximity(&just_expired, now), RefreshProximity::Imminent);
        assert!(claude_near_refresh(&just_expired, now));

        // 3. expired > 15min -> StaleExpired / true
        let stale = json!({
            "claudeAiOauth": { "expiresAt": (now - ChronoDuration::hours(2)).timestamp_millis() }
        });
        assert_eq!(claude_refresh_proximity(&stale, now), RefreshProximity::StaleExpired);
        assert!(claude_near_refresh(&stale, now));

        // 4. fresh (> 15min) -> Fresh / false
        let fresh = json!({
            "claudeAiOauth": { "expiresAt": (now + ChronoDuration::hours(3)).timestamp_millis() }
        });
        assert_eq!(claude_refresh_proximity(&fresh, now), RefreshProximity::Fresh);
        assert!(!claude_near_refresh(&fresh, now));

        // 5. missing -> Fresh / false
        assert!(!claude_near_refresh(&json!({}), now));
    }

    #[test]
    fn test_deferral_decisions_and_agy_selection() {
        // Codex: 临界窗口内只要有任何进程都推迟；已过期 >15m 时空闲桌面端放行，有 CLI/活跃会话则提示过期文案
        assert_eq!(
            decide_codex_deferral(RefreshProximity::Imminent, true, false),
            Some(DEFERRED_MSG)
        );
        assert_eq!(
            decide_codex_deferral(RefreshProximity::StaleExpired, true, false),
            None
        );
        assert_eq!(
            decide_codex_deferral(RefreshProximity::StaleExpired, true, true),
            Some(DEFERRED_STALE_CLI_MSG)
        );
        assert_eq!(
            decide_codex_deferral(RefreshProximity::StaleExpired, false, false),
            None
        );

        // Claude: 只有桌面端 Claude.app（has_claude_cli = false）时不推迟；有真实 claude CLI 时按阶段推迟
        assert_eq!(
            decide_claude_deferral(RefreshProximity::Imminent, false),
            None
        );
        assert_eq!(
            decide_claude_deferral(RefreshProximity::StaleExpired, false),
            None
        );
        assert_eq!(
            decide_claude_deferral(RefreshProximity::Imminent, true),
            Some(DEFERRED_MSG)
        );
        assert_eq!(
            decide_claude_deferral(RefreshProximity::StaleExpired, true),
            Some(DEFERRED_STALE_CLI_MSG)
        );

        // Antigravity: 过滤掉邮箱不匹配的旧残留文件，选择 expiry 更新的一份
        let wrong_email_newer = r#"{"token":{"access_token":"a1","refresh_token":"r1","expiry":"2026-12-30T00:00:00Z"},"id_token_email":"other@gmail.com"}"#;
        let right_email_older = r#"{"token":{"access_token":"a2","refresh_token":"r2","expiry":"2026-12-23T10:00:00Z"},"id_token_email":"me@gmail.com"}"#;
        let right_email_newer = r#"{"token":{"access_token":"a3","refresh_token":"r3","expiry":"2026-12-23T12:00:00Z"},"id_token_email":"me@gmail.com"}"#;

        let chosen = select_best_agy_token_json(
            &[
                Some(wrong_email_newer),
                Some(right_email_older),
                Some(right_email_newer),
            ],
            "me@gmail.com",
        )
        .unwrap();
        assert_eq!(chosen, right_email_newer);
    }

    #[test]
    #[ignore]
    fn live_sandbox_probe() {
        let target = std::env::var("QUIVER_LIVE_PROBE").unwrap_or_default();
        let provider = match target.as_str() {
            "agy" => Provider::Agy,
            "codex" => Provider::Codex,
            other => panic!("请设置 QUIVER_LIVE_PROBE=agy|codex，当前值: {other}"),
        };
        let action_env = std::env::var("QUIVER_LIVE_PROBE_ACTION")
            .unwrap_or_else(|_| "wake".to_string());
        let account_email = std::env::var("QUIVER_LIVE_PROBE_ACCOUNT")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let platform = crate::platform::current();
        let store = VaultStore::open(platform.paths().app_data_dir).expect("open vault");
        let account = if let Some(ref em) = account_email {
            store
                .find_by_provider_email(provider, em)
                .expect("find_by_provider_email")
                .unwrap_or_else(|| panic!("no account found for {target} / {em}"))
        } else {
            store
                .find_active(provider)
                .expect("find_active")
                .expect("no active account for provider")
        };

        let is_query = action_env.eq_ignore_ascii_case("query");
        let action = if is_query {
            SandboxAction::Query
        } else {
            match provider {
                Provider::Agy => SandboxAction::Wake {
                    model: Some("gemini-helium-low".to_string()),
                    agy_pool: Some("gemini".to_string()),
                },
                Provider::Codex => SandboxAction::Wake {
                    model: None,
                    agy_pool: None,
                },
                Provider::Claude => unreachable!(),
            }
        };

        let outcome = run_sandboxed(&store, platform.as_ref(), &account, &action)
            .expect("run_sandboxed");
        println!(
            "LIVE_PROBE_OK provider={} action={} email={} active={} warnings={:?} snapshot={}",
            provider.as_str(),
            if is_query { "query" } else { "wake" },
            account.email,
            account.is_active,
            outcome.warnings,
            serde_json::to_string(&outcome.snapshot).unwrap()
        );
        if !is_query {
            assert!(outcome.snapshot.last_wake_at.is_some());
        }
    }
}

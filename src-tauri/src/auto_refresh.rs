use crate::error::QuiverError;
use crate::models::{AccountRecord, AutoRefreshSettings, Provider};
use crate::wake::engine::{parse_rfc3339_utc, WakeCtx};
use crate::wake::sandbox::{run_sandboxed, SandboxAction};
use chrono::{DateTime, Duration, Utc};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tauri::Emitter;
use tokio::sync::mpsc::{self, UnboundedSender};

/// 后手保护开关：当前 Antigravity 支持无痕文件沙盒（`AGY_CLI_FORCE_FILE_TOKEN_STORAGE`）。
/// 若未来官方取消沙盒、只能靠轮流切换主账号查询，只需将此开关置为 `false`，
/// Antigravity 后台自动刷新会自动停用，绝不会在用户使用电脑时切走当前激活账号。
pub const AGY_SANDBOX_QUERY_ENABLED: bool = true;

pub const STARTUP_GRACE_SECS: i64 = 12;
pub const STAGGER_STEP_SECS: i64 = 15;
pub const MAX_INITIAL_STAGGER_SECS: i64 = 180;
pub const INTER_JOB_GAP_SECS: u64 = 3;
pub const IN_FLIGHT_RETRY_SECS: i64 = 60;
pub const DEFERRED_RETRY_SECS: i64 = 300;
pub const TRANSIENT_FIRST_RETRY_MAX_SECS: i64 = 300;
const IDLE_POLL_MS: u64 = 30_000;

#[derive(Debug, Clone, Copy)]
pub enum AutoRefreshEvent {
    SettingsChanged,
    Nudge,
}

#[derive(Clone)]
pub struct AutoRefreshHandle {
    tx: UnboundedSender<AutoRefreshEvent>,
}

impl AutoRefreshHandle {
    pub fn settings_changed(&self) {
        let _ = self.tx.send(AutoRefreshEvent::SettingsChanged);
    }

    pub fn nudge(&self) {
        let _ = self.tx.send(AutoRefreshEvent::Nudge);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountFingerprint {
    pub updated_at: String,
    pub renewed_at: Option<String>,
    pub is_active: bool,
}

impl AccountFingerprint {
    pub fn from_account(acc: &AccountRecord) -> Self {
        Self {
            updated_at: acc.updated_at.clone(),
            renewed_at: acc.renewed_at.clone(),
            is_active: acc.is_active,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AccountRefreshState {
    pub provider: Provider,
    pub is_active: bool,
    pub effective_minutes: u32,
    pub next_due_at: DateTime<Utc>,
    pub paused_auth_fp: Option<AccountFingerprint>,
    pub consecutive_errors: u32,
}

/// 识别 401 / 未登录 / 凭证失效等确定性鉴权错误，命中后暂停该账号自动刷新，避免反复撞击服务器。
pub fn is_auth_failure_error(msg: &str) -> bool {
    let lower = msg.to_lowercase();
    lower.contains("401")
        || lower.contains("unauthorized")
        || lower.contains("unauthenticated")
        || lower.contains("invalid_grant")
        || lower.contains("invalid api key")
        || lower.contains("token_expired")
        || lower.contains("refresh_token")
        || lower.contains("not logged in")
        || lower.contains("please login")
        || lower.contains("run /login")
        || lower.contains("未登录")
        || lower.contains("凭证已失效")
        || lower.contains("沙盒身份校验失败")
        || lower.contains("沙盒凭证与账号不一致")
}

/// 纯函数：根据最新设置、CLI 可用性与账号快照，对账并错峰编排每个账号的下次自动刷新时刻。
pub fn reconcile_schedule(
    now: DateTime<Utc>,
    startup_at: DateTime<Utc>,
    settings: &AutoRefreshSettings,
    cli_available: &HashMap<Provider, bool>,
    agy_sandbox_enabled: bool,
    accounts: &[AccountRecord],
    states: &mut HashMap<String, AccountRefreshState>,
) {
    let valid_ids: HashSet<&str> = accounts.iter().map(|a| a.id.as_str()).collect();
    states.retain(|id, _| valid_ids.contains(id.as_str()));

    let earliest_allowed = startup_at + Duration::seconds(STARTUP_GRACE_SECS);
    let mut ordered: Vec<&AccountRecord> = accounts.iter().collect();
    // 当前激活账号优先排在前面，拿更靠前的初始错峰槽位
    ordered.sort_by(|a, b| {
        b.is_active
            .cmp(&a.is_active)
            .then_with(|| a.provider.as_str().cmp(b.provider.as_str()))
            .then_with(|| a.email.cmp(&b.email))
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut stale_slot: i64 = 0;

    for acc in ordered {
        if acc.provider == Provider::Agy && !agy_sandbox_enabled {
            states.remove(&acc.id);
            continue;
        }
        if !cli_available.get(&acc.provider).copied().unwrap_or(false) {
            states.remove(&acc.id);
            continue;
        }
        let Some(eff_mins) = settings
            .for_provider(acc.provider)
            .effective_minutes(acc.is_active)
        else {
            states.remove(&acc.id);
            continue;
        };

        let interval = Duration::minutes(eff_mins as i64);
        let snap_due = acc
            .quota_snapshot
            .as_ref()
            .and_then(|s| parse_rfc3339_utc(Some(&s.queried_at)))
            .map(|q| q + interval);
        let cur_fp = AccountFingerprint::from_account(acc);

        if let Some(st) = states.get_mut(&acc.id) {
            st.provider = acc.provider;
            st.is_active = acc.is_active;

            if st.paused_auth_fp.as_ref().is_some_and(|fp| fp != &cur_fp) {
                st.paused_auth_fp = None;
                st.consecutive_errors = 0;
            }

            if st.effective_minutes != eff_mins {
                st.effective_minutes = eff_mins;
                st.next_due_at = match snap_due {
                    Some(sd) if sd > now => sd.max(earliest_allowed),
                    _ => {
                        let off = Duration::seconds(
                            (stale_slot * STAGGER_STEP_SECS).min(MAX_INITIAL_STAGGER_SECS),
                        );
                        stale_slot += 1;
                        (now + off).max(earliest_allowed)
                    }
                };
            } else if let Some(sd) = snap_due {
                // 手动刷新或自动唤醒刚更新了快照，自动顺延本账号下次刷新时刻
                if sd > st.next_due_at {
                    st.next_due_at = sd;
                    st.consecutive_errors = 0;
                }
            }
        } else {
            let next_due_at = match snap_due {
                Some(sd) if sd > now => sd.max(earliest_allowed),
                _ => {
                    let off = Duration::seconds(
                        (stale_slot * STAGGER_STEP_SECS).min(MAX_INITIAL_STAGGER_SECS),
                    );
                    stale_slot += 1;
                    (now + off).max(earliest_allowed)
                }
            };
            states.insert(
                acc.id.clone(),
                AccountRefreshState {
                    provider: acc.provider,
                    is_active: acc.is_active,
                    effective_minutes: eff_mins,
                    next_due_at,
                    paused_auth_fp: None,
                    consecutive_errors: 0,
                },
            );
        }
    }
}

/// 纯函数：从已到期的未暂停账号中选出最多 1 个执行（当前激活账号优先，其次按最早到期时间）。
pub fn pick_next_due_account(
    now: DateTime<Utc>,
    states: &HashMap<String, AccountRefreshState>,
) -> Option<String> {
    states
        .iter()
        .filter(|(_, st)| st.paused_auth_fp.is_none() && st.next_due_at <= now)
        .min_by(|(id_a, a), (id_b, b)| {
            b.is_active
                .cmp(&a.is_active)
                .then_with(|| a.next_due_at.cmp(&b.next_due_at))
                .then_with(|| id_a.cmp(id_b))
        })
        .map(|(id, _)| id.clone())
}

fn compute_wait_ms(now: DateTime<Utc>, states: &HashMap<String, AccountRefreshState>) -> u64 {
    let earliest = states
        .values()
        .filter(|st| st.paused_auth_fp.is_none())
        .map(|st| st.next_due_at)
        .min();
    match earliest {
        None => IDLE_POLL_MS,
        Some(dt) if dt <= now => 500,
        Some(dt) => ((dt - now).num_milliseconds().max(500) as u64).min(IDLE_POLL_MS),
    }
}

fn clear_paused_for_changed_providers(
    prev: Option<&AutoRefreshSettings>,
    next: &AutoRefreshSettings,
    states: &mut HashMap<String, AccountRefreshState>,
) {
    let Some(prev) = prev else {
        return;
    };
    for provider in [Provider::Claude, Provider::Codex, Provider::Agy] {
        if prev.for_provider(provider) != next.for_provider(provider) {
            for st in states.values_mut() {
                if st.provider == provider {
                    st.paused_auth_fp = None;
                    st.consecutive_errors = 0;
                }
            }
        }
    }
}

pub fn spawn(ctx: WakeCtx) -> AutoRefreshHandle {
    let (tx, mut rx) = mpsc::unbounded_channel::<AutoRefreshEvent>();
    let startup_at = Utc::now();

    tauri::async_runtime::spawn(async move {
        let mut states: HashMap<String, AccountRefreshState> = HashMap::new();
        let mut last_settings: Option<AutoRefreshSettings> = None;

        loop {
            let store = Arc::clone(&ctx.store);
            let platform = Arc::clone(&ctx.platform);
            let snapshot_res = tokio::task::spawn_blocking(move || {
                let settings = store.get_auto_refresh_settings()?;
                let any_enabled = settings.claude.enabled
                    || settings.codex.enabled
                    || (settings.agy.enabled && AGY_SANDBOX_QUERY_ENABLED);
                if !any_enabled {
                    return Ok::<_, QuiverError>((settings, HashMap::new(), Vec::new()));
                }
                let mut cli_map = HashMap::new();
                for p in [Provider::Claude, Provider::Codex, Provider::Agy] {
                    let avail = if settings.for_provider(p).enabled {
                        platform.resolve_cli(p).is_some()
                    } else {
                        false
                    };
                    cli_map.insert(p, avail);
                }
                let accounts = store.list_accounts()?;
                Ok((settings, cli_map, accounts))
            })
            .await;

            let mut ran_job = false;

            if let Ok(Ok((settings, cli_map, accounts))) = snapshot_res {
                clear_paused_for_changed_providers(
                    last_settings.as_ref(),
                    &settings,
                    &mut states,
                );
                last_settings = Some(settings.clone());

                let now = Utc::now();
                reconcile_schedule(
                    now,
                    startup_at,
                    &settings,
                    &cli_map,
                    AGY_SANDBOX_QUERY_ENABLED,
                    &accounts,
                    &mut states,
                );

                if let Some(due_id) = pick_next_due_account(now, &states) {
                    ran_job = true;
                    run_single_auto_refresh(&ctx, &due_id, &mut states).await;
                }
            }

            if ran_job {
                // 单并发 + 间隔缓冲：即便刚从系统休眠恢复，也逐个错开平滑执行，绝不扎堆拉起进程
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_secs(INTER_JOB_GAP_SECS)) => {}
                    evt = rx.recv() => {
                        if evt.is_none() {
                            break;
                        }
                    }
                }
                continue;
            }

            let wait_ms = compute_wait_ms(Utc::now(), &states);
            tokio::select! {
                _ = tokio::time::sleep(std::time::Duration::from_millis(wait_ms)) => {}
                evt = rx.recv() => match evt {
                    Some(AutoRefreshEvent::SettingsChanged | AutoRefreshEvent::Nudge) => {
                        // 清空队列中同时到达的多余事件，合并为一次对账
                        while rx.try_recv().is_ok() {}
                    }
                    None => break,
                }
            }
        }
    });

    AutoRefreshHandle { tx }
}

async fn run_single_auto_refresh(
    ctx: &WakeCtx,
    account_id: &str,
    states: &mut HashMap<String, AccountRefreshState>,
) {
    let Some(_guard) = ctx.coord.try_begin(account_id) else {
        if let Some(st) = states.get_mut(account_id) {
            st.next_due_at = Utc::now() + Duration::seconds(IN_FLIGHT_RETRY_SECS);
        }
        return;
    };

    let provider = match states.get(account_id) {
        Some(st) => st.provider,
        None => return,
    };

    let sem = ctx.coord.semaphore(provider);
    let Ok(_permit) = sem.acquire_owned().await else {
        return;
    };

    let store = Arc::clone(&ctx.store);
    let platform = Arc::clone(&ctx.platform);
    let id_owned = account_id.to_string();

    let exec_res = tokio::task::spawn_blocking(move || {
        let acc = store.get_account(&id_owned)?;
        let outcome = run_sandboxed(&store, platform.as_ref(), &acc, &SandboxAction::Query);
        match outcome {
            Ok(out) => {
                let updated = store.save_quota_snapshot(&acc.id, &out.snapshot)?;
                Ok((acc, Ok((updated, out.warnings))))
            }
            Err(e) => Ok((acc, Err(e))),
        }
    })
    .await;

    let done_now = Utc::now();
    match exec_res {
        Ok(Ok((_acc, Ok((updated, warnings))))) => {
            for w in &warnings {
                println!(
                    "[quiver] 自动刷新 {} ({}) 警告: {}",
                    provider.display_name(),
                    updated.email,
                    w
                );
            }
            let _ = ctx.app.emit("account-updated", &updated);
            ctx.renewal.recheck(Some(provider));
            if let Some(st) = states.get_mut(account_id) {
                st.consecutive_errors = 0;
                st.paused_auth_fp = None;
                st.next_due_at = done_now + Duration::minutes(st.effective_minutes as i64);
            }
        }
        Ok(Ok((_acc, Err(QuiverError::Deferred(_))))) => {
            if let Some(st) = states.get_mut(account_id) {
                st.next_due_at = done_now + Duration::seconds(DEFERRED_RETRY_SECS);
            }
        }
        Ok(Ok((acc, Err(err)))) => {
            let safe_msg = err.safe_message();
            if let Some(st) = states.get_mut(account_id) {
                if is_auth_failure_error(&safe_msg) {
                    println!(
                        "[quiver] 自动刷新检测到 {} ({}) 登录失效，已暂停该号自动刷新直至凭证更新: {}",
                        provider.display_name(),
                        acc.email,
                        safe_msg
                    );
                    st.paused_auth_fp = Some(AccountFingerprint::from_account(&acc));
                } else {
                    st.consecutive_errors = st.consecutive_errors.saturating_add(1);
                    let full_secs = st.effective_minutes as i64 * 60;
                    let retry_secs = if st.consecutive_errors == 1 {
                        full_secs.min(TRANSIENT_FIRST_RETRY_MAX_SECS)
                    } else {
                        full_secs
                    };
                    st.next_due_at = done_now + Duration::seconds(retry_secs);
                    println!(
                        "[quiver] 自动刷新 {} ({}) 暂时失败，{} 秒后重试: {}",
                        provider.display_name(),
                        acc.email,
                        retry_secs,
                        safe_msg
                    );
                }
            }
        }
        Ok(Err(QuiverError::NotFound(_))) => {
            states.remove(account_id);
        }
        Ok(Err(_)) | Err(_) => {
            if let Some(st) = states.get_mut(account_id) {
                st.next_due_at = done_now + Duration::seconds(TRANSIENT_FIRST_RETRY_MAX_SECS);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{CredentialSource, ProviderAutoRefreshConfig, QuotaSnapshot};

    fn mk_acc(
        id: &str,
        provider: Provider,
        is_active: bool,
        updated_at: &str,
        queried_at: Option<DateTime<Utc>>,
    ) -> AccountRecord {
        AccountRecord {
            id: id.to_string(),
            provider,
            email: format!("{id}@example.com"),
            display_name: None,
            custom_label: None,
            plan_type: Some("plus".to_string()),
            plan_updated_at: None,
            source: CredentialSource::LocalCapture,
            login_method: None,
            is_active,
            created_at: updated_at.to_string(),
            updated_at: updated_at.to_string(),
            last_switched_at: None,
            quota_snapshot: queried_at.map(|dt| QuotaSnapshot {
                windows: Vec::new(),
                pools: Vec::new(),
                plan: None,
                queried_at: dt.to_rfc3339(),
                last_wake_at: None,
                error: None,
            }),
            renewed_at: None,
            renewal_estimated: false,
            renewal_status: None,
            renewal_checked_at: None,
            tags: Vec::new(),
        }
    }

    fn all_clis_ready() -> HashMap<Provider, bool> {
        HashMap::from([
            (Provider::Claude, true),
            (Provider::Codex, true),
            (Provider::Agy, true),
        ])
    }

    #[test]
    fn test_effective_minutes_combinations() {
        // 默认关闭
        let def = ProviderAutoRefreshConfig::default();
        assert_eq!(def.effective_minutes(true), None);
        assert_eq!(def.effective_minutes(false), None);

        // 开启默认：全部 15 分钟，当前在用 5 分钟
        let on = ProviderAutoRefreshConfig {
            enabled: true,
            interval_minutes: 15,
            active_interval_minutes: 5,
        };
        assert_eq!(on.effective_minutes(true), Some(5));
        assert_eq!(on.effective_minutes(false), Some(15));

        // 当前在用跟随全部（active = 0）
        let follow = ProviderAutoRefreshConfig {
            enabled: true,
            interval_minutes: 30,
            active_interval_minutes: 0,
        };
        assert_eq!(follow.effective_minutes(true), Some(30));
        assert_eq!(follow.effective_minutes(false), Some(30));

        // 仅刷当前在用账号（interval = 0, active = 5）
        let active_only = ProviderAutoRefreshConfig {
            enabled: true,
            interval_minutes: 0,
            active_interval_minutes: 5,
        };
        assert_eq!(active_only.effective_minutes(true), Some(5));
        assert_eq!(active_only.effective_minutes(false), None);
    }

    #[test]
    fn test_reconcile_stagger_priority_and_switch() {
        let startup = DateTime::parse_from_rfc3339("2026-12-22T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let now = startup + Duration::seconds(20);

        let mut settings = AutoRefreshSettings::default();
        settings.codex = ProviderAutoRefreshConfig {
            enabled: true,
            interval_minutes: 15,
            active_interval_minutes: 5,
        };

        // acc1 非激活（无快照），acc2 激活（无快照），acc3 非激活（2 分钟前刚查过）
        let mut accounts = vec![
            mk_acc("acc1", Provider::Codex, false, "2026-12-22T00:00:00Z", None),
            mk_acc("acc2", Provider::Codex, true, "2026-12-22T00:00:00Z", None),
            mk_acc(
                "acc3",
                Provider::Codex,
                false,
                "2026-12-22T00:00:00Z",
                Some(now - Duration::minutes(2)),
            ),
        ];

        let mut states = HashMap::new();
        reconcile_schedule(
            now,
            startup,
            &settings,
            &all_clis_ready(),
            true,
            &accounts,
            &mut states,
        );

        assert_eq!(states.len(), 3);
        // 激活账号 acc2 排第 0 个槽位（立即到期），且间隔为 5 分钟
        assert_eq!(states["acc2"].effective_minutes, 5);
        assert_eq!(states["acc2"].next_due_at, now);
        // 非激活账号 acc1 错开 15 秒，间隔 15 分钟
        assert_eq!(states["acc1"].effective_minutes, 15);
        assert_eq!(
            states["acc1"].next_due_at,
            now + Duration::seconds(STAGGER_STEP_SECS)
        );
        // acc3 2 分钟前刚查过，应在 queried_at + 15min = now + 13min
        assert_eq!(states["acc3"].next_due_at, now + Duration::minutes(13));

        // 挑选到期任务：只返回 acc2
        assert_eq!(pick_next_due_account(now, &states), Some("acc2".to_string()));

        // 切号：acc1 变成激活，acc2 变成非激活 -> 有效间隔立刻互换
        accounts[0].is_active = true;
        accounts[1].is_active = false;
        reconcile_schedule(
            now,
            startup,
            &settings,
            &all_clis_ready(),
            true,
            &accounts,
            &mut states,
        );
        assert_eq!(states["acc1"].effective_minutes, 5);
        assert_eq!(states["acc2"].effective_minutes, 15);
    }

    #[test]
    fn test_auth_failure_pause_and_recovery_plus_agy_guard() {
        assert!(is_auth_failure_error("Codex 返回错误: HTTP 401 unauthorized_unknown"));
        assert!(is_auth_failure_error("Claude 账号未登录或凭证已失效，请重新登录"));
        assert!(is_auth_failure_error("agy 沙盒身份校验失败: not logged in"));
        assert!(!is_auth_failure_error("codex app-server 读取额度失败: 超时或未收到响应"));

        let startup = DateTime::parse_from_rfc3339("2026-12-22T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let now = startup + Duration::seconds(30);

        let mut settings = AutoRefreshSettings::default();
        settings.codex.enabled = true;
        settings.agy.enabled = true;

        let mut accounts = vec![
            mk_acc("c1", Provider::Codex, true, "2026-12-22T00:00:00Z", None),
            mk_acc("a1", Provider::Agy, true, "2026-12-22T00:00:00Z", None),
        ];

        let mut states = HashMap::new();
        // 若未来 agy_sandbox_enabled = false，Antigravity 自动停刷，绝不进入调度表
        reconcile_schedule(
            now,
            startup,
            &settings,
            &all_clis_ready(),
            false,
            &accounts,
            &mut states,
        );
        assert!(states.contains_key("c1"));
        assert!(!states.contains_key("a1"));

        // 模拟 c1 遇到 401 被暂停
        states.get_mut("c1").unwrap().paused_auth_fp =
            Some(AccountFingerprint::from_account(&accounts[0]));
        assert_eq!(pick_next_due_account(now, &states), None);

        // 用户重新导入/同步了 c1（updated_at 变化） -> 自动解除暂停
        accounts[0].updated_at = "2026-12-22T00:05:00Z".to_string();
        reconcile_schedule(
            now,
            startup,
            &settings,
            &all_clis_ready(),
            false,
            &accounts,
            &mut states,
        );
        assert!(states["c1"].paused_auth_fp.is_none());
        assert_eq!(pick_next_due_account(now, &states), Some("c1".to_string()));
    }
}

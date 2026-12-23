use crate::error::QuiverError;
use crate::models::{AccountRecord, Provider, QuotaSnapshot, QuotaWindow};
use crate::platform::PlatformAdapter;
use crate::renewal::RenewalHandle;
use crate::vault::VaultStore;
use crate::wake::sandbox::{run_sandboxed, SandboxAction};
use crate::wake::types::{WakeHistoryEntry, WakeStateRow};
use chrono::{DateTime, Duration, Local, Utc};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter};
use tokio::sync::Semaphore;

pub struct WakeCoordinator {
    sems: HashMap<Provider, Arc<Semaphore>>,
    in_flight: Arc<Mutex<HashSet<String>>>,
}

pub struct InFlightGuard {
    account_id: String,
    in_flight: Arc<Mutex<HashSet<String>>>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut set) = self.in_flight.lock() {
            set.remove(&self.account_id);
        }
    }
}

impl WakeCoordinator {
    pub fn new() -> Self {
        let mut sems = HashMap::new();
        sems.insert(Provider::Codex, Arc::new(Semaphore::new(3)));
        sems.insert(Provider::Claude, Arc::new(Semaphore::new(2)));
        sems.insert(Provider::Agy, Arc::new(Semaphore::new(2)));
        Self {
            sems,
            in_flight: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    pub fn try_begin(&self, account_id: &str) -> Option<InFlightGuard> {
        let mut set = self.in_flight.lock().ok()?;
        if set.insert(account_id.to_string()) {
            Some(InFlightGuard {
                account_id: account_id.to_string(),
                in_flight: Arc::clone(&self.in_flight),
            })
        } else {
            None
        }
    }

    pub fn semaphore(&self, provider: Provider) -> Arc<Semaphore> {
        Arc::clone(self.sems.get(&provider).expect("provider semaphore"))
    }
}

#[derive(Clone)]
pub struct WakeCtx {
    pub app: AppHandle,
    pub store: Arc<VaultStore>,
    pub platform: Arc<dyn PlatformAdapter>,
    pub coord: Arc<WakeCoordinator>,
    pub renewal: RenewalHandle,
}

#[derive(Debug, Clone)]
pub struct ConfirmSpec {
    pub window: String,
    pub delay_minutes: u32,
    pub fallback_check_minutes: u32,
}

#[derive(Debug, Clone)]
pub struct WakeJob {
    pub provider: Provider,
    pub account_id: String,
    pub plan_id: Option<String>,
    pub plan_name: Option<String>,
    pub trigger: &'static str,
    pub model: Option<String>,
    pub agy_pool: Option<String>,
    pub confirm: Option<ConfirmSpec>,
}

pub fn window_duration(kind: &str) -> Duration {
    if kind == "7d" {
        Duration::days(7)
    } else {
        Duration::hours(5)
    }
}

const FULL_WINDOW_TOLERANCE_MIN: i64 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaResetDecision {
    Wake,
    SkipNoWindow,
    SkipRunning { reset_at: DateTime<Utc> },
    SkipRecentlyWoken,
    SkipUnknown,
}

pub fn parse_rfc3339_utc(s: Option<&str>) -> Option<DateTime<Utc>> {
    s.and_then(|v| DateTime::parse_from_rfc3339(v.trim()).ok())
        .map(|dt| dt.with_timezone(&Utc))
}

/// 纯函数：根据最新查询到的重置时间与本计划上次唤醒时间，判断倒计时是否未启动并决定是否唤醒。
/// 不读取 used_percent / remaining_percent。
pub fn decide_quota_reset(
    window: Option<&QuotaWindow>,
    last_wake_at: Option<DateTime<Utc>>,
    window_kind: &str,
    now: DateTime<Utc>,
) -> QuotaResetDecision {
    let Some(win) = window else {
        return QuotaResetDecision::SkipNoWindow;
    };
    let dur = window_duration(window_kind);
    let guard_dur = dur - Duration::minutes(10);
    if let Some(lw) = last_wake_at {
        if now.signed_duration_since(lw) < guard_dur {
            return QuotaResetDecision::SkipRecentlyWoken;
        }
    }

    if let Some(reset_at) = parse_rfc3339_utc(win.reset_at.as_deref()) {
        if reset_at <= now {
            return QuotaResetDecision::Wake;
        }
        let remaining = reset_at.signed_duration_since(now);
        if remaining >= dur - Duration::minutes(FULL_WINDOW_TOLERANCE_MIN) {
            return QuotaResetDecision::Wake;
        }
        return QuotaResetDecision::SkipRunning { reset_at };
    }

    let has_unparsed_text = win
        .reset_text
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    if has_unparsed_text {
        QuotaResetDecision::SkipUnknown
    } else {
        QuotaResetDecision::Wake
    }
}

pub fn find_window<'a>(
    snapshot: &'a QuotaSnapshot,
    provider: Provider,
    agy_pool: Option<&str>,
    window_kind: &str,
) -> Option<&'a QuotaWindow> {
    match provider {
        Provider::Agy => {
            let pool_id = agy_pool?;
            snapshot
                .pools
                .iter()
                .find(|p| p.id == pool_id)
                .and_then(|p| p.windows.iter().find(|w| w.window_kind == window_kind))
        }
        Provider::Codex | Provider::Claude => snapshot
            .windows
            .iter()
            .find(|w| w.window_kind == window_kind),
    }
}

fn compute_next_check_from_window(
    window: Option<&QuotaWindow>,
    confirm: &ConfirmSpec,
    now: DateTime<Utc>,
) -> DateTime<Utc> {
    if let Some(reset_dt) = window.and_then(|w| parse_rfc3339_utc(w.reset_at.as_deref())) {
        if reset_dt > now {
            return reset_dt + Duration::minutes(confirm.delay_minutes as i64);
        }
    }
    now + Duration::minutes(confirm.fallback_check_minutes as i64)
}

struct JobExecOutput {
    entry: WakeHistoryEntry,
    updated_account: Option<AccountRecord>,
    woke_ok: bool,
    emit_event: bool,
}

/// 执行单账号唤醒任务（带已获取的 `InFlightGuard`），返回写入历史后的记录与最新账号状态。
pub async fn execute_job(
    ctx: &WakeCtx,
    job: WakeJob,
    _guard: InFlightGuard,
) -> (WakeHistoryEntry, Option<AccountRecord>) {
    let sem = ctx.coord.semaphore(job.provider);
    let _permit = match sem.acquire_owned().await {
        Ok(p) => p,
        Err(_) => {
            let entry = WakeHistoryEntry {
                id: 0,
                at: Utc::now().to_rfc3339(),
                provider: job.provider,
                account_id: job.account_id,
                email: String::new(),
                plan_id: job.plan_id,
                plan_name: job.plan_name,
                trigger: job.trigger.to_string(),
                action: "wake".to_string(),
                model: job.model,
                agy_pool: job.agy_pool,
                ok: false,
                message: "并发控制异常".to_string(),
            };
            return (entry, None);
        }
    };

    let store = Arc::clone(&ctx.store);
    let platform = Arc::clone(&ctx.platform);
    let job_clone = job.clone();

    let output = tokio::task::spawn_blocking(move || run_job_blocking(&store, platform.as_ref(), &job_clone))
        .await
        .unwrap_or_else(|e| {
            let now = Utc::now().to_rfc3339();
            JobExecOutput {
                entry: WakeHistoryEntry {
                    id: 0,
                    at: now,
                    provider: job.provider,
                    account_id: job.account_id.clone(),
                    email: String::new(),
                    plan_id: job.plan_id.clone(),
                    plan_name: job.plan_name.clone(),
                    trigger: job.trigger.to_string(),
                    action: "wake".to_string(),
                    model: job.model.clone(),
                    agy_pool: job.agy_pool.clone(),
                    ok: false,
                    message: format!("唤醒任务线程异常: {e}"),
                },
                updated_account: None,
                woke_ok: false,
                emit_event: true,
            }
        });

    if let Some(ref acc) = output.updated_account {
        let _ = ctx.app.emit("account-updated", acc);
    }
    if output.emit_event {
        let _ = ctx.app.emit("wake-event", &output.entry);
    }
    if output.woke_ok {
        ctx.renewal.recheck(Some(job.provider));
    }
    (output.entry, output.updated_account)
}

fn handle_deferred_blocking(
    store: &VaultStore,
    account: &AccountRecord,
    job: &WakeJob,
    existing_state: Option<&WakeStateRow>,
    updated_account: Option<AccountRecord>,
    msg: String,
) -> JobExecOutput {
    let now = Utc::now();
    let now_iso = now.to_rfc3339();
    if let Some(ref pid) = job.plan_id {
        let prev_err = existing_state.and_then(|s| s.last_error.as_deref());
        let should_record = prev_err != Some(msg.as_str());
        let next_dt = now + Duration::minutes(5);
        let _ = store.upsert_wake_state(&WakeStateRow {
            plan_id: pid.clone(),
            account_id: account.id.clone(),
            next_check_at: Some(next_dt.to_rfc3339()),
            last_wake_at: existing_state.and_then(|s| s.last_wake_at.clone()),
            last_slot_at: existing_state.and_then(|s| s.last_slot_at.clone()),
            last_error: Some(msg.clone()),
        });
        let mut entry = WakeHistoryEntry {
            id: 0,
            at: now_iso,
            provider: account.provider,
            account_id: account.id.clone(),
            email: account.email.clone(),
            plan_id: job.plan_id.clone(),
            plan_name: job.plan_name.clone(),
            trigger: job.trigger.to_string(),
            action: "skip".to_string(),
            model: job.model.clone(),
            agy_pool: job.agy_pool.clone(),
            ok: true,
            message: msg,
        };
        if should_record {
            if let Ok(id) = store.insert_wake_history(&entry) {
                entry.id = id;
            }
        }
        JobExecOutput {
            entry,
            updated_account,
            woke_ok: false,
            emit_event: should_record,
        }
    } else {
        let mut entry = WakeHistoryEntry {
            id: 0,
            at: now_iso,
            provider: account.provider,
            account_id: account.id.clone(),
            email: account.email.clone(),
            plan_id: None,
            plan_name: None,
            trigger: job.trigger.to_string(),
            action: "skip".to_string(),
            model: job.model.clone(),
            agy_pool: job.agy_pool.clone(),
            ok: false,
            message: msg,
        };
        if let Ok(id) = store.insert_wake_history(&entry) {
            entry.id = id;
        }
        JobExecOutput {
            entry,
            updated_account,
            woke_ok: false,
            emit_event: true,
        }
    }
}

fn run_job_blocking(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    job: &WakeJob,
) -> JobExecOutput {
    let now = Utc::now();
    let now_iso = now.to_rfc3339();

    let account = match store.get_account(&job.account_id) {
        Ok(a) => a,
        Err(e) => {
            let msg = format!("读取账号失败: {}", e.safe_message());
            let mut entry = WakeHistoryEntry {
                id: 0,
                at: now_iso,
                provider: job.provider,
                account_id: job.account_id.clone(),
                email: String::new(),
                plan_id: job.plan_id.clone(),
                plan_name: job.plan_name.clone(),
                trigger: job.trigger.to_string(),
                action: "wake".to_string(),
                model: job.model.clone(),
                agy_pool: job.agy_pool.clone(),
                ok: false,
                message: msg,
            };
            if let Ok(id) = store.insert_wake_history(&entry) {
                entry.id = id;
            }
            return JobExecOutput {
                entry,
                updated_account: None,
                woke_ok: false,
                emit_event: true,
            };
        }
    };

    let existing_state = job
        .plan_id
        .as_deref()
        .and_then(|pid| store.get_wake_state(pid, &account.id).ok().flatten());

    let mut updated_account: Option<AccountRecord> = None;
    let mut warnings: Vec<String> = Vec::new();

    if let Some(ref confirm) = job.confirm {
        match run_sandboxed(store, platform, &account, &SandboxAction::Query) {
            Ok(query_out) => {
                warnings.extend(query_out.warnings);
                if let Ok(saved) = store.save_quota_snapshot(&account.id, &query_out.snapshot) {
                    updated_account = Some(saved);
                }
                let win = find_window(
                    &query_out.snapshot,
                    account.provider,
                    job.agy_pool.as_deref(),
                    &confirm.window,
                );
                let last_wake_dt = existing_state
                    .as_ref()
                    .and_then(|s| parse_rfc3339_utc(s.last_wake_at.as_deref()));
                let now_check = Utc::now();
                let skip_outcome: Option<(DateTime<Utc>, String)> =
                    match decide_quota_reset(win, last_wake_dt, &confirm.window, now_check) {
                        QuotaResetDecision::SkipNoWindow => Some((
                            now_check + Duration::hours(6),
                            "该账号没有所选额度窗口".to_string(),
                        )),
                        QuotaResetDecision::SkipRunning { reset_at } => {
                            let next_dt =
                                reset_at + Duration::minutes(confirm.delay_minutes as i64);
                            let local_str =
                                reset_at.with_timezone(&Local).format("%m-%d %H:%M");
                            Some((
                                next_dt,
                                format!("窗口倒计时进行中，将于 {local_str} 重置，届时再检查"),
                            ))
                        }
                        QuotaResetDecision::SkipRecentlyWoken => {
                            let dur = window_duration(&confirm.window);
                            let fallback_dt = now_check
                                + Duration::minutes(confirm.fallback_check_minutes as i64);
                            let next_dt = last_wake_dt
                                .map(|lw| {
                                    (lw + dur + Duration::minutes(confirm.delay_minutes as i64))
                                        .max(fallback_dt)
                                })
                                .unwrap_or(fallback_dt);
                            Some((
                                next_dt,
                                "本计划刚唤醒过该账号，等待当前周期结束".to_string(),
                            ))
                        }
                        QuotaResetDecision::SkipUnknown => {
                            let next_dt = now_check
                                + Duration::minutes(confirm.fallback_check_minutes as i64);
                            let txt = win
                                .and_then(|w| w.reset_text.as_deref())
                                .unwrap_or("未知");
                            Some((
                                next_dt,
                                format!(
                                    "拿不到明确的重置时间（{txt}），{} 分钟后再查",
                                    confirm.fallback_check_minutes
                                ),
                            ))
                        }
                        QuotaResetDecision::Wake => None,
                    };

                if let Some((next_dt, msg)) = skip_outcome {
                    if let Some(ref pid) = job.plan_id {
                        let _ = store.upsert_wake_state(&WakeStateRow {
                            plan_id: pid.clone(),
                            account_id: account.id.clone(),
                            next_check_at: Some(next_dt.to_rfc3339()),
                            last_wake_at: existing_state
                                .as_ref()
                                .and_then(|s| s.last_wake_at.clone()),
                            last_slot_at: existing_state
                                .as_ref()
                                .and_then(|s| s.last_slot_at.clone()),
                            last_error: None,
                        });
                    }
                    let mut entry = WakeHistoryEntry {
                        id: 0,
                        at: now_check.to_rfc3339(),
                        provider: account.provider,
                        account_id: account.id.clone(),
                        email: account.email.clone(),
                        plan_id: job.plan_id.clone(),
                        plan_name: job.plan_name.clone(),
                        trigger: job.trigger.to_string(),
                        action: "skip".to_string(),
                        model: job.model.clone(),
                        agy_pool: job.agy_pool.clone(),
                        ok: true,
                        message: msg,
                    };
                    if let Ok(id) = store.insert_wake_history(&entry) {
                        entry.id = id;
                    }
                    return JobExecOutput {
                        entry,
                        updated_account,
                        woke_ok: false,
                        emit_event: true,
                    };
                }
            }
            Err(QuiverError::Deferred(msg)) => {
                return handle_deferred_blocking(
                    store,
                    &account,
                    job,
                    existing_state.as_ref(),
                    updated_account,
                    msg,
                );
            }
            Err(err) => {
                let err_msg = format!("唤醒前查询确认失败: {}", err.safe_message());
                let next_dt = Utc::now() + Duration::minutes(10);
                if let Some(ref pid) = job.plan_id {
                    let _ = store.upsert_wake_state(&WakeStateRow {
                        plan_id: pid.clone(),
                        account_id: account.id.clone(),
                        next_check_at: Some(next_dt.to_rfc3339()),
                        last_wake_at: existing_state
                            .as_ref()
                            .and_then(|s| s.last_wake_at.clone()),
                        last_slot_at: existing_state
                            .as_ref()
                            .and_then(|s| s.last_slot_at.clone()),
                        last_error: Some(err_msg.clone()),
                    });
                }
                let mut entry = WakeHistoryEntry {
                    id: 0,
                    at: Utc::now().to_rfc3339(),
                    provider: account.provider,
                    account_id: account.id.clone(),
                    email: account.email.clone(),
                    plan_id: job.plan_id.clone(),
                    plan_name: job.plan_name.clone(),
                    trigger: job.trigger.to_string(),
                    action: "wake".to_string(),
                    model: job.model.clone(),
                    agy_pool: job.agy_pool.clone(),
                    ok: false,
                    message: err_msg,
                };
                if let Ok(id) = store.insert_wake_history(&entry) {
                    entry.id = id;
                }
                return JobExecOutput {
                    entry,
                    updated_account,
                    woke_ok: false,
                    emit_event: true,
                };
            }
        }
    }

    // 执行真正的无痕唤醒
    let wake_action = SandboxAction::Wake {
        model: job.model.clone(),
        agy_pool: job.agy_pool.clone(),
    };
    match run_sandboxed(store, platform, &account, &wake_action) {
        Ok(outcome) => {
            warnings.extend(outcome.warnings);
            let done_now = Utc::now();
            let done_iso = done_now.to_rfc3339();
            if let Ok(saved) = store.save_quota_snapshot(&account.id, &outcome.snapshot) {
                updated_account = Some(saved);
            }
            let next_check_iso = job.confirm.as_ref().map(|confirm| {
                let win = find_window(
                    &outcome.snapshot,
                    account.provider,
                    job.agy_pool.as_deref(),
                    &confirm.window,
                );
                compute_next_check_from_window(win, confirm, done_now).to_rfc3339()
            });
            if let Some(ref pid) = job.plan_id {
                let _ = store.upsert_wake_state(&WakeStateRow {
                    plan_id: pid.clone(),
                    account_id: account.id.clone(),
                    next_check_at: next_check_iso,
                    last_wake_at: Some(done_iso.clone()),
                    last_slot_at: existing_state
                        .as_ref()
                        .and_then(|s| s.last_slot_at.clone()),
                    last_error: None,
                });
            }
            let mut msg = if job.confirm.is_some() {
                "检测到窗口未在计时，已唤醒并刷新额度".to_string()
            } else {
                "唤醒成功并已刷新额度".to_string()
            };
            if !warnings.is_empty() {
                msg.push_str("（注意：");
                msg.push_str(&warnings.join("；"));
                msg.push('）');
            }
            let mut entry = WakeHistoryEntry {
                id: 0,
                at: done_iso,
                provider: account.provider,
                account_id: account.id.clone(),
                email: account.email.clone(),
                plan_id: job.plan_id.clone(),
                plan_name: job.plan_name.clone(),
                trigger: job.trigger.to_string(),
                action: "wake".to_string(),
                model: job.model.clone(),
                agy_pool: job.agy_pool.clone(),
                ok: true,
                message: msg,
            };
            if let Ok(id) = store.insert_wake_history(&entry) {
                entry.id = id;
            }
            JobExecOutput {
                entry,
                updated_account,
                woke_ok: true,
                emit_event: true,
            }
        }
        Err(QuiverError::Deferred(msg)) => handle_deferred_blocking(
            store,
            &account,
            job,
            existing_state.as_ref(),
            updated_account,
            msg,
        ),
        Err(err) => {
            let done_now = Utc::now();
            let err_msg = err.safe_message();
            if let Some(ref pid) = job.plan_id {
                let next_check_at = if job.confirm.is_some() {
                    Some((done_now + Duration::minutes(10)).to_rfc3339())
                } else {
                    None
                };
                let _ = store.upsert_wake_state(&WakeStateRow {
                    plan_id: pid.clone(),
                    account_id: account.id.clone(),
                    next_check_at,
                    last_wake_at: existing_state
                        .as_ref()
                        .and_then(|s| s.last_wake_at.clone()),
                    last_slot_at: existing_state
                        .as_ref()
                        .and_then(|s| s.last_slot_at.clone()),
                    last_error: Some(err_msg.clone()),
                });
            }
            let mut entry = WakeHistoryEntry {
                id: 0,
                at: done_now.to_rfc3339(),
                provider: account.provider,
                account_id: account.id.clone(),
                email: account.email.clone(),
                plan_id: job.plan_id.clone(),
                plan_name: job.plan_name.clone(),
                trigger: job.trigger.to_string(),
                action: "wake".to_string(),
                model: job.model.clone(),
                agy_pool: job.agy_pool.clone(),
                ok: false,
                message: err_msg,
            };
            if let Ok(id) = store.insert_wake_history(&entry) {
                entry.id = id;
            }
            JobExecOutput {
                entry,
                updated_account,
                woke_ok: false,
                emit_event: true,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_win(
        kind: &str,
        used: f64,
        reset_at: Option<DateTime<Utc>>,
        reset_text: Option<&str>,
    ) -> QuotaWindow {
        QuotaWindow {
            id: "w".into(),
            label: kind.into(),
            window_kind: kind.into(),
            remaining_percent: 100.0 - used,
            used_percent: used,
            reset_at: reset_at.map(|d| d.to_rfc3339()),
            reset_text: reset_text.map(ToOwned::to_owned),
        }
    }

    #[test]
    fn test_decide_quota_reset_all_cases() {
        let now = Utc::now();

        // 1. 窗口缺失 -> SkipNoWindow
        assert_eq!(
            decide_quota_reset(None, None, "5h", now),
            QuotaResetDecision::SkipNoWindow
        );

        // 2. 5h, used=0%, reset = now + 3h -> SkipRunning（证明完全不看用量百分比）
        let reset_3h = now + Duration::hours(3);
        let zero_running = mk_win("5h", 0.0, Some(reset_3h), None);
        assert_eq!(
            decide_quota_reset(Some(&zero_running), None, "5h", now),
            QuotaResetDecision::SkipRunning { reset_at: reset_3h }
        );

        // 3. reset <= now -> Wake
        let past_win = mk_win("5h", 20.0, Some(now - Duration::minutes(2)), None);
        assert_eq!(
            decide_quota_reset(Some(&past_win), None, "5h", now),
            QuotaResetDecision::Wake
        );

        // 4. 5h, reset = now + 5h - 30s -> Wake（满窗口 2 分钟容差内，视为未走表）
        let full_5h = mk_win(
            "5h",
            0.0,
            Some(now + Duration::hours(5) - Duration::seconds(30)),
            None,
        );
        assert_eq!(
            decide_quota_reset(Some(&full_5h), None, "5h", now),
            QuotaResetDecision::Wake
        );

        // 5. 7d: reset = now + 7d - 1min -> Wake；reset = now + 6d -> SkipRunning
        let full_7d = mk_win(
            "7d",
            0.0,
            Some(now + Duration::days(7) - Duration::minutes(1)),
            None,
        );
        assert_eq!(
            decide_quota_reset(Some(&full_7d), None, "7d", now),
            QuotaResetDecision::Wake
        );
        let reset_6d = now + Duration::days(6);
        let running_7d = mk_win("7d", 0.0, Some(reset_6d), None);
        assert_eq!(
            decide_quota_reset(Some(&running_7d), None, "7d", now),
            QuotaResetDecision::SkipRunning { reset_at: reset_6d }
        );

        // 6. reset = None, reset_text = None -> Wake（无重置时间视为未开始计时）
        let idle_no_reset = mk_win("5h", 0.0, None, None);
        assert_eq!(
            decide_quota_reset(Some(&idle_no_reset), None, "5h", now),
            QuotaResetDecision::Wake
        );

        // 7. reset = None, reset_text = Some("soon") -> SkipUnknown
        let unparsed_win = mk_win("5h", 0.0, None, Some("soon"));
        assert_eq!(
            decide_quota_reset(Some(&unparsed_win), None, "5h", now),
            QuotaResetDecision::SkipUnknown
        );

        // 8. last_wake = now - 30min, reset = None -> SkipRecentlyWoken
        assert_eq!(
            decide_quota_reset(
                Some(&idle_no_reset),
                Some(now - Duration::minutes(30)),
                "5h",
                now
            ),
            QuotaResetDecision::SkipRecentlyWoken
        );

        // 9. last_wake = now - 6h, reset = None -> Wake
        assert_eq!(
            decide_quota_reset(
                Some(&idle_no_reset),
                Some(now - Duration::hours(6)),
                "5h",
                now
            ),
            QuotaResetDecision::Wake
        );
    }
}

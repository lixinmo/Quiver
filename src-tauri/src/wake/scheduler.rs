use crate::models::Provider;
use crate::wake::engine::{execute_job, parse_rfc3339_utc, ConfirmSpec, InFlightGuard, WakeCtx, WakeJob};
use crate::wake::types::{load_wake_config, parse_hhmm, WakeStateRow, WakeTrigger};
use chrono::{DateTime, Datelike, Duration, Local, NaiveTime, TimeZone, Utc};
use std::collections::HashSet;
use tokio::sync::mpsc::{self, UnboundedSender};

#[derive(Debug, Clone, Copy)]
pub enum SchedulerEvent {
    ConfigChanged,
}

#[derive(Clone)]
pub struct WakeSchedulerHandle {
    tx: UnboundedSender<SchedulerEvent>,
}

impl WakeSchedulerHandle {
    pub fn config_changed(&self) {
        let _ = self.tx.send(SchedulerEvent::ConfigChanged);
    }
}

fn weekday_matches(weekdays: &[u8], weekday_sun0: u8) -> bool {
    weekdays.is_empty() || weekdays.contains(&weekday_sun0)
}

fn local_dt_for(date: chrono::NaiveDate, h: u32, m: u32) -> Option<DateTime<Local>> {
    let time = NaiveTime::from_hms_opt(h, m, 0)?;
    let naive = date.and_time(time);
    Local.from_local_datetime(&naive).earliest()
}

/// 往回最多查 8 天，找到 `<= now_local` 的最近一个每天定时槽位。
pub fn latest_daily_slot(
    times: &[String],
    weekdays: &[u8],
    now_local: DateTime<Local>,
) -> Option<DateTime<Local>> {
    let parsed_times: Vec<(u32, u32)> = times.iter().filter_map(|t| parse_hhmm(t)).collect();
    if parsed_times.is_empty() {
        return None;
    }
    let today = now_local.date_naive();
    let mut best: Option<DateTime<Local>> = None;
    for back in 0..=8i64 {
        let date = today - Duration::days(back);
        let wd = date.weekday().num_days_from_sunday() as u8;
        if !weekday_matches(weekdays, wd) {
            continue;
        }
        for &(h, m) in &parsed_times {
            if let Some(cand) = local_dt_for(date, h, m) {
                if cand <= now_local {
                    best = Some(best.map_or(cand, |b| b.max(cand)));
                }
            }
        }
    }
    best
}

/// 往后最多查 8 天，找到 `> now_local` 的下一个每天定时槽位。
pub fn next_daily_slot(
    times: &[String],
    weekdays: &[u8],
    now_local: DateTime<Local>,
) -> Option<DateTime<Local>> {
    let parsed_times: Vec<(u32, u32)> = times.iter().filter_map(|t| parse_hhmm(t)).collect();
    if parsed_times.is_empty() {
        return None;
    }
    let today = now_local.date_naive();
    let mut best: Option<DateTime<Local>> = None;
    for ahead in 0..=8i64 {
        let date = today + Duration::days(ahead);
        let wd = date.weekday().num_days_from_sunday() as u8;
        if !weekday_matches(weekdays, wd) {
            continue;
        }
        for &(h, m) in &parsed_times {
            if let Some(cand) = local_dt_for(date, h, m) {
                if cand > now_local {
                    best = Some(best.map_or(cand, |b| b.min(cand)));
                }
            }
        }
    }
    best
}

/// 返回 `anchor + floor((now - anchor) / every) * every`；`now < anchor` 时返回 `None`。
pub fn latest_interval_slot(
    anchor_utc: DateTime<Utc>,
    every_minutes: u32,
    now_utc: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    if every_minutes == 0 || now_utc < anchor_utc {
        return None;
    }
    let step_secs = every_minutes as i64 * 60;
    let elapsed = (now_utc - anchor_utc).num_seconds();
    let k = elapsed / step_secs;
    Some(anchor_utc + Duration::seconds(k * step_secs))
}

/// 返回严格晚于 `now_utc` 的下一个固定间隔槽位。
pub fn next_interval_slot(
    anchor_utc: DateTime<Utc>,
    every_minutes: u32,
    now_utc: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    if every_minutes == 0 {
        return None;
    }
    if now_utc < anchor_utc {
        return Some(anchor_utc);
    }
    let step_secs = every_minutes as i64 * 60;
    let elapsed = (now_utc - anchor_utc).num_seconds();
    let k = elapsed / step_secs + 1;
    Some(anchor_utc + Duration::seconds(k * step_secs))
}

/// 判断 Daily / Interval 计划的某条状态是否到期需要执行推迟重试（60 分钟宽限期内）。
pub fn deferred_retry_due(state: &WakeStateRow, now: DateTime<Utc>) -> bool {
    let Some(next_dt) = parse_rfc3339_utc(state.next_check_at.as_deref()) else {
        return false;
    };
    if next_dt > now {
        return false;
    }
    let Some(slot_dt) = parse_rfc3339_utc(state.last_slot_at.as_deref()) else {
        return false;
    };
    now.signed_duration_since(slot_dt) <= Duration::minutes(60)
}

pub fn spawn(ctx: WakeCtx) -> WakeSchedulerHandle {
    let (tx, mut rx) = mpsc::unbounded_channel::<SchedulerEvent>();

    tauri::async_runtime::spawn(async move {
        loop {
            let ctx_tick = ctx.clone();
            let due_jobs = tokio::task::spawn_blocking(move || collect_due_jobs(&ctx_tick))
                .await
                .unwrap_or_default();

            for (job, guard) in due_jobs {
                let job_ctx = ctx.clone();
                tokio::spawn(async move {
                    let _ = execute_job(&job_ctx, job, guard).await;
                });
            }

            tokio::select! {
                _ = tokio::time::sleep(std::time::Duration::from_secs(30)) => {}
                evt = rx.recv() => match evt {
                    Some(SchedulerEvent::ConfigChanged) => {}
                    None => break,
                }
            }
        }
    });

    WakeSchedulerHandle { tx }
}

fn collect_due_jobs(ctx: &WakeCtx) -> Vec<(WakeJob, InFlightGuard)> {
    let store = &ctx.store;
    let now_utc = Utc::now();
    let now_local = Local::now();
    let mut out = Vec::new();

    for provider in [Provider::Claude, Provider::Codex, Provider::Agy] {
        let Ok(cfg) = load_wake_config(store, provider) else {
            continue;
        };
        let Ok(accounts) = store.list_accounts_by_provider(provider) else {
            continue;
        };
        let valid_ids: HashSet<String> = accounts.into_iter().map(|a| a.id).collect();

        for plan in cfg.plans {
            if !plan.enabled {
                continue;
            }
            let updated_at_utc =
                parse_rfc3339_utc(Some(plan.updated_at.as_str())).unwrap_or(now_utc);

            for acc_id in &plan.account_ids {
                if !valid_ids.contains(acc_id) {
                    continue;
                }
                let state = store
                    .get_wake_state(&plan.id, acc_id)
                    .ok()
                    .flatten();

                match &plan.trigger {
                    WakeTrigger::QuotaReset {
                        window,
                        delay_minutes,
                        fallback_check_minutes,
                    } => {
                        let due = match state
                            .as_ref()
                            .and_then(|s| parse_rfc3339_utc(s.next_check_at.as_deref()))
                        {
                            None => true,
                            Some(dt) => dt <= now_utc,
                        };
                        if !due {
                            continue;
                        }
                        let Some(guard) = ctx.coord.try_begin(acc_id) else {
                            continue;
                        };
                        out.push((
                            WakeJob {
                                provider,
                                account_id: acc_id.clone(),
                                plan_id: Some(plan.id.clone()),
                                plan_name: Some(plan.name.clone()),
                                trigger: "quotaReset",
                                model: plan.model.clone(),
                                agy_pool: plan.agy_pool.clone(),
                                confirm: Some(ConfirmSpec {
                                    window: window.clone(),
                                    delay_minutes: *delay_minutes,
                                    fallback_check_minutes: *fallback_check_minutes,
                                }),
                            },
                            guard,
                        ));
                    }
                    WakeTrigger::Daily { times, weekdays } => {
                        if state
                            .as_ref()
                            .map(|s| deferred_retry_due(s, now_utc))
                            .unwrap_or(false)
                        {
                            if let Some(guard) = ctx.coord.try_begin(acc_id) {
                                out.push((
                                    WakeJob {
                                        provider,
                                        account_id: acc_id.clone(),
                                        plan_id: Some(plan.id.clone()),
                                        plan_name: Some(plan.name.clone()),
                                        trigger: "daily",
                                        model: plan.model.clone(),
                                        agy_pool: plan.agy_pool.clone(),
                                        confirm: None,
                                    },
                                    guard,
                                ));
                            }
                            continue;
                        }
                        let Some(slot_local) = latest_daily_slot(times, weekdays, now_local) else {
                            continue;
                        };
                        let slot_utc = slot_local.with_timezone(&Utc);
                        if slot_utc < updated_at_utc
                            || now_utc.signed_duration_since(slot_utc) > Duration::minutes(60)
                        {
                            continue;
                        }
                        let already_done = state
                            .as_ref()
                            .and_then(|s| parse_rfc3339_utc(s.last_slot_at.as_deref()))
                            .map(|last| last >= slot_utc)
                            .unwrap_or(false);
                        if already_done {
                            continue;
                        }
                        let Some(guard) = ctx.coord.try_begin(acc_id) else {
                            continue;
                        };
                        let _ = store.upsert_wake_state(&WakeStateRow {
                            plan_id: plan.id.clone(),
                            account_id: acc_id.clone(),
                            next_check_at: state.as_ref().and_then(|s| s.next_check_at.clone()),
                            last_wake_at: state.as_ref().and_then(|s| s.last_wake_at.clone()),
                            last_slot_at: Some(slot_utc.to_rfc3339()),
                            last_error: state.as_ref().and_then(|s| s.last_error.clone()),
                        });
                        out.push((
                            WakeJob {
                                provider,
                                account_id: acc_id.clone(),
                                plan_id: Some(plan.id.clone()),
                                plan_name: Some(plan.name.clone()),
                                trigger: "daily",
                                model: plan.model.clone(),
                                agy_pool: plan.agy_pool.clone(),
                                confirm: None,
                            },
                            guard,
                        ));
                    }
                    WakeTrigger::Interval { every_minutes } => {
                        if state
                            .as_ref()
                            .map(|s| deferred_retry_due(s, now_utc))
                            .unwrap_or(false)
                        {
                            if let Some(guard) = ctx.coord.try_begin(acc_id) {
                                out.push((
                                    WakeJob {
                                        provider,
                                        account_id: acc_id.clone(),
                                        plan_id: Some(plan.id.clone()),
                                        plan_name: Some(plan.name.clone()),
                                        trigger: "interval",
                                        model: plan.model.clone(),
                                        agy_pool: plan.agy_pool.clone(),
                                        confirm: None,
                                    },
                                    guard,
                                ));
                            }
                            continue;
                        }
                        let Some(slot_utc) =
                            latest_interval_slot(updated_at_utc, *every_minutes, now_utc)
                        else {
                            continue;
                        };
                        if slot_utc < updated_at_utc
                            || now_utc.signed_duration_since(slot_utc) > Duration::minutes(60)
                        {
                            continue;
                        }
                        let already_done = state
                            .as_ref()
                            .and_then(|s| parse_rfc3339_utc(s.last_slot_at.as_deref()))
                            .map(|last| last >= slot_utc)
                            .unwrap_or(false);
                        if already_done {
                            continue;
                        }
                        let Some(guard) = ctx.coord.try_begin(acc_id) else {
                            continue;
                        };
                        let _ = store.upsert_wake_state(&WakeStateRow {
                            plan_id: plan.id.clone(),
                            account_id: acc_id.clone(),
                            next_check_at: state.as_ref().and_then(|s| s.next_check_at.clone()),
                            last_wake_at: state.as_ref().and_then(|s| s.last_wake_at.clone()),
                            last_slot_at: Some(slot_utc.to_rfc3339()),
                            last_error: state.as_ref().and_then(|s| s.last_error.clone()),
                        });
                        out.push((
                            WakeJob {
                                provider,
                                account_id: acc_id.clone(),
                                plan_id: Some(plan.id.clone()),
                                plan_name: Some(plan.name.clone()),
                                trigger: "interval",
                                model: plan.model.clone(),
                                agy_pool: plan.agy_pool.clone(),
                                confirm: None,
                            },
                            guard,
                        ));
                    }
                }
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    #[test]
    fn test_daily_slots_same_day_cross_day_and_weekdays() {
        // 2026-12-21 is Monday (num_days_from_sunday = 1)
        let mon_date = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();
        assert_eq!(mon_date.weekday().num_days_from_sunday(), 1);

        let now_early = Local
            .from_local_datetime(&mon_date.and_hms_opt(6, 30, 0).unwrap())
            .earliest()
            .unwrap();
        let times = vec!["07:00".to_string(), "18:00".to_string()];

        // Every day: latest is Sunday 18:00, next is Monday 07:00
        let latest = latest_daily_slot(&times, &[], now_early).unwrap();
        assert_eq!(latest.date_naive(), NaiveDate::from_ymd_opt(2026, 12, 20).unwrap());
        assert_eq!(latest.format("%H:%M").to_string(), "18:00");

        let next = next_daily_slot(&times, &[], now_early).unwrap();
        assert_eq!(next.date_naive(), mon_date);
        assert_eq!(next.format("%H:%M").to_string(), "07:00");

        // Weekdays only (Mon-Fri = 1..=5): latest before Mon 06:30 is Friday 2026-12-18 18:00
        let weekdays = vec![1, 2, 3, 4, 5];
        let latest_wd = latest_daily_slot(&times, &weekdays, now_early).unwrap();
        assert_eq!(
            latest_wd.date_naive(),
            NaiveDate::from_ymd_opt(2026, 12, 18).unwrap()
        );
        assert_eq!(latest_wd.format("%H:%M").to_string(), "18:00");

        // Friday 19:00 -> next weekday slot is Monday 07:00
        let fri_late = Local
            .from_local_datetime(
                &NaiveDate::from_ymd_opt(2026, 12, 18)
                    .unwrap()
                    .and_hms_opt(19, 0, 0)
                    .unwrap(),
            )
            .earliest()
            .unwrap();
        let next_wd = next_daily_slot(&times, &weekdays, fri_late).unwrap();
        assert_eq!(next_wd.date_naive(), mon_date);
        assert_eq!(next_wd.format("%H:%M").to_string(), "07:00");
    }

    #[test]
    fn test_interval_slots() {
        let anchor = DateTime::parse_from_rfc3339("2026-12-21T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        // Before anchor -> None for latest, anchor for next
        assert_eq!(
            latest_interval_slot(anchor, 60, anchor - Duration::minutes(1)),
            None
        );
        assert_eq!(
            next_interval_slot(anchor, 60, anchor - Duration::minutes(1)),
            Some(anchor)
        );
        // At 125 min -> latest is +120 min, next is +180 min
        let now = anchor + Duration::minutes(125);
        assert_eq!(
            latest_interval_slot(anchor, 60, now),
            Some(anchor + Duration::minutes(120))
        );
        assert_eq!(
            next_interval_slot(anchor, 60, now),
            Some(anchor + Duration::minutes(180))
        );
    }

    #[test]
    fn test_deferred_retry_due() {
        let now = Utc::now();
        let make_state = |next: Option<DateTime<Utc>>, slot: Option<DateTime<Utc>>| WakeStateRow {
            plan_id: "p".into(),
            account_id: "a".into(),
            next_check_at: next.map(|d| d.to_rfc3339()),
            last_wake_at: None,
            last_slot_at: slot.map(|d| d.to_rfc3339()),
            last_error: Some("deferred".into()),
        };

        // Within 60min grace and next_check_at <= now -> true
        assert!(deferred_retry_due(
            &make_state(Some(now - Duration::seconds(5)), Some(now - Duration::minutes(15))),
            now
        ));

        // Past 60min grace -> false
        assert!(!deferred_retry_due(
            &make_state(Some(now - Duration::seconds(5)), Some(now - Duration::minutes(61))),
            now
        ));

        // next_check_at is None -> false
        assert!(!deferred_retry_due(
            &make_state(None, Some(now - Duration::minutes(10))),
            now
        ));

        // next_check_at in the future -> false
        assert!(!deferred_retry_due(
            &make_state(Some(now + Duration::minutes(3)), Some(now - Duration::minutes(10))),
            now
        ));
    }
}

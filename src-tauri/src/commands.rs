use crate::cli::agy_tx::{
    detect_agy_conflicts as run_detect_agy_conflicts, make_real_agy_cli_ops,
};
use crate::error::{QuiverError, QuiverResult};
use crate::importers;
use crate::models::{
    AccountRecord, ActionOutcome, AutoRefreshSettings, BatchItemResult, BatchRefreshResult,
    CliStatus, ConflictReport, EnvironmentInfo, ImportReport, Provider, ProviderAutoRefreshConfig,
    QueryResult, RenewalSettings, SwitchResult, MAX_AUTO_REFRESH_MINUTES, MIN_AUTO_REFRESH_MINUTES,
};
use crate::renewal::CODEX_MIN_WARN_DAYS;
use crate::state::AppState;
use crate::switcher;
use crate::wake::engine::{execute_job, parse_rfc3339_utc, WakeJob};
use crate::wake::sandbox::{agy_list_models_sandboxed, run_sandboxed, SandboxAction};
use crate::wake::scheduler::{next_daily_slot, next_interval_slot};
use crate::wake::types::{
    load_agy_models_cache, load_wake_config, save_agy_models_cache, save_wake_config,
    validate_wake_config, AgyModelsCache, ProviderWakeConfig, WakeAccountStatus, WakeItemResult,
    WakeModelOption, WakeOverview, WakePlan, WakePlanStatus, WakeTrigger,
};
use chrono::{Local, Utc};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};
use uuid::Uuid;

#[tauri::command]
pub async fn get_environment(state: State<'_, AppState>) -> QuiverResult<EnvironmentInfo> {
    let platform = Arc::clone(&state.platform);
    tokio::task::spawn_blocking(move || build_environment_info(platform.as_ref()))
        .await
        .map_err(|e| QuiverError::Message(format!("环境检测任务异常: {e}")))
}

pub fn build_environment_info(platform: &dyn crate::platform::PlatformAdapter) -> EnvironmentInfo {
    let paths = platform.paths();
    let clis = [Provider::Claude, Provider::Codex, Provider::Agy]
        .into_iter()
        .map(|provider| {
            let resolved = platform.resolve_cli(provider);
            let version = platform.cli_version(provider);
            let note = if resolved.is_none() {
                Some("未检测到官方 CLI，请先安装对应命令行工具".to_string())
            } else {
                None
            };
            CliStatus {
                provider,
                available: resolved.is_some(),
                path: resolved.map(|p| p.to_string_lossy().to_string()),
                version,
                note,
            }
        })
        .collect();

    EnvironmentInfo {
        os: platform.os_name().to_string(),
        arch: platform.arch_name().to_string(),
        clis,
        cc_switch_detected: paths.cc_switch_dir.exists(),
        cockpit_detected: !paths.cockpit_dirs.is_empty(),
    }
}

#[tauri::command]
pub async fn list_accounts(state: State<'_, AppState>) -> QuiverResult<Vec<AccountRecord>> {
    let vault = Arc::clone(&state.vault);
    tokio::task::spawn_blocking(move || vault.list_accounts())
        .await
        .map_err(|e| QuiverError::Message(format!("加载账号列表失败: {e}")))?
}

#[tauri::command]
pub async fn import_from_cc_switch(state: State<'_, AppState>) -> QuiverResult<ImportReport> {
    let vault = Arc::clone(&state.vault);
    let platform = Arc::clone(&state.platform);
    let report = tokio::task::spawn_blocking(move || {
        importers::cc_switch::import_from_cc_switch(&vault, platform.as_ref())
    })
    .await
    .map_err(|e| QuiverError::Message(format!("导入 CC Switch 失败: {e}")))??;
    state.renewal.recheck(None);
    state.auto_refresh.nudge();
    Ok(report)
}

#[tauri::command]
pub async fn import_from_cockpit(state: State<'_, AppState>) -> QuiverResult<ImportReport> {
    let vault = Arc::clone(&state.vault);
    let platform = Arc::clone(&state.platform);
    let report = tokio::task::spawn_blocking(move || {
        importers::cockpit::import_from_cockpit(&vault, platform.as_ref())
    })
    .await
    .map_err(|e| QuiverError::Message(format!("导入 Cockpit Tools 失败: {e}")))??;
    state.renewal.recheck(None);
    state.auto_refresh.nudge();
    Ok(report)
}

#[tauri::command]
pub async fn import_all(state: State<'_, AppState>) -> QuiverResult<ImportReport> {
    let vault = Arc::clone(&state.vault);
    let platform = Arc::clone(&state.platform);
    let report =
        tokio::task::spawn_blocking(move || importers::import_all(&vault, platform.as_ref()))
            .await
            .map_err(|e| QuiverError::Message(format!("全量导入失败: {e}")))??;
    state.renewal.recheck(None);
    state.auto_refresh.nudge();
    Ok(report)
}

#[tauri::command]
pub async fn capture_current(
    state: State<'_, AppState>,
    provider: Option<Provider>,
) -> QuiverResult<ImportReport> {
    let vault = Arc::clone(&state.vault);
    let platform = Arc::clone(&state.platform);
    let report = tokio::task::spawn_blocking(move || {
        importers::local::capture_current_accounts(&vault, platform.as_ref(), provider)
    })
    .await
    .map_err(|e| QuiverError::Message(format!("捕获当前登录账号失败: {e}")))??;
    state.renewal.recheck(None);
    state.auto_refresh.nudge();
    Ok(report)
}

#[tauri::command]
pub async fn update_label(
    state: State<'_, AppState>,
    id: String,
    label: Option<String>,
) -> QuiverResult<AccountRecord> {
    let vault = Arc::clone(&state.vault);
    tokio::task::spawn_blocking(move || vault.update_custom_label(&id, label))
        .await
        .map_err(|e| QuiverError::Message(format!("更新备注失败: {e}")))?
}

#[tauri::command]
pub async fn update_tags(
    state: State<'_, AppState>,
    id: String,
    tags: Vec<String>,
) -> QuiverResult<AccountRecord> {
    let vault = Arc::clone(&state.vault);
    tokio::task::spawn_blocking(move || vault.update_tags(&id, tags))
        .await
        .map_err(|e| QuiverError::Message(format!("更新标签失败: {e}")))?
}

#[tauri::command]
pub async fn delete_account(state: State<'_, AppState>, id: String) -> QuiverResult<()> {
    let vault = Arc::clone(&state.vault);
    let platform = Arc::clone(&state.platform);
    tokio::task::spawn_blocking(move || vault.delete_account(&id, platform.as_ref()))
        .await
        .map_err(|e| QuiverError::Message(format!("删除账号失败: {e}")))??;
    state.auto_refresh.nudge();
    Ok(())
}

#[tauri::command]
pub async fn resync_account(state: State<'_, AppState>, id: String) -> QuiverResult<AccountRecord> {
    let vault = Arc::clone(&state.vault);
    let platform = Arc::clone(&state.platform);
    let acc = tokio::task::spawn_blocking(move || {
        let acc = vault.get_account(&id)?;
        if !acc.is_active {
            return Err(QuiverError::Message(
                "仅当前激活账号支持从本机官方全局位置同步最新凭证".to_string(),
            ));
        }
        switcher::save_back_current_global(&vault, platform.as_ref(), acc.provider)?;
        vault.get_account(&id)
    })
    .await
    .map_err(|e| QuiverError::Message(format!("同步最新凭证失败: {e}")))??;
    state.renewal.recheck(Some(acc.provider));
    state.auto_refresh.nudge();
    Ok(acc)
}

#[tauri::command]
pub async fn check_switch_conflicts(
    state: State<'_, AppState>,
    id: String,
) -> QuiverResult<ConflictReport> {
    let vault = Arc::clone(&state.vault);
    let platform = Arc::clone(&state.platform);
    tokio::task::spawn_blocking(move || {
        let acc = vault.get_account(&id)?;
        switcher::check_switch_conflicts(platform.as_ref(), acc.provider)
    })
    .await
    .map_err(|e| QuiverError::Message(format!("检测运行冲突失败: {e}")))?
}

#[tauri::command]
pub async fn switch_account(
    state: State<'_, AppState>,
    id: String,
    force_close: bool,
) -> QuiverResult<ActionOutcome<SwitchResult>> {
    let vault = Arc::clone(&state.vault);
    let platform = Arc::clone(&state.platform);
    let _agy_guard = {
        let acc = vault.get_account(&id)?;
        if acc.provider == Provider::Agy {
            Some(state.agy_tx.lock().lock().await)
        } else {
            None
        }
    };
    let outcome = tokio::task::spawn_blocking(move || {
        switcher::switch_account(&vault, platform.as_ref(), &id, force_close)
    })
    .await
    .map_err(|e| QuiverError::Message(format!("切换账号失败: {e}")))??;
    drop(_agy_guard);
    if let ActionOutcome::Ok { ref data } = outcome {
        state.renewal.recheck(Some(data.switched_to.provider));
        state.auto_refresh.nudge();
    }
    Ok(outcome)
}

#[tauri::command]
pub async fn detect_agy_conflicts(state: State<'_, AppState>) -> QuiverResult<ConflictReport> {
    let vault = Arc::clone(&state.vault);
    let platform = Arc::clone(&state.platform);
    tokio::task::spawn_blocking(move || {
        let cli_ops = make_real_agy_cli_ops(Arc::clone(&platform), &vault)?;
        run_detect_agy_conflicts(platform.as_ref(), &cli_ops)
    })
    .await
    .map_err(|e| QuiverError::Message(format!("检测 Antigravity 运行状态失败: {e}")))?
}

#[tauri::command]
pub async fn stop_agy_batch(state: State<'_, AppState>) -> QuiverResult<()> {
    state.agy_tx.request_stop();
    Ok(())
}

#[tauri::command]
pub async fn query_quota(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    _confirmed_interrupt: bool,
) -> QuiverResult<ActionOutcome<QueryResult>> {
    let account = state.vault.get_account(&id)?;
    let provider = account.provider;

    let _guard = state
        .wake
        .ctx
        .coord
        .try_begin(&id)
        .ok_or_else(|| QuiverError::Message("该账号正在唤醒或查询中，请稍后再试".to_string()))?;

    let sem = state.wake.ctx.coord.semaphore(provider);
    let _permit = sem
        .acquire_owned()
        .await
        .map_err(|_| QuiverError::Message("并发控制异常".to_string()))?;

    let vault = Arc::clone(&state.vault);
    let platform = Arc::clone(&state.platform);
    let (updated, warnings) =
        tokio::task::spawn_blocking(move || -> QuiverResult<(AccountRecord, Vec<String>)> {
            let outcome = run_sandboxed(&vault, platform.as_ref(), &account, &SandboxAction::Query)?;
            let updated = vault.save_quota_snapshot(&account.id, &outcome.snapshot)?;
            Ok((updated, outcome.warnings))
        })
        .await
        .map_err(|e| QuiverError::Cli(format!("查询 {} 额度任务异常: {e}", provider.display_name())))??;

    for w in &warnings {
        println!(
            "[quiver] 查询 {} ({}) 警告: {}",
            provider.display_name(),
            updated.email,
            w
        );
    }

    let _ = app.emit("account-updated", &updated);
    state.renewal.recheck(Some(provider));
    Ok(ActionOutcome::Ok {
        data: QueryResult {
            account: updated,
            restored_original: None,
            restore_verified: None,
            client_relaunched: None,
        },
    })
}

#[tauri::command]
pub async fn get_wake_config(
    state: State<'_, AppState>,
    provider: Provider,
) -> QuiverResult<ProviderWakeConfig> {
    let vault = Arc::clone(&state.vault);
    tokio::task::spawn_blocking(move || load_wake_config(&vault, provider))
        .await
        .map_err(|e| QuiverError::Message(format!("读取唤醒配置失败: {e}")))?
}

#[tauri::command]
pub async fn set_wake_config(
    state: State<'_, AppState>,
    config: ProviderWakeConfig,
) -> QuiverResult<ProviderWakeConfig> {
    let vault = Arc::clone(&state.vault);
    let saved = tokio::task::spawn_blocking(move || -> QuiverResult<ProviderWakeConfig> {
        let accounts = vault.list_accounts_by_provider(config.provider)?;
        let valid_ids: HashSet<String> = accounts.into_iter().map(|a| a.id).collect();
        validate_wake_config(&config, &valid_ids)?;

        let prev = load_wake_config(&vault, config.provider)?;
        let prev_map: HashMap<String, WakePlan> =
            prev.plans.into_iter().map(|p| (p.id.clone(), p)).collect();

        let now = Utc::now().to_rfc3339();
        let mut next_plans = Vec::with_capacity(config.plans.len());
        let mut new_ids: HashSet<String> = HashSet::new();

        for mut plan in config.plans {
            plan.name = plan.name.trim().to_string();
            plan.model = plan
                .model
                .map(|m| m.trim().to_string())
                .filter(|m| !m.is_empty());

            if plan.id.trim().is_empty() {
                plan.id = Uuid::new_v4().to_string();
                plan.created_at = now.clone();
                plan.updated_at = now.clone();
            } else if let Some(old) = prev_map.get(&plan.id) {
                plan.created_at = old.created_at.clone();
                let core_changed = old.trigger != plan.trigger
                    || old.account_ids != plan.account_ids
                    || old.model != plan.model
                    || old.agy_pool != plan.agy_pool;
                if core_changed {
                    plan.updated_at = now.clone();
                    let _ = vault.delete_wake_state_for_plan(&plan.id);
                } else {
                    plan.updated_at = old.updated_at.clone();
                }
            } else {
                if plan.created_at.trim().is_empty() {
                    plan.created_at = now.clone();
                }
                plan.updated_at = now.clone();
            }

            new_ids.insert(plan.id.clone());
            next_plans.push(plan);
        }

        for old_id in prev_map.keys() {
            if !new_ids.contains(old_id) {
                let _ = vault.delete_wake_state_for_plan(old_id);
            }
        }

        let normalized = ProviderWakeConfig {
            provider: config.provider,
            plans: next_plans,
        };
        save_wake_config(&vault, &normalized)?;
        Ok(normalized)
    })
    .await
    .map_err(|e| QuiverError::Message(format!("保存唤醒配置失败: {e}")))??;

    state.wake.scheduler.config_changed();
    Ok(saved)
}

fn read_codex_models_cache_file(path: &std::path::Path) -> Option<Vec<WakeModelOption>> {
    let raw = fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let arr = val.get("models")?.as_array()?;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in arr {
        let id = item
            .get("slug")
            .or_else(|| item.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(id) = id else {
            continue;
        };
        if !seen.insert(id.to_string()) {
            continue;
        }
        let label = item
            .get("display_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id);
        out.push(WakeModelOption {
            id: id.to_string(),
            label: label.to_string(),
        });
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

#[tauri::command]
pub async fn list_wake_models(
    state: State<'_, AppState>,
    provider: Provider,
    refresh: bool,
) -> QuiverResult<Vec<WakeModelOption>> {
    match provider {
        Provider::Claude => Ok(vec![
            WakeModelOption {
                id: "haiku".to_string(),
                label: "Claude Haiku（最省，默认）".to_string(),
            },
            WakeModelOption {
                id: "sonnet".to_string(),
                label: "Claude Sonnet".to_string(),
            },
            WakeModelOption {
                id: "opus".to_string(),
                label: "Claude Opus".to_string(),
            },
        ]),
        Provider::Codex => {
            let vault = Arc::clone(&state.vault);
            let platform = Arc::clone(&state.platform);
            tokio::task::spawn_blocking(move || -> QuiverResult<Vec<WakeModelOption>> {
                if let Some(parent) = platform.paths().codex_auth.parent() {
                    if let Some(models) = read_codex_models_cache_file(&parent.join("models_cache.json")) {
                        return Ok(models);
                    }
                }
                if let Ok(accounts) = vault.list_accounts_by_provider(Provider::Codex) {
                    for acc in accounts {
                        let p = vault.codex_vault_dir(&acc.id).join("models_cache.json");
                        if let Some(models) = read_codex_models_cache_file(&p) {
                            return Ok(models);
                        }
                    }
                }
                Ok(Vec::new())
            })
            .await
            .map_err(|e| QuiverError::Message(format!("读取 Codex 模型列表失败: {e}")))?
        }
        Provider::Agy => {
            let vault = Arc::clone(&state.vault);
            let platform = Arc::clone(&state.platform);
            tokio::task::spawn_blocking(move || -> QuiverResult<Vec<WakeModelOption>> {
                if !refresh {
                    if let Ok(Some(cache)) = load_agy_models_cache(&vault) {
                        if !cache.models.is_empty() {
                            return Ok(cache.models);
                        }
                    }
                }
                let target_acc = match vault.find_active(Provider::Agy)? {
                    Some(a) => a,
                    None => vault
                        .list_accounts_by_provider(Provider::Agy)?
                        .into_iter()
                        .next()
                        .ok_or_else(|| {
                            QuiverError::Message(
                                "尚未录入 Antigravity 账号，无法拉取模型列表".to_string(),
                            )
                        })?,
                };
                let models = agy_list_models_sandboxed(&vault, platform.as_ref(), &target_acc)?;
                let _ = save_agy_models_cache(
                    &vault,
                    &AgyModelsCache {
                        fetched_at: Utc::now().to_rfc3339(),
                        models: models.clone(),
                    },
                );
                Ok(models)
            })
            .await
            .map_err(|e| QuiverError::Cli(format!("获取 Antigravity 模型列表失败: {e}")))?
        }
    }
}

#[tauri::command]
pub async fn wake_now(
    state: State<'_, AppState>,
    provider: Provider,
    account_ids: Vec<String>,
    model: Option<String>,
    agy_pool: Option<String>,
) -> QuiverResult<Vec<WakeItemResult>> {
    if account_ids.is_empty() {
        return Ok(Vec::new());
    }
    let cleaned_model = model
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty());

    match provider {
        Provider::Agy => {
            let pool = agy_pool.as_deref().ok_or_else(|| {
                QuiverError::Message("唤醒 Antigravity 必须选择额度池".to_string())
            })?;
            if pool != "gemini" && pool != "third_party" {
                return Err(QuiverError::Message(format!("无效的额度池: {pool}")));
            }
            if let Some(ref m) = cleaned_model {
                let is_gemini = m.starts_with("gemini-");
                if pool == "gemini" && !is_gemini {
                    return Err(QuiverError::Message(
                        "Gemini 池必须选择 gemini- 开头的模型".to_string(),
                    ));
                }
                if pool == "third_party" && is_gemini {
                    return Err(QuiverError::Message(
                        "第三方池不能选择 gemini- 模型".to_string(),
                    ));
                }
            }
        }
        Provider::Claude | Provider::Codex => {
            if agy_pool.is_some() {
                return Err(QuiverError::Message(
                    "该运营商不支持指定 Antigravity 额度池".to_string(),
                ));
            }
        }
    }

    let mut unique_ids = Vec::new();
    let mut seen = HashSet::new();
    for id in account_ids {
        if seen.insert(id.clone()) {
            unique_ids.push(id);
        }
    }

    let accounts: Vec<AccountRecord> = {
        let vault = Arc::clone(&state.vault);
        let ids_copy = unique_ids.clone();
        tokio::task::spawn_blocking(move || -> QuiverResult<Vec<AccountRecord>> {
            let mut list = Vec::with_capacity(ids_copy.len());
            for id in ids_copy {
                let acc = vault.get_account(&id)?;
                if acc.provider != provider {
                    return Err(QuiverError::Message(format!(
                        "账号 {} 不属于 {}",
                        acc.email,
                        provider.display_name()
                    )));
                }
                list.push(acc);
            }
            Ok(list)
        })
        .await
        .map_err(|e| QuiverError::Message(format!("读取账号失败: {e}")))??
    };

    enum Slot {
        Immediate(WakeItemResult),
        Pending(tokio::task::JoinHandle<WakeItemResult>),
    }

    let mut slots = Vec::with_capacity(accounts.len());
    for acc in accounts {
        let Some(guard) = state.wake.ctx.coord.try_begin(&acc.id) else {
            slots.push(Slot::Immediate(WakeItemResult {
                account_id: acc.id,
                email: acc.email,
                ok: false,
                error: Some("该账号正在唤醒中".to_string()),
                account: None,
            }));
            continue;
        };
        let ctx = state.wake.ctx.clone();
        let job = WakeJob {
            provider,
            account_id: acc.id.clone(),
            plan_id: None,
            plan_name: None,
            trigger: "manual",
            model: cleaned_model.clone(),
            agy_pool: agy_pool.clone(),
            confirm: None,
        };
        let email = acc.email.clone();
        let acc_id = acc.id.clone();
        slots.push(Slot::Pending(tokio::spawn(async move {
            let (entry, updated) = execute_job(&ctx, job, guard).await;
            WakeItemResult {
                account_id: acc_id,
                email,
                ok: entry.ok,
                error: if entry.ok { None } else { Some(entry.message) },
                account: updated,
            }
        })));
    }

    let mut results = Vec::with_capacity(slots.len());
    for slot in slots {
        match slot {
            Slot::Immediate(res) => results.push(res),
            Slot::Pending(handle) => match handle.await {
                Ok(res) => results.push(res),
                Err(e) => results.push(WakeItemResult {
                    account_id: String::new(),
                    email: String::new(),
                    ok: false,
                    error: Some(format!("唤醒任务异常: {e}")),
                    account: None,
                }),
            },
        }
    }
    Ok(results)
}

#[tauri::command]
pub async fn get_wake_overview(
    state: State<'_, AppState>,
    provider: Provider,
) -> QuiverResult<WakeOverview> {
    let vault = Arc::clone(&state.vault);
    tokio::task::spawn_blocking(move || -> QuiverResult<WakeOverview> {
        let cfg = load_wake_config(&vault, provider)?;
        let now_utc = Utc::now();
        let now_local = Local::now();
        let mut plan_statuses = Vec::with_capacity(cfg.plans.len());

        for plan in cfg.plans {
            let states = vault.list_wake_states_for_plan(&plan.id)?;
            let state_map: HashMap<String, _> = states
                .into_iter()
                .map(|s| (s.account_id.clone(), s))
                .collect();

            let mut acc_statuses = Vec::with_capacity(plan.account_ids.len());
            for acc_id in &plan.account_ids {
                if let Some(st) = state_map.get(acc_id) {
                    acc_statuses.push(WakeAccountStatus {
                        account_id: acc_id.clone(),
                        next_check_at: st.next_check_at.clone(),
                        last_wake_at: st.last_wake_at.clone(),
                        last_error: st.last_error.clone(),
                    });
                } else {
                    acc_statuses.push(WakeAccountStatus {
                        account_id: acc_id.clone(),
                        next_check_at: None,
                        last_wake_at: None,
                        last_error: None,
                    });
                }
            }

            let next_run_at = if !plan.enabled {
                None
            } else {
                match &plan.trigger {
                    WakeTrigger::Daily { times, weekdays } => next_daily_slot(times, weekdays, now_local)
                        .map(|dt| dt.with_timezone(&Utc).to_rfc3339()),
                    WakeTrigger::Interval { every_minutes } => {
                        let anchor =
                            parse_rfc3339_utc(Some(plan.updated_at.as_str())).unwrap_or(now_utc);
                        next_interval_slot(anchor, *every_minutes, now_utc)
                            .map(|dt| dt.to_rfc3339())
                    }
                    WakeTrigger::QuotaReset { .. } => {
                        if plan.account_ids.is_empty() {
                            None
                        } else {
                            let mut earliest: Option<chrono::DateTime<Utc>> = None;
                            for acc_id in &plan.account_ids {
                                let cand = state_map
                                    .get(acc_id)
                                    .and_then(|s| parse_rfc3339_utc(s.next_check_at.as_deref()))
                                    .unwrap_or(now_utc);
                                earliest = Some(earliest.map_or(cand, |e| e.min(cand)));
                            }
                            earliest.map(|dt| dt.to_rfc3339())
                        }
                    }
                }
            };

            plan_statuses.push(WakePlanStatus {
                plan_id: plan.id,
                next_run_at,
                accounts: acc_statuses,
            });
        }

        let history = vault.list_wake_history(provider, 100)?;
        Ok(WakeOverview {
            plans: plan_statuses,
            history,
        })
    })
    .await
    .map_err(|e| QuiverError::Message(format!("加载唤醒概览失败: {e}")))?
}

#[tauri::command]
pub async fn refresh_group(
    app: AppHandle,
    state: State<'_, AppState>,
    provider: Provider,
    _confirmed_interrupt: bool,
    account_ids: Option<Vec<String>>,
) -> QuiverResult<ActionOutcome<BatchRefreshResult>> {
    let mut accounts = state.vault.list_accounts_by_provider(provider)?;
    if let Some(ids) = account_ids {
        let set: HashSet<&str> = ids.iter().map(String::as_str).collect();
        accounts.retain(|a| set.contains(a.id.as_str()));
    }
    if accounts.is_empty() {
        return Ok(ActionOutcome::Ok {
            data: BatchRefreshResult {
                results: Vec::new(),
                restored_original: None,
                restore_verified: None,
                client_relaunched: None,
                stopped_early: false,
            },
        });
    }

    // 三家统一在无痕沙盒中按运营商并发信号量查询（codex 3 / claude 2 / agy 2）
    let mut handles = Vec::with_capacity(accounts.len());
    for acc in accounts {
        let coord = Arc::clone(&state.wake.ctx.coord);
        let vault = Arc::clone(&state.vault);
        let platform = Arc::clone(&state.platform);
        let app_clone = app.clone();

        handles.push(tokio::spawn(async move {
            let acc_id = acc.id.clone();
            let acc_email = acc.email.clone();
            let Some(_guard) = coord.try_begin(&acc_id) else {
                return BatchItemResult {
                    account_id: acc_id,
                    email: acc_email,
                    ok: false,
                    error: Some("该账号正在唤醒或查询中".to_string()),
                    account: None,
                };
            };
            let sem = coord.semaphore(provider);
            let Ok(_permit) = sem.acquire_owned().await else {
                return BatchItemResult {
                    account_id: acc_id,
                    email: acc_email,
                    ok: false,
                    error: Some("并发控制异常".to_string()),
                    account: None,
                };
            };

            let res = tokio::task::spawn_blocking(
                move || -> QuiverResult<(AccountRecord, Vec<String>)> {
                    let outcome =
                        run_sandboxed(&vault, platform.as_ref(), &acc, &SandboxAction::Query)?;
                    let updated = vault.save_quota_snapshot(&acc.id, &outcome.snapshot)?;
                    Ok((updated, outcome.warnings))
                },
            )
            .await;

            match res {
                Ok(Ok((updated, warnings))) => {
                    for w in &warnings {
                        println!(
                            "[quiver] 批量查询 {} ({}) 警告: {}",
                            provider.display_name(),
                            updated.email,
                            w
                        );
                    }
                    let _ = app_clone.emit("account-updated", &updated);
                    BatchItemResult {
                        account_id: acc_id,
                        email: acc_email,
                        ok: true,
                        error: None,
                        account: Some(updated),
                    }
                }
                Ok(Err(err)) => BatchItemResult {
                    account_id: acc_id,
                    email: acc_email,
                    ok: false,
                    error: Some(err.safe_message()),
                    account: None,
                },
                Err(e) => BatchItemResult {
                    account_id: acc_id,
                    email: acc_email,
                    ok: false,
                    error: Some(format!("任务异常: {e}")),
                    account: None,
                },
            }
        }));
    }

    let mut results = Vec::new();
    for h in handles {
        if let Ok(item) = h.await {
            results.push(item);
        }
    }

    state.renewal.recheck(Some(provider));
    Ok(ActionOutcome::Ok {
        data: BatchRefreshResult {
            results,
            restored_original: None,
            restore_verified: None,
            client_relaunched: None,
            stopped_early: false,
        },
    })
}

fn validate_renewal_settings(settings: &RenewalSettings) -> QuiverResult<()> {
    let check_pair = |name: &str, warn: u32, expire: u32, min_warn: u32| -> QuiverResult<()> {
        if warn < min_warn {
            return Err(QuiverError::Message(format!(
                "{name} 的标黄天数不能小于 {min_warn} 天"
            )));
        }
        if warn >= expire {
            return Err(QuiverError::Message(format!(
                "{name} 的标黄天数必须小于标红天数"
            )));
        }
        if expire > 3650 {
            return Err(QuiverError::Message(format!(
                "{name} 的标红天数不能超过 3650 天"
            )));
        }
        Ok(())
    };
    check_pair("Codex", settings.codex_warn_days, settings.codex_expire_days, CODEX_MIN_WARN_DAYS)?;
    check_pair("Claude", settings.claude_warn_days, settings.claude_expire_days, 1)?;
    check_pair("Antigravity", settings.agy_warn_days, settings.agy_expire_days, 1)?;
    Ok(())
}

#[tauri::command]
pub async fn get_renewal_settings(state: State<'_, AppState>) -> QuiverResult<RenewalSettings> {
    let vault = Arc::clone(&state.vault);
    tokio::task::spawn_blocking(move || vault.get_renewal_settings())
        .await
        .map_err(|e| QuiverError::Message(format!("读取续期提醒设置失败: {e}")))?
}

#[tauri::command]
pub async fn set_renewal_settings(
    state: State<'_, AppState>,
    settings: RenewalSettings,
) -> QuiverResult<RenewalSettings> {
    validate_renewal_settings(&settings)?;
    let vault = Arc::clone(&state.vault);
    let to_save = settings.clone();
    tokio::task::spawn_blocking(move || vault.set_renewal_settings(&to_save))
        .await
        .map_err(|e| QuiverError::Message(format!("保存续期提醒设置失败: {e}")))??;
    state.renewal.settings_changed();
    Ok(settings)
}

fn validate_auto_refresh_settings(settings: &AutoRefreshSettings) -> QuiverResult<()> {
    let check_provider = |name: &str, cfg: &ProviderAutoRefreshConfig| -> QuiverResult<()> {
        if cfg.interval_minutes != 0
            && !(MIN_AUTO_REFRESH_MINUTES..=MAX_AUTO_REFRESH_MINUTES)
                .contains(&cfg.interval_minutes)
        {
            return Err(QuiverError::Message(format!(
                "{name} 的全部账号刷新间隔需在 {MIN_AUTO_REFRESH_MINUTES} 到 {MAX_AUTO_REFRESH_MINUTES} 分钟之间"
            )));
        }
        if cfg.active_interval_minutes != 0
            && !(MIN_AUTO_REFRESH_MINUTES..=MAX_AUTO_REFRESH_MINUTES)
                .contains(&cfg.active_interval_minutes)
        {
            return Err(QuiverError::Message(format!(
                "{name} 的当前在用账号刷新间隔需在 {MIN_AUTO_REFRESH_MINUTES} 到 {MAX_AUTO_REFRESH_MINUTES} 分钟之间"
            )));
        }
        if cfg.enabled && cfg.interval_minutes == 0 && cfg.active_interval_minutes == 0 {
            return Err(QuiverError::Message(format!(
                "{name} 开启自动刷新时，不能同时关闭全部账号与当前在用账号刷新"
            )));
        }
        Ok(())
    };
    check_provider("Claude", &settings.claude)?;
    check_provider("Codex", &settings.codex)?;
    check_provider("Antigravity", &settings.agy)?;
    Ok(())
}

#[tauri::command]
pub async fn get_auto_refresh_settings(
    state: State<'_, AppState>,
) -> QuiverResult<AutoRefreshSettings> {
    let vault = Arc::clone(&state.vault);
    tokio::task::spawn_blocking(move || vault.get_auto_refresh_settings())
        .await
        .map_err(|e| QuiverError::Message(format!("读取自动刷新设置失败: {e}")))?
}

#[tauri::command]
pub async fn set_auto_refresh_settings(
    state: State<'_, AppState>,
    settings: AutoRefreshSettings,
) -> QuiverResult<AutoRefreshSettings> {
    validate_auto_refresh_settings(&settings)?;
    let vault = Arc::clone(&state.vault);
    let to_save = settings.clone();
    tokio::task::spawn_blocking(move || vault.set_auto_refresh_settings(&to_save))
        .await
        .map_err(|e| QuiverError::Message(format!("保存自动刷新设置失败: {e}")))??;
    state.auto_refresh.settings_changed();
    Ok(settings)
}

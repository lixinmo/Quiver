use crate::error::{QuiverError, QuiverResult};
use crate::models::{AccountRecord, Provider};
use crate::vault::VaultStore;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProviderWakeConfig {
    pub provider: Provider,
    pub plans: Vec<WakePlan>,
}

impl ProviderWakeConfig {
    pub fn empty(provider: Provider) -> Self {
        Self {
            provider,
            plans: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WakePlan {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub account_ids: Vec<String>,
    pub model: Option<String>,
    pub agy_pool: Option<String>,
    pub trigger: WakeTrigger,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum WakeTrigger {
    #[serde(rename_all = "camelCase")]
    QuotaReset {
        window: String,
        delay_minutes: u32,
        fallback_check_minutes: u32,
    },
    #[serde(rename_all = "camelCase")]
    Daily {
        times: Vec<String>,
        weekdays: Vec<u8>,
    },
    #[serde(rename_all = "camelCase")]
    Interval {
        every_minutes: u32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WakeStateRow {
    pub plan_id: String,
    pub account_id: String,
    pub next_check_at: Option<String>,
    pub last_wake_at: Option<String>,
    pub last_slot_at: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WakeHistoryEntry {
    pub id: i64,
    pub at: String,
    pub provider: Provider,
    pub account_id: String,
    pub email: String,
    pub plan_id: Option<String>,
    pub plan_name: Option<String>,
    /// "manual" | "quotaReset" | "daily" | "interval"
    pub trigger: String,
    /// "wake" | "skip"
    pub action: String,
    pub model: Option<String>,
    pub agy_pool: Option<String>,
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WakeModelOption {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgyModelsCache {
    pub fetched_at: String,
    pub models: Vec<WakeModelOption>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeItemResult {
    pub account_id: String,
    pub email: String,
    pub ok: bool,
    pub error: Option<String>,
    pub account: Option<AccountRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeAccountStatus {
    pub account_id: String,
    pub next_check_at: Option<String>,
    pub last_wake_at: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WakePlanStatus {
    pub plan_id: String,
    pub next_run_at: Option<String>,
    pub accounts: Vec<WakeAccountStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeOverview {
    pub plans: Vec<WakePlanStatus>,
    pub history: Vec<WakeHistoryEntry>,
}

pub fn wake_config_key(provider: Provider) -> String {
    format!("wake_config_{}", provider.as_str())
}

pub const AGY_MODELS_CACHE_KEY: &str = "wake_models_agy";

pub fn load_wake_config(store: &VaultStore, provider: Provider) -> QuiverResult<ProviderWakeConfig> {
    let key = wake_config_key(provider);
    let Some(raw) = store.get_setting_json(&key)? else {
        return Ok(ProviderWakeConfig::empty(provider));
    };
    let mut cfg = serde_json::from_str::<ProviderWakeConfig>(&raw)
        .unwrap_or_else(|_| ProviderWakeConfig::empty(provider));
    cfg.provider = provider;
    Ok(cfg)
}

pub fn save_wake_config(store: &VaultStore, config: &ProviderWakeConfig) -> QuiverResult<()> {
    let key = wake_config_key(config.provider);
    let json_str = serde_json::to_string(config)?;
    store.set_setting_json(&key, &json_str)
}

pub fn load_agy_models_cache(store: &VaultStore) -> QuiverResult<Option<AgyModelsCache>> {
    let Some(raw) = store.get_setting_json(AGY_MODELS_CACHE_KEY)? else {
        return Ok(None);
    };
    Ok(serde_json::from_str::<AgyModelsCache>(&raw).ok())
}

pub fn save_agy_models_cache(store: &VaultStore, cache: &AgyModelsCache) -> QuiverResult<()> {
    let json_str = serde_json::to_string(cache)?;
    store.set_setting_json(AGY_MODELS_CACHE_KEY, &json_str)
}

pub fn parse_hhmm(s: &str) -> Option<(u32, u32)> {
    let parts: Vec<&str> = s.trim().split(':').collect();
    if parts.len() != 2 || parts[0].len() != 2 || parts[1].len() != 2 {
        return None;
    }
    let h = parts[0].parse::<u32>().ok()?;
    let m = parts[1].parse::<u32>().ok()?;
    if h < 24 && m < 60 {
        Some((h, m))
    } else {
        None
    }
}

/// 校验单个运营商的唤醒配置（纯函数，便于单元测试）。
pub fn validate_wake_config(
    config: &ProviderWakeConfig,
    valid_provider_account_ids: &HashSet<String>,
) -> QuiverResult<()> {
    let mut seen_ids = HashSet::new();
    for plan in &config.plans {
        if !plan.id.is_empty() && !seen_ids.insert(plan.id.as_str()) {
            return Err(QuiverError::Message(format!(
                "唤醒计划 ID 重复: {}",
                plan.id
            )));
        }
        let name = plan.name.trim();
        let name_len = name.chars().count();
        if name_len == 0 || name_len > 40 {
            return Err(QuiverError::Message(
                "计划名称长度需在 1 到 40 个字符之间".to_string(),
            ));
        }
        for acc_id in &plan.account_ids {
            if !valid_provider_account_ids.contains(acc_id) {
                return Err(QuiverError::Message(format!(
                    "计划「{name}」包含不属于 {} 的账号",
                    config.provider.display_name()
                )));
            }
        }
        match config.provider {
            Provider::Agy => {
                let pool = plan.agy_pool.as_deref().ok_or_else(|| {
                    QuiverError::Message(format!(
                        "Antigravity 计划「{name}」必须选择额度池（gemini 或 third_party）"
                    ))
                })?;
                if pool != "gemini" && pool != "third_party" {
                    return Err(QuiverError::Message(format!(
                        "Antigravity 计划「{name}」额度池无效: {pool}"
                    )));
                }
                if let Some(m) = plan.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    let is_gemini_model = m.starts_with("gemini-");
                    if pool == "gemini" && !is_gemini_model {
                        return Err(QuiverError::Message(format!(
                            "计划「{name}」使用 Gemini 池，模型必须以 gemini- 开头"
                        )));
                    }
                    if pool == "third_party" && is_gemini_model {
                        return Err(QuiverError::Message(format!(
                            "计划「{name}」使用第三方池，不能选择 gemini- 模型"
                        )));
                    }
                }
            }
            Provider::Claude | Provider::Codex => {
                if plan.agy_pool.is_some() {
                    return Err(QuiverError::Message(format!(
                        "计划「{name}」不应配置 Antigravity 额度池"
                    )));
                }
            }
        }

        match &plan.trigger {
            WakeTrigger::QuotaReset {
                window,
                delay_minutes,
                fallback_check_minutes,
            } => {
                if window != "5h" && window != "7d" {
                    return Err(QuiverError::Message(format!(
                        "计划「{name}」的额度窗口只能为 5h 或 7d"
                    )));
                }
                if *delay_minutes > 60 {
                    return Err(QuiverError::Message(format!(
                        "计划「{name}」重置后延迟分钟数需在 0 到 60 之间"
                    )));
                }
                if *fallback_check_minutes < 10 || *fallback_check_minutes > 360 {
                    return Err(QuiverError::Message(format!(
                        "计划「{name}」兜底检查间隔需在 10 到 360 分钟之间"
                    )));
                }
            }
            WakeTrigger::Daily { times, weekdays } => {
                if times.is_empty() || times.len() > 12 {
                    return Err(QuiverError::Message(format!(
                        "计划「{name}」每天定时需配置 1 到 12 个时间点"
                    )));
                }
                for t in times {
                    if parse_hhmm(t).is_none() {
                        return Err(QuiverError::Message(format!(
                            "计划「{name}」时间格式无效（应为 HH:MM）: {t}"
                        )));
                    }
                }
                for &w in weekdays {
                    if w > 6 {
                        return Err(QuiverError::Message(format!(
                            "计划「{name}」星期值无效（应为 0-6）: {w}"
                        )));
                    }
                }
            }
            WakeTrigger::Interval { every_minutes } => {
                if *every_minutes < 30 || *every_minutes > 10080 {
                    return Err(QuiverError::Message(format!(
                        "计划「{name}」固定间隔需在 30 分钟到 7 天（10080 分钟）之间"
                    )));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wake_trigger_serde_shape() {
        let t = WakeTrigger::QuotaReset {
            window: "5h".to_string(),
            delay_minutes: 1,
            fallback_check_minutes: 30,
        };
        let json_str = serde_json::to_string(&t).unwrap();
        assert_eq!(
            json_str,
            r#"{"kind":"quotaReset","window":"5h","delayMinutes":1,"fallbackCheckMinutes":30}"#
        );
        let back: WakeTrigger = serde_json::from_str(&json_str).unwrap();
        assert_eq!(back, t);

        let d = WakeTrigger::Daily {
            times: vec!["07:30".to_string()],
            weekdays: vec![1, 2, 3, 4, 5],
        };
        let ds = serde_json::to_string(&d).unwrap();
        assert_eq!(
            ds,
            r#"{"kind":"daily","times":["07:30"],"weekdays":[1,2,3,4,5]}"#
        );

        let i = WakeTrigger::Interval { every_minutes: 300 };
        let is = serde_json::to_string(&i).unwrap();
        assert_eq!(is, r#"{"kind":"interval","everyMinutes":300}"#);
    }

    #[test]
    fn test_validate_wake_config_rules() {
        let valid_ids: HashSet<String> = ["acc-1".to_string()].into_iter().collect();
        let make_plan = |pool: Option<&str>, model: Option<&str>, trigger: WakeTrigger| WakePlan {
            id: "p1".into(),
            name: "测试计划".into(),
            enabled: true,
            account_ids: vec!["acc-1".into()],
            model: model.map(ToOwned::to_owned),
            agy_pool: pool.map(ToOwned::to_owned),
            trigger,
            created_at: "2026-12-22T00:00:00Z".into(),
            updated_at: "2026-12-22T00:00:00Z".into(),
        };

        // Valid Agy gemini plan
        let ok_cfg = ProviderWakeConfig {
            provider: Provider::Agy,
            plans: vec![make_plan(
                Some("gemini"),
                Some("gemini-helium-low"),
                WakeTrigger::QuotaReset {
                    window: "5h".into(),
                    delay_minutes: 1,
                    fallback_check_minutes: 30,
                },
            )],
        };
        assert!(validate_wake_config(&ok_cfg, &valid_ids).is_ok());

        // Agy missing pool
        let bad_missing_pool = ProviderWakeConfig {
            provider: Provider::Agy,
            plans: vec![make_plan(
                None,
                None,
                WakeTrigger::Interval { every_minutes: 60 },
            )],
        };
        assert!(validate_wake_config(&bad_missing_pool, &valid_ids).is_err());

        // Agy pool/model mismatch
        let bad_mismatch = ProviderWakeConfig {
            provider: Provider::Agy,
            plans: vec![make_plan(
                Some("third_party"),
                Some("gemini-helium-low"),
                WakeTrigger::Interval { every_minutes: 60 },
            )],
        };
        assert!(validate_wake_config(&bad_mismatch, &valid_ids).is_err());

        // Non-agy with agy_pool
        let bad_codex_pool = ProviderWakeConfig {
            provider: Provider::Codex,
            plans: vec![make_plan(
                Some("gemini"),
                None,
                WakeTrigger::Interval { every_minutes: 60 },
            )],
        };
        assert!(validate_wake_config(&bad_codex_pool, &valid_ids).is_err());

        // Invalid daily time
        let bad_daily = ProviderWakeConfig {
            provider: Provider::Claude,
            plans: vec![make_plan(
                None,
                Some("haiku"),
                WakeTrigger::Daily {
                    times: vec!["25:00".into()],
                    weekdays: vec![],
                },
            )],
        };
        assert!(validate_wake_config(&bad_daily, &valid_ids).is_err());

        // Invalid interval
        let bad_interval = ProviderWakeConfig {
            provider: Provider::Codex,
            plans: vec![make_plan(
                None,
                None,
                WakeTrigger::Interval { every_minutes: 15 },
            )],
        };
        assert!(validate_wake_config(&bad_interval, &valid_ids).is_err());

        // Invalid window
        let bad_window = ProviderWakeConfig {
            provider: Provider::Codex,
            plans: vec![make_plan(
                None,
                None,
                WakeTrigger::QuotaReset {
                    window: "24h".into(),
                    delay_minutes: 1,
                    fallback_check_minutes: 30,
                },
            )],
        };
        assert!(validate_wake_config(&bad_window, &valid_ids).is_err());

        // Foreign account ID
        let mut bad_acc = ok_cfg.clone();
        bad_acc.plans[0].account_ids.push("foreign".into());
        assert!(validate_wake_config(&bad_acc, &valid_ids).is_err());
    }
}

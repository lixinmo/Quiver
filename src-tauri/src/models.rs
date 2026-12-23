use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Claude,
    Codex,
    Agy,
}

impl Provider {
    pub fn as_str(&self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
            Provider::Agy => "agy",
        }
    }

    pub fn from_db(s: &str) -> Option<Self> {
        match s {
            "claude" => Some(Provider::Claude),
            "codex" => Some(Provider::Codex),
            "agy" => Some(Provider::Agy),
            _ => None,
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Provider::Claude => "Claude",
            Provider::Codex => "Codex",
            Provider::Agy => "Antigravity",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CredentialSource {
    CcSwitch,
    CockpitTools,
    LocalCapture,
}

impl CredentialSource {
    pub fn as_db(&self) -> &'static str {
        match self {
            CredentialSource::CcSwitch => "cc_switch",
            CredentialSource::CockpitTools => "cockpit_tools",
            CredentialSource::LocalCapture => "local_capture",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "cc_switch" => CredentialSource::CcSwitch,
            "cockpit_tools" => CredentialSource::CockpitTools,
            _ => CredentialSource::LocalCapture,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaWindow {
    pub id: String,
    pub label: String,
    /// "5h" | "7d" | "other"
    pub window_kind: String,
    pub remaining_percent: f64,
    pub used_percent: f64,
    pub reset_at: Option<String>,
    pub reset_text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaPool {
    pub id: String,
    pub name: String,
    pub windows: Vec<QuotaWindow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct QuotaSnapshot {
    pub windows: Vec<QuotaWindow>,
    pub pools: Vec<QuotaPool>,
    pub plan: Option<String>,
    pub queried_at: String,
    pub last_wake_at: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountRecord {
    pub id: String,
    pub provider: Provider,
    pub email: String,
    pub display_name: Option<String>,
    pub custom_label: Option<String>,
    pub plan_type: Option<String>,
    pub plan_updated_at: Option<String>,
    pub source: CredentialSource,
    pub login_method: Option<String>,
    pub is_active: bool,
    pub created_at: String,
    pub updated_at: String,
    pub last_switched_at: Option<String>,
    pub quota_snapshot: Option<QuotaSnapshot>,
    pub renewed_at: Option<String>,
    pub renewal_estimated: bool,
    pub renewal_status: Option<String>,
    pub renewal_checked_at: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RenewalSettings {
    pub codex_warn_days: u32,
    pub codex_expire_days: u32,
    pub claude_warn_days: u32,
    pub claude_expire_days: u32,
    pub agy_warn_days: u32,
    pub agy_expire_days: u32,
}

impl Default for RenewalSettings {
    fn default() -> Self {
        Self {
            codex_warn_days: 20,
            codex_expire_days: 30,
            claude_warn_days: 5,
            claude_expire_days: 14,
            agy_warn_days: 150,
            agy_expire_days: 180,
        }
    }
}

impl RenewalSettings {
    pub fn days_for(&self, provider: Provider) -> (u32, u32) {
        match provider {
            Provider::Codex => (self.codex_warn_days, self.codex_expire_days),
            Provider::Claude => (self.claude_warn_days, self.claude_expire_days),
            Provider::Agy => (self.agy_warn_days, self.agy_expire_days),
        }
    }
}

pub const MIN_AUTO_REFRESH_MINUTES: u32 = 5;
pub const MAX_AUTO_REFRESH_MINUTES: u32 = 1440;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAutoRefreshConfig {
    /// 是否开启该运营商的后台额度自动刷新（默认关闭）
    pub enabled: bool,
    /// 全部/常规账号刷新间隔（分钟）：0 表示仅刷新当前在用账号，否则为 5..=1440；默认 15
    pub interval_minutes: u32,
    /// 当前在用（激活）账号刷新间隔（分钟）：0 表示跟随 interval_minutes，否则为 5..=1440；默认 5
    pub active_interval_minutes: u32,
}

impl Default for ProviderAutoRefreshConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_minutes: 15,
            active_interval_minutes: 5,
        }
    }
}

impl ProviderAutoRefreshConfig {
    /// 计算单个账号的有效自动刷新间隔（分钟）；返回 `None` 表示该账号不参与自动刷新。
    pub fn effective_minutes(&self, is_active: bool) -> Option<u32> {
        if !self.enabled {
            return None;
        }
        let mins = if is_active {
            if self.active_interval_minutes > 0 {
                self.active_interval_minutes
            } else {
                self.interval_minutes
            }
        } else {
            self.interval_minutes
        };
        if mins >= MIN_AUTO_REFRESH_MINUTES {
            Some(mins)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct AutoRefreshSettings {
    #[serde(default)]
    pub claude: ProviderAutoRefreshConfig,
    #[serde(default)]
    pub codex: ProviderAutoRefreshConfig,
    #[serde(default)]
    pub agy: ProviderAutoRefreshConfig,
}

impl AutoRefreshSettings {
    pub fn for_provider(&self, provider: Provider) -> &ProviderAutoRefreshConfig {
        match provider {
            Provider::Claude => &self.claude,
            Provider::Codex => &self.codex,
            Provider::Agy => &self.agy,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliStatus {
    pub provider: Provider,
    pub available: bool,
    pub path: Option<String>,
    pub version: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentInfo {
    pub os: String,
    pub arch: String,
    pub clis: Vec<CliStatus>,
    pub cc_switch_detected: bool,
    pub cockpit_detected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningProcessInfo {
    pub pid: u32,
    pub name: String,
    pub command: String,
    pub is_desktop_app: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveConversationInfo {
    pub id: String,
    pub status: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentWriteInfo {
    pub path: String,
    pub seconds_ago: u64,
    pub conversation_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictReport {
    pub provider: Provider,
    pub processes: Vec<RunningProcessInfo>,
    pub desktop_running: bool,
    pub desktop_process_count: usize,
    pub desktop_app_path: Option<String>,
    pub cli_sessions: Vec<RunningProcessInfo>,
    pub active_conversations: Vec<ActiveConversationInfo>,
    pub recent_writes: Vec<RecentWriteInfo>,
    pub message: String,
}

impl ConflictReport {
    pub fn requires_confirmation(&self) -> bool {
        !self.active_conversations.is_empty()
            || !self.recent_writes.is_empty()
            || !self.cli_sessions.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProviderImportCount {
    pub added: usize,
    pub updated: usize,
    pub skipped: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub added: usize,
    pub updated: usize,
    pub skipped: usize,
    pub per_provider: HashMap<String, ProviderImportCount>,
    pub warnings: Vec<String>,
}

impl ImportReport {
    pub fn record_added(&mut self, provider: Provider) {
        self.added += 1;
        self.per_provider
            .entry(provider.as_str().to_string())
            .or_default()
            .added += 1;
    }

    pub fn record_updated(&mut self, provider: Provider) {
        self.updated += 1;
        self.per_provider
            .entry(provider.as_str().to_string())
            .or_default()
            .updated += 1;
    }

    pub fn record_skipped(&mut self, provider: Provider) {
        self.skipped += 1;
        self.per_provider
            .entry(provider.as_str().to_string())
            .or_default()
            .skipped += 1;
    }

    pub fn merge(&mut self, other: ImportReport) {
        self.added += other.added;
        self.updated += other.updated;
        self.skipped += other.skipped;
        for (k, v) in other.per_provider {
            let entry = self.per_provider.entry(k).or_default();
            entry.added += v.added;
            entry.updated += v.updated;
            entry.skipped += v.skipped;
        }
        self.warnings.extend(other.warnings);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ActionOutcome<T> {
    Ok { data: T },
    Conflict { report: ConflictReport },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchResult {
    pub switched_to: AccountRecord,
    pub saved_back_email: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryResult {
    pub account: AccountRecord,
    pub restored_original: Option<String>,
    pub restore_verified: Option<bool>,
    pub client_relaunched: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchItemResult {
    pub account_id: String,
    pub email: String,
    pub ok: bool,
    pub error: Option<String>,
    pub account: Option<AccountRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchRefreshResult {
    pub results: Vec<BatchItemResult>,
    pub restored_original: Option<String>,
    pub restore_verified: Option<bool>,
    pub client_relaunched: Option<bool>,
    pub stopped_early: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgyBatchProgressEvent {
    pub index: usize,
    pub total: usize,
    pub email: String,
    pub original_email: Option<String>,
    pub status: String,
    pub done: bool,
}

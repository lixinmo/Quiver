export type Provider = "claude" | "codex" | "agy";
export type NavFilter = "all" | Provider;
export type ProviderTab = "accounts" | "wake";
export type CredentialSource = "ccSwitch" | "cockpitTools" | "localCapture";
export type ThemeMode = "system" | "light" | "dark";

export interface QuotaWindow {
  id: string;
  label: string;
  windowKind: "5h" | "7d" | "other" | string;
  remainingPercent: number;
  usedPercent: number;
  resetAt: string | null;
  resetText: string | null;
}

export interface QuotaPool {
  id: string;
  name: string;
  windows: QuotaWindow[];
}

export interface QuotaSnapshot {
  windows: QuotaWindow[];
  pools: QuotaPool[];
  plan: string | null;
  queriedAt: string;
  lastWakeAt: string | null;
  error: string | null;
}

export interface AccountRecord {
  id: string;
  provider: Provider;
  email: string;
  displayName: string | null;
  customLabel: string | null;
  planType: string | null;
  planUpdatedAt: string | null;
  source: CredentialSource;
  loginMethod: string | null;
  isActive: boolean;
  createdAt: string;
  updatedAt: string;
  lastSwitchedAt: string | null;
  quotaSnapshot: QuotaSnapshot | null;
  renewedAt: string | null;
  renewalEstimated: boolean;
  renewalStatus: "ok" | "warn" | "expired" | "unknown" | string | null;
  renewalCheckedAt: string | null;
  tags: string[];
}

export interface RenewalSettings {
  codexWarnDays: number;
  codexExpireDays: number;
  claudeWarnDays: number;
  claudeExpireDays: number;
  agyWarnDays: number;
  agyExpireDays: number;
}

export interface ProviderAutoRefreshConfig {
  enabled: boolean;
  intervalMinutes: number;
  activeIntervalMinutes: number;
}

export interface AutoRefreshSettings {
  claude: ProviderAutoRefreshConfig;
  codex: ProviderAutoRefreshConfig;
  agy: ProviderAutoRefreshConfig;
}

export interface CliStatus {
  provider: Provider;
  available: boolean;
  path: string | null;
  version: string | null;
  note: string | null;
}

export interface EnvironmentInfo {
  os: string;
  arch: string;
  clis: CliStatus[];
  ccSwitchDetected: boolean;
  cockpitDetected: boolean;
}

export interface RunningProcessInfo {
  pid: number;
  name: string;
  command: string;
  isDesktopApp: boolean;
}

export interface ActiveConversationInfo {
  id: string;
  status: string;
  title: string;
}

export interface RecentWriteInfo {
  path: string;
  secondsAgo: number;
  conversationId: string | null;
}

export interface ConflictReport {
  provider: Provider;
  processes: RunningProcessInfo[];
  desktopRunning: boolean;
  desktopProcessCount: number;
  desktopAppPath: string | null;
  cliSessions: RunningProcessInfo[];
  activeConversations: ActiveConversationInfo[];
  recentWrites: RecentWriteInfo[];
  message: string;
}

export interface ProviderImportCount {
  added: number;
  updated: number;
  skipped: number;
}

export interface ImportReport {
  added: number;
  updated: number;
  skipped: number;
  perProvider: Record<string, ProviderImportCount>;
  warnings: string[];
}

export type ActionOutcome<T> =
  | { kind: "ok"; data: T }
  | { kind: "conflict"; report: ConflictReport };

export interface SwitchResult {
  switchedTo: AccountRecord;
  savedBackEmail: string | null;
  message: string;
}

export interface QueryResult {
  account: AccountRecord;
  restoredOriginal: string | null;
  restoreVerified: boolean | null;
  clientRelaunched: boolean | null;
}

export interface BatchItemResult {
  accountId: string;
  email: string;
  ok: boolean;
  error: string | null;
  account: AccountRecord | null;
}

export interface BatchRefreshResult {
  results: BatchItemResult[];
  restoredOriginal: string | null;
  restoreVerified: boolean | null;
  clientRelaunched: boolean | null;
  stoppedEarly: boolean;
}

export interface AgyBatchProgressEvent {
  index: number;
  total: number;
  email: string;
  originalEmail: string | null;
  status: string;
  done: boolean;
}

export interface ToastItem {
  id: string;
  type: "success" | "info" | "warning" | "error";
  title: string;
  detail?: string;
}

export type AgyPoolId = "gemini" | "third_party";

export type WakeTrigger =
  | {
      kind: "quotaReset";
      window: "5h" | "7d";
      delayMinutes: number;
      fallbackCheckMinutes: number;
    }
  | {
      kind: "daily";
      times: string[];
      weekdays: number[];
    }
  | {
      kind: "interval";
      everyMinutes: number;
    };

export interface WakePlan {
  id: string;
  name: string;
  enabled: boolean;
  accountIds: string[];
  model: string | null;
  agyPool: AgyPoolId | null;
  trigger: WakeTrigger;
  createdAt: string;
  updatedAt: string;
}

export interface ProviderWakeConfig {
  provider: Provider;
  plans: WakePlan[];
}

export interface WakeModelOption {
  id: string;
  label: string;
}

export interface WakeItemResult {
  accountId: string;
  email: string;
  ok: boolean;
  error: string | null;
  account: AccountRecord | null;
}

export interface WakeAccountStatus {
  accountId: string;
  nextCheckAt: string | null;
  lastWakeAt: string | null;
  lastError: string | null;
}

export interface WakePlanStatus {
  planId: string;
  nextRunAt: string | null;
  accounts: WakeAccountStatus[];
}

export interface WakeHistoryEntry {
  id: number;
  at: string;
  provider: Provider;
  accountId: string;
  email: string;
  planId: string | null;
  planName: string | null;
  trigger: "manual" | "quotaReset" | "daily" | "interval" | string;
  action: "wake" | "skip" | string;
  model: string | null;
  agyPool: AgyPoolId | string | null;
  ok: boolean;
  message: string;
}

export interface WakeOverview {
  plans: WakePlanStatus[];
  history: WakeHistoryEntry[];
}

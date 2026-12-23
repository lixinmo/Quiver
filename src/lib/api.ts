import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  AccountRecord,
  ActionOutcome,
  AgyBatchProgressEvent,
  AgyPoolId,
  AutoRefreshSettings,
  BatchRefreshResult,
  ConflictReport,
  EnvironmentInfo,
  ImportReport,
  Provider,
  ProviderWakeConfig,
  QueryResult,
  RenewalSettings,
  SwitchResult,
  WakeHistoryEntry,
  WakeItemResult,
  WakeModelOption,
  WakeOverview,
} from "../types";

export const api = {
  getEnvironment: () => invoke<EnvironmentInfo>("get_environment"),
  listAccounts: () => invoke<AccountRecord[]>("list_accounts"),
  importFromCcSwitch: () => invoke<ImportReport>("import_from_cc_switch"),
  importFromCockpit: () => invoke<ImportReport>("import_from_cockpit"),
  importAll: () => invoke<ImportReport>("import_all"),
  captureCurrent: (provider?: Provider) =>
    invoke<ImportReport>("capture_current", { provider: provider ?? null }),
  updateLabel: (id: string, label: string | null) =>
    invoke<AccountRecord>("update_label", { id, label }),
  updateTags: (id: string, tags: string[]) =>
    invoke<AccountRecord>("update_tags", { id, tags }),
  deleteAccount: (id: string) => invoke<void>("delete_account", { id }),
  resyncAccount: (id: string) => invoke<AccountRecord>("resync_account", { id }),
  checkSwitchConflicts: (id: string) =>
    invoke<ConflictReport>("check_switch_conflicts", { id }),
  switchAccount: (id: string, forceClose: boolean) =>
    invoke<ActionOutcome<SwitchResult>>("switch_account", { id, forceClose }),
  detectAgyConflicts: () => invoke<ConflictReport>("detect_agy_conflicts"),
  stopAgyBatch: () => invoke<void>("stop_agy_batch"),
  queryQuota: (id: string, confirmedInterrupt: boolean) =>
    invoke<ActionOutcome<QueryResult>>("query_quota", { id, confirmedInterrupt }),
  getWakeConfig: (provider: Provider) =>
    invoke<ProviderWakeConfig>("get_wake_config", { provider }),
  setWakeConfig: (config: ProviderWakeConfig) =>
    invoke<ProviderWakeConfig>("set_wake_config", { config }),
  listWakeModels: (provider: Provider, refresh = false) =>
    invoke<WakeModelOption[]>("list_wake_models", { provider, refresh }),
  wakeNow: (
    provider: Provider,
    accountIds: string[],
    model: string | null,
    agyPool: AgyPoolId | null,
  ) =>
    invoke<WakeItemResult[]>("wake_now", {
      provider,
      accountIds,
      model,
      agyPool,
    }),
  getWakeOverview: (provider: Provider) =>
    invoke<WakeOverview>("get_wake_overview", { provider }),
  refreshGroup: (provider: Provider, confirmedInterrupt: boolean, accountIds?: string[]) =>
    invoke<ActionOutcome<BatchRefreshResult>>("refresh_group", {
      provider,
      confirmedInterrupt,
      accountIds: accountIds ?? null,
    }),
  getRenewalSettings: () => invoke<RenewalSettings>("get_renewal_settings"),
  setRenewalSettings: (settings: RenewalSettings) =>
    invoke<RenewalSettings>("set_renewal_settings", { settings }),
  getAutoRefreshSettings: () => invoke<AutoRefreshSettings>("get_auto_refresh_settings"),
  setAutoRefreshSettings: (settings: AutoRefreshSettings) =>
    invoke<AutoRefreshSettings>("set_auto_refresh_settings", { settings }),

  onAccountUpdated: (cb: (acc: AccountRecord) => void): Promise<UnlistenFn> =>
    listen<AccountRecord>("account-updated", (event) => cb(event.payload)),

  onAgyBatchProgress: (cb: (evt: AgyBatchProgressEvent) => void): Promise<UnlistenFn> =>
    listen<AgyBatchProgressEvent>("agy-batch-progress", (event) => cb(event.payload)),

  onWakeEvent: (cb: (entry: WakeHistoryEntry) => void): Promise<UnlistenFn> =>
    listen<WakeHistoryEntry>("wake-event", (event) => cb(event.payload)),
};

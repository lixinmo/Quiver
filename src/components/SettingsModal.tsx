import { useEffect, useMemo, useState } from "react";
import { Loader2, RotateCcw, Settings, ShieldCheck, X } from "lucide-react";
import { api } from "../lib/api";
import type {
  AccountRecord,
  AutoRefreshSettings,
  EnvironmentInfo,
  Provider,
  ProviderAutoRefreshConfig,
  RenewalSettings,
} from "../types";
import { BrandIcon } from "./BrandIcon";

interface SettingsModalProps {
  open: boolean;
  accounts: AccountRecord[];
  envInfo: EnvironmentInfo | null;
  onClose: () => void;
  onSaved: () => void;
}

type SettingsTab = "autoRefresh" | "renewal";
type CustomSlotKey = `${Provider}:${"all" | "active"}`;

const PRESET_MINUTES = [5, 10, 15, 30, 60] as const;

const DEFAULT_PROVIDER_AUTO_REFRESH: ProviderAutoRefreshConfig = {
  enabled: false,
  intervalMinutes: 15,
  activeIntervalMinutes: 5,
};

const DEFAULT_AUTO_REFRESH: AutoRefreshSettings = {
  claude: { ...DEFAULT_PROVIDER_AUTO_REFRESH },
  codex: { ...DEFAULT_PROVIDER_AUTO_REFRESH },
  agy: { ...DEFAULT_PROVIDER_AUTO_REFRESH },
};

const DEFAULT_RENEWAL: RenewalSettings = {
  codexWarnDays: 20,
  codexExpireDays: 30,
  claudeWarnDays: 5,
  claudeExpireDays: 14,
  agyWarnDays: 150,
  agyExpireDays: 180,
};

interface ProviderMetaConfig {
  provider: Provider;
  name: string;
  warnKey: keyof RenewalSettings;
  expireKey: keyof RenewalSettings;
  minWarn: number;
  renewalHint: string;
}

const PROVIDER_CONFIGS: ProviderMetaConfig[] = [
  {
    provider: "claude",
    name: "Claude",
    warnKey: "claudeWarnDays",
    expireKey: "claudeExpireDays",
    minWarn: 1,
    renewalHint: "官方未公布固定有效期，默认为保守提醒值",
  },
  {
    provider: "codex",
    name: "Codex",
    warnKey: "codexWarnDays",
    expireKey: "codexExpireDays",
    minWarn: 9,
    renewalHint: "官方约 30 天未续期失效；CLI 超过约 8 天才会续，标黄需 ≥ 9 天",
  },
  {
    provider: "agy",
    name: "Antigravity",
    warnKey: "agyWarnDays",
    expireKey: "agyExpireDays",
    minWarn: 1,
    renewalHint: "Google 规定 6 个月未使用失效（默认 150 / 180 天）",
  },
];

function isPresetOrZero(val: number): boolean {
  return val === 0 || (PRESET_MINUTES as readonly number[]).includes(val);
}

function buildCustomMap(cfg: AutoRefreshSettings): Record<CustomSlotKey, boolean> {
  return {
    "claude:all": !isPresetOrZero(cfg.claude.intervalMinutes),
    "claude:active": !isPresetOrZero(cfg.claude.activeIntervalMinutes),
    "codex:all": !isPresetOrZero(cfg.codex.intervalMinutes),
    "codex:active": !isPresetOrZero(cfg.codex.activeIntervalMinutes),
    "agy:all": !isPresetOrZero(cfg.agy.intervalMinutes),
    "agy:active": !isPresetOrZero(cfg.agy.activeIntervalMinutes),
  };
}

function validateAutoRefresh(draft: AutoRefreshSettings): Record<Provider, string | null> {
  const errs: Record<Provider, string | null> = {
    claude: null,
    codex: null,
    agy: null,
  };
  for (const item of PROVIDER_CONFIGS) {
    const p = item.provider;
    const cfg = draft[p];
    if (
      !Number.isInteger(cfg.intervalMinutes) ||
      (cfg.intervalMinutes !== 0 && (cfg.intervalMinutes < 5 || cfg.intervalMinutes > 1440))
    ) {
      errs[p] = "全部账号刷新间隔需为 5 ~ 1440 分钟之间的整数";
      continue;
    }
    if (
      !Number.isInteger(cfg.activeIntervalMinutes) ||
      (cfg.activeIntervalMinutes !== 0 &&
        (cfg.activeIntervalMinutes < 5 || cfg.activeIntervalMinutes > 1440))
    ) {
      errs[p] = "当前在用账号刷新间隔需为 5 ~ 1440 分钟之间的整数";
      continue;
    }
    if (cfg.enabled && cfg.intervalMinutes === 0 && cfg.activeIntervalMinutes === 0) {
      errs[p] = "开启自动刷新时，不能同时关闭全部账号与当前在用账号";
    }
  }
  return errs;
}

function validateRenewal(draft: RenewalSettings): Record<Provider, string | null> {
  const errs: Record<Provider, string | null> = {
    claude: null,
    codex: null,
    agy: null,
  };
  for (const row of PROVIDER_CONFIGS) {
    const warn = draft[row.warnKey];
    const expire = draft[row.expireKey];
    if (!Number.isInteger(warn) || !Number.isInteger(expire)) {
      errs[row.provider] = "请输入有效整数天数";
    } else if (warn < row.minWarn) {
      errs[row.provider] = `标黄天数不能小于 ${row.minWarn} 天`;
    } else if (warn >= expire) {
      errs[row.provider] = "标黄天数必须小于标红天数";
    } else if (expire > 3650) {
      errs[row.provider] = "标红天数不能超过 3650 天";
    }
  }
  return errs;
}

export function SettingsModal({
  open,
  accounts,
  envInfo,
  onClose,
  onSaved,
}: SettingsModalProps) {
  const [tab, setTab] = useState<SettingsTab>("autoRefresh");
  const [autoDraft, setAutoDraft] = useState<AutoRefreshSettings>(DEFAULT_AUTO_REFRESH);
  const [customSlots, setCustomSlots] = useState<Record<CustomSlotKey, boolean>>(() =>
    buildCustomMap(DEFAULT_AUTO_REFRESH),
  );
  const [renewalDraft, setRenewalDraft] = useState<RenewalSettings>(DEFAULT_RENEWAL);
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [serverError, setServerError] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    let active = true;
    setTab("autoRefresh");
    setLoading(true);
    setServerError(null);
    Promise.all([api.getAutoRefreshSettings(), api.getRenewalSettings()])
      .then(([autoRes, renewalRes]) => {
        if (!active) return;
        setAutoDraft(autoRes);
        setCustomSlots(buildCustomMap(autoRes));
        setRenewalDraft(renewalRes);
      })
      .catch((err) => {
        if (active) setServerError(String(err));
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, [open]);

  const countsByProvider = useMemo(() => {
    const map: Record<Provider, number> = { claude: 0, codex: 0, agy: 0 };
    for (const acc of accounts) {
      map[acc.provider] += 1;
    }
    return map;
  }, [accounts]);

  const cliReadyByProvider = useMemo(() => {
    const map: Record<Provider, boolean> = { claude: true, codex: true, agy: true };
    for (const c of envInfo?.clis ?? []) {
      map[c.provider] = c.available;
    }
    return map;
  }, [envInfo]);

  if (!open) return null;

  const autoErrors = validateAutoRefresh(autoDraft);
  const renewalErrors = validateRenewal(renewalDraft);
  const hasAutoError = Object.values(autoErrors).some((e) => e !== null);
  const hasRenewalError = Object.values(renewalErrors).some((e) => e !== null);
  const hasValidationError = hasAutoError || hasRenewalError;

  const updateProviderAuto = (
    provider: Provider,
    patch: Partial<ProviderAutoRefreshConfig>,
  ) => {
    setServerError(null);
    setAutoDraft((prev) => ({
      ...prev,
      [provider]: {
        ...prev[provider],
        ...patch,
      },
    }));
  };

  const handleAllSelectChange = (provider: Provider, value: string) => {
    const slotKey: CustomSlotKey = `${provider}:all`;
    if (value === "custom") {
      setCustomSlots((prev) => ({ ...prev, [slotKey]: true }));
      const cur = autoDraft[provider].intervalMinutes;
      if (cur === 0 || Number.isNaN(cur)) {
        updateProviderAuto(provider, { intervalMinutes: 20 });
      }
      return;
    }
    const nextMins = Number(value);
    setCustomSlots((prev) => ({ ...prev, [slotKey]: false }));
    if (nextMins === 0 && autoDraft[provider].activeIntervalMinutes === 0) {
      setCustomSlots((prev) => ({ ...prev, [`${provider}:active`]: false }));
      updateProviderAuto(provider, { intervalMinutes: 0, activeIntervalMinutes: 5 });
    } else {
      updateProviderAuto(provider, { intervalMinutes: nextMins });
    }
  };

  const handleActiveSelectChange = (provider: Provider, value: string) => {
    const slotKey: CustomSlotKey = `${provider}:active`;
    if (value === "custom") {
      setCustomSlots((prev) => ({ ...prev, [slotKey]: true }));
      const cur = autoDraft[provider].activeIntervalMinutes;
      if (cur === 0 || Number.isNaN(cur)) {
        updateProviderAuto(provider, { activeIntervalMinutes: 8 });
      }
      return;
    }
    setCustomSlots((prev) => ({ ...prev, [slotKey]: false }));
    updateProviderAuto(provider, { activeIntervalMinutes: Number(value) });
  };

  const updateRenewalNum = (key: keyof RenewalSettings, raw: string) => {
    setServerError(null);
    const parsed = raw.trim() === "" ? NaN : Number(raw);
    setRenewalDraft((prev) => ({ ...prev, [key]: parsed }));
  };

  const handleResetCurrentTab = () => {
    setServerError(null);
    if (tab === "autoRefresh") {
      const fresh: AutoRefreshSettings = {
        claude: { ...DEFAULT_PROVIDER_AUTO_REFRESH },
        codex: { ...DEFAULT_PROVIDER_AUTO_REFRESH },
        agy: { ...DEFAULT_PROVIDER_AUTO_REFRESH },
      };
      setAutoDraft(fresh);
      setCustomSlots(buildCustomMap(fresh));
    } else {
      setRenewalDraft({ ...DEFAULT_RENEWAL });
    }
  };

  const handleSave = async () => {
    if (hasValidationError || saving) return;
    setSaving(true);
    setServerError(null);
    try {
      await Promise.all([
        api.setAutoRefreshSettings(autoDraft),
        api.setRenewalSettings(renewalDraft),
      ]);
      onSaved();
      onClose();
    } catch (err) {
      setServerError(String(err));
    } finally {
      setSaving(false);
    }
  };

  const enabledProviderCount = PROVIDER_CONFIGS.filter(
    (p) => autoDraft[p.provider].enabled,
  ).length;

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/45 p-4 backdrop-blur-[2px]">
      <div
        className="flex max-h-[88vh] w-full max-w-xl flex-col rounded-2xl border shadow-2xl"
        style={{
          backgroundColor: "var(--bg-card)",
          borderColor: "var(--border-strong)",
        }}
      >
        {/* Header */}
        <div
          className="flex items-start justify-between gap-3 border-b px-5 py-4"
          style={{ borderColor: "var(--border-subtle)" }}
        >
          <div className="flex items-center gap-2.5">
            <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-blue-500/12 text-blue-600 dark:text-blue-400">
              <Settings className="h-5 w-5" />
            </div>
            <div>
              <h2 className="text-[15px] font-semibold">设置</h2>
              <p className="mt-0.5 text-[11px]" style={{ color: "var(--text-muted)" }}>
                按运营商独立配置后台额度自动刷新与本地凭证续期提醒
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="rounded-lg p-1 hover:bg-black/5 dark:hover:bg-white/5"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Top Segmented Tabs */}
        <div className="px-5 pt-3.5">
          <div
            className="grid grid-cols-2 gap-1 rounded-xl p-1"
            style={{ backgroundColor: "var(--bg-subtle)" }}
          >
            <button
              type="button"
              onClick={() => setTab("autoRefresh")}
              className="inline-flex items-center justify-center gap-1.5 rounded-lg py-1.5 text-[12px] font-medium transition-colors"
              style={{
                backgroundColor: tab === "autoRefresh" ? "var(--bg-card)" : "transparent",
                color: tab === "autoRefresh" ? "var(--text-primary)" : "var(--text-muted)",
                boxShadow: tab === "autoRefresh" ? "0 1px 2px rgba(0,0,0,0.08)" : "none",
              }}
            >
              <span>额度自动刷新</span>
              {enabledProviderCount > 0 && (
                <span className="rounded-full bg-blue-500/15 px-1.5 py-0 text-[10px] font-semibold text-blue-600 dark:text-blue-400">
                  {enabledProviderCount}
                </span>
              )}
              {hasAutoError && (
                <span className="h-1.5 w-1.5 rounded-full bg-rose-500" aria-hidden="true" />
              )}
            </button>

            <button
              type="button"
              onClick={() => setTab("renewal")}
              className="inline-flex items-center justify-center gap-1.5 rounded-lg py-1.5 text-[12px] font-medium transition-colors"
              style={{
                backgroundColor: tab === "renewal" ? "var(--bg-card)" : "transparent",
                color: tab === "renewal" ? "var(--text-primary)" : "var(--text-muted)",
                boxShadow: tab === "renewal" ? "0 1px 2px rgba(0,0,0,0.08)" : "none",
              }}
            >
              <span>凭证续期提醒</span>
              {hasRenewalError && (
                <span className="h-1.5 w-1.5 rounded-full bg-rose-500" aria-hidden="true" />
              )}
            </button>
          </div>
        </div>

        {/* Body */}
        <div className="flex-1 overflow-y-auto px-5 py-3.5">
          {loading ? (
            <div
              className="flex h-48 items-center justify-center gap-2 text-[12px]"
              style={{ color: "var(--text-muted)" }}
            >
              <Loader2 className="h-4 w-4 animate-spin" />
              <span>正在加载设置...</span>
            </div>
          ) : tab === "autoRefresh" ? (
            <div className="space-y-3">
              <div
                className="flex items-center gap-2 rounded-xl border px-3 py-2 text-[11px]"
                style={{
                  backgroundColor: "var(--bg-canvas)",
                  borderColor: "var(--border-subtle)",
                  color: "var(--text-muted)",
                }}
              >
                <ShieldCheck className="h-3.5 w-3.5 shrink-0 text-emerald-500" />
                <span>
                  后台无痕沙盒定时查询（关窗驻留菜单栏照常运行），单并发错峰执行；遇登录失效自动停刷该号
                </span>
              </div>

              {PROVIDER_CONFIGS.map((item) => {
                const p = item.provider;
                const cfg = autoDraft[p];
                const rowErr = autoErrors[p];
                const count = countsByProvider[p];
                const cliReady = cliReadyByProvider[p];
                const isCustomAll = customSlots[`${p}:all`];
                const isCustomActive = customSlots[`${p}:active`];
                const allSelectValue = isCustomAll ? "custom" : String(cfg.intervalMinutes);
                const activeSelectValue = isCustomActive
                  ? "custom"
                  : String(cfg.activeIntervalMinutes);

                return (
                  <section
                    key={p}
                    className="rounded-xl border p-3.5 space-y-3 transition-colors"
                    style={{
                      backgroundColor: "var(--bg-canvas)",
                      borderColor: rowErr
                        ? "rgba(244, 63, 94, 0.5)"
                        : cfg.enabled
                          ? "var(--border-strong)"
                          : "var(--border-subtle)",
                    }}
                  >
                    <div className="flex items-center justify-between gap-3">
                      <div className="flex min-w-0 flex-wrap items-center gap-2">
                        <BrandIcon provider={p} size={18} />
                        <span className="text-[13px] font-semibold">{item.name}</span>
                        <span
                          className="rounded-full px-2 py-0.5 text-[10px] font-medium"
                          style={{
                            backgroundColor: "var(--bg-subtle)",
                            color: "var(--text-muted)",
                          }}
                        >
                          {count} 个账号
                        </span>
                        {!cliReady && (
                          <span className="rounded-full bg-amber-500/12 px-2 py-0.5 text-[10px] font-medium text-amber-600 dark:text-amber-400">
                            未检测到 CLI
                          </span>
                        )}
                      </div>

                      <div className="flex shrink-0 items-center gap-2">
                        {!cfg.enabled && (
                          <span className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                            已关闭
                          </span>
                        )}
                        <button
                          type="button"
                          role="switch"
                          aria-checked={cfg.enabled}
                          aria-label={`${item.name} 自动刷新开关`}
                          onClick={() => {
                            const nextEnabled = !cfg.enabled;
                            if (
                              nextEnabled &&
                              cfg.intervalMinutes === 0 &&
                              cfg.activeIntervalMinutes === 0
                            ) {
                              updateProviderAuto(p, {
                                enabled: true,
                                intervalMinutes: 15,
                                activeIntervalMinutes: 5,
                              });
                            } else {
                              updateProviderAuto(p, { enabled: nextEnabled });
                            }
                          }}
                          className={`relative inline-flex h-5 w-9 shrink-0 items-center rounded-full transition-colors ${
                            cfg.enabled ? "bg-blue-600" : "bg-slate-400/50"
                          }`}
                        >
                          <span
                            className={`inline-block h-3.5 w-3.5 transform rounded-full bg-white shadow transition-transform ${
                              cfg.enabled ? "translate-x-[18px]" : "translate-x-[3px]"
                            }`}
                          />
                        </button>
                      </div>
                    </div>

                    {cfg.enabled && (
                      <div className="grid grid-cols-1 gap-3 pt-0.5 sm:grid-cols-2">
                        {/* 全部账号间隔 */}
                        <div className="space-y-1.5">
                          <label
                            className="block text-[11px] font-medium"
                            style={{ color: "var(--text-secondary)" }}
                          >
                            全部账号
                          </label>
                          <select
                            value={allSelectValue}
                            onChange={(e) => handleAllSelectChange(p, e.target.value)}
                            className="h-8 w-full rounded-lg border px-2.5 text-[12px] outline-none focus:border-blue-500"
                            style={{
                              backgroundColor: "var(--bg-card)",
                              borderColor: "var(--border-strong)",
                              color: "var(--text-primary)",
                            }}
                          >
                            <option value="5">每 5 分钟</option>
                            <option value="10">每 10 分钟</option>
                            <option value="15">每 15 分钟（推荐）</option>
                            <option value="30">每 30 分钟</option>
                            <option value="60">每 60 分钟</option>
                            <option value="0">仅刷当前在用账号</option>
                            <option value="custom">自定义…</option>
                          </select>
                          {isCustomAll && (
                            <div className="flex items-center gap-1.5 text-[12px]">
                              <span style={{ color: "var(--text-muted)" }}>每</span>
                              <input
                                type="number"
                                min={5}
                                max={1440}
                                value={
                                  Number.isNaN(cfg.intervalMinutes) ? "" : cfg.intervalMinutes
                                }
                                onChange={(e) => {
                                  const raw = e.target.value.trim();
                                  updateProviderAuto(p, {
                                    intervalMinutes: raw === "" ? NaN : Number(raw),
                                  });
                                }}
                                className="h-7 w-20 rounded-lg border px-2 text-center text-[12px] tabular-nums outline-none focus:border-blue-500"
                                style={{
                                  backgroundColor: "var(--bg-card)",
                                  borderColor: "var(--border-strong)",
                                  color: "var(--text-primary)",
                                }}
                              />
                              <span style={{ color: "var(--text-muted)" }}>分钟（5-1440）</span>
                            </div>
                          )}
                        </div>

                        {/* 当前在用账号间隔 */}
                        <div className="space-y-1.5">
                          <label
                            className="block text-[11px] font-medium"
                            style={{ color: "var(--text-secondary)" }}
                          >
                            当前在用账号
                          </label>
                          <select
                            value={activeSelectValue}
                            onChange={(e) => handleActiveSelectChange(p, e.target.value)}
                            className="h-8 w-full rounded-lg border px-2.5 text-[12px] outline-none focus:border-blue-500"
                            style={{
                              backgroundColor: "var(--bg-card)",
                              borderColor: "var(--border-strong)",
                              color: "var(--text-primary)",
                            }}
                          >
                            {cfg.intervalMinutes > 0 && (
                              <option value="0">
                                跟随全部账号
                                {!Number.isNaN(cfg.intervalMinutes)
                                  ? `（每 ${cfg.intervalMinutes} 分钟）`
                                  : ""}
                              </option>
                            )}
                            <option value="5">每 5 分钟（推荐）</option>
                            <option value="10">每 10 分钟</option>
                            <option value="15">每 15 分钟</option>
                            <option value="30">每 30 分钟</option>
                            <option value="60">每 60 分钟</option>
                            <option value="custom">自定义…</option>
                          </select>
                          {isCustomActive && (
                            <div className="flex items-center gap-1.5 text-[12px]">
                              <span style={{ color: "var(--text-muted)" }}>每</span>
                              <input
                                type="number"
                                min={5}
                                max={1440}
                                value={
                                  Number.isNaN(cfg.activeIntervalMinutes)
                                    ? ""
                                    : cfg.activeIntervalMinutes
                                }
                                onChange={(e) => {
                                  const raw = e.target.value.trim();
                                  updateProviderAuto(p, {
                                    activeIntervalMinutes: raw === "" ? NaN : Number(raw),
                                  });
                                }}
                                className="h-7 w-20 rounded-lg border px-2 text-center text-[12px] tabular-nums outline-none focus:border-blue-500"
                                style={{
                                  backgroundColor: "var(--bg-card)",
                                  borderColor: "var(--border-strong)",
                                  color: "var(--text-primary)",
                                }}
                              />
                              <span style={{ color: "var(--text-muted)" }}>分钟（5-1440）</span>
                            </div>
                          )}
                        </div>
                      </div>
                    )}

                    {rowErr && (
                      <div className="text-[11px] font-medium text-rose-600 dark:text-rose-400">
                        {rowErr}
                      </div>
                    )}
                  </section>
                );
              })}
            </div>
          ) : (
            <div className="space-y-3">
              <div
                className="rounded-xl border px-3 py-2 text-[11px]"
                style={{
                  backgroundColor: "var(--bg-canvas)",
                  borderColor: "var(--border-subtle)",
                  color: "var(--text-muted)",
                }}
              >
                超过设定天数未续期会先在本地核对，确认没续才标黄 / 标红；不会自动联网或主动续期
              </div>

              {PROVIDER_CONFIGS.map((row) => {
                const warnVal = renewalDraft[row.warnKey];
                const expireVal = renewalDraft[row.expireKey];
                const rowErr = renewalErrors[row.provider];
                return (
                  <section
                    key={row.provider}
                    className="rounded-xl border p-3.5 space-y-2"
                    style={{
                      backgroundColor: "var(--bg-canvas)",
                      borderColor: rowErr ? "rgba(244, 63, 94, 0.5)" : "var(--border-subtle)",
                    }}
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex items-center gap-2">
                        <BrandIcon provider={row.provider} size={18} />
                        <span className="text-[13px] font-semibold">{row.name}</span>
                      </div>

                      <div className="flex flex-wrap items-center gap-3 text-[12px]">
                        <label className="inline-flex items-center gap-1.5">
                          <span style={{ color: "var(--text-secondary)" }}>超过</span>
                          <input
                            type="number"
                            min={row.minWarn}
                            max={3649}
                            value={Number.isNaN(warnVal) ? "" : warnVal}
                            onChange={(e) => updateRenewalNum(row.warnKey, e.target.value)}
                            className="w-16 rounded-lg border px-2 py-1 text-center text-[12px] tabular-nums outline-none focus:border-blue-500"
                            style={{
                              backgroundColor: "var(--bg-card)",
                              borderColor: "var(--border-strong)",
                              color: "var(--text-primary)",
                            }}
                          />
                          <span className="font-medium text-amber-600 dark:text-amber-400">
                            天标黄
                          </span>
                        </label>

                        <label className="inline-flex items-center gap-1.5">
                          <span style={{ color: "var(--text-secondary)" }}>超过</span>
                          <input
                            type="number"
                            min={2}
                            max={3650}
                            value={Number.isNaN(expireVal) ? "" : expireVal}
                            onChange={(e) => updateRenewalNum(row.expireKey, e.target.value)}
                            className="w-16 rounded-lg border px-2 py-1 text-center text-[12px] tabular-nums outline-none focus:border-blue-500"
                            style={{
                              backgroundColor: "var(--bg-card)",
                              borderColor: "var(--border-strong)",
                              color: "var(--text-primary)",
                            }}
                          />
                          <span className="font-medium text-rose-600 dark:text-rose-400">
                            天标红
                          </span>
                        </label>
                      </div>
                    </div>

                    <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                      {row.renewalHint}
                    </div>

                    {rowErr && (
                      <div className="text-[11px] font-medium text-rose-600 dark:text-rose-400">
                        {rowErr}
                      </div>
                    )}
                  </section>
                );
              })}
            </div>
          )}

          {serverError && (
            <div className="mt-3 rounded-xl bg-rose-500/10 px-3 py-2 text-[12px] text-rose-600 dark:text-rose-400">
              {serverError}
            </div>
          )}
        </div>

        {/* Footer */}
        <div
          className="flex items-center justify-between gap-2 border-t px-5 py-3.5"
          style={{ borderColor: "var(--border-subtle)" }}
        >
          <button
            type="button"
            disabled={loading || saving}
            onClick={handleResetCurrentTab}
            title={
              tab === "autoRefresh"
                ? "恢复额度自动刷新默认设置"
                : "恢复凭证续期提醒默认设置"
            }
            className="inline-flex items-center gap-1.5 rounded-xl border px-3 py-2 text-[12px] font-medium transition-colors hover:bg-black/5 dark:hover:bg-white/5 disabled:opacity-50"
            style={{
              backgroundColor: "var(--bg-card)",
              borderColor: "var(--border-strong)",
              color: "var(--text-secondary)",
            }}
          >
            <RotateCcw className="h-3.5 w-3.5" />
            <span>恢复默认</span>
          </button>

          <div className="flex items-center gap-2">
            <button
              type="button"
              disabled={saving}
              onClick={onClose}
              className="rounded-xl border px-4 py-2 text-[12px] font-medium transition-colors hover:bg-black/5 dark:hover:bg-white/5 disabled:opacity-50"
              style={{
                backgroundColor: "var(--bg-card)",
                borderColor: "var(--border-strong)",
                color: "var(--text-primary)",
              }}
            >
              取消
            </button>
            <button
              type="button"
              disabled={loading || saving || hasValidationError}
              onClick={handleSave}
              className="inline-flex items-center gap-1.5 rounded-xl bg-blue-600 px-4 py-2 text-[12px] font-medium text-white shadow-sm transition-colors hover:bg-blue-700 disabled:opacity-50"
            >
              {saving && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
              <span>保存</span>
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}

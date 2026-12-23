import { useCallback, useEffect, useMemo, useState } from "react";
import {
  CheckCircle2,
  Clock,
  Edit3,
  History,
  Info,
  Loader2,
  Play,
  Plus,
  ShieldCheck,
  SkipForward,
  Trash2,
  XCircle,
  Zap,
} from "lucide-react";
import { api } from "../../lib/api";
import { formatCountdownShort, formatRelativeTime } from "../../lib/time";
import type {
  AccountRecord,
  AgyPoolId,
  Provider,
  ProviderWakeConfig,
  QuotaWindow,
  ToastItem,
  WakeHistoryEntry,
  WakeModelOption,
  WakeOverview,
  WakePlan,
} from "../../types";
import { ModelPicker } from "./ModelPicker";
import { WakePlanEditor } from "./WakePlanEditor";

interface WakePanelProps {
  provider: Provider;
  accounts: AccountRecord[];
  nowMs: number;
  pushToast: (type: ToastItem["type"], title: string, detail?: string) => void;
  onAccountsChanged: () => Promise<void>;
}

const PROVIDER_NAMES: Record<Provider, string> = {
  claude: "Claude",
  codex: "Codex",
  agy: "Antigravity",
};

const WEEKDAY_SHORT = ["周日", "周一", "周二", "周三", "周四", "周五", "周六"];

function formatTriggerSummary(plan: WakePlan): string {
  const t = plan.trigger;
  if (t.kind === "quotaReset") {
    const win = t.window === "7d" ? "每周 (7d)" : "5h";
    return `${win} 重置后 ${t.delayMinutes} 分钟检查并唤醒`;
  }
  if (t.kind === "daily") {
    const timeStr = t.times.join("、");
    if (t.weekdays.length === 0 || t.weekdays.length === 7) {
      return `每天 ${timeStr}`;
    }
    const sorted = [...t.weekdays].sort((a, b) => a - b);
    const isWorkdays =
      sorted.length === 5 && sorted.every((v, idx) => v === idx + 1);
    const dayStr = isWorkdays
      ? "周一至周五"
      : sorted.map((w) => WEEKDAY_SHORT[w] ?? String(w)).join("、");
    return `每天 ${timeStr}（${dayStr}）`;
  }
  if (t.everyMinutes >= 60 && t.everyMinutes % 60 === 0) {
    return `每 ${t.everyMinutes / 60} 小时`;
  }
  return `每 ${t.everyMinutes} 分钟`;
}

function formatNextRun(iso: string | null, nowMs: number): string {
  if (!iso) return "—";
  const ts = Date.parse(iso);
  if (Number.isNaN(ts)) return "—";
  if (ts <= nowMs) return "即将检查";
  const short = formatCountdownShort(iso, nowMs);
  const d = new Date(ts);
  const pad2 = (n: number) => (n < 10 ? `0${n}` : `${n}`);
  const clock = `${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
  return short ? `${short.text}后 (${clock})` : clock;
}

function formatHistoryClock(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  const pad2 = (n: number) => (n < 10 ? `0${n}` : `${n}`);
  return `${pad2(d.getMonth() + 1)}/${pad2(d.getDate())} ${pad2(d.getHours())}:${pad2(d.getMinutes())}:${pad2(d.getSeconds())}`;
}

function formatPoolName(pool: string | null): string {
  if (pool === "gemini") return "Gemini 池";
  if (pool === "third_party") return "Claude / GPT 第三方池";
  return pool ?? "";
}

function getRelevantWindows(acc: AccountRecord, agyPool: AgyPoolId): QuotaWindow[] {
  const snap = acc.quotaSnapshot;
  if (!snap) return [];
  if (acc.provider === "agy") {
    const pool = snap.pools.find((p) => p.id === agyPool);
    return pool?.windows ?? [];
  }
  return snap.windows;
}

interface RowRunState {
  status: "running" | "ok" | "error";
  message?: string;
}

export function WakePanel({
  provider,
  accounts,
  nowMs,
  pushToast,
  onAccountsChanged,
}: WakePanelProps) {
  const [config, setConfig] = useState<ProviderWakeConfig>({ provider, plans: [] });
  const [overview, setOverview] = useState<WakeOverview>({ plans: [], history: [] });
  const [models, setModels] = useState<WakeModelOption[]>([]);
  const [loading, setLoading] = useState(true);
  const [loadingModels, setLoadingModels] = useState(false);

  // 手动唤醒状态
  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [manualPool, setManualPool] = useState<AgyPoolId>("gemini");
  const [manualModel, setManualModel] = useState<string | null>(
    provider === "claude" ? "haiku" : null,
  );
  const [runningManual, setRunningManual] = useState(false);
  const [rowStatus, setRowStatus] = useState<Record<string, RowRunState>>({});

  // 计划编辑器弹窗
  const [editorOpen, setEditorOpen] = useState(false);
  const [editingPlan, setEditingPlan] = useState<WakePlan | null>(null);
  const [savingConfig, setSavingConfig] = useState(false);
  const [editorError, setEditorError] = useState<string | null>(null);

  const reloadOverview = useCallback(async () => {
    try {
      const ov = await api.getWakeOverview(provider);
      setOverview(ov);
    } catch (err) {
      pushToast("error", "加载唤醒概览失败", String(err));
    }
  }, [provider, pushToast]);

  const loadModels = useCallback(
    async (refresh: boolean) => {
      setLoadingModels(true);
      try {
        const list = await api.listWakeModels(provider, refresh);
        setModels(list);
        if (refresh) {
          pushToast("success", "模型列表已刷新", `共获取 ${list.length} 个可用模型`);
        }
      } catch (err) {
        if (refresh) {
          pushToast("error", "刷新模型列表失败", String(err));
        }
      } finally {
        setLoadingModels(false);
      }
    },
    [provider, pushToast],
  );

  // 切换运营商时重置并加载数据
  useEffect(() => {
    let active = true;
    setLoading(true);
    setRowStatus({});
    setManualPool("gemini");
    setManualModel(provider === "claude" ? "haiku" : null);
    setSelectedIds([]);

    Promise.all([
      api.getWakeConfig(provider),
      api.getWakeOverview(provider),
      api.listWakeModels(provider, false).catch(() => [] as WakeModelOption[]),
    ])
      .then(([cfg, ov, mods]) => {
        if (!active) return;
        setConfig(cfg);
        setOverview(ov);
        setModels(mods);
      })
      .catch((err) => {
        if (active) pushToast("error", "加载唤醒配置失败", String(err));
      })
      .finally(() => {
        if (active) setLoading(false);
      });

    return () => {
      active = false;
    };
  }, [provider, pushToast]);

  // 账号列表变化时移除已删除账号的勾选
  useEffect(() => {
    const valid = new Set(accounts.map((a) => a.id));
    setSelectedIds((prev) => prev.filter((id) => valid.has(id)));
  }, [accounts]);

  // 监听后台 wake-event 实时更新记录和概览
  useEffect(() => {
    let active = true;
    const unlistenPromise = api.onWakeEvent((entry: WakeHistoryEntry) => {
      if (!active || entry.provider !== provider) return;
      setOverview((prev) => ({
        ...prev,
        history: [entry, ...prev.history.filter((h) => h.id !== entry.id)].slice(0, 100),
      }));
      void reloadOverview();
    });
    return () => {
      active = false;
      void unlistenPromise.then((fn) => fn());
    };
  }, [provider, reloadOverview]);

  const planStatusMap = useMemo(() => {
    const m = new Map<string, (typeof overview.plans)[number]>();
    for (const p of overview.plans) {
      m.set(p.planId, p);
    }
    return m;
  }, [overview.plans]);

  const handleManualPoolChange = (nextPool: AgyPoolId) => {
    setManualPool(nextPool);
    if (manualModel) {
      const isGemini = manualModel.startsWith("gemini-");
      if ((nextPool === "gemini" && !isGemini) || (nextPool === "third_party" && isGemini)) {
        setManualModel(null);
      }
    }
  };

  const handleManualWake = async () => {
    if (selectedIds.length === 0 || runningManual) return;
    const targetIds = [...selectedIds];
    setRunningManual(true);
    setRowStatus((prev) => {
      const next = { ...prev };
      for (const id of targetIds) {
        next[id] = { status: "running", message: "正在无痕沙盒中唤醒..." };
      }
      return next;
    });

    try {
      const results = await api.wakeNow(
        provider,
        targetIds,
        manualModel?.trim() ? manualModel.trim() : null,
        provider === "agy" ? manualPool : null,
      );
      let okCount = 0;
      let failCount = 0;
      setRowStatus((prev) => {
        const next = { ...prev };
        for (const r of results) {
          if (r.ok) {
            okCount += 1;
            next[r.accountId] = { status: "ok", message: "唤醒成功" };
          } else {
            failCount += 1;
            next[r.accountId] = {
              status: "error",
              message: r.error ?? "唤醒失败",
            };
          }
        }
        return next;
      });
      await Promise.all([onAccountsChanged(), reloadOverview()]);
      pushToast(
        failCount > 0 ? "warning" : "success",
        `${PROVIDER_NAMES[provider]} 手动唤醒完成`,
        `成功 ${okCount} 个${failCount > 0 ? `，失败 ${failCount} 个` : ""}`,
      );
    } catch (err) {
      setRowStatus((prev) => {
        const next = { ...prev };
        for (const id of targetIds) {
          next[id] = { status: "error", message: String(err) };
        }
        return next;
      });
      pushToast("error", "手动唤醒失败", String(err));
    } finally {
      setRunningManual(false);
    }
  };

  const persistConfig = async (nextPlans: WakePlan[], successToast?: string) => {
    setSavingConfig(true);
    setEditorError(null);
    try {
      const saved = await api.setWakeConfig({ provider, plans: nextPlans });
      setConfig(saved);
      await reloadOverview();
      if (successToast) {
        pushToast("success", successToast);
      }
      return true;
    } catch (err) {
      setEditorError(String(err));
      pushToast("error", "保存唤醒计划失败", String(err));
      return false;
    } finally {
      setSavingConfig(false);
    }
  };

  const handleTogglePlan = async (plan: WakePlan) => {
    const nextPlans = config.plans.map((p) =>
      p.id === plan.id ? { ...p, enabled: !p.enabled } : p,
    );
    await persistConfig(
      nextPlans,
      plan.enabled ? `已暂停计划「${plan.name}」` : `已启用计划「${plan.name}」`,
    );
  };

  const handleDeletePlan = async (plan: WakePlan) => {
    const nextPlans = config.plans.filter((p) => p.id !== plan.id);
    await persistConfig(nextPlans, `已删除计划「${plan.name}」`);
  };

  const handleSavePlanFromModal = async (plan: WakePlan) => {
    const exists = plan.id !== "" && config.plans.some((p) => p.id === plan.id);
    const nextPlans = exists
      ? config.plans.map((p) => (p.id === plan.id ? plan : p))
      : [...config.plans, plan];
    const ok = await persistConfig(
      nextPlans,
      exists ? `已更新计划「${plan.name}」` : `已创建计划「${plan.name}」`,
    );
    if (ok) {
      setEditorOpen(false);
      setEditingPlan(null);
    }
  };

  const allSelected = accounts.length > 0 && selectedIds.length === accounts.length;

  return (
    <div className="mx-auto max-w-5xl space-y-5 pb-6">
      {/* Info Banner */}
      <div
        className="flex flex-wrap items-center gap-x-2.5 gap-y-1 rounded-xl border px-3.5 py-2 text-[11px]"
        style={{
          backgroundColor: "var(--bg-card)",
          borderColor: "var(--border-subtle)",
          color: "var(--text-muted)",
        }}
      >
        <span className="inline-flex items-center gap-1.5">
          <ShieldCheck className="h-3.5 w-3.5 shrink-0 text-emerald-500" />
          <span>唤醒在一次性沙盒中运行，不留本地会话</span>
        </span>
        <span aria-hidden="true">·</span>
        <span className="inline-flex items-center gap-1.5">
          <Info className="h-3.5 w-3.5 shrink-0 text-blue-500" />
          <span>自动唤醒需保持 Quiver 运行（关窗后驻留菜单栏）</span>
        </span>
      </div>

      {loading ? (
        <div
          className="flex h-52 items-center justify-center gap-2 text-[13px]"
          style={{ color: "var(--text-muted)" }}
        >
          <Loader2 className="h-4 w-4 animate-spin" />
          <span>正在加载唤醒配置...</span>
        </div>
      ) : (
        <>
          {/* Card 1: 手动单次唤醒 */}
          <section
            className="rounded-2xl border p-5 space-y-4"
            style={{
              backgroundColor: "var(--bg-card)",
              borderColor: "var(--border-subtle)",
              boxShadow: "var(--shadow-card)",
            }}
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <Zap className="h-4 w-4 text-amber-500" />
                <h2 className="text-[14px] font-semibold">手动单次唤醒</h2>
                <span
                  className="rounded-full px-2 py-0.5 text-[11px]"
                  style={{
                    backgroundColor: "var(--bg-subtle)",
                    color: "var(--text-muted)",
                  }}
                >
                  已选 {selectedIds.length} / {accounts.length}
                </span>
              </div>

              {accounts.length > 0 && (
                <button
                  type="button"
                  onClick={() =>
                    setSelectedIds(allSelected ? [] : accounts.map((a) => a.id))
                  }
                  className="text-[12px] font-medium text-blue-600 hover:underline dark:text-blue-400"
                >
                  {allSelected ? "取消全选" : "全选账号"}
                </button>
              )}
            </div>

            {/* 配置区：池（agy）+ 模型 + 立即执行按钮 */}
            <div className="grid gap-3 md:grid-cols-[1fr_auto] md:items-end">
              <div className="grid gap-3 sm:grid-cols-2">
                {provider === "agy" && (
                  <div className="space-y-1">
                    <div className="text-[11px] font-medium" style={{ color: "var(--text-muted)" }}>
                      额度池
                    </div>
                    <div
                      className="grid grid-cols-2 gap-1 rounded-xl p-1"
                      style={{ backgroundColor: "var(--bg-subtle)" }}
                    >
                      {(
                        [
                          { id: "gemini", label: "Gemini 池" },
                          { id: "third_party", label: "Claude / GPT 池" },
                        ] as const
                      ).map((opt) => {
                        const active = manualPool === opt.id;
                        return (
                          <button
                            key={opt.id}
                            type="button"
                            onClick={() => handleManualPoolChange(opt.id)}
                            className="rounded-lg py-1.5 text-[12px] font-medium transition-colors"
                            style={{
                              backgroundColor: active ? "var(--bg-card)" : "transparent",
                              color: active ? "var(--text-primary)" : "var(--text-muted)",
                              boxShadow: active ? "0 1px 2px rgba(0,0,0,0.08)" : "none",
                            }}
                          >
                            {opt.label}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                )}

                <div className={`space-y-1 ${provider === "agy" ? "" : "sm:col-span-2"}`}>
                  <div className="text-[11px] font-medium" style={{ color: "var(--text-muted)" }}>
                    唤醒模型
                  </div>
                  <ModelPicker
                    provider={provider}
                    agyPool={provider === "agy" ? manualPool : null}
                    models={models}
                    value={manualModel}
                    onChange={setManualModel}
                    loadingModels={loadingModels}
                    onRefreshModels={provider === "agy" ? () => loadModels(true) : undefined}
                  />
                </div>
              </div>

              <button
                type="button"
                disabled={selectedIds.length === 0 || runningManual}
                onClick={handleManualWake}
                className="inline-flex h-9 items-center justify-center gap-1.5 rounded-xl bg-blue-600 px-4 text-[12px] font-medium text-white shadow-sm transition-colors hover:bg-blue-700 disabled:opacity-50"
              >
                {runningManual ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Play className="h-3.5 w-3.5" />
                )}
                <span>
                  {runningManual ? "唤醒中…" : `唤醒 (${selectedIds.length})`}
                </span>
              </button>
            </div>

            {/* 账号复选列表 */}
            {accounts.length === 0 ? (
              <div
                className="rounded-xl border p-6 text-center text-[12px]"
                style={{
                  backgroundColor: "var(--bg-canvas)",
                  borderColor: "var(--border-subtle)",
                  color: "var(--text-muted)",
                }}
              >
                暂无 {PROVIDER_NAMES[provider]} 账号，请先在账号分组页导入或捕获本机登录
              </div>
            ) : (
              <div
                className="divide-y rounded-xl border"
                style={{
                  backgroundColor: "var(--bg-canvas)",
                  borderColor: "var(--border-subtle)",
                }}
              >
                {accounts.map((acc) => {
                  const checked = selectedIds.includes(acc.id);
                  const wins = getRelevantWindows(acc, manualPool);
                  const st = rowStatus[acc.id];
                  return (
                    <label
                      key={acc.id}
                      className="flex cursor-pointer flex-wrap items-center justify-between gap-3 px-3.5 py-2.5 text-[12px] transition-colors hover:bg-black/[0.025] dark:hover:bg-white/[0.025]"
                    >
                      <div className="flex min-w-0 items-center gap-2.5">
                        <input
                          type="checkbox"
                          checked={checked}
                          onChange={() =>
                            setSelectedIds((prev) =>
                              prev.includes(acc.id)
                                ? prev.filter((x) => x !== acc.id)
                                : [...prev, acc.id],
                            )
                          }
                          className="accent-blue-600"
                        />
                        <div className="min-w-0">
                          <div className="flex items-center gap-1.5">
                            <span className="truncate font-medium">
                              {acc.customLabel || acc.email}
                            </span>
                            {acc.isActive && (
                              <span className="rounded-full bg-emerald-500/15 px-1.5 py-0.5 text-[10px] font-medium text-emerald-600 dark:text-emerald-400">
                                激活
                              </span>
                            )}
                            {acc.planType && (
                              <span
                                className="rounded-full px-1.5 py-0.5 text-[10px]"
                                style={{
                                  backgroundColor: "var(--bg-subtle)",
                                  color: "var(--text-secondary)",
                                }}
                              >
                                {acc.planType}
                              </span>
                            )}
                          </div>
                          {acc.customLabel && (
                            <div
                              className="truncate text-[11px]"
                              style={{ color: "var(--text-muted)" }}
                            >
                              {acc.email}
                            </div>
                          )}
                        </div>
                      </div>

                      <div className="flex flex-wrap items-center gap-3 text-[11px]">
                        {wins.length > 0 ? (
                          wins.map((w) => {
                            const cd = formatCountdownShort(w.resetAt, nowMs);
                            return (
                              <span
                                key={w.id}
                                className="inline-flex items-center gap-1 rounded-lg px-2 py-0.5 tabular-nums"
                                style={{
                                  backgroundColor: "var(--bg-card)",
                                  color: "var(--text-secondary)",
                                }}
                              >
                                <span style={{ color: "var(--text-muted)" }}>{w.windowKind}</span>
                                <span className="font-medium">{w.remainingPercent}%</span>
                                {(cd || w.resetText) && (
                                  <span style={{ color: "var(--text-muted)" }}>
                                    · {cd ? cd.text : w.resetText}
                                  </span>
                                )}
                              </span>
                            );
                          })
                        ) : (
                          <span style={{ color: "var(--text-muted)" }}>暂无额度记录</span>
                        )}

                        <span style={{ color: "var(--text-muted)" }}>
                          上次唤醒：
                          {acc.quotaSnapshot?.lastWakeAt
                            ? formatRelativeTime(acc.quotaSnapshot.lastWakeAt, nowMs)
                            : "从未"}
                        </span>

                        {st && (
                          <span
                            className={`inline-flex max-w-[240px] items-center gap-1 truncate font-medium ${
                              st.status === "ok"
                                ? "text-emerald-600 dark:text-emerald-400"
                                : st.status === "error"
                                  ? "text-rose-600 dark:text-rose-400"
                                  : "text-blue-600 dark:text-blue-400"
                            }`}
                            title={st.message}
                          >
                            {st.status === "running" && (
                              <Loader2 className="h-3 w-3 shrink-0 animate-spin" />
                            )}
                            {st.status === "ok" && (
                              <CheckCircle2 className="h-3 w-3 shrink-0" />
                            )}
                            {st.status === "error" && (
                              <XCircle className="h-3 w-3 shrink-0" />
                            )}
                            <span className="truncate">{st.message}</span>
                          </span>
                        )}
                      </div>
                    </label>
                  );
                })}
              </div>
            )}
          </section>

          {/* Card 2: 自动唤醒计划 */}
          <section
            className="rounded-2xl border p-5 space-y-4"
            style={{
              backgroundColor: "var(--bg-card)",
              borderColor: "var(--border-subtle)",
              boxShadow: "var(--shadow-card)",
            }}
          >
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <Clock className="h-4 w-4 text-blue-500" />
                <h2 className="text-[14px] font-semibold">自动唤醒计划</h2>
                <span
                  className="rounded-full px-2 py-0.5 text-[11px]"
                  style={{
                    backgroundColor: "var(--bg-subtle)",
                    color: "var(--text-muted)",
                  }}
                >
                  {config.plans.length} 条
                </span>
              </div>

              <button
                type="button"
                onClick={() => {
                  setEditingPlan(null);
                  setEditorError(null);
                  setEditorOpen(true);
                }}
                title="新建计划"
                aria-label="新建计划"
                className="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-xl bg-blue-600 text-white shadow-sm transition-colors hover:bg-blue-700"
              >
                <Plus className="h-4 w-4" />
              </button>
            </div>

            {config.plans.length === 0 ? (
              <div
                className="rounded-xl border border-dashed p-6 text-center text-[12px]"
                style={{
                  borderColor: "var(--border-strong)",
                  color: "var(--text-muted)",
                }}
              >
                还没有配置自动唤醒计划。点击右上角「新建计划」，可按额度窗口重置、每天定时或固定间隔自动唤醒。
              </div>
            ) : (
              <div className="space-y-2.5">
                {config.plans.map((plan) => {
                  const status = planStatusMap.get(plan.id);
                  return (
                    <div
                      key={plan.id}
                      className="flex flex-wrap items-center justify-between gap-3 rounded-xl border px-4 py-3"
                      style={{
                        backgroundColor: "var(--bg-canvas)",
                        borderColor: "var(--border-subtle)",
                        opacity: plan.enabled ? 1 : 0.65,
                      }}
                    >
                      <div className="flex min-w-0 items-start gap-3">
                        {/* Toggle */}
                        <button
                          type="button"
                          role="switch"
                          aria-checked={plan.enabled}
                          disabled={savingConfig}
                          onClick={() => handleTogglePlan(plan)}
                          className={`mt-0.5 relative inline-flex h-5 w-9 shrink-0 items-center rounded-full transition-colors ${
                            plan.enabled ? "bg-blue-600" : "bg-slate-400/50"
                          }`}
                          title={plan.enabled ? "点击暂停计划" : "点击启用计划"}
                        >
                          <span
                            className={`inline-block h-3.5 w-3.5 transform rounded-full bg-white shadow transition-transform ${
                              plan.enabled ? "translate-x-[18px]" : "translate-x-[3px]"
                            }`}
                          />
                        </button>

                        <div className="min-w-0 space-y-1">
                          <div className="flex flex-wrap items-center gap-2">
                            <span className="text-[13px] font-semibold">{plan.name}</span>
                            {plan.agyPool && (
                              <span className="rounded-full bg-blue-500/12 px-2 py-0.5 text-[10px] font-medium text-blue-600 dark:text-blue-400">
                                {formatPoolName(plan.agyPool)}
                              </span>
                            )}
                            <span
                              className="rounded-full px-2 py-0.5 text-[10px] font-mono"
                              style={{
                                backgroundColor: "var(--bg-subtle)",
                                color: "var(--text-secondary)",
                              }}
                            >
                              {plan.model ?? (provider === "claude" ? "haiku" : "默认模型")}
                            </span>
                            <span
                              className="text-[11px]"
                              style={{ color: "var(--text-muted)" }}
                            >
                              {plan.accountIds.length} 个账号
                            </span>
                          </div>
                          <div
                            className="flex flex-wrap items-center gap-x-3 gap-y-0.5 text-[11px]"
                            style={{ color: "var(--text-muted)" }}
                          >
                            <span>{formatTriggerSummary(plan)}</span>
                            <span>
                              下次执行：
                              {plan.enabled
                                ? formatNextRun(status?.nextRunAt ?? null, nowMs)
                                : "已暂停"}
                            </span>
                          </div>
                        </div>
                      </div>

                      <div className="flex items-center gap-1.5">
                        <button
                          type="button"
                          onClick={() => {
                            setEditingPlan(plan);
                            setEditorError(null);
                            setEditorOpen(true);
                          }}
                          title="编辑计划"
                          aria-label="编辑计划"
                          className="inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-lg border transition-colors hover:bg-black/5 dark:hover:bg-white/5"
                          style={{
                            backgroundColor: "var(--bg-card)",
                            borderColor: "var(--border-strong)",
                            color: "var(--text-secondary)",
                          }}
                        >
                          <Edit3 className="h-3.5 w-3.5" />
                        </button>
                        <button
                          type="button"
                          disabled={savingConfig}
                          onClick={() => handleDeletePlan(plan)}
                          title="删除计划"
                          aria-label="删除计划"
                          className="inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-lg border text-rose-600 transition-colors hover:bg-rose-500/10 disabled:opacity-50 dark:text-rose-400"
                          style={{
                            backgroundColor: "var(--bg-card)",
                            borderColor: "var(--border-strong)",
                          }}
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </section>

          {/* Card 3: 唤醒记录 */}
          <section
            className="rounded-2xl border p-5 space-y-3"
            style={{
              backgroundColor: "var(--bg-card)",
              borderColor: "var(--border-subtle)",
              boxShadow: "var(--shadow-card)",
            }}
          >
            <div className="flex items-center gap-2">
              <History className="h-4 w-4 text-slate-500" />
              <h2 className="text-[14px] font-semibold">唤醒记录</h2>
              <span
                className="rounded-full px-2 py-0.5 text-[11px]"
                style={{
                  backgroundColor: "var(--bg-subtle)",
                  color: "var(--text-muted)",
                }}
              >
                最近 {overview.history.length} 条
              </span>
            </div>

            {overview.history.length === 0 ? (
              <div
                className="rounded-xl border p-5 text-center text-[12px]"
                style={{
                  backgroundColor: "var(--bg-canvas)",
                  borderColor: "var(--border-subtle)",
                  color: "var(--text-muted)",
                }}
              >
                暂无唤醒记录
              </div>
            ) : (
              <div
                className="max-h-80 divide-y overflow-y-auto rounded-xl border"
                style={{
                  backgroundColor: "var(--bg-canvas)",
                  borderColor: "var(--border-subtle)",
                }}
              >
                {overview.history.map((h) => {
                  const isSkip = h.action === "skip";
                  return (
                    <div
                      key={h.id}
                      className="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2.5 text-[12px]"
                    >
                      <div className="flex min-w-0 items-center gap-2.5">
                        {isSkip ? (
                          <SkipForward className="h-4 w-4 shrink-0 text-amber-500" />
                        ) : h.ok ? (
                          <CheckCircle2 className="h-4 w-4 shrink-0 text-emerald-500" />
                        ) : (
                          <XCircle className="h-4 w-4 shrink-0 text-rose-500" />
                        )}
                        <div className="min-w-0">
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span className="font-medium">{h.email || h.accountId}</span>
                            <span
                              className="rounded-full px-1.5 py-0.5 text-[10px]"
                              style={{
                                backgroundColor: "var(--bg-subtle)",
                                color: "var(--text-secondary)",
                              }}
                            >
                              {h.planName ?? "手动"}
                            </span>
                            <span
                              className={`rounded-full px-1.5 py-0.5 text-[10px] font-medium ${
                                isSkip
                                  ? "bg-amber-500/15 text-amber-600 dark:text-amber-400"
                                  : h.ok
                                    ? "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400"
                                    : "bg-rose-500/15 text-rose-600 dark:text-rose-400"
                              }`}
                            >
                              {isSkip ? "顺延" : h.ok ? "唤醒成功" : "失败"}
                            </span>
                            {h.agyPool && (
                              <span className="text-[10px] text-blue-600 dark:text-blue-400">
                                {formatPoolName(h.agyPool)}
                              </span>
                            )}
                            {h.model && (
                              <span
                                className="font-mono text-[10px]"
                                style={{ color: "var(--text-muted)" }}
                              >
                                {h.model}
                              </span>
                            )}
                          </div>
                          <div
                            className="mt-0.5 truncate text-[11px]"
                            style={{ color: "var(--text-muted)" }}
                            title={h.message}
                          >
                            {h.message}
                          </div>
                        </div>
                      </div>

                      <div
                        className="shrink-0 text-right text-[11px] tabular-nums"
                        style={{ color: "var(--text-muted)" }}
                        title={h.at}
                      >
                        <div>{formatRelativeTime(h.at, nowMs)}</div>
                        <div className="text-[10px]">{formatHistoryClock(h.at)}</div>
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </section>
        </>
      )}

      <WakePlanEditor
        open={editorOpen}
        provider={provider}
        accounts={accounts}
        models={models}
        loadingModels={loadingModels}
        onRefreshModels={provider === "agy" ? () => loadModels(true) : undefined}
        initialPlan={editingPlan}
        saving={savingConfig}
        serverError={editorError}
        onClose={() => {
          setEditorOpen(false);
          setEditingPlan(null);
          setEditorError(null);
        }}
        onSubmit={handleSavePlanFromModal}
      />
    </div>
  );
}

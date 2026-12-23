import { useEffect, useState } from "react";
import { Loader2, Plus, Trash2, X, Zap } from "lucide-react";
import type {
  AccountRecord,
  AgyPoolId,
  Provider,
  WakeModelOption,
  WakePlan,
  WakeTrigger,
} from "../../types";
import { ModelPicker } from "./ModelPicker";

interface WakePlanEditorProps {
  open: boolean;
  provider: Provider;
  accounts: AccountRecord[];
  models: WakeModelOption[];
  loadingModels: boolean;
  onRefreshModels?: () => void;
  initialPlan: WakePlan | null;
  saving: boolean;
  serverError: string | null;
  onClose: () => void;
  onSubmit: (plan: WakePlan) => Promise<void>;
}

const WEEKDAY_LABELS = ["周日", "周一", "周二", "周三", "周四", "周五", "周六"];

type TriggerKind = WakeTrigger["kind"];

export function WakePlanEditor({
  open,
  provider,
  accounts,
  models,
  loadingModels,
  onRefreshModels,
  initialPlan,
  saving,
  serverError,
  onClose,
  onSubmit,
}: WakePlanEditorProps) {
  const [name, setName] = useState("");
  const [agyPool, setAgyPool] = useState<AgyPoolId>("gemini");
  const [triggerKind, setTriggerKind] = useState<TriggerKind>("quotaReset");
  const [windowKind, setWindowKind] = useState<"5h" | "7d">("5h");
  const [delayMinutes, setDelayMinutes] = useState(1);
  const [fallbackCheckMinutes, setFallbackCheckMinutes] = useState(30);
  const [times, setTimes] = useState<string[]>(["08:00"]);
  const [weekdays, setWeekdays] = useState<number[]>([]);
  const [intervalValue, setIntervalValue] = useState(5);
  const [intervalUnit, setIntervalUnit] = useState<"minutes" | "hours">("hours");
  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [model, setModel] = useState<string | null>(provider === "claude" ? "haiku" : null);
  const [localError, setLocalError] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    setLocalError(null);
    if (initialPlan) {
      setName(initialPlan.name);
      setAgyPool(initialPlan.agyPool ?? "gemini");
      setSelectedIds(initialPlan.accountIds);
      setModel(initialPlan.model ?? (provider === "claude" ? "haiku" : null));
      setTriggerKind(initialPlan.trigger.kind);
      if (initialPlan.trigger.kind === "quotaReset") {
        setWindowKind(initialPlan.trigger.window);
        setDelayMinutes(initialPlan.trigger.delayMinutes);
        setFallbackCheckMinutes(initialPlan.trigger.fallbackCheckMinutes);
      } else if (initialPlan.trigger.kind === "daily") {
        setTimes(initialPlan.trigger.times.length > 0 ? initialPlan.trigger.times : ["08:00"]);
        setWeekdays(initialPlan.trigger.weekdays);
      } else {
        const mins = initialPlan.trigger.everyMinutes;
        if (mins >= 60 && mins % 60 === 0) {
          setIntervalUnit("hours");
          setIntervalValue(mins / 60);
        } else {
          setIntervalUnit("minutes");
          setIntervalValue(mins);
        }
      }
    } else {
      setName("");
      setAgyPool("gemini");
      setTriggerKind("quotaReset");
      setWindowKind("5h");
      setDelayMinutes(1);
      setFallbackCheckMinutes(30);
      setTimes(["08:00"]);
      setWeekdays([]);
      setIntervalValue(5);
      setIntervalUnit("hours");
      setSelectedIds(accounts.map((a) => a.id));
      setModel(provider === "claude" ? "haiku" : null);
    }
  }, [open, initialPlan, provider, accounts]);

  if (!open) return null;

  const toggleAccount = (id: string) => {
    setSelectedIds((prev) =>
      prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id],
    );
  };

  const toggleWeekday = (wd: number) => {
    setWeekdays((prev) =>
      prev.includes(wd) ? prev.filter((x) => x !== wd) : [...prev, wd].sort((a, b) => a - b),
    );
  };

  const handlePoolChange = (nextPool: AgyPoolId) => {
    setAgyPool(nextPool);
    if (model) {
      const isGemini = model.startsWith("gemini-");
      if ((nextPool === "gemini" && !isGemini) || (nextPool === "third_party" && isGemini)) {
        setModel(null);
      }
    }
  };

  const handleSave = async () => {
    setLocalError(null);
    const trimmedName = name.trim();
    if (trimmedName.length === 0 || trimmedName.length > 40) {
      setLocalError("计划名称长度需在 1 到 40 个字符之间");
      return;
    }
    if (selectedIds.length === 0) {
      setLocalError("请至少勾选 1 个账号");
      return;
    }

    let trigger: WakeTrigger;
    if (triggerKind === "quotaReset") {
      if (!Number.isInteger(delayMinutes) || delayMinutes < 0 || delayMinutes > 60) {
        setLocalError("重置后延迟需为 0 到 60 分钟之间的整数");
        return;
      }
      if (
        !Number.isInteger(fallbackCheckMinutes) ||
        fallbackCheckMinutes < 10 ||
        fallbackCheckMinutes > 360
      ) {
        setLocalError("兜底检查间隔需为 10 到 360 分钟之间的整数");
        return;
      }
      trigger = {
        kind: "quotaReset",
        window: windowKind,
        delayMinutes,
        fallbackCheckMinutes,
      };
    } else if (triggerKind === "daily") {
      const cleanedTimes = times.map((t) => t.trim()).filter((t) => /^\d{2}:\d{2}$/.test(t));
      if (cleanedTimes.length === 0 || cleanedTimes.length > 12) {
        setLocalError("请配置 1 到 12 个有效时间点（HH:MM）");
        return;
      }
      trigger = {
        kind: "daily",
        times: Array.from(new Set(cleanedTimes)).sort(),
        weekdays,
      };
    } else {
      const everyMinutes =
        intervalUnit === "hours" ? Math.round(intervalValue * 60) : Math.round(intervalValue);
      if (!Number.isFinite(everyMinutes) || everyMinutes < 30 || everyMinutes > 10080) {
        setLocalError("固定间隔需在 30 分钟到 7 天（168 小时）之间");
        return;
      }
      trigger = {
        kind: "interval",
        everyMinutes,
      };
    }

    const cleanedModel = model?.trim() ? model.trim() : null;
    if (provider === "agy" && cleanedModel) {
      const isGemini = cleanedModel.startsWith("gemini-");
      if (agyPool === "gemini" && !isGemini) {
        setLocalError("Gemini 池必须选择 gemini- 开头的模型");
        return;
      }
      if (agyPool === "third_party" && isGemini) {
        setLocalError("第三方池不能选择 gemini- 模型");
        return;
      }
    }

    const plan: WakePlan = {
      id: initialPlan?.id ?? "",
      name: trimmedName,
      enabled: initialPlan?.enabled ?? true,
      accountIds: selectedIds,
      model: cleanedModel,
      agyPool: provider === "agy" ? agyPool : null,
      trigger,
      createdAt: initialPlan?.createdAt ?? "",
      updatedAt: initialPlan?.updatedAt ?? "",
    };

    await onSubmit(plan);
  };

  const displayError = localError ?? serverError;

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
            <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-amber-500/12 text-amber-500">
              <Zap className="h-5 w-5" />
            </div>
            <div>
              <h2 className="text-[15px] font-semibold">
                {initialPlan ? "编辑唤醒计划" : "新建唤醒计划"}
              </h2>
              <p className="mt-0.5 text-[11px]" style={{ color: "var(--text-muted)" }}>
                按计划自动在无痕沙盒中唤醒所选账号，执行结束后彻底删除沙盒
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

        {/* Body */}
        <div className="flex-1 space-y-4 overflow-y-auto px-5 py-4">
          {/* Name */}
          <div className="space-y-1.5">
            <label className="text-[12px] font-medium" style={{ color: "var(--text-secondary)" }}>
              计划名称
            </label>
            <input
              type="text"
              maxLength={40}
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder={
                provider === "agy"
                  ? "例如：Gemini 5h 重置自动唤醒"
                  : "例如：5h 窗口重置自动唤醒"
              }
              className="h-9 w-full rounded-xl border px-3 text-[12px] outline-none focus:border-blue-500"
              style={{
                backgroundColor: "var(--bg-canvas)",
                borderColor: "var(--border-strong)",
                color: "var(--text-primary)",
              }}
            />
          </div>

          {/* Agy Pool */}
          {provider === "agy" && (
            <div className="space-y-1.5">
              <label className="text-[12px] font-medium" style={{ color: "var(--text-secondary)" }}>
                目标额度池（每个计划绑定一个池）
              </label>
              <div
                className="grid grid-cols-2 gap-1.5 rounded-xl p-1"
                style={{ backgroundColor: "var(--bg-subtle)" }}
              >
                {(
                  [
                    { id: "gemini", label: "Gemini 模型池" },
                    { id: "third_party", label: "Claude / GPT 第三方池" },
                  ] as const
                ).map((opt) => {
                  const active = agyPool === opt.id;
                  return (
                    <button
                      key={opt.id}
                      type="button"
                      onClick={() => handlePoolChange(opt.id)}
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

          {/* Trigger Kind */}
          <div className="space-y-2">
            <label className="text-[12px] font-medium" style={{ color: "var(--text-secondary)" }}>
              触发方式
            </label>
            <div
              className="grid grid-cols-3 gap-1 rounded-xl p-1"
              style={{ backgroundColor: "var(--bg-subtle)" }}
            >
              {(
                [
                  { id: "quotaReset", label: "额度窗口重置" },
                  { id: "daily", label: "每天定时" },
                  { id: "interval", label: "固定间隔" },
                ] as const
              ).map((opt) => {
                const active = triggerKind === opt.id;
                return (
                  <button
                    key={opt.id}
                    type="button"
                    onClick={() => setTriggerKind(opt.id)}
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

            <div
              className="rounded-xl border p-3.5 space-y-3"
              style={{
                backgroundColor: "var(--bg-canvas)",
                borderColor: "var(--border-subtle)",
              }}
            >
              {triggerKind === "quotaReset" && (
                <>
                  <div className="flex flex-wrap items-center gap-4 text-[12px]">
                    <span style={{ color: "var(--text-secondary)" }}>监听窗口：</span>
                    {(
                      [
                        { id: "5h", label: "5 小时窗口 (5h)" },
                        { id: "7d", label: "每周限额 (7d)" },
                      ] as const
                    ).map((w) => (
                      <label key={w.id} className="inline-flex cursor-pointer items-center gap-1.5">
                        <input
                          type="radio"
                          name="wake-window"
                          checked={windowKind === w.id}
                          onChange={() => setWindowKind(w.id)}
                          className="accent-blue-600"
                        />
                        <span>{w.label}</span>
                      </label>
                    ))}
                  </div>

                  <div className="grid grid-cols-2 gap-3 text-[12px]">
                    <label className="space-y-1">
                      <span className="block text-[11px]" style={{ color: "var(--text-muted)" }}>
                        重置后延迟（0-60 分钟）
                      </span>
                      <input
                        type="number"
                        min={0}
                        max={60}
                        value={delayMinutes}
                        onChange={(e) => setDelayMinutes(Number(e.target.value))}
                        className="h-8 w-full rounded-lg border px-2.5 text-[12px] tabular-nums outline-none focus:border-blue-500"
                        style={{
                          backgroundColor: "var(--bg-card)",
                          borderColor: "var(--border-strong)",
                          color: "var(--text-primary)",
                        }}
                      />
                    </label>
                    <label className="space-y-1">
                      <span className="block text-[11px]" style={{ color: "var(--text-muted)" }}>
                        查不到重置时间时，每隔几分钟再查（10-360）
                      </span>
                      <input
                        type="number"
                        min={10}
                        max={360}
                        value={fallbackCheckMinutes}
                        onChange={(e) => setFallbackCheckMinutes(Number(e.target.value))}
                        className="h-8 w-full rounded-lg border px-2.5 text-[12px] tabular-nums outline-none focus:border-blue-500"
                        style={{
                          backgroundColor: "var(--bg-card)",
                          borderColor: "var(--border-strong)",
                          color: "var(--text-primary)",
                        }}
                      />
                    </label>
                  </div>

                  <p className="text-[11px] leading-relaxed" style={{ color: "var(--text-muted)" }}>
                    到点先查一次额度：倒计时没在走才唤醒；已在走就顺延到下次重置。只看重置时间，不看用量百分比。
                  </p>
                </>
              )}

              {triggerKind === "daily" && (
                <>
                  <div className="space-y-2">
                    <div className="flex items-center justify-between">
                      <span className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                        本地时间点（最多 12 个）
                      </span>
                      {times.length < 12 && (
                        <button
                          type="button"
                          onClick={() => setTimes((prev) => [...prev, "12:00"])}
                          className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-[11px] font-medium text-blue-600 hover:bg-blue-500/10 dark:text-blue-400"
                        >
                          <Plus className="h-3 w-3" />
                          <span>添加时间点</span>
                        </button>
                      )}
                    </div>
                    <div className="flex flex-wrap gap-2">
                      {times.map((t, idx) => (
                        <div key={idx} className="inline-flex items-center gap-1">
                          <input
                            type="time"
                            value={t}
                            onChange={(e) =>
                              setTimes((prev) =>
                                prev.map((item, i) => (i === idx ? e.target.value : item)),
                              )
                            }
                            className="h-8 rounded-lg border px-2 text-[12px] tabular-nums outline-none focus:border-blue-500"
                            style={{
                              backgroundColor: "var(--bg-card)",
                              borderColor: "var(--border-strong)",
                              color: "var(--text-primary)",
                            }}
                          />
                          {times.length > 1 && (
                            <button
                              type="button"
                              onClick={() =>
                                setTimes((prev) => prev.filter((_, i) => i !== idx))
                              }
                              className="rounded-lg p-1 text-rose-500 hover:bg-rose-500/10"
                              title="删除该时间点"
                            >
                              <Trash2 className="h-3.5 w-3.5" />
                            </button>
                          )}
                        </div>
                      ))}
                    </div>
                  </div>

                  <div className="space-y-1.5">
                    <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                      重复星期（全部不选表示每天）
                    </div>
                    <div className="flex flex-wrap gap-1.5">
                      {WEEKDAY_LABELS.map((label, wd) => {
                        const active = weekdays.includes(wd);
                        return (
                          <button
                            key={wd}
                            type="button"
                            onClick={() => toggleWeekday(wd)}
                            className="rounded-lg border px-2.5 py-1 text-[11px] font-medium transition-colors"
                            style={{
                              backgroundColor: active ? "var(--accent-soft)" : "var(--bg-card)",
                              borderColor: active ? "var(--accent)" : "var(--border-strong)",
                              color: active ? "var(--accent)" : "var(--text-secondary)",
                            }}
                          >
                            {label}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                </>
              )}

              {triggerKind === "interval" && (
                <div className="flex items-center gap-2.5 text-[12px]">
                  <span style={{ color: "var(--text-secondary)" }}>每</span>
                  <input
                    type="number"
                    min={intervalUnit === "hours" ? 1 : 30}
                    max={intervalUnit === "hours" ? 168 : 10080}
                    value={intervalValue}
                    onChange={(e) => setIntervalValue(Number(e.target.value))}
                    className="h-8 w-24 rounded-lg border px-2.5 text-center text-[12px] tabular-nums outline-none focus:border-blue-500"
                    style={{
                      backgroundColor: "var(--bg-card)",
                      borderColor: "var(--border-strong)",
                      color: "var(--text-primary)",
                    }}
                  />
                  <select
                    value={intervalUnit}
                    onChange={(e) => {
                      const next = e.target.value as "minutes" | "hours";
                      setIntervalUnit(next);
                      if (next === "minutes" && intervalValue < 30) {
                        setIntervalValue(30);
                      } else if (next === "hours" && intervalValue > 168) {
                        setIntervalValue(24);
                      }
                    }}
                    className="h-8 rounded-lg border px-2.5 text-[12px] outline-none focus:border-blue-500"
                    style={{
                      backgroundColor: "var(--bg-card)",
                      borderColor: "var(--border-strong)",
                      color: "var(--text-primary)",
                    }}
                  >
                    <option value="hours">小时</option>
                    <option value="minutes">分钟</option>
                  </select>
                  <span style={{ color: "var(--text-muted)" }}>唤醒一次（30 分钟 ~ 7 天）</span>
                </div>
              )}
            </div>
          </div>

          {/* Model */}
          <div className="space-y-1.5">
            <label className="text-[12px] font-medium" style={{ color: "var(--text-secondary)" }}>
              唤醒使用模型
            </label>
            <ModelPicker
              provider={provider}
              agyPool={provider === "agy" ? agyPool : null}
              models={models}
              value={model}
              onChange={setModel}
              loadingModels={loadingModels}
              onRefreshModels={onRefreshModels}
            />
          </div>

          {/* Accounts */}
          <div className="space-y-1.5">
            <div className="flex items-center justify-between">
              <label className="text-[12px] font-medium" style={{ color: "var(--text-secondary)" }}>
                目标账号（已选 {selectedIds.length} / {accounts.length}）
              </label>
              <div className="flex items-center gap-2 text-[11px]">
                <button
                  type="button"
                  onClick={() => setSelectedIds(accounts.map((a) => a.id))}
                  className="text-blue-600 hover:underline dark:text-blue-400"
                >
                  全选
                </button>
                <button
                  type="button"
                  onClick={() => setSelectedIds([])}
                  style={{ color: "var(--text-muted)" }}
                  className="hover:underline"
                >
                  清空
                </button>
              </div>
            </div>

            {accounts.length === 0 ? (
              <div
                className="rounded-xl border p-3 text-center text-[12px]"
                style={{
                  backgroundColor: "var(--bg-canvas)",
                  borderColor: "var(--border-subtle)",
                  color: "var(--text-muted)",
                }}
              >
                该运营商暂无已录入账号
              </div>
            ) : (
              <div
                className="max-h-40 space-y-1 overflow-y-auto rounded-xl border p-2"
                style={{
                  backgroundColor: "var(--bg-canvas)",
                  borderColor: "var(--border-subtle)",
                }}
              >
                {accounts.map((acc) => {
                  const checked = selectedIds.includes(acc.id);
                  return (
                    <label
                      key={acc.id}
                      className="flex cursor-pointer items-center justify-between gap-2 rounded-lg px-2 py-1.5 text-[12px] hover:bg-black/5 dark:hover:bg-white/5"
                    >
                      <span className="flex min-w-0 items-center gap-2">
                        <input
                          type="checkbox"
                          checked={checked}
                          onChange={() => toggleAccount(acc.id)}
                          className="accent-blue-600"
                        />
                        <span className="truncate font-medium">
                          {acc.customLabel || acc.email}
                        </span>
                        {acc.customLabel && (
                          <span
                            className="truncate text-[11px]"
                            style={{ color: "var(--text-muted)" }}
                          >
                            {acc.email}
                          </span>
                        )}
                      </span>
                      {acc.isActive && (
                        <span className="shrink-0 rounded-full bg-emerald-500/15 px-2 py-0.5 text-[10px] font-medium text-emerald-600 dark:text-emerald-400">
                          当前激活
                        </span>
                      )}
                    </label>
                  );
                })}
              </div>
            )}
          </div>

          {displayError && (
            <div className="rounded-xl bg-rose-500/10 px-3 py-2 text-[12px] text-rose-600 dark:text-rose-400">
              {displayError}
            </div>
          )}
        </div>

        {/* Footer */}
        <div
          className="flex items-center justify-end gap-2 border-t px-5 py-3.5"
          style={{ borderColor: "var(--border-subtle)" }}
        >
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
            disabled={saving}
            onClick={handleSave}
            className="inline-flex items-center gap-1.5 rounded-xl bg-blue-600 px-4 py-2 text-[12px] font-medium text-white shadow-sm transition-colors hover:bg-blue-700 disabled:opacity-50"
          >
            {saving && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
            <span>保存计划</span>
          </button>
        </div>
      </div>
    </div>
  );
}

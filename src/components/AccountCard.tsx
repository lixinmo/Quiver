import { useEffect, useRef, useState } from "react";
import {
  ArrowRightLeft,
  Clock,
  Edit3,
  KeyRound,
  Loader2,
  MoreHorizontal,
  RefreshCw,
  RotateCcw,
  Tag,
  Trash2,
} from "lucide-react";
import type { AccountRecord, Provider, QuotaWindow } from "../types";
import {
  formatCountdown,
  formatCountdownShort,
  formatRelativeTime,
  formatResetClock,
  getQuotaBarClass,
} from "../lib/time";

interface AccountCardProps {
  account: AccountRecord;
  nowMs: number;
  showProviderBadge?: boolean;
  busyAction: string | null;
  onSwitch: (account: AccountRecord) => void;
  onQueryQuota: (account: AccountRecord) => void;
  onUpdateLabel: (account: AccountRecord, label: string | null) => void;
  onEditTags: (account: AccountRecord) => void;
  onResync: (account: AccountRecord) => void;
  onDelete: (account: AccountRecord) => void;
}

function formatLoginMethodBadge(raw: string): {
  label: string;
  full: string;
  isOAuth: boolean;
} {
  const key = raw.trim().toLowerCase();
  switch (key) {
    case "password":
      return { label: "密码", full: "账号密码登录", isOAuth: false };
    case "passwordless":
      return { label: "验证码", full: "邮箱验证码登录", isOAuth: false };
    case "google":
      return { label: "Google", full: "Google 授权登录", isOAuth: true };
    case "apple":
      return { label: "Apple", full: "Apple 授权登录", isOAuth: true };
    case "microsoft":
    case "windowslive":
      return { label: "Microsoft", full: "Microsoft 授权登录", isOAuth: true };
    default:
      return { label: raw, full: `其他方式：${raw}`, isOAuth: false };
  }
}

function formatPlan(provider: Provider, raw: string | null): string | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const lower = trimmed.toLowerCase();
  if (lower === "google oauth") return null;

  if (provider === "agy") {
    switch (lower) {
      case "g1-ultra-tier":
        return "Ultra";
      case "g1-pro-tier":
        return "Pro";
      case "free-tier":
        return "免费版";
      case "paid-tier":
        return "付费版";
      case "standard-tier":
        return "标准版";
      case "gcp-ge-ultra-tier":
        return "企业 Ultra";
      case "gcp-standard-tier":
        return "企业标准版";
      case "ws-paygo-standard-tier":
        return "按量付费";
      default: {
        const stripped = trimmed.replace(/^g1-/i, "").replace(/-tier$/i, "");
        if (!stripped) return trimmed;
        return stripped.charAt(0).toUpperCase() + stripped.slice(1);
      }
    }
  }

  if (provider === "codex") {
    switch (lower) {
      case "plus":
        return "Plus";
      case "pro":
        return "Pro";
      case "prolite":
        return "Pro Lite";
      case "team":
        return "Team";
      case "business":
        return "Business";
      case "enterprise":
        return "Enterprise";
      case "edu":
        return "Edu";
      case "free":
        return "免费版";
      default:
        return trimmed;
    }
  }

  if (provider === "claude") {
    switch (lower) {
      case "max":
        return "Max";
      case "pro":
        return "Pro";
      case "team":
        return "Team";
      case "enterprise":
        return "Enterprise";
      case "free":
        return "免费版";
      default:
        return trimmed;
    }
  }

  return trimmed;
}

function formatPlanSnapshotTitle(iso: string | null): string {
  if (!iso) return "快照时间未知";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "快照时间未知";
  const pad2 = (n: number) => (n < 10 ? `0${n}` : `${n}`);
  const formatted = `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())} ${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
  return `${formatted}（本地时间）快照`;
}

function formatRenewalRelative(iso: string | null, nowMs: number): string {
  if (!iso) return "未知";
  const ts = Date.parse(iso);
  if (Number.isNaN(ts)) return "未知";
  const diffSec = Math.max(0, Math.floor((nowMs - ts) / 1000));
  const hours = Math.floor(diffSec / 3600);
  if (hours >= 24) {
    return `${Math.floor(hours / 24)} 天前`;
  }
  if (hours >= 1) {
    return `${hours} 小时前`;
  }
  return "1 小时内";
}

function formatRenewalTooltip(iso: string | null, estimated: boolean): string {
  if (!iso) return "尚未读取到本地凭证续期时间";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "续期时间未知";
  const pad2 = (n: number) => (n < 10 ? `0${n}` : `${n}`);
  const formatted = `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())} ${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
  return `${formatted}${estimated ? "（由通行证到期时间推算）" : "（凭证记录）"}`;
}

const PROVIDER_BADGE: Record<Provider, { label: string; cls: string }> = {
  claude: {
    label: "Claude",
    cls: "bg-orange-500/12 text-orange-700 dark:text-orange-300",
  },
  codex: {
    label: "Codex",
    cls: "bg-sky-500/12 text-sky-700 dark:text-sky-300",
  },
  agy: {
    label: "Antigravity",
    cls: "bg-indigo-500/12 text-indigo-700 dark:text-indigo-300",
  },
};

function QuotaWindowBar({ win, nowMs }: { win: QuotaWindow; nowMs: number }) {
  const { bar, text } = getQuotaBarClass(win.usedPercent);
  const resetClock = formatResetClock(win.resetAt);
  const fullCountdown = formatCountdown(win.resetAt, nowMs);
  const shortCountdown = formatCountdownShort(win.resetAt, nowMs);
  const pctStr = `${win.remainingPercent.toFixed(win.remainingPercent % 1 === 0 ? 0 : 1)}%`;
  const shortLabel =
    win.windowKind === "5h" ? "5h" : win.windowKind === "7d" ? "7d" : win.label;
  const resetDetail = [
    resetClock,
    fullCountdown?.text ?? win.resetText ?? "等待下次周期记录",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div
      className="flex items-center gap-2 text-[11px]"
      title={`${win.label} · 剩余 ${pctStr} · ${resetDetail}`}
    >
      <span className="w-9 shrink-0 truncate" style={{ color: "var(--text-muted)" }}>
        {shortLabel}
      </span>

      {/* 进度条按剩余比例填充，颜色按消耗比例动态变色 */}
      <div
        className="h-1.5 min-w-0 flex-1 overflow-hidden rounded-full"
        style={{ backgroundColor: "var(--bg-subtle)" }}
      >
        <div
          className={`h-full rounded-full transition-all duration-300 ${bar}`}
          style={{ width: `${Math.max(2, Math.min(100, win.remainingPercent))}%` }}
        />
      </div>

      <span className={`w-10 shrink-0 text-right font-semibold tabular-nums ${text}`}>
        {pctStr}
      </span>

      <span
        className={`w-[60px] shrink-0 truncate text-right tabular-nums ${
          shortCountdown?.expired
            ? "font-medium text-emerald-600 dark:text-emerald-400"
            : ""
        }`}
        style={shortCountdown?.expired ? undefined : { color: "var(--text-muted)" }}
      >
        {shortCountdown ? shortCountdown.text : win.resetText ? win.resetText : "—"}
      </span>
    </div>
  );
}

export function AccountCard({
  account,
  nowMs,
  showProviderBadge,
  busyAction,
  onSwitch,
  onQueryQuota,
  onUpdateLabel,
  onEditTags,
  onResync,
  onDelete,
}: AccountCardProps) {
  const [moreOpen, setMoreOpen] = useState(false);
  const [editingLabel, setEditingLabel] = useState(false);
  const [draftLabel, setDraftLabel] = useState(account.customLabel ?? "");
  const [confirmDelete, setConfirmDelete] = useState(false);

  const moreRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const onDocClick = (e: MouseEvent) => {
      if (moreRef.current && !moreRef.current.contains(e.target as Node)) {
        setMoreOpen(false);
        setConfirmDelete(false);
      }
    };
    document.addEventListener("mousedown", onDocClick);
    return () => document.removeEventListener("mousedown", onDocClick);
  }, []);

  const snap = account.quotaSnapshot;
  const isBusy = busyAction !== null;
  const renewalStatus = account.renewalStatus ?? "unknown";
  const isRenewalWarn = renewalStatus === "warn";
  const isRenewalExpired = renewalStatus === "expired";
  const loginBadge = account.loginMethod ? formatLoginMethodBadge(account.loginMethod) : null;
  const planLabel = formatPlan(account.provider, account.planType);
  const hasTags = Boolean(
    showProviderBadge ||
      loginBadge ||
      planLabel ||
      isRenewalWarn ||
      isRenewalExpired ||
      (account.tags && account.tags.length > 0),
  );
  const queriedRel = formatRelativeTime(snap?.queriedAt ?? null, nowMs);
  const queriedTitle = snap?.lastWakeAt
    ? `上次查询：${queriedRel} · 上次唤醒：${formatRelativeTime(snap.lastWakeAt, nowMs)}`
    : `上次查询：${queriedRel}`;

  const commitLabel = () => {
    setEditingLabel(false);
    const trimmed = draftLabel.trim();
    if (trimmed !== (account.customLabel ?? "")) {
      onUpdateLabel(account, trimmed.length > 0 ? trimmed : null);
    }
  };

  return (
    <div
      className={`relative flex flex-col justify-between rounded-xl border p-3 transition-all ${
        account.isActive ? "ring-1 ring-emerald-500/40" : ""
      }`}
      style={{
        backgroundColor: "var(--bg-card)",
        borderColor: account.isActive
          ? "rgba(16, 185, 129, 0.45)"
          : isRenewalExpired
            ? "rgba(244, 63, 94, 0.55)"
            : "var(--border-subtle)",
        boxShadow: "var(--shadow-card)",
      }}
    >
      {/* Card Header */}
      <div>
        <div className="flex items-start justify-between gap-2">
          <div className="min-w-0 flex-1">
            {editingLabel ? (
              <div className="flex items-center gap-1.5">
                <input
                  type="text"
                  autoFocus
                  value={draftLabel}
                  onChange={(e) => setDraftLabel(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") commitLabel();
                    if (e.key === "Escape") {
                      setDraftLabel(account.customLabel ?? "");
                      setEditingLabel(false);
                    }
                  }}
                  onBlur={commitLabel}
                  placeholder="输入自定义备注..."
                  className="w-full rounded-lg border px-2 py-0.5 text-[13px] outline-none focus:border-blue-500"
                  style={{
                    backgroundColor: "var(--bg-subtle)",
                    borderColor: "var(--border-strong)",
                    color: "var(--text-primary)",
                  }}
                />
              </div>
            ) : (
              <div className="flex items-center gap-1.5 min-w-0">
                <span
                  className="selectable truncate text-[13px] font-semibold tracking-tight"
                  title={account.email}
                >
                  {account.customLabel ? account.customLabel : account.email}
                </span>
              </div>
            )}

            {account.customLabel && !editingLabel && (
              <div
                className="selectable mt-0.5 truncate text-[11px]"
                style={{ color: "var(--text-muted)" }}
                title={account.email}
              >
                {account.email}
              </div>
            )}
          </div>

          {account.isActive && (
            <span className="inline-flex shrink-0 items-center gap-1 rounded-full bg-emerald-500/15 px-2 py-0.5 text-[10px] font-medium text-emerald-600 dark:text-emerald-400">
              <span className="h-1.5 w-1.5 rounded-full bg-emerald-500" />
              当前
            </span>
          )}
        </div>

        {/* Tag Row */}
        {hasTags && (
          <div className="mt-1.5 flex flex-wrap items-center gap-1">
            {showProviderBadge && (
              <span
                className={`rounded-md px-1.5 py-0.5 text-[10px] font-medium ${PROVIDER_BADGE[account.provider].cls}`}
              >
                {PROVIDER_BADGE[account.provider].label}
              </span>
            )}
            {loginBadge && (
              <span
                title={`${loginBadge.full}（依据官方登录凭证中的登录方式字段识别）`}
                className={
                  loginBadge.isOAuth
                    ? "rounded-md bg-violet-500/12 px-1.5 py-0.5 text-[10px] font-medium text-violet-700 dark:text-violet-300"
                    : "rounded-md px-1.5 py-0.5 text-[10px] font-medium"
                }
                style={
                  loginBadge.isOAuth
                    ? undefined
                    : {
                        backgroundColor: "var(--bg-subtle)",
                        color: "var(--text-muted)",
                      }
                }
              >
                {loginBadge.label}
              </span>
            )}
            {planLabel && (
              <span
                title={formatPlanSnapshotTitle(account.planUpdatedAt)}
                className="rounded-md px-1.5 py-0.5 text-[10px] font-medium"
                style={{
                  backgroundColor: "var(--bg-subtle)",
                  color: "var(--text-muted)",
                }}
              >
                {planLabel}
              </span>
            )}
            {isRenewalWarn && (
              <span
                title="点「查额度」或「唤醒」让官方 CLI 续期"
                className="rounded-md bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-medium text-amber-700 dark:text-amber-300"
              >
                续期券快到期
              </span>
            )}
            {isRenewalExpired && (
              <span
                title="建议先点「查额度」验证；失败需重新登录或重新导入"
                className="rounded-md bg-rose-500/15 px-1.5 py-0.5 text-[10px] font-medium text-rose-700 dark:text-rose-300"
              >
                续期券可能已失效
              </span>
            )}
            {(account.tags ?? []).map((tag) => (
              <span
                key={tag}
                className="rounded-md bg-sky-500/12 px-1.5 py-0.5 text-[10px] font-medium text-sky-700 dark:text-sky-300"
              >
                #{tag}
              </span>
            ))}
          </div>
        )}

        {/* Middle Quota Visualization */}
        <div className="mt-2.5">
          {snap && account.provider === "agy" && snap.pools.length > 0 ? (
            <div className="space-y-2">
              {snap.pools.map((pool) => (
                <div key={pool.id} className="space-y-1">
                  <div className="flex items-center justify-between gap-2">
                    <span
                      className="truncate text-[10px] font-medium"
                      style={{ color: "var(--text-muted)" }}
                    >
                      {pool.name}
                    </span>
                    <span
                      className={`shrink-0 rounded px-1 py-0 text-[10px] font-medium ${
                        pool.id === "third_party"
                          ? "bg-violet-500/12 text-violet-600 dark:text-violet-300"
                          : "bg-blue-500/12 text-blue-600 dark:text-blue-300"
                      }`}
                    >
                      {pool.id === "third_party" ? "Claude / GPT" : "Gemini"}
                    </span>
                  </div>
                  <div className="space-y-1">
                    {pool.windows.map((w) => (
                      <QuotaWindowBar key={w.id} win={w} nowMs={nowMs} />
                    ))}
                  </div>
                </div>
              ))}
            </div>
          ) : snap && snap.windows.length > 0 ? (
            <div className="space-y-1">
              {snap.windows.map((w) => (
                <QuotaWindowBar key={w.id} win={w} nowMs={nowMs} />
              ))}
            </div>
          ) : (
            <div
              className="rounded-lg border border-dashed px-2.5 py-1.5 text-center text-[11px]"
              style={{
                borderColor: "var(--border-strong)",
                color: "var(--text-muted)",
              }}
            >
              暂无额度记录，点右下角 ↻ 查询
            </div>
          )}
        </div>
      </div>

      {/* Busy Status Line */}
      {isBusy && (
        <div className="mt-2 flex items-center gap-1.5 rounded-lg bg-blue-500/10 px-2 py-1 text-[11px] font-medium text-blue-600 dark:text-blue-300">
          <Loader2 className="h-3.5 w-3.5 animate-spin shrink-0" />
          <span className="truncate">{busyAction}</span>
        </div>
      )}

      {/* Footer Actions & Metadata */}
      <div
        className="mt-2.5 flex items-center justify-between gap-2 border-t pt-2"
        style={{ borderColor: "var(--border-subtle)" }}
      >
        {/* Compact Metadata */}
        <div className="flex min-w-0 flex-1 flex-col gap-0.5 whitespace-nowrap text-[11px] leading-[14px]">
          <span
            className="inline-flex min-w-0 max-w-full items-center gap-1 truncate"
            style={{ color: "var(--text-muted)" }}
            title={queriedTitle}
          >
            <Clock className="h-3 w-3 shrink-0" />
            <span className="truncate">{queriedRel}</span>
          </span>
          <span
            className={`inline-flex min-w-0 max-w-full items-center gap-1 truncate ${
              isRenewalExpired
                ? "font-medium text-rose-600 dark:text-rose-400"
                : isRenewalWarn
                  ? "font-medium text-amber-600 dark:text-amber-400"
                  : ""
            }`}
            style={
              isRenewalExpired || isRenewalWarn ? undefined : { color: "var(--text-muted)" }
            }
            title={`上次续期：${formatRenewalTooltip(account.renewedAt, account.renewalEstimated)}`}
          >
            <KeyRound className="h-3 w-3 shrink-0" />
            <span className="truncate">{formatRenewalRelative(account.renewedAt, nowMs)}</span>
          </span>
        </div>

        {/* Action Buttons */}
        <div className="flex shrink-0 items-center gap-1">
          {!account.isActive && (
            <button
              type="button"
              disabled={isBusy}
              onClick={() => onSwitch(account)}
              title="设为当前账号"
              className="inline-flex h-7 items-center justify-center gap-1 rounded-lg border px-2 text-[11px] font-medium transition-colors hover:bg-black/5 dark:hover:bg-white/5 disabled:opacity-50"
              style={{
                backgroundColor: "var(--bg-card)",
                borderColor: "var(--border-strong)",
                color: "var(--text-primary)",
              }}
            >
              <ArrowRightLeft className="h-3 w-3" />
              <span>切换</span>
            </button>
          )}

          {/* Query Quota Button */}
          <button
            type="button"
            disabled={isBusy}
            onClick={() => onQueryQuota(account)}
            title="查额度"
            className="inline-flex h-7 w-7 items-center justify-center rounded-lg border transition-colors hover:bg-black/5 dark:hover:bg-white/5 disabled:opacity-50"
            style={{
              backgroundColor: "var(--bg-card)",
              borderColor: "var(--border-strong)",
              color: "var(--text-primary)",
            }}
          >
            <RefreshCw className={`h-3.5 w-3.5 ${busyAction?.includes("查") ? "animate-spin" : ""}`} />
          </button>

          {/* More Menu */}
          <div className="relative" ref={moreRef}>
            <button
              type="button"
              disabled={isBusy}
              onClick={() => {
                setMoreOpen((o) => !o);
                setConfirmDelete(false);
              }}
              className="inline-flex h-7 w-7 items-center justify-center rounded-lg border transition-colors hover:bg-black/5 dark:hover:bg-white/5 disabled:opacity-50"
              style={{
                backgroundColor: "var(--bg-card)",
                borderColor: "var(--border-strong)",
                color: "var(--text-secondary)",
              }}
              title="更多操作"
            >
              <MoreHorizontal className="h-3.5 w-3.5" />
            </button>

            {moreOpen && (
              <div
                className="absolute right-0 bottom-full z-20 mb-1.5 w-44 rounded-xl border p-1 shadow-xl"
                style={{
                  backgroundColor: "var(--bg-card)",
                  borderColor: "var(--border-strong)",
                }}
              >
                <button
                  type="button"
                  onClick={() => {
                    setMoreOpen(false);
                    setDraftLabel(account.customLabel ?? "");
                    setEditingLabel(true);
                  }}
                  className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-[12px] hover:bg-black/5 dark:hover:bg-white/5"
                >
                  <Edit3 className="h-3.5 w-3.5" />
                  <span>编辑备注</span>
                </button>

                <button
                  type="button"
                  onClick={() => {
                    setMoreOpen(false);
                    onEditTags(account);
                  }}
                  className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-[12px] hover:bg-black/5 dark:hover:bg-white/5"
                >
                  <Tag className="h-3.5 w-3.5" />
                  <span>编辑标签</span>
                </button>

                <button
                  type="button"
                  disabled={!account.isActive}
                  onClick={() => {
                    setMoreOpen(false);
                    onResync(account);
                  }}
                  className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-[12px] hover:bg-black/5 dark:hover:bg-white/5 disabled:opacity-40"
                >
                  <RotateCcw className="h-3.5 w-3.5" />
                  <span>同步本机最新凭证</span>
                </button>

                <div className="my-1 border-t" style={{ borderColor: "var(--border-subtle)" }} />

                {!confirmDelete ? (
                  <button
                    type="button"
                    onClick={() => setConfirmDelete(true)}
                    className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-[12px] text-rose-600 hover:bg-rose-500/10 dark:text-rose-400"
                  >
                    <Trash2 className="h-3.5 w-3.5" />
                    <span>删除卡片</span>
                  </button>
                ) : (
                  <button
                    type="button"
                    onClick={() => {
                      setMoreOpen(false);
                      setConfirmDelete(false);
                      onDelete(account);
                    }}
                    className="flex w-full items-center justify-center gap-1.5 rounded-lg bg-rose-600 px-2.5 py-1.5 text-[12px] font-medium text-white hover:bg-rose-700"
                  >
                    <span>确认永久删除</span>
                  </button>
                )}
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}

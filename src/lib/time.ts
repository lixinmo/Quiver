const WEEKDAYS = ["周日", "周一", "周二", "周三", "周四", "周五", "周六"];

function pad2(n: number): string {
  return n < 10 ? `0${n}` : `${n}`;
}

export function formatResetClock(iso: string | null): string | null {
  if (!iso) return null;
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return null;

  const now = new Date();
  const sameDay =
    date.getFullYear() === now.getFullYear() &&
    date.getMonth() === now.getMonth() &&
    date.getDate() === now.getDate();

  const tomorrow = new Date(now);
  tomorrow.setDate(now.getDate() + 1);
  const isTomorrow =
    date.getFullYear() === tomorrow.getFullYear() &&
    date.getMonth() === tomorrow.getMonth() &&
    date.getDate() === tomorrow.getDate();

  const hhmm = `${pad2(date.getHours())}:${pad2(date.getMinutes())}`;
  if (sameDay) return `今天 ${hhmm} 重置`;
  if (isTomorrow) return `明天 ${hhmm} 重置`;
  return `${WEEKDAYS[date.getDay()]} ${hhmm} 重置`;
}

export function formatCountdown(
  iso: string | null,
  nowMs: number,
): { text: string; expired: boolean } | null {
  if (!iso) return null;
  const targetMs = Date.parse(iso);
  if (Number.isNaN(targetMs)) return null;

  const diffSec = Math.floor((targetMs - nowMs) / 1000);
  if (diffSec <= 0) {
    return {
      text: "预计已重置，可点击刷新确认 / 唤醒",
      expired: true,
    };
  }

  const days = Math.floor(diffSec / 86400);
  const hours = Math.floor((diffSec % 86400) / 3600);
  const mins = Math.floor((diffSec % 3600) / 60);

  if (days > 0) {
    return { text: `还剩 ${days}天 ${hours}小时`, expired: false };
  }
  if (hours > 0) {
    return { text: `还剩 ${hours}小时 ${mins}分钟`, expired: false };
  }
  return { text: `还剩 ${Math.max(1, mins)}分钟`, expired: false };
}

export function formatCountdownShort(
  iso: string | null,
  nowMs: number,
): { text: string; expired: boolean } | null {
  if (!iso) return null;
  const targetMs = Date.parse(iso);
  if (Number.isNaN(targetMs)) return null;

  const diffSec = Math.floor((targetMs - nowMs) / 1000);
  if (diffSec <= 0) {
    return { text: "已重置", expired: true };
  }

  const days = Math.floor(diffSec / 86400);
  const hours = Math.floor((diffSec % 86400) / 3600);
  const mins = Math.floor((diffSec % 3600) / 60);

  if (days > 0) {
    return { text: `${days}天${hours}时`, expired: false };
  }
  if (hours > 0) {
    return { text: `${hours}时${mins}分`, expired: false };
  }
  return { text: `${Math.max(1, mins)}分`, expired: false };
}

export function formatRelativeTime(iso: string | null, nowMs: number): string {
  if (!iso) return "尚未查询";
  const ts = Date.parse(iso);
  if (Number.isNaN(ts)) return "未知";

  const diffSec = Math.max(0, Math.floor((nowMs - ts) / 1000));
  if (diffSec < 45) return "刚刚";
  const mins = Math.floor(diffSec / 60);
  if (mins < 60) return `${mins} 分钟前`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `${hours} 小时前`;
  const days = Math.floor(hours / 24);
  if (days < 7) return `${days} 天前`;
  const d = new Date(ts);
  return `${d.getMonth() + 1}/${d.getDate()} ${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
}

export function getQuotaBarClass(usedPercent: number): {
  bar: string;
  text: string;
} {
  if (usedPercent > 95) {
    return { bar: "bg-rose-500", text: "text-rose-600 dark:text-rose-400" };
  }
  if (usedPercent >= 80) {
    return { bar: "bg-amber-500", text: "text-amber-600 dark:text-amber-400" };
  }
  return { bar: "bg-emerald-500", text: "text-emerald-600 dark:text-emerald-400" };
}

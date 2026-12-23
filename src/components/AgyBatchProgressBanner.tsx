import { Loader2, Square } from "lucide-react";
import type { AgyBatchProgressEvent } from "../types";

interface AgyBatchProgressBannerProps {
  progress: AgyBatchProgressEvent | null;
  stopping: boolean;
  onStop: () => void;
}

export function AgyBatchProgressBanner({
  progress,
  stopping,
  onStop,
}: AgyBatchProgressBannerProps) {
  if (!progress || progress.done) return null;

  const pct =
    progress.total > 0 ? Math.min(100, Math.round((progress.index / progress.total) * 100)) : 0;

  return (
    <div
      className="mx-6 mt-4 flex items-center justify-between gap-4 rounded-2xl border px-4 py-3 shadow-sm"
      style={{
        backgroundColor: "var(--bg-card)",
        borderColor: "rgba(59, 130, 246, 0.35)",
      }}
    >
      <div className="min-w-0 flex-1 space-y-1.5">
        <div className="flex items-center gap-2 text-[12px] font-medium">
          <Loader2 className="h-4 w-4 animate-spin text-blue-500 shrink-0" />
          <span className="truncate">{progress.status}</span>
        </div>
        <div
          className="h-1.5 w-full overflow-hidden rounded-full"
          style={{ backgroundColor: "var(--bg-subtle)" }}
        >
          <div
            className="h-full rounded-full bg-blue-500 transition-all duration-300"
            style={{ width: `${Math.max(8, pct)}%` }}
          />
        </div>
      </div>

      <button
        type="button"
        disabled={stopping}
        onClick={onStop}
        className="inline-flex shrink-0 items-center gap-1.5 rounded-xl border border-rose-500/30 bg-rose-500/10 px-3 py-1.5 text-[12px] font-medium text-rose-600 transition-colors hover:bg-rose-500/15 disabled:opacity-50 dark:text-rose-400"
      >
        <Square className="h-3 w-3 fill-current" />
        <span>{stopping ? "正在切回原号..." : "停止并切回原号"}</span>
      </button>
    </div>
  );
}

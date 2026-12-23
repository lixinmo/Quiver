import { AlertCircle, CheckCircle2, Info, X } from "lucide-react";
import type { ToastItem } from "../types";

interface ToastContainerProps {
  toasts: ToastItem[];
  onDismiss: (id: string) => void;
}

export function ToastContainer({ toasts, onDismiss }: ToastContainerProps) {
  if (toasts.length === 0) return null;

  return (
    <div className="fixed right-5 bottom-5 z-50 flex w-80 flex-col gap-2">
      {toasts.map((t) => {
        const Icon =
          t.type === "success"
            ? CheckCircle2
            : t.type === "error" || t.type === "warning"
              ? AlertCircle
              : Info;
        const colorCls =
          t.type === "success"
            ? "text-emerald-500"
            : t.type === "error"
              ? "text-rose-500"
              : t.type === "warning"
                ? "text-amber-500"
                : "text-blue-500";

        return (
          <div
            key={t.id}
            className="flex items-start gap-2.5 rounded-2xl border p-3.5 shadow-lg"
            style={{
              backgroundColor: "var(--bg-card)",
              borderColor: "var(--border-strong)",
            }}
          >
            <Icon className={`mt-0.5 h-4 w-4 shrink-0 ${colorCls}`} />
            <div className="min-w-0 flex-1">
              <div className="text-[12px] font-semibold">{t.title}</div>
              {t.detail && (
                <div
                  className="mt-0.5 break-words text-[11px] leading-snug"
                  style={{ color: "var(--text-secondary)" }}
                >
                  {t.detail}
                </div>
              )}
            </div>
            <button
              type="button"
              onClick={() => onDismiss(t.id)}
              className="rounded-md p-0.5 opacity-60 hover:opacity-100"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
        );
      })}
    </div>
  );
}

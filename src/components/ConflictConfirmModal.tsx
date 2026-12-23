import { AlertTriangle, MessageSquare, Terminal, X } from "lucide-react";
import type { ConflictReport, Provider } from "../types";

interface ConflictConfirmModalProps {
  report: ConflictReport | null;
  actionTitle: string;
  onCancel: () => void;
  onConfirm: () => void;
}

const PROVIDER_NAMES: Record<Provider, string> = {
  agy: "Antigravity",
  codex: "Codex",
  claude: "Claude",
};

const PROVIDER_CLI_NAMES: Record<Provider, string> = {
  agy: "agy",
  codex: "codex",
  claude: "claude",
};

function desktopClientLabel(report: ConflictReport): string {
  const path = report.desktopAppPath ?? "";
  if (path.endsWith("/ChatGPT.app")) return "ChatGPT 客户端";
  if (path.endsWith("/Codex.app")) return "Codex 客户端";
  if (path.endsWith("/Claude.app")) return "Claude 客户端";
  if (path.endsWith("/Antigravity.app")) return "Antigravity 客户端";
  return `${PROVIDER_NAMES[report.provider]} 客户端`;
}

export function ConflictConfirmModal({
  report,
  actionTitle,
  onCancel,
  onConfirm,
}: ConflictConfirmModalProps) {
  if (!report) return null;

  const providerName = PROVIDER_NAMES[report.provider];
  const cliName = PROVIDER_CLI_NAMES[report.provider];
  const activeIds = new Set(report.activeConversations.map((c) => c.id));
  const extraRecentWrites = report.recentWrites.filter(
    (w) => !w.conversationId || !activeIds.has(w.conversationId),
  );
  const activeSessionCount =
    report.activeConversations.length + extraRecentWrites.length;

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/45 p-4 backdrop-blur-[2px]">
      <div
        className="w-full max-w-lg rounded-2xl border p-5 shadow-2xl"
        style={{
          backgroundColor: "var(--bg-card)",
          borderColor: "var(--border-strong)",
        }}
      >
        <div className="flex items-start justify-between gap-3">
          <div className="flex items-center gap-2.5">
            <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-amber-500/15 text-amber-600 dark:text-amber-400">
              <AlertTriangle className="h-5 w-5" />
            </div>
            <div>
              <h2 className="text-[15px] font-semibold">
                检测到 {providerName} 有正在进行的会话
              </h2>
              <p className="text-[12px]" style={{ color: "var(--text-muted)" }}>
                待执行操作：{actionTitle}
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={onCancel}
            className="rounded-lg p-1 hover:bg-black/5 dark:hover:bg-white/5"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <p className="mt-3 rounded-xl bg-amber-500/10 px-3.5 py-2.5 text-[12px] leading-relaxed text-amber-800 dark:text-amber-200">
          {report.message}
        </p>

        <div className="mt-3 max-h-56 space-y-2.5 overflow-y-auto pr-1 text-[12px]">
          {activeSessionCount > 0 && (
            <div>
              <div
                className="mb-1 flex items-center gap-1.5 text-[11px] font-semibold"
                style={{ color: "var(--text-secondary)" }}
              >
                <MessageSquare className="h-3.5 w-3.5" />
                <span>正在进行的会话（{activeSessionCount}）</span>
              </div>
              <div className="space-y-1">
                {report.activeConversations.map((c) => (
                  <div
                    key={c.id}
                    className="flex items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-[11px]"
                    style={{ backgroundColor: "var(--bg-subtle)" }}
                  >
                    <div className="min-w-0">
                      <div className="truncate font-medium">{c.title}</div>
                      <div className="truncate font-mono text-[10px] opacity-60">
                        {c.id}
                      </div>
                    </div>
                    {c.status && c.status !== "running" && (
                      <span className="shrink-0 opacity-75">{c.status}</span>
                    )}
                  </div>
                ))}
                {extraRecentWrites.map((w) => {
                  const shortId = w.conversationId
                    ? w.conversationId.slice(0, 8)
                    : w.path.split("/").pop()?.slice(0, 8) ?? "未知";
                  return (
                    <div
                      key={w.path}
                      className="flex items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-[11px]"
                      style={{ backgroundColor: "var(--bg-subtle)" }}
                    >
                      <span className="font-medium">
                        会话 <span className="font-mono">{shortId}</span>
                      </span>
                      <span className="shrink-0 opacity-75">
                        {w.secondsAgo} 秒前仍有活动
                      </span>
                    </div>
                  );
                })}
              </div>
            </div>
          )}

          {report.cliSessions.length > 0 && (
            <div>
              <div
                className="mb-1 flex items-center gap-1.5 text-[11px] font-semibold"
                style={{ color: "var(--text-secondary)" }}
              >
                <Terminal className="h-3.5 w-3.5" />
                <span>
                  {cliName} 命令行会话（{report.cliSessions.length}）
                </span>
              </div>
              <div className="space-y-1">
                {report.cliSessions.map((p) => (
                  <div
                    key={p.pid}
                    className="flex items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-[11px]"
                    style={{ backgroundColor: "var(--bg-subtle)" }}
                  >
                    <span className="truncate font-mono">{p.command}</span>
                    <span className="shrink-0 font-mono opacity-65">
                      PID {p.pid}
                    </span>
                  </div>
                ))}
              </div>
            </div>
          )}

          {report.desktopRunning && (
            <p className="pt-1 text-[11px]" style={{ color: "var(--text-muted)" }}>
              {desktopClientLabel(report)}会被临时关闭，完成后自动重新打开。
            </p>
          )}
        </div>

        <div className="mt-5 flex items-center justify-end gap-2">
          <button
            type="button"
            onClick={onCancel}
            className="rounded-xl border px-4 py-2 text-[12px] font-medium transition-colors hover:bg-black/5 dark:hover:bg-white/5"
            style={{
              backgroundColor: "var(--bg-card)",
              borderColor: "var(--border-strong)",
              color: "var(--text-primary)",
            }}
          >
            取消（不做任何改动）
          </button>
          <button
            type="button"
            onClick={onConfirm}
            className="rounded-xl bg-rose-600 px-4 py-2 text-[12px] font-medium text-white shadow-sm transition-colors hover:bg-rose-700"
          >
            确认中断并继续
          </button>
        </div>
      </div>
    </div>
  );
}

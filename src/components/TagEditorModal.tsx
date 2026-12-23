import { useEffect, useState } from "react";
import { Loader2, Plus, Tag, X } from "lucide-react";
import type { AccountRecord } from "../types";

interface TagEditorModalProps {
  account: AccountRecord | null;
  allTags: string[];
  onClose: () => void;
  onSave: (account: AccountRecord, tags: string[]) => Promise<void>;
}

const MAX_TAGS = 10;
const MAX_TAG_LEN = 20;

export function TagEditorModal({
  account,
  allTags,
  onClose,
  onSave,
}: TagEditorModalProps) {
  const [tags, setTags] = useState<string[]>([]);
  const [draft, setDraft] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    if (!account) return;
    setTags(account.tags ?? []);
    setDraft("");
    setError(null);
    setSaving(false);
  }, [account]);

  if (!account) return null;

  const tryAddTag = (raw: string) => {
    setError(null);
    const cleaned = raw.trim();
    if (!cleaned) return;
    if (cleaned.length > MAX_TAG_LEN) {
      setError(`单个标签不能超过 ${MAX_TAG_LEN} 个字符`);
      return;
    }
    const lower = cleaned.toLowerCase();
    if (tags.some((t) => t.toLowerCase() === lower)) {
      setDraft("");
      return;
    }
    if (tags.length >= MAX_TAGS) {
      setError(`单个账号最多添加 ${MAX_TAGS} 个标签`);
      return;
    }
    setTags((prev) => [...prev, cleaned]);
    setDraft("");
  };

  const handleDraftChange = (val: string) => {
    setError(null);
    if (val.includes(",") || val.includes("，")) {
      const parts = val.split(/[,，]/);
      const rest = parts.pop() ?? "";
      let current = [...tags];
      let errMsg: string | null = null;
      for (const p of parts) {
        const cleaned = p.trim();
        if (!cleaned) continue;
        if (cleaned.length > MAX_TAG_LEN) {
          errMsg = `单个标签不能超过 ${MAX_TAG_LEN} 个字符`;
          continue;
        }
        if (current.some((t) => t.toLowerCase() === cleaned.toLowerCase())) continue;
        if (current.length >= MAX_TAGS) {
          errMsg = `单个账号最多添加 ${MAX_TAGS} 个标签`;
          break;
        }
        current.push(cleaned);
      }
      setTags(current);
      setDraft(rest);
      if (errMsg) setError(errMsg);
      return;
    }
    setDraft(val);
  };

  const handleRemove = (tag: string) => {
    setError(null);
    setTags((prev) => prev.filter((t) => t !== tag));
  };

  const suggestedTags = allTags.filter(
    (t) => !tags.some((cur) => cur.toLowerCase() === t.toLowerCase()),
  );

  const handleSave = async () => {
    if (saving) return;
    let finalTags = [...tags];
    const pending = draft.trim();
    if (pending) {
      if (pending.length > MAX_TAG_LEN) {
        setError(`单个标签不能超过 ${MAX_TAG_LEN} 个字符`);
        return;
      }
      if (!finalTags.some((t) => t.toLowerCase() === pending.toLowerCase())) {
        if (finalTags.length >= MAX_TAGS) {
          setError(`单个账号最多添加 ${MAX_TAGS} 个标签`);
          return;
        }
        finalTags.push(pending);
      }
    }

    setSaving(true);
    try {
      await onSave(account, finalTags);
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/45 p-4 backdrop-blur-[2px]">
      <div
        className="w-full max-w-md rounded-2xl border p-5 shadow-2xl"
        style={{
          backgroundColor: "var(--bg-card)",
          borderColor: "var(--border-strong)",
        }}
      >
        {/* Header */}
        <div className="flex items-start justify-between gap-3">
          <div className="flex items-center gap-2.5 min-w-0">
            <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-sky-500/12 text-sky-600 dark:text-sky-400">
              <Tag className="h-4 w-4" />
            </div>
            <div className="min-w-0">
              <h2 className="text-[15px] font-semibold">编辑标签</h2>
              <p
                className="mt-0.5 truncate text-[11px]"
                style={{ color: "var(--text-muted)" }}
                title={account.email}
              >
                {account.customLabel || account.email}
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

        {/* Current Tags */}
        <div className="mt-4 space-y-3">
          <div className="space-y-1.5">
            <div className="flex items-center justify-between text-[11px]" style={{ color: "var(--text-muted)" }}>
              <span>当前标签</span>
              <span>
                {tags.length} / {MAX_TAGS}
              </span>
            </div>

            {tags.length === 0 ? (
              <div
                className="rounded-xl border border-dashed px-3 py-2.5 text-center text-[11px]"
                style={{
                  borderColor: "var(--border-strong)",
                  color: "var(--text-muted)",
                }}
              >
                暂无标签，在下方输入后按回车添加
              </div>
            ) : (
              <div className="flex flex-wrap gap-1.5">
                {tags.map((tag) => (
                  <span
                    key={tag}
                    className="inline-flex items-center gap-1 rounded-lg bg-sky-500/12 px-2 py-1 text-[11px] font-medium text-sky-700 dark:text-sky-300"
                  >
                    <span>#{tag}</span>
                    <button
                      type="button"
                      onClick={() => handleRemove(tag)}
                      aria-label={`删除标签 ${tag}`}
                      className="rounded p-0.5 hover:bg-sky-500/20"
                    >
                      <X className="h-3 w-3" />
                    </button>
                  </span>
                ))}
              </div>
            )}
          </div>

          {/* Input */}
          <div className="flex items-center gap-2">
            <input
              type="text"
              autoFocus
              value={draft}
              onChange={(e) => handleDraftChange(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  tryAddTag(draft);
                }
              }}
              placeholder="输入标签名，按回车或逗号添加（最多 20 字）"
              className="h-9 flex-1 rounded-xl border px-3 text-[12px] outline-none focus:border-blue-500"
              style={{
                backgroundColor: "var(--bg-canvas)",
                borderColor: "var(--border-strong)",
                color: "var(--text-primary)",
              }}
            />
            <button
              type="button"
              onClick={() => tryAddTag(draft)}
              disabled={!draft.trim()}
              className="inline-flex h-9 shrink-0 items-center gap-1 rounded-xl border px-3 text-[12px] font-medium transition-colors hover:bg-black/5 dark:hover:bg-white/5 disabled:opacity-40"
              style={{
                backgroundColor: "var(--bg-card)",
                borderColor: "var(--border-strong)",
                color: "var(--text-primary)",
              }}
            >
              <Plus className="h-3.5 w-3.5" />
              <span>添加</span>
            </button>
          </div>

          {error && (
            <div className="text-[11px] font-medium text-rose-600 dark:text-rose-400">
              {error}
            </div>
          )}

          {/* Existing Tags Quick Pick */}
          {suggestedTags.length > 0 && (
            <div className="space-y-1.5">
              <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                已有标签（点击快速添加）
              </div>
              <div className="flex flex-wrap gap-1.5">
                {suggestedTags.map((tag) => (
                  <button
                    key={tag}
                    type="button"
                    onClick={() => tryAddTag(tag)}
                    className="rounded-lg border px-2 py-0.5 text-[11px] transition-colors hover:border-blue-500 hover:text-blue-600 dark:hover:text-blue-400"
                    style={{
                      backgroundColor: "var(--bg-canvas)",
                      borderColor: "var(--border-subtle)",
                      color: "var(--text-secondary)",
                    }}
                  >
                    + #{tag}
                  </button>
                ))}
              </div>
            </div>
          )}
        </div>

        {/* Footer */}
        <div className="mt-5 flex items-center justify-end gap-2">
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
            <span>保存</span>
          </button>
        </div>
      </div>
    </div>
  );
}

import { useEffect, useMemo, useState } from "react";
import { Loader2, RefreshCw } from "lucide-react";
import type { AgyPoolId, Provider, WakeModelOption } from "../../types";

interface ModelPickerProps {
  provider: Provider;
  agyPool?: AgyPoolId | null;
  models: WakeModelOption[];
  value: string | null;
  onChange: (value: string | null) => void;
  loadingModels?: boolean;
  onRefreshModels?: () => void;
}

const CUSTOM_SENTINEL = "__quiver_custom__";
const DEFAULT_SENTINEL = "__quiver_default__";

export function ModelPicker({
  provider,
  agyPool,
  models,
  value,
  onChange,
  loadingModels = false,
  onRefreshModels,
}: ModelPickerProps) {
  const filteredModels = useMemo(() => {
    if (provider !== "agy" || !agyPool) return models;
    return models.filter((m) =>
      agyPool === "gemini" ? m.id.startsWith("gemini-") : !m.id.startsWith("gemini-"),
    );
  }, [provider, agyPool, models]);

  const isKnownOption = useMemo(() => {
    if (value === null || value.trim() === "") return true;
    return filteredModels.some((m) => m.id === value);
  }, [filteredModels, value]);

  const [customMode, setCustomMode] = useState<boolean>(
    () => value !== null && value.trim() !== "" && !isKnownOption,
  );

  useEffect(() => {
    if (value !== null && value.trim() !== "" && !isKnownOption) {
      setCustomMode(true);
    } else if (value === null) {
      setCustomMode(false);
    }
  }, [value, isKnownOption]);

  const selectVal = customMode
    ? CUSTOM_SENTINEL
    : value === null || value.trim() === ""
      ? provider === "claude"
        ? "haiku"
        : DEFAULT_SENTINEL
      : value;

  const handleSelectChange = (next: string) => {
    if (next === CUSTOM_SENTINEL) {
      setCustomMode(true);
      onChange(value ?? "");
      return;
    }
    setCustomMode(false);
    if (next === DEFAULT_SENTINEL) {
      onChange(null);
    } else {
      onChange(next);
    }
  };

  return (
    <div className="space-y-1.5">
      <div className="flex items-center gap-2">
        <select
          value={selectVal}
          onChange={(e) => handleSelectChange(e.target.value)}
          className="h-9 flex-1 min-w-0 rounded-xl border px-3 text-[12px] outline-none focus:border-blue-500"
          style={{
            backgroundColor: "var(--bg-card)",
            borderColor: "var(--border-strong)",
            color: "var(--text-primary)",
          }}
        >
          {provider === "codex" && (
            <option value={DEFAULT_SENTINEL}>CLI 默认</option>
          )}
          {provider === "agy" && (
            <option value={DEFAULT_SENTINEL}>
              自动（
              {agyPool === "third_party" ? "claude-sonnet-5-5-low" : "gemini-helium-low"}）
            </option>
          )}
          {filteredModels.map((m) => (
            <option key={m.id} value={m.id}>
              {m.label === m.id ? m.id : `${m.label} (${m.id})`}
            </option>
          ))}
          <option value={CUSTOM_SENTINEL}>自定义模型 ID…</option>
        </select>

        {provider === "agy" && onRefreshModels && (
          <button
            type="button"
            disabled={loadingModels}
            onClick={onRefreshModels}
            title="刷新模型列表"
            aria-label="刷新模型列表"
            className="inline-flex h-9 w-9 shrink-0 items-center justify-center rounded-xl border transition-colors hover:bg-black/5 dark:hover:bg-white/5 disabled:opacity-50"
            style={{
              backgroundColor: "var(--bg-card)",
              borderColor: "var(--border-strong)",
              color: "var(--text-secondary)",
            }}
          >
            {loadingModels ? (
              <Loader2 className="h-4 w-4 animate-spin text-blue-500" />
            ) : (
              <RefreshCw className="h-4 w-4" />
            )}
          </button>
        )}
      </div>

      {customMode && (
        <input
          type="text"
          value={value ?? ""}
          onChange={(e) => onChange(e.target.value)}
          placeholder={
            provider === "agy"
              ? agyPool === "gemini"
                ? "例如 gemini-helium-low"
                : "例如 claude-sonnet-5-5-low"
              : provider === "claude"
                ? "例如 haiku / sonnet / opus / 完整模型名"
                : "例如 gpt-6-luna"
          }
          className="h-9 w-full rounded-xl border px-3 text-[12px] font-mono outline-none focus:border-blue-500"
          style={{
            backgroundColor: "var(--bg-card)",
            borderColor: "var(--border-strong)",
            color: "var(--text-primary)",
          }}
        />
      )}
    </div>
  );
}

import { useEffect, useRef, useState } from "react";
import {
  ChevronDown,
  Download,
  Loader2,
  Plus,
  RefreshCw,
  ScanLine,
  Search,
  Tag,
  X,
} from "lucide-react";
import type { PlanFilter } from "../lib/plan";
import type { EnvironmentInfo } from "../types";

interface AccountToolbarProps {
  query: string;
  onQueryChange: (value: string) => void;
  planFilter: PlanFilter;
  onPlanFilterChange: (filter: PlanFilter) => void;
  planCounts: Record<PlanFilter, number>;
  availableTags: string[];
  tagFilter: string[];
  onTagFilterChange: (tags: string[]) => void;
  tagCounts: Record<string, number>;
  refreshing: boolean;
  refreshTitle: string;
  refreshDisabled: boolean;
  onRefresh: () => void;
  envInfo: EnvironmentInfo | null;
  importing: boolean;
  capturing: boolean;
  onCaptureCurrent: () => void;
  onImportAll: () => void;
  onImportCcSwitch: () => void;
  onImportCockpit: () => void;
}

const FILTER_OPTIONS: {
  id: PlanFilter;
  label: string;
  title?: string;
}[] = [
  { id: "all", label: "全部" },
  { id: "paid", label: "付费" },
  { id: "free", label: "免费" },
  {
    id: "unknown",
    label: "未识别",
    title: "尚无套餐信息，点「查额度」后会自动识别",
  },
];

export function AccountToolbar({
  query,
  onQueryChange,
  planFilter,
  onPlanFilterChange,
  planCounts,
  availableTags,
  tagFilter,
  onTagFilterChange,
  tagCounts,
  refreshing,
  refreshTitle,
  refreshDisabled,
  onRefresh,
  envInfo,
  importing,
  capturing,
  onCaptureCurrent,
  onImportAll,
  onImportCcSwitch,
  onImportCockpit,
}: AccountToolbarProps) {
  const [tagMenuOpen, setTagMenuOpen] = useState(false);
  const [addMenuOpen, setAddMenuOpen] = useState(false);
  const tagMenuRef = useRef<HTMLDivElement>(null);
  const addMenuRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const onDocClick = (e: MouseEvent) => {
      const target = e.target as Node;
      if (tagMenuRef.current && !tagMenuRef.current.contains(target)) {
        setTagMenuOpen(false);
      }
      if (addMenuRef.current && !addMenuRef.current.contains(target)) {
        setAddMenuOpen(false);
      }
    };
    document.addEventListener("mousedown", onDocClick);
    return () => document.removeEventListener("mousedown", onDocClick);
  }, []);

  const toggleTag = (tag: string) => {
    const lower = tag.toLowerCase();
    const exists = tagFilter.some((t) => t.toLowerCase() === lower);
    if (exists) {
      onTagFilterChange(tagFilter.filter((t) => t.toLowerCase() !== lower));
    } else {
      onTagFilterChange([...tagFilter, tag]);
    }
  };

  const addingBusy = importing || capturing;

  return (
    <div className="mb-4 flex items-center gap-2">
      {/* Search Input */}
      <div className="relative min-w-[140px] flex-1 max-w-xs">
        <Search
          className="pointer-events-none absolute left-3 top-1/2 h-3.5 w-3.5 -translate-y-1/2"
          style={{ color: "var(--text-muted)" }}
        />
        <input
          type="text"
          value={query}
          onChange={(e) => onQueryChange(e.target.value)}
          placeholder="搜索邮箱、备注或标签"
          className="h-8 w-full rounded-xl border pl-8 pr-8 text-[12px] outline-none transition-colors focus:border-blue-500"
          style={{
            backgroundColor: "var(--bg-card)",
            borderColor: "var(--border-strong)",
            color: "var(--text-primary)",
          }}
        />
        {query.length > 0 && (
          <button
            type="button"
            onClick={() => onQueryChange("")}
            aria-label="清除搜索"
            className="absolute right-2 top-1/2 inline-flex h-5 w-5 -translate-y-1/2 items-center justify-center rounded-md transition-colors hover:bg-black/5 dark:hover:bg-white/10"
            style={{ color: "var(--text-muted)" }}
          >
            <X className="h-3.5 w-3.5" />
          </button>
        )}
      </div>

      {/* Plan Category Segmented Control */}
      <div
        className="inline-flex shrink-0 items-center gap-0.5 rounded-xl p-1"
        style={{ backgroundColor: "var(--bg-subtle)" }}
        role="tablist"
        aria-label="套餐筛选"
      >
        {FILTER_OPTIONS.map((opt) => {
          const active = planFilter === opt.id;
          return (
            <button
              key={opt.id}
              type="button"
              role="tab"
              aria-selected={active}
              title={opt.title}
              onClick={() => onPlanFilterChange(opt.id)}
              className={`inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1 text-[12px] font-medium transition-all ${
                active
                  ? "bg-blue-600 text-white shadow-sm"
                  : "hover:bg-black/5 dark:hover:bg-white/5"
              }`}
              style={active ? undefined : { color: "var(--text-secondary)" }}
            >
              <span>{opt.label}</span>
              <span
                className={`rounded-full px-1.5 py-0.5 text-[10px] leading-none tabular-nums ${
                  active ? "bg-white/20 text-white" : ""
                }`}
                style={
                  active
                    ? undefined
                    : {
                        backgroundColor: "var(--bg-card)",
                        color: "var(--text-muted)",
                      }
                }
              >
                {planCounts[opt.id]}
              </span>
            </button>
          );
        })}
      </div>

      {/* Tag Filter Dropdown */}
      <div className="relative shrink-0" ref={tagMenuRef}>
        <button
          type="button"
          onClick={() => setTagMenuOpen((o) => !o)}
          className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-xl border px-3 text-[12px] font-medium transition-colors hover:bg-black/5 dark:hover:bg-white/5"
          style={
            tagFilter.length > 0
              ? {
                  backgroundColor: "var(--accent-soft)",
                  borderColor: "var(--accent)",
                  color: "var(--accent)",
                }
              : {
                  backgroundColor: "var(--bg-card)",
                  borderColor: "var(--border-strong)",
                  color: "var(--text-secondary)",
                }
          }
        >
          <Tag className="h-3.5 w-3.5" />
          <span>{tagFilter.length > 0 ? `标签 · ${tagFilter.length}` : "标签"}</span>
          <ChevronDown className="h-3 w-3 opacity-75" />
        </button>

        {tagMenuOpen && (
          <div
            className="absolute left-0 z-30 mt-2 w-56 rounded-2xl border p-2 shadow-xl"
            style={{
              backgroundColor: "var(--bg-card)",
              borderColor: "var(--border-strong)",
            }}
          >
            {availableTags.length === 0 ? (
              <p
                className="px-2 py-2 text-[11px] leading-relaxed"
                style={{ color: "var(--text-muted)" }}
              >
                还没有标签，可在账号卡片「⋯ → 编辑标签」中添加
              </p>
            ) : (
              <>
                <div
                  className="px-2 pb-1.5 text-[10px]"
                  style={{ color: "var(--text-muted)" }}
                >
                  显示含任一所选标签的账号
                </div>
                <div className="max-h-56 space-y-0.5 overflow-y-auto">
                  {availableTags.map((tag) => {
                    const lower = tag.toLowerCase();
                    const checked = tagFilter.some((t) => t.toLowerCase() === lower);
                    const count = tagCounts[lower] ?? 0;
                    return (
                      <label
                        key={tag}
                        className="flex cursor-pointer items-center justify-between gap-2 rounded-lg px-2 py-1.5 text-[12px] hover:bg-black/5 dark:hover:bg-white/5"
                      >
                        <span className="flex min-w-0 items-center gap-2">
                          <input
                            type="checkbox"
                            checked={checked}
                            onChange={() => toggleTag(tag)}
                            className="accent-blue-600"
                          />
                          <span className="truncate">#{tag}</span>
                        </span>
                        <span
                          className="shrink-0 rounded-full px-1.5 py-0.5 text-[10px] tabular-nums"
                          style={{
                            backgroundColor: "var(--bg-subtle)",
                            color: "var(--text-muted)",
                          }}
                        >
                          {count}
                        </span>
                      </label>
                    );
                  })}
                </div>
                {tagFilter.length > 0 && (
                  <>
                    <div
                      className="my-1.5 border-t"
                      style={{ borderColor: "var(--border-subtle)" }}
                    />
                    <button
                      type="button"
                      onClick={() => onTagFilterChange([])}
                      className="w-full rounded-lg px-2 py-1.5 text-center text-[11px] font-medium text-blue-600 hover:bg-blue-500/10 dark:text-blue-400"
                    >
                      清除标签筛选
                    </button>
                  </>
                )}
              </>
            )}
          </div>
        )}
      </div>

      {/* Right: Icon Buttons (Refresh + Add Account) */}
      <div className="ml-auto flex shrink-0 items-center gap-1.5">
        <button
          type="button"
          disabled={refreshDisabled || refreshing}
          onClick={onRefresh}
          title={refreshTitle}
          aria-label={refreshTitle}
          className="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-xl border transition-colors hover:bg-black/5 dark:hover:bg-white/5 disabled:opacity-50"
          style={{
            backgroundColor: "var(--bg-card)",
            borderColor: "var(--border-strong)",
            color: "var(--text-secondary)",
          }}
        >
          {refreshing ? (
            <Loader2 className="h-4 w-4 animate-spin text-blue-500" />
          ) : (
            <RefreshCw className="h-4 w-4" />
          )}
        </button>

        <div className="relative" ref={addMenuRef}>
          <button
            type="button"
            disabled={addingBusy}
            onClick={() => setAddMenuOpen((o) => !o)}
            title="添加账号"
            aria-label="添加账号"
            className="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-xl bg-blue-600 text-white shadow-sm transition-colors hover:bg-blue-700 disabled:opacity-50"
          >
            {addingBusy ? (
              <Loader2 className="h-4 w-4 animate-spin" />
            ) : (
              <Plus className="h-4 w-4" />
            )}
          </button>

          {addMenuOpen && (
            <div
              className="absolute right-0 z-30 mt-2 w-64 rounded-2xl border p-1.5 shadow-xl"
              style={{
                backgroundColor: "var(--bg-card)",
                borderColor: "var(--border-strong)",
              }}
            >
              <button
                type="button"
                onClick={() => {
                  setAddMenuOpen(false);
                  onCaptureCurrent();
                }}
                className="flex w-full items-start gap-2.5 rounded-xl px-3 py-2 text-left transition-colors hover:bg-black/5 dark:hover:bg-white/5"
              >
                <ScanLine className="mt-0.5 h-3.5 w-3.5 shrink-0 text-blue-500" />
                <span className="flex flex-col">
                  <span className="text-[12px] font-medium">捕获当前登录</span>
                  <span className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                    把本机官方 CLI 当前登录的账号收进 Quiver
                  </span>
                </span>
              </button>

              <div className="my-1 border-t" style={{ borderColor: "var(--border-subtle)" }} />

              <button
                type="button"
                onClick={() => {
                  setAddMenuOpen(false);
                  onImportAll();
                }}
                className="flex w-full items-start gap-2.5 rounded-xl px-3 py-2 text-left transition-colors hover:bg-black/5 dark:hover:bg-white/5"
              >
                <Download className="mt-0.5 h-3.5 w-3.5 shrink-0 text-emerald-500" />
                <span className="flex flex-col">
                  <span className="text-[12px] font-medium">一键扫描导入全部</span>
                  <span className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                    合并本机登录 + CC Switch + Cockpit 并自动去重
                  </span>
                </span>
              </button>

              <div className="my-1 border-t" style={{ borderColor: "var(--border-subtle)" }} />

              <button
                type="button"
                onClick={() => {
                  setAddMenuOpen(false);
                  onImportCcSwitch();
                }}
                className="flex w-full items-center justify-between rounded-xl px-3 py-2 text-left text-[12px] transition-colors hover:bg-black/5 dark:hover:bg-white/5"
              >
                <span>从 CC Switch 导入</span>
                <span
                  className={`rounded-full px-1.5 py-0.5 text-[10px] ${
                    envInfo?.ccSwitchDetected
                      ? "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400"
                      : "bg-slate-500/15 text-slate-500"
                  }`}
                >
                  {envInfo?.ccSwitchDetected ? "已发现" : "未发现"}
                </span>
              </button>

              <button
                type="button"
                onClick={() => {
                  setAddMenuOpen(false);
                  onImportCockpit();
                }}
                className="flex w-full items-center justify-between rounded-xl px-3 py-2 text-left text-[12px] transition-colors hover:bg-black/5 dark:hover:bg-white/5"
              >
                <span>从 Cockpit Tools 导入</span>
                <span
                  className={`rounded-full px-1.5 py-0.5 text-[10px] ${
                    envInfo?.cockpitDetected
                      ? "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400"
                      : "bg-slate-500/15 text-slate-500"
                  }`}
                >
                  {envInfo?.cockpitDetected ? "已发现" : "未发现"}
                </span>
              </button>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}

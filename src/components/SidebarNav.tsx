import {
  CheckCircle2,
  LayoutGrid,
  Monitor,
  Moon,
  Settings,
  ShieldCheck,
  Sun,
  AlertCircle,
} from "lucide-react";
import type { AccountRecord, EnvironmentInfo, NavFilter, Provider, ThemeMode } from "../types";
import { BrandIcon } from "./BrandIcon";
import { QuiverLogo } from "./QuiverLogo";

interface SidebarNavProps {
  activeNav: NavFilter;
  onSelectNav: (nav: NavFilter) => void;
  accounts: AccountRecord[];
  envInfo: EnvironmentInfo | null;
  theme: ThemeMode;
  onChangeTheme: (mode: ThemeMode) => void;
  onOpenSettings: () => void;
}

const NAV_ITEMS: Array<{
  id: NavFilter;
  label: string;
}> = [
  { id: "all", label: "全部概览" },
  { id: "claude", label: "Claude" },
  { id: "codex", label: "Codex" },
  { id: "agy", label: "Antigravity" },
];

export function SidebarNav({
  activeNav,
  onSelectNav,
  accounts,
  envInfo,
  theme,
  onChangeTheme,
  onOpenSettings,
}: SidebarNavProps) {
  const countFor = (id: NavFilter) =>
    id === "all" ? accounts.length : accounts.filter((a) => a.provider === id).length;

  const activeEmailFor = (provider: Provider) =>
    accounts.find((a) => a.provider === provider && a.isActive)?.email ?? null;

  return (
    <aside
      className="flex h-full w-64 shrink-0 flex-col border-r"
      style={{
        backgroundColor: "var(--bg-sidebar)",
        borderColor: "var(--border-subtle)",
      }}
    >
      {/* Brand Header */}
      <div className="px-5 pt-5 pb-4">
        <div className="flex items-center gap-2.5">
          <QuiverLogo className="h-8 w-8 shadow-sm rounded-[7px]" />
          <div>
            <div className="text-[15px] font-semibold tracking-tight leading-tight">
              Quiver
            </div>
            <div className="mt-0.5 flex items-center gap-1 text-[11px]" style={{ color: "var(--text-muted)" }}>
              <ShieldCheck className="h-3 w-3 text-emerald-500" />
              <span>纯官方 CLI · 无痕唤醒</span>
            </div>
          </div>
        </div>
      </div>

      {/* Navigation */}
      <nav className="flex-1 space-y-1 px-3 py-1 overflow-y-auto">
        <div
          className="px-2.5 pb-1.5 text-[11px] font-medium tracking-wider uppercase"
          style={{ color: "var(--text-muted)" }}
        >
          账号分组
        </div>
        {NAV_ITEMS.map((item) => {
          const isSelected = activeNav === item.id;
          const count = countFor(item.id);
          const activeEmail = item.id === "all" ? null : activeEmailFor(item.id);

          return (
            <button
              key={item.id}
              type="button"
              onClick={() => onSelectNav(item.id)}
              className="group flex w-full flex-col rounded-xl px-3 py-2.5 text-left transition-colors"
              style={{
                backgroundColor: isSelected ? "var(--accent-soft)" : "transparent",
                color: isSelected ? "var(--accent)" : "var(--text-primary)",
              }}
            >
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2.5 min-w-0">
                  {item.id === "all" ? (
                    <LayoutGrid className="h-[18px] w-[18px] shrink-0" />
                  ) : (
                    <BrandIcon provider={item.id} size={18} />
                  )}
                  <span className="truncate text-[13px] font-medium">{item.label}</span>
                </div>
                <span
                  className="shrink-0 rounded-full px-2 py-0.5 text-[11px] font-medium"
                  style={{
                    backgroundColor: isSelected ? "rgba(37, 99, 235, 0.14)" : "var(--bg-subtle)",
                    color: isSelected ? "var(--accent)" : "var(--text-muted)",
                  }}
                >
                  {count}
                </span>
              </div>
              {activeEmail && (
                <div
                  className="mt-1 flex items-center gap-1.5 pl-[28px] text-[11px] truncate"
                  style={{ color: "var(--text-muted)" }}
                  title={`当前激活：${activeEmail}`}
                >
                  <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-emerald-500" />
                  <span className="truncate">{activeEmail}</span>
                </div>
              )}
            </button>
          );
        })}
      </nav>

      {/* Bottom CLI Status & Theme Switcher */}
      <div
        className="border-t px-4 py-3.5 space-y-3"
        style={{ borderColor: "var(--border-subtle)" }}
      >
        <div>
          <div
            className="mb-1.5 text-[11px] font-medium"
            style={{ color: "var(--text-muted)" }}
          >
            本机官方 CLI 状态
          </div>
          <div className="space-y-1.5">
            {(envInfo?.clis ?? []).map((cli) => (
              <div
                key={cli.provider}
                className="flex items-center justify-between text-[11px]"
                title={cli.path ?? cli.note ?? ""}
              >
                <span className="flex items-center gap-1.5" style={{ color: "var(--text-secondary)" }}>
                  <BrandIcon provider={cli.provider} size={14} />
                  {cli.available ? (
                    <CheckCircle2 className="h-3.5 w-3.5 text-emerald-500" />
                  ) : (
                    <AlertCircle className="h-3.5 w-3.5 text-amber-500" />
                  )}
                  <span className="font-mono">{cli.provider}</span>
                </span>
                <span className="truncate max-w-[110px] text-[10px]" style={{ color: "var(--text-muted)" }}>
                  {cli.available ? cli.version ?? "已就绪" : "未检测到"}
                </span>
              </div>
            ))}
          </div>
        </div>

        {/* Settings Button */}
        <button
          type="button"
          onClick={onOpenSettings}
          className="flex w-full items-center justify-center gap-1.5 rounded-lg border py-1.5 text-[11px] font-medium transition-colors hover:bg-black/5 dark:hover:bg-white/5"
          style={{
            backgroundColor: "var(--bg-card)",
            borderColor: "var(--border-subtle)",
            color: "var(--text-secondary)",
          }}
        >
          <Settings className="h-3.5 w-3.5" />
          <span>设置</span>
        </button>

        {/* Appearance Toggle */}
        <div
          className="flex items-center justify-between rounded-lg p-1"
          style={{ backgroundColor: "var(--bg-subtle)" }}
        >
          {(
            [
              { id: "system", label: "跟随系统", icon: Monitor },
              { id: "light", label: "浅色", icon: Sun },
              { id: "dark", label: "深色", icon: Moon },
            ] as const
          ).map((opt) => {
            const Icon = opt.icon;
            const active = theme === opt.id;
            return (
              <button
                key={opt.id}
                type="button"
                onClick={() => onChangeTheme(opt.id)}
                className="flex flex-1 items-center justify-center gap-1 rounded-md py-1 text-[11px] font-medium transition-colors"
                style={{
                  backgroundColor: active ? "var(--bg-card)" : "transparent",
                  color: active ? "var(--text-primary)" : "var(--text-muted)",
                  boxShadow: active ? "0 1px 2px rgba(0,0,0,0.08)" : "none",
                }}
              >
                <Icon className="h-3 w-3" />
                <span>{opt.label}</span>
              </button>
            );
          })}
        </div>
      </div>
    </aside>
  );
}

import { LayoutGrid, Zap } from "lucide-react";
import type { NavFilter, ProviderTab } from "../types";
import { BrandIcon } from "./BrandIcon";

interface TopActionBarProps {
  activeNav: NavFilter;
  activeTab: ProviderTab;
  onChangeTab: (tab: ProviderTab) => void;
}

const SECTION_TITLE: Record<NavFilter, string> = {
  all: "全部账号概览",
  claude: "Claude",
  codex: "Codex",
  agy: "Antigravity",
};

export function TopActionBar({
  activeNav,
  activeTab,
  onChangeTab,
}: TopActionBarProps) {
  const isProviderTab = activeNav !== "all";

  return (
    <header
      className={`border-b px-6 pt-4 ${isProviderTab ? "" : "pb-4"}`}
      style={{
        borderColor: "var(--border-subtle)",
        backgroundColor: "var(--bg-canvas)",
      }}
    >
      <div className="min-w-0">
        <div className="flex items-center gap-2.5">
          {isProviderTab && <BrandIcon provider={activeNav} size={24} />}
          <h1 className="text-[18px] font-semibold tracking-tight">
            {SECTION_TITLE[activeNav]}
          </h1>
        </div>
        {!isProviderTab && (
          <p className="mt-0.5 truncate text-[12px]" style={{ color: "var(--text-muted)" }}>
            所有运营商的账号与额度一览
          </p>
        )}
      </div>

      {isProviderTab && (
        <div className="mt-3 flex items-center gap-1">
          {(
            [
              { id: "accounts", label: "账号总览", icon: LayoutGrid },
              { id: "wake", label: "自动唤醒", icon: Zap },
            ] as const
          ).map((tab) => {
            const Icon = tab.icon;
            const selected = activeTab === tab.id;
            return (
              <button
                key={tab.id}
                type="button"
                onClick={() => onChangeTab(tab.id)}
                className="inline-flex items-center gap-1.5 border-b-2 px-3 pb-2.5 pt-1 text-[13px] font-medium transition-colors hover:opacity-80"
                style={{
                  borderColor: selected ? "var(--accent)" : "transparent",
                  color: selected ? "var(--accent)" : "var(--text-muted)",
                }}
              >
                <Icon className="h-3.5 w-3.5" />
                <span>{tab.label}</span>
              </button>
            );
          })}
        </div>
      )}
    </header>
  );
}

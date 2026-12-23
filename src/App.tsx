import { useCallback, useEffect, useMemo, useState } from "react";
import { Download, FilterX, Loader2, RefreshCw, ScanLine } from "lucide-react";
import { api } from "./lib/api";
import { getPlanCategory, type PlanFilter } from "./lib/plan";
import type {
  AccountRecord,
  AgyBatchProgressEvent,
  ConflictReport,
  EnvironmentInfo,
  ImportReport,
  NavFilter,
  Provider,
  ProviderTab,
  ThemeMode,
  ToastItem,
} from "./types";
import { SidebarNav } from "./components/SidebarNav";
import { TopActionBar } from "./components/TopActionBar";
import { AccountCard } from "./components/AccountCard";
import { BrandIcon } from "./components/BrandIcon";
import { AccountToolbar } from "./components/AccountToolbar";
import { TagEditorModal } from "./components/TagEditorModal";
import { ConflictConfirmModal } from "./components/ConflictConfirmModal";
import { AgyBatchProgressBanner } from "./components/AgyBatchProgressBanner";
import { SettingsModal } from "./components/SettingsModal";
import { ToastContainer } from "./components/ToastContainer";
import { WakePanel } from "./components/wake/WakePanel";

const PROVIDER_ORDER: Provider[] = ["claude", "codex", "agy"];
const PROVIDER_TITLES: Record<Provider, string> = {
  claude: "Claude",
  codex: "Codex",
  agy: "Antigravity",
};

interface PendingConflictAction {
  report: ConflictReport;
  title: string;
  retry: () => Promise<void>;
}

export function App() {
  const [activeNav, setActiveNav] = useState<NavFilter>("all");
  const [providerTab, setProviderTab] = useState<Record<Provider, ProviderTab>>({
    claude: "accounts",
    codex: "accounts",
    agy: "accounts",
  });
  const [accounts, setAccounts] = useState<AccountRecord[]>([]);
  const [envInfo, setEnvInfo] = useState<EnvironmentInfo | null>(null);
  const [loadingInit, setLoadingInit] = useState(true);

  const [importing, setImporting] = useState(false);
  const [capturing, setCapturing] = useState(false);
  const [refreshingGroup, setRefreshingGroup] = useState<Provider | null>(null);
  const [refreshingVisible, setRefreshingVisible] = useState(false);
  const [busyByAccount, setBusyByAccount] = useState<Record<string, string>>({});
  const [agyProgress, setAgyProgress] = useState<AgyBatchProgressEvent | null>(null);
  const [stoppingAgy, setStoppingAgy] = useState(false);
  const [pendingConflict, setPendingConflict] = useState<PendingConflictAction | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [tagEditing, setTagEditing] = useState<AccountRecord | null>(null);

  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [theme, setTheme] = useState<ThemeMode>(() => {
    const saved = localStorage.getItem("quiver-theme");
    return saved === "light" || saved === "dark" ? saved : "system";
  });
  const [planFilter, setPlanFilter] = useState<PlanFilter>(() => {
    const saved = localStorage.getItem("quiver.filter.plan");
    return saved === "all" || saved === "paid" || saved === "free" || saved === "unknown"
      ? saved
      : "all";
  });
  const [tagFilter, setTagFilter] = useState<string[]>(() => {
    try {
      const saved = localStorage.getItem("quiver.filter.tags");
      if (!saved) return [];
      const parsed = JSON.parse(saved);
      return Array.isArray(parsed)
        ? parsed.filter((x): x is string => typeof x === "string" && x.trim().length > 0)
        : [];
    } catch {
      return [];
    }
  });
  const [query, setQuery] = useState("");

  useEffect(() => {
    localStorage.setItem("quiver.filter.plan", planFilter);
  }, [planFilter]);

  useEffect(() => {
    localStorage.setItem("quiver.filter.tags", JSON.stringify(tagFilter));
  }, [tagFilter]);

  // 主题切换（纯本地 CSS 变量）
  useEffect(() => {
    localStorage.setItem("quiver-theme", theme);
    if (theme === "system") {
      document.documentElement.removeAttribute("data-theme");
    } else {
      document.documentElement.setAttribute("data-theme", theme);
    }
  }, [theme]);

  // 本地时钟每 30 秒刷新一次倒计时文本（严禁触发任何联网或 CLI 调用）
  useEffect(() => {
    const timer = window.setInterval(() => setNowMs(Date.now()), 30_000);
    return () => window.clearInterval(timer);
  }, []);

  const pushToast = useCallback(
    (type: ToastItem["type"], title: string, detail?: string) => {
      const id = `${Date.now()}-${Math.random().toString(36).slice(2, 7)}`;
      setToasts((prev) => [...prev.slice(-4), { id, type, title, detail }]);
      window.setTimeout(() => {
        setToasts((prev) => prev.filter((t) => t.id !== id));
      }, 5500);
    },
    [],
  );

  const dismissToast = useCallback((id: string) => {
    setToasts((prev) => prev.filter((t) => t.id !== id));
  }, []);

  const reloadAccounts = useCallback(async () => {
    const list = await api.listAccounts();
    setAccounts(list);
  }, []);

  // 启动秒开：仅从本地 SQLite 缓存加载账号与本机 CLI 检测，绝不联网查询额度
  useEffect(() => {
    let mounted = true;
    (async () => {
      try {
        const [list, env] = await Promise.all([api.listAccounts(), api.getEnvironment()]);
        if (mounted) {
          setAccounts(list);
          setEnvInfo(env);
        }
      } catch (err) {
        if (mounted) {
          pushToast("error", "初始化加载失败", String(err));
        }
      } finally {
        if (mounted) setLoadingInit(false);
      }
    })();

    const unlistenPromise = Promise.all([
      api.onAccountUpdated((updated) => {
        setAccounts((prev) => {
          const exists = prev.some((a) => a.id === updated.id);
          return exists
            ? prev.map((a) => (a.id === updated.id ? updated : a))
            : [...prev, updated];
        });
      }),
      api.onAgyBatchProgress((evt) => {
        setAgyProgress(evt);
        if (evt.done) {
          setStoppingAgy(false);
        }
      }),
    ]);

    return () => {
      mounted = false;
      unlistenPromise.then(([u1, u2]) => {
        u1();
        u2();
      });
    };
  }, [pushToast]);

  const setAccountBusy = useCallback((id: string, msg: string | null) => {
    setBusyByAccount((prev) => {
      if (msg === null) {
        const next = { ...prev };
        delete next[id];
        return next;
      }
      return { ...prev, [id]: msg };
    });
  }, []);

  const summarizeImport = (label: string, rep: ImportReport) => {
    pushToast(
      rep.added + rep.updated > 0 ? "success" : "info",
      `${label}完成`,
      `新增 ${rep.added} 个 · 更新 ${rep.updated} 个 · 跳过 ${rep.skipped} 个`,
    );
  };

  const handleImport = async (mode: "all" | "cc" | "cockpit") => {
    setImporting(true);
    try {
      const rep =
        mode === "all"
          ? await api.importAll()
          : mode === "cc"
            ? await api.importFromCcSwitch()
            : await api.importFromCockpit();
      await reloadAccounts();
      summarizeImport(
        mode === "all" ? "全量导入" : mode === "cc" ? "CC Switch 导入" : "Cockpit 导入",
        rep,
      );
    } catch (err) {
      pushToast("error", "导入账号失败", String(err));
    } finally {
      setImporting(false);
    }
  };

  const handleCaptureCurrent = async () => {
    setCapturing(true);
    try {
      const targetProvider = activeNav === "all" ? undefined : activeNav;
      const rep = await api.captureCurrent(targetProvider);
      await reloadAccounts();
      if (rep.added + rep.updated === 0) {
        pushToast("info", "未发现可捕获的当前登录账号", "请先使用对应官方 CLI 登录后再捕获");
      } else {
        summarizeImport("捕获本机当前账号", rep);
      }
    } catch (err) {
      pushToast("error", "捕获当前账号失败", String(err));
    } finally {
      setCapturing(false);
    }
  };

  const executeQueryQuota = useCallback(
    async (account: AccountRecord, confirmedInterrupt: boolean) => {
      setAccountBusy(account.id, "正在无痕沙盒中查询额度...");
      try {
        const res = await api.queryQuota(account.id, confirmedInterrupt);
        if (res.kind === "conflict") {
          setPendingConflict({
            report: res.report,
            title: `临时切号查询 ${account.email} 的 Antigravity 额度`,
            retry: () => executeQueryQuota(account, true),
          });
          return;
        }
        await reloadAccounts();
        const extra = res.data.restoredOriginal
          ? `（已自动切回原号 ${res.data.restoredOriginal}${res.data.restoreVerified ? "，校验通过" : ""}）`
          : "";
        const relaunchSuffix =
          res.data.clientRelaunched === true
            ? "，已重新打开 Antigravity 客户端"
            : res.data.clientRelaunched === false
              ? "，请手动重新打开 Antigravity 客户端"
              : "";
        pushToast(
          res.data.clientRelaunched === false ? "warning" : "success",
          "额度查询成功",
          `${account.email}${extra}${relaunchSuffix}`,
        );
      } catch (err) {
        pushToast("error", `查询 ${account.email} 额度失败`, String(err));
      } finally {
        setAccountBusy(account.id, null);
      }
    },
    [pushToast, reloadAccounts, setAccountBusy],
  );

  const executeSwitch = useCallback(
    async (account: AccountRecord, forceClose: boolean) => {
      setAccountBusy(account.id, forceClose ? "正在关闭旧进程并切号..." : "正在安全切号...");
      try {
        const res = await api.switchAccount(account.id, forceClose);
        if (res.kind === "conflict") {
          setPendingConflict({
            report: res.report,
            title: `切换 ${PROVIDER_TITLES[account.provider]} 当前账号为 ${account.email}`,
            retry: () => executeSwitch(account, true),
          });
          return;
        }
        await reloadAccounts();
        pushToast("success", "切号成功", res.data.message);
        // 切号成功后立即刷新该账号额度（此时已是激活账号，走官方 CLI 直通路径，不会触发轮换事务）
        await executeQueryQuota({ ...account, isActive: true }, false);
      } catch (err) {
        pushToast("error", "切号失败", String(err));
      } finally {
        setAccountBusy(account.id, null);
      }
    },
    [executeQueryQuota, pushToast, reloadAccounts, setAccountBusy],
  );

  const executeRefreshGroup = useCallback(
    async (provider: Provider, confirmedInterrupt: boolean, accountIds?: string[]) => {
      setRefreshingGroup(provider);
      try {
        const res = await api.refreshGroup(provider, confirmedInterrupt, accountIds);
        if (res.kind === "conflict") {
          setPendingConflict({
            report: res.report,
            title: accountIds
              ? `批量串行刷新筛选出的 ${accountIds.length} 个 Antigravity 账号额度`
              : "批量串行刷新全部 Antigravity 账号额度",
            retry: () => executeRefreshGroup(provider, true, accountIds),
          });
          return;
        }
        await reloadAccounts();
        const okCount = res.data.results.filter((r) => r.ok).length;
        const failCount = res.data.results.length - okCount;
        const restoreText = res.data.restoredOriginal
          ? `；已切回 ${res.data.restoredOriginal}${res.data.restoreVerified ? "（已校验）" : ""}`
          : "";
        const relaunchSuffix =
          res.data.clientRelaunched === true
            ? "，已重新打开 Antigravity 客户端"
            : res.data.clientRelaunched === false
              ? "，请手动重新打开 Antigravity 客户端"
              : "";
        pushToast(
          failCount > 0 || res.data.clientRelaunched === false ? "warning" : "success",
          res.data.stoppedEarly ? "已中止本组批量查询" : `${PROVIDER_TITLES[provider]} 批量刷新完成`,
          `成功 ${okCount} 个${failCount > 0 ? `，失败 ${failCount} 个` : ""}${restoreText}${relaunchSuffix}`,
        );
      } catch (err) {
        pushToast("error", "批量刷新失败", String(err));
      } finally {
        setRefreshingGroup(null);
        setStoppingAgy(false);
      }
    },
    [pushToast, reloadAccounts],
  );

  const handleStopAgyBatch = async () => {
    setStoppingAgy(true);
    try {
      await api.stopAgyBatch();
      pushToast("info", "已请求停止", "当前条目结束后将立即切回原激活账号");
    } catch (err) {
      pushToast("error", "停止请求失败", String(err));
    }
  };

  const handleUpdateLabel = async (account: AccountRecord, label: string | null) => {
    try {
      const updated = await api.updateLabel(account.id, label);
      setAccounts((prev) => prev.map((a) => (a.id === updated.id ? updated : a)));
      pushToast("success", "备注已更新");
    } catch (err) {
      pushToast("error", "更新备注失败", String(err));
    }
  };

  const handleSaveTags = async (account: AccountRecord, tags: string[]) => {
    try {
      const updated = await api.updateTags(account.id, tags);
      setAccounts((prev) => prev.map((a) => (a.id === updated.id ? updated : a)));
      pushToast("success", "标签已更新");
    } catch (err) {
      pushToast("error", "更新标签失败", String(err));
      throw err;
    }
  };

  const handleResync = async (account: AccountRecord) => {
    setAccountBusy(account.id, "正在同步本机最新凭证...");
    try {
      const updated = await api.resyncAccount(account.id);
      setAccounts((prev) => prev.map((a) => (a.id === updated.id ? updated : a)));
      pushToast("success", "凭证同步完成", `已将本机当前最新凭证回存至 ${account.email}`);
    } catch (err) {
      pushToast("error", "同步最新凭证失败", String(err));
    } finally {
      setAccountBusy(account.id, null);
    }
  };

  const handleDelete = async (account: AccountRecord) => {
    try {
      await api.deleteAccount(account.id);
      setAccounts((prev) => prev.filter((a) => a.id !== account.id));
      pushToast("info", "已删除账号卡片", `${account.email} 的隔离保险箱存档已清理`);
    } catch (err) {
      pushToast("error", "删除账号失败", String(err));
    }
  };

  const unfilteredGroupedAccounts = useMemo(() => {
    const map: Record<Provider, AccountRecord[]> = {
      claude: [],
      codex: [],
      agy: [],
    };
    for (const acc of accounts) {
      map[acc.provider].push(acc);
    }
    return map;
  }, [accounts]);

  const baseTabAccounts =
    activeNav === "all" ? accounts : unfilteredGroupedAccounts[activeNav];

  const allTags = useMemo(() => {
    const map = new Map<string, string>();
    for (const acc of accounts) {
      for (const t of acc.tags ?? []) {
        const lower = t.toLowerCase();
        if (!map.has(lower)) map.set(lower, t);
      }
    }
    return Array.from(map.values()).sort((a, b) => a.localeCompare(b));
  }, [accounts]);

  const availableTags = useMemo(() => {
    const map = new Map<string, string>();
    for (const acc of baseTabAccounts) {
      for (const t of acc.tags ?? []) {
        const lower = t.toLowerCase();
        if (!map.has(lower)) map.set(lower, t);
      }
    }
    return Array.from(map.values()).sort((a, b) => a.localeCompare(b));
  }, [baseTabAccounts]);

  useEffect(() => {
    if (tagFilter.length === 0) return;
    const availLower = new Set(availableTags.map((t) => t.toLowerCase()));
    const next = tagFilter.filter((t) => availLower.has(t.toLowerCase()));
    if (next.length !== tagFilter.length) {
      setTagFilter(next);
    }
  }, [availableTags, tagFilter]);

  const queryMatchedAccounts = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return baseTabAccounts;
    return baseTabAccounts.filter((acc) => {
      if (acc.email.toLowerCase().includes(q)) return true;
      if (acc.customLabel && acc.customLabel.toLowerCase().includes(q)) return true;
      if (acc.displayName && acc.displayName.toLowerCase().includes(q)) return true;
      if ((acc.tags ?? []).some((t) => t.toLowerCase().includes(q))) return true;
      return false;
    });
  }, [baseTabAccounts, query]);

  const tagCounts = useMemo(() => {
    const counts: Record<string, number> = {};
    for (const acc of queryMatchedAccounts) {
      const seen = new Set<string>();
      for (const t of acc.tags ?? []) {
        const lower = t.toLowerCase();
        if (!seen.has(lower)) {
          seen.add(lower);
          counts[lower] = (counts[lower] ?? 0) + 1;
        }
      }
    }
    return counts;
  }, [queryMatchedAccounts]);

  const tagMatchedAccounts = useMemo(() => {
    if (tagFilter.length === 0) return queryMatchedAccounts;
    const selectedLower = new Set(tagFilter.map((t) => t.toLowerCase()));
    return queryMatchedAccounts.filter((acc) =>
      (acc.tags ?? []).some((t) => selectedLower.has(t.toLowerCase())),
    );
  }, [queryMatchedAccounts, tagFilter]);

  const filterCounts = useMemo(() => {
    const counts: Record<PlanFilter, number> = {
      all: tagMatchedAccounts.length,
      paid: 0,
      free: 0,
      unknown: 0,
    };
    for (const acc of tagMatchedAccounts) {
      counts[getPlanCategory(acc.provider, acc.planType)] += 1;
    }
    return counts;
  }, [tagMatchedAccounts]);

  const filteredAccounts = useMemo(() => {
    if (planFilter === "all") return tagMatchedAccounts;
    return tagMatchedAccounts.filter(
      (acc) => getPlanCategory(acc.provider, acc.planType) === planFilter,
    );
  }, [tagMatchedAccounts, planFilter]);

  const groupedAccounts = useMemo(() => {
    const map: Record<Provider, AccountRecord[]> = {
      claude: [],
      codex: [],
      agy: [],
    };
    for (const acc of filteredAccounts) {
      map[acc.provider].push(acc);
    }
    return map;
  }, [filteredAccounts]);

  const filterActive =
    planFilter !== "all" || query.trim() !== "" || tagFilter.length > 0;
  const idsForGroup = (p: Provider) =>
    filterActive ? groupedAccounts[p].map((a) => a.id) : undefined;
  const currentTab: ProviderTab = activeNav === "all" ? "accounts" : providerTab[activeNav];
  const isWakeTab = activeNav !== "all" && currentTab === "wake";

  const executeRefreshVisible = useCallback(async () => {
    if (filteredAccounts.length === 0 || refreshingVisible || refreshingGroup !== null) {
      return;
    }
    setRefreshingVisible(true);
    try {
      const tasks: Promise<Array<{ ok: boolean }>>[] = [];
      for (const p of PROVIDER_ORDER) {
        const ids = groupedAccounts[p].map((a) => a.id);
        if (ids.length === 0) continue;
        tasks.push(
          api
            .refreshGroup(p, false, ids)
            .then((res) => {
              if (res.kind === "conflict") {
                return ids.map(() => ({ ok: false }));
              }
              return res.data.results.map((r) => ({ ok: r.ok }));
            })
            .catch(() => ids.map(() => ({ ok: false }))),
        );
      }
      const batches = await Promise.all(tasks);
      let okCount = 0;
      let failCount = 0;
      for (const batch of batches) {
        for (const item of batch) {
          if (item.ok) okCount += 1;
          else failCount += 1;
        }
      }
      await reloadAccounts();
      pushToast(
        failCount > 0 ? "warning" : "success",
        "额度刷新完成",
        `成功 ${okCount} 个${failCount > 0 ? `，失败 ${failCount} 个` : ""}`,
      );
    } catch (err) {
      pushToast("error", "额度刷新失败", String(err));
    } finally {
      setRefreshingVisible(false);
    }
  }, [
    filteredAccounts.length,
    groupedAccounts,
    pushToast,
    refreshingGroup,
    refreshingVisible,
    reloadAccounts,
  ]);

  const toolbarRefreshTitle = filterActive
    ? `刷新当前筛选出的 ${filteredAccounts.length} 个账号额度`
    : activeNav === "all"
      ? `刷新全部 ${filteredAccounts.length} 个账号额度`
      : `刷新本页全部 ${filteredAccounts.length} 个账号额度`;

  return (
    <div className="flex h-screen w-screen overflow-hidden">
      <SidebarNav
        activeNav={activeNav}
        onSelectNav={setActiveNav}
        accounts={accounts}
        envInfo={envInfo}
        theme={theme}
        onChangeTheme={setTheme}
        onOpenSettings={() => setSettingsOpen(true)}
      />

      <div className="flex min-w-0 flex-1 flex-col">
        <TopActionBar
          activeNav={activeNav}
          activeTab={currentTab}
          onChangeTab={(tab) => {
            if (activeNav !== "all") {
              setProviderTab((prev) => ({ ...prev, [activeNav]: tab }));
            }
          }}
        />

        {!isWakeTab && (
          <AgyBatchProgressBanner
            progress={agyProgress}
            stopping={stoppingAgy}
            onStop={handleStopAgyBatch}
          />
        )}

        <main className="flex-1 overflow-y-auto px-6 py-5">
          {isWakeTab ? (
            <WakePanel
              provider={activeNav}
              accounts={unfilteredGroupedAccounts[activeNav]}
              nowMs={nowMs}
              pushToast={pushToast}
              onAccountsChanged={reloadAccounts}
            />
          ) : (
            <>
          {!loadingInit && (
            <AccountToolbar
              query={query}
              onQueryChange={setQuery}
              planFilter={planFilter}
              onPlanFilterChange={setPlanFilter}
              planCounts={filterCounts}
              availableTags={availableTags}
              tagFilter={tagFilter}
              onTagFilterChange={setTagFilter}
              tagCounts={tagCounts}
              refreshing={refreshingVisible}
              refreshTitle={toolbarRefreshTitle}
              refreshDisabled={filteredAccounts.length === 0 || refreshingGroup !== null}
              onRefresh={() => void executeRefreshVisible()}
              envInfo={envInfo}
              importing={importing}
              capturing={capturing}
              onCaptureCurrent={handleCaptureCurrent}
              onImportAll={() => handleImport("all")}
              onImportCcSwitch={() => handleImport("cc")}
              onImportCockpit={() => handleImport("cockpit")}
            />
          )}

          {loadingInit ? (
            <div className="flex h-64 items-center justify-center gap-2 text-[13px]" style={{ color: "var(--text-muted)" }}>
              <Loader2 className="h-4 w-4 animate-spin" />
              <span>正在加载本地保险箱...</span>
            </div>
          ) : baseTabAccounts.length === 0 ? (
            <div
              className="mx-auto mt-12 flex max-w-md flex-col items-center rounded-3xl border p-8 text-center"
              style={{
                backgroundColor: "var(--bg-card)",
                borderColor: "var(--border-subtle)",
                boxShadow: "var(--shadow-card)",
              }}
            >
              <div className="flex h-12 w-12 items-center justify-center rounded-2xl bg-blue-500/12 text-blue-600 dark:text-blue-400">
                <Download className="h-6 w-6" />
              </div>
              <h2 className="mt-4 text-[16px] font-semibold">
                {activeNav === "all"
                  ? "还没有任何账号"
                  : `${PROVIDER_TITLES[activeNav]} 暂无已录入账号`}
              </h2>
              <p className="mt-1.5 text-[12px] leading-relaxed" style={{ color: "var(--text-muted)" }}>
                支持一键免登录导入本机已有的 CC Switch / Cockpit Tools 存档，或直接捕获当前命令行已登录账号。
              </p>
              <div className="mt-5 flex items-center gap-2.5">
                <button
                  type="button"
                  disabled={importing}
                  onClick={() => handleImport("all")}
                  className="inline-flex items-center gap-1.5 rounded-xl bg-blue-600 px-4 py-2 text-[12px] font-medium text-white shadow-sm hover:bg-blue-700 disabled:opacity-50"
                >
                  <Download className="h-3.5 w-3.5" />
                  <span>一键扫描导入</span>
                </button>
                <button
                  type="button"
                  disabled={capturing}
                  onClick={handleCaptureCurrent}
                  className="inline-flex items-center gap-1.5 rounded-xl border px-4 py-2 text-[12px] font-medium hover:bg-black/5 dark:hover:bg-white/5"
                  style={{
                    backgroundColor: "var(--bg-card)",
                    borderColor: "var(--border-strong)",
                  }}
                >
                  <ScanLine className="h-3.5 w-3.5" />
                  <span>捕获当前登录</span>
                </button>
              </div>
            </div>
          ) : filteredAccounts.length === 0 ? (
            <div
              className="mx-auto mt-10 flex max-w-sm flex-col items-center rounded-2xl border p-6 text-center"
              style={{
                backgroundColor: "var(--bg-card)",
                borderColor: "var(--border-subtle)",
                boxShadow: "var(--shadow-card)",
              }}
            >
              <div
                className="flex h-10 w-10 items-center justify-center rounded-xl"
                style={{
                  backgroundColor: "var(--bg-subtle)",
                  color: "var(--text-muted)",
                }}
              >
                <FilterX className="h-5 w-5" />
              </div>
              <p className="mt-3 text-[14px] font-medium">没有符合筛选条件的账号</p>
              <button
                type="button"
                onClick={() => {
                  setQuery("");
                  setPlanFilter("all");
                  setTagFilter([]);
                }}
                className="mt-4 inline-flex items-center gap-1.5 rounded-xl border px-3.5 py-1.5 text-[12px] font-medium transition-colors hover:bg-black/5 dark:hover:bg-white/5"
                style={{
                  backgroundColor: "var(--bg-card)",
                  borderColor: "var(--border-strong)",
                  color: "var(--text-primary)",
                }}
              >
                <span>清除筛选</span>
              </button>
            </div>
          ) : activeNav === "all" ? (
            <div className="space-y-5">
              {PROVIDER_ORDER.map((provider) => {
                const list = groupedAccounts[provider];
                if (list.length === 0) return null;
                const isRefreshing = refreshingGroup === provider;
                return (
                  <section key={provider} className="space-y-2.5">
                    <div className="flex items-center justify-between">
                      <div className="flex items-center gap-2">
                        <BrandIcon provider={provider} size={18} />
                        <h2 className="text-[14px] font-semibold tracking-tight">
                          {PROVIDER_TITLES[provider]}
                        </h2>
                        <span
                          className="rounded-full px-2 py-0.5 text-[11px] font-medium"
                          style={{
                            backgroundColor: "var(--bg-subtle)",
                            color: "var(--text-muted)",
                          }}
                        >
                          {list.length} 个账号
                        </span>
                      </div>
                      {(() => {
                        const groupRefreshTitle = filterActive
                          ? `刷新该组筛选出的 ${list.length} 个账号`
                          : "刷新该组全部账号额度";
                        return (
                          <button
                            type="button"
                            disabled={refreshingGroup !== null || refreshingVisible}
                            onClick={() => executeRefreshGroup(provider, false, idsForGroup(provider))}
                            title={groupRefreshTitle}
                            aria-label={groupRefreshTitle}
                            className="inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-lg border transition-colors hover:bg-black/5 dark:hover:bg-white/5 disabled:opacity-50"
                            style={{
                              backgroundColor: "var(--bg-card)",
                              borderColor: "var(--border-strong)",
                              color: "var(--text-secondary)",
                            }}
                          >
                            {isRefreshing ? (
                              <Loader2 className="h-3.5 w-3.5 animate-spin text-blue-500" />
                            ) : (
                              <RefreshCw className="h-3.5 w-3.5" />
                            )}
                          </button>
                        );
                      })()}
                    </div>

                    <div className="grid gap-3 grid-cols-[repeat(auto-fill,minmax(260px,1fr))]">
                      {list.map((acc) => (
                        <AccountCard
                          key={acc.id}
                          account={acc}
                          nowMs={nowMs}
                          busyAction={busyByAccount[acc.id] ?? null}
                          onSwitch={(a) => executeSwitch(a, false)}
                          onQueryQuota={(a) => executeQueryQuota(a, false)}
                          onUpdateLabel={handleUpdateLabel}
                          onEditTags={(a) => setTagEditing(a)}
                          onResync={handleResync}
                          onDelete={handleDelete}
                        />
                      ))}
                    </div>
                  </section>
                );
              })}
            </div>
          ) : (
            <div className="grid gap-3 grid-cols-[repeat(auto-fill,minmax(260px,1fr))]">
              {filteredAccounts.map((acc) => (
                <AccountCard
                  key={acc.id}
                  account={acc}
                  nowMs={nowMs}
                  busyAction={busyByAccount[acc.id] ?? null}
                  onSwitch={(a) => executeSwitch(a, false)}
                  onQueryQuota={(a) => executeQueryQuota(a, false)}
                  onUpdateLabel={handleUpdateLabel}
                  onEditTags={(a) => setTagEditing(a)}
                  onResync={handleResync}
                  onDelete={handleDelete}
                />
              ))}
            </div>
          )}
            </>
          )}
        </main>
      </div>

      <ConflictConfirmModal
        report={pendingConflict?.report ?? null}
        actionTitle={pendingConflict?.title ?? ""}
        onCancel={() => {
          setPendingConflict(null);
          pushToast("info", "已取消操作", "未关闭任何进程，也未改动任何账号凭证");
        }}
        onConfirm={() => {
          const action = pendingConflict;
          setPendingConflict(null);
          if (action) {
            void action.retry();
          }
        }}
      />

      <SettingsModal
        open={settingsOpen}
        accounts={accounts}
        envInfo={envInfo}
        onClose={() => setSettingsOpen(false)}
        onSaved={() => {
          pushToast("success", "设置已保存");
          void reloadAccounts();
        }}
      />

      <TagEditorModal
        account={tagEditing}
        allTags={allTags}
        onClose={() => setTagEditing(null)}
        onSave={handleSaveTags}
      />

      <ToastContainer toasts={toasts} onDismiss={dismissToast} />
    </div>
  );
}

export default App;

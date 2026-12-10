import { useCallback, useEffect, useRef, useState } from "react";
import {
  Activity,
  ArrowUpCircle,
  LayoutDashboard,
  Languages,
  ListTree,
  RefreshCw,
  Settings2,
} from "lucide-react";
import {
  api,
  isTauriRuntime,
  type Overview,
  type UpdateCheckResult,
} from "./api/tauri";
import { errorText } from "./lib/utils";
import OverviewTab from "./pages/OverviewTab";
import SettingsTab from "./pages/SettingsTab";
import LogsTab from "./pages/LogsTab";
import DeepLxTab from "./pages/DeepLxTab";

type Tab = "overview" | "deeplx" | "settings" | "logs";

const TABS: { id: Tab; label: string; icon: typeof LayoutDashboard }[] = [
  { id: "overview", label: "总览", icon: LayoutDashboard },
  { id: "deeplx", label: "DeepLX", icon: Languages },
  { id: "settings", label: "设置", icon: Settings2 },
  { id: "logs", label: "日志", icon: ListTree },
];

export default function App() {
  const [tab, setTab] = useState<Tab>("overview");
  const [overview, setOverview] = useState<Overview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [syncing, setSyncing] = useState(false);
  const [toast, setToast] = useState<string | null>(null);
  const [updateInfo, setUpdateInfo] = useState<UpdateCheckResult | null>(null);
  const toastTimer = useRef<number | undefined>(undefined);

  const notify = useCallback((message: string) => {
    setToast(message);
    window.clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(() => setToast(null), 2400);
  }, []);

  useEffect(() => () => window.clearTimeout(toastTimer.current), []);

  const refresh = useCallback(async () => {
    try {
      const next = await api.getOverview();
      setOverview(next);
      setError(null);
    } catch (err) {
      setError(errorText(err));
    }
  }, []);

  useEffect(() => {
    void refresh();
    const timer = window.setInterval(() => {
      void refresh();
    }, 15000);
    return () => window.clearInterval(timer);
  }, [refresh]);

  // Silent background update check shortly after launch; failures are ignored
  // so an offline start never surfaces an error banner.
  useEffect(() => {
    if (!isTauriRuntime) {
      return;
    }
    let cancelled = false;
    const timer = window.setTimeout(() => {
      void (async () => {
        try {
          const next = await api.checkUpdate();
          if (!cancelled) {
            setUpdateInfo(next);
          }
        } catch {
          // Intentionally silent.
        }
      })();
    }, 2500);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, []);

  const quickSync = useCallback(async () => {
    if (syncing) {
      return;
    }
    setSyncing(true);
    try {
      const outcome = await api.triggerSync();
      const syncError = outcome.bootstrap_error ?? outcome.usage_error;
      if (syncError) {
        notify(`同步部分失败：${syncError}`);
      } else {
        notify(
          `同步完成 · 上报 ${outcome.flushed_chars.toLocaleString("en-US")} 字符`,
        );
      }
      await refresh();
    } catch (err) {
      notify(`同步失败：${errorText(err)}`);
    } finally {
      setSyncing(false);
    }
  }, [notify, refresh, syncing]);

  const running = overview?.status.running ?? false;
  const port = overview?.status.port ?? 19009;

  return (
    <div className="app">
      <header className="app-header">
        <div className="brand">
          {/* Stitch "Obsidian Cyan" app icon: 文 / A glyphs + routing arcs. */}
          <svg
            className="brand-mark"
            viewBox="0 0 1024 1024"
            aria-hidden="true"
          >
            <defs>
              <linearGradient
                id="brand-bg-grad"
                gradientUnits="userSpaceOnUse"
                x1="100"
                x2="924"
                y1="100"
                y2="924"
              >
                <stop offset="0%" stopColor="#141824" />
                <stop offset="100%" stopColor="#1E293B" />
              </linearGradient>
              <radialGradient
                id="brand-cyan-glow"
                cx="512"
                cy="512"
                gradientUnits="userSpaceOnUse"
                r="340"
              >
                <stop offset="0%" stopColor="#22D3EE" stopOpacity="0.22" />
                <stop offset="55%" stopColor="#38BDF8" stopOpacity="0.08" />
                <stop offset="100%" stopColor="#141824" stopOpacity="0" />
              </radialGradient>
              <linearGradient
                id="brand-accent-grad"
                gradientUnits="userSpaceOnUse"
                x1="250"
                x2="774"
                y1="250"
                y2="774"
              >
                <stop offset="0%" stopColor="#22D3EE" />
                <stop offset="100%" stopColor="#38BDF8" />
              </linearGradient>
            </defs>
            <rect
              fill="url(#brand-bg-grad)"
              height="824"
              rx="184"
              width="824"
              x="100"
              y="100"
            />
            <rect
              fill="url(#brand-cyan-glow)"
              height="824"
              rx="184"
              width="824"
              x="100"
              y="100"
            />
            <g
              stroke="#F8FAFC"
              strokeLinecap="round"
              strokeLinejoin="round"
              strokeWidth="34"
              fill="none"
            >
              <line x1="354" x2="354" y1="248" y2="294" />
              <line x1="252" x2="456" y1="306" y2="306" />
              <path d="M294 306 C306 382, 344 434, 434 468" />
              <path d="M414 306 C402 382, 364 434, 274 468" />
              <path d="M582 764 L668 548 L754 764" />
              <line x1="612" x2="724" y1="696" y2="696" />
            </g>
            <g
              stroke="url(#brand-accent-grad)"
              strokeLinecap="round"
              strokeLinejoin="round"
              strokeWidth="26"
              fill="none"
            >
              <path d="M518 308 C638 308, 708 378, 708 486" />
              <polyline points="676,458 708,492 740,458" />
              <path d="M506 716 C386 716, 316 646, 316 538" />
              <polyline points="284,566 316,532 348,566" />
            </g>
            <circle cx="518" cy="308" fill="#22D3EE" r="18" />
            <circle cx="506" cy="716" fill="#38BDF8" r="18" />
          </svg>
          <div>
            <div className="brand-name">TranslateRoute</div>
            <div className="brand-sub">LOCAL TRANSLATION ROUTER</div>
          </div>
        </div>

        <div className="header-spacer" />

        {updateInfo?.available && (
          <button
            type="button"
            className="update-badge"
            onClick={() => setTab("settings")}
            title={`发现新版本 v${updateInfo.latest_version ?? ""}，前往设置查看`}
          >
            <ArrowUpCircle size={11} aria-hidden="true" />
            新版本 v{updateInfo.latest_version}
          </button>
        )}

        <span className="endpoint-badge">
          <Activity size={11} aria-hidden="true" />
          127.0.0.1:{port}/v1
        </span>
        <span className="conn">
          <span className={`conn-dot ${running ? "on" : "off"}`} />
          {running ? "运行中" : "未启动"}
        </span>
        <button
          type="button"
          className="btn btn-primary"
          onClick={() => void quickSync()}
          disabled={syncing}
        >
          <RefreshCw
            size={12}
            aria-hidden="true"
            className={syncing ? "spin" : undefined}
          />
          {syncing ? "同步中" : "立即同步"}
        </button>
      </header>

      <nav className="tabs" aria-label="主导航">
        {TABS.map((item) => {
          const Icon = item.icon;
          return (
            <button
              key={item.id}
              type="button"
              className="tab"
              aria-selected={tab === item.id}
              onClick={() => setTab(item.id)}
            >
              <Icon size={13} aria-hidden="true" />
              {item.label}
            </button>
          );
        })}
      </nav>

      {!isTauriRuntime && (
        <div className="demo-banner">
          浏览器演示模式：当前未连接 Tauri 后端，页面数据与操作均为本地模拟。
        </div>
      )}

      <main className="content">
        {error && (
          <div className="error-banner" style={{ marginBottom: 10 }}>
            <span>{error}</span>
            <button
              type="button"
              className="btn btn-sm btn-quiet"
              onClick={() => void refresh()}
              style={{ marginLeft: "auto" }}
            >
              重试
            </button>
          </div>
        )}

        {tab === "overview" && (
          <OverviewTab
            overview={overview}
            syncing={syncing}
            onSync={() => void quickSync()}
            onRefresh={refresh}
            notify={notify}
          />
        )}
        {tab === "deeplx" && <DeepLxTab notify={notify} />}
        {tab === "settings" && (
          <SettingsTab
            notify={notify}
            onSaved={refresh}
            updateInfo={updateInfo}
            onUpdateInfoChange={setUpdateInfo}
          />
        )}
        {tab === "logs" && <LogsTab notify={notify} />}
      </main>

      {toast && <div className="toast">{toast}</div>}
    </div>
  );
}

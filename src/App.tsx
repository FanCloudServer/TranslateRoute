import { useCallback, useEffect, useRef, useState } from "react";
import {
  Activity,
  LayoutDashboard,
  ListTree,
  RefreshCw,
  Settings2,
} from "lucide-react";
import { api, isTauriRuntime, type Overview } from "./api/tauri";
import { errorText } from "./lib/utils";
import OverviewTab from "./pages/OverviewTab";
import SettingsTab from "./pages/SettingsTab";
import LogsTab from "./pages/LogsTab";

type Tab = "overview" | "settings" | "logs";

const TABS: { id: Tab; label: string; icon: typeof LayoutDashboard }[] = [
  { id: "overview", label: "总览", icon: LayoutDashboard },
  { id: "settings", label: "设置", icon: Settings2 },
  { id: "logs", label: "日志", icon: ListTree },
];

export default function App() {
  const [tab, setTab] = useState<Tab>("overview");
  const [overview, setOverview] = useState<Overview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [syncing, setSyncing] = useState(false);
  const [toast, setToast] = useState<string | null>(null);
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
          <svg className="brand-mark" viewBox="0 0 32 32" aria-hidden="true">
            <rect width="32" height="32" rx="7" fill="#c74634" />
            <path
              d="M8.3 22.4 L16 9.4 L23.7 22.4"
              fill="none"
              stroke="#fff"
              strokeWidth="3.2"
              strokeLinejoin="miter"
            />
            <rect x="6.1" y="20.2" width="4.4" height="4.4" fill="#fff" />
            <rect x="21.5" y="20.2" width="4.4" height="4.4" fill="#fff" />
          </svg>
          <div>
            <div className="brand-name">TranslateRoute</div>
            <div className="brand-sub">LOCAL TRANSLATION ROUTER</div>
          </div>
        </div>

        <div className="header-spacer" />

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
        {tab === "settings" && (
          <SettingsTab notify={notify} onSaved={refresh} />
        )}
        {tab === "logs" && <LogsTab notify={notify} />}
      </main>

      {toast && <div className="toast">{toast}</div>}
    </div>
  );
}

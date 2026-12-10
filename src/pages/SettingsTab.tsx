import { useCallback, useEffect, useState } from "react";
import {
  ArrowUpCircle,
  Database,
  Download,
  Eye,
  EyeOff,
  ExternalLink,
  FileImage,
  Globe2,
  Monitor,
  Power,
  RefreshCw,
  Save,
  Server,
  ShieldCheck,
  Trash2,
} from "lucide-react";
import {
  api,
  onUpdateProgress,
  RELEASE_PAGE_URL,
  type SecretAction,
  type Settings,
  type SettingsUpdate,
  type TrayIconMode,
  type UpdateCheckResult,
  type UpdateProgressEvent,
} from "../api/tauri";
import { errorText } from "../lib/utils";

interface SettingsTabProps {
  notify: (message: string) => void;
  onSaved: () => Promise<void>;
  updateInfo: UpdateCheckResult | null;
  onUpdateInfoChange: (info: UpdateCheckResult | null) => void;
}

const TRAY_MODES: {
  id: TrayIconMode;
  label: string;
  hint: string;
}[] = [
  {
    id: "template",
    label: "单色模板（推荐）",
    hint: "专属单色图标：macOS 菜单栏自动反色，Windows 深色任务栏下清晰可见。",
  },
  {
    id: "dark",
    label: "深色单色",
    hint: "黑色单色图标，适合 Windows 浅色任务栏。",
  },
  {
    id: "app",
    label: "应用彩色",
    hint: "直接使用完整的彩色应用图标。",
  },
  {
    id: "custom",
    label: "自定义文件",
    hint: "使用本地 PNG / ICO 文件作为托盘图标。",
  },
];

function MonochromeTrayGlyph() {
  return (
    <svg
      viewBox="0 0 44 44"
      width="16"
      height="16"
      fill="none"
      stroke="currentColor"
      strokeLinecap="round"
      strokeLinejoin="round"
      strokeWidth="3"
      aria-hidden="true"
    >
      <line x1="14" x2="14" y1="8.5" y2="11" />
      <line x1="8" x2="20" y1="11.5" y2="11.5" />
      <path d="M10.5 11.5 C11 16, 13.5 18.5, 18.5 20" />
      <path d="M17.5 11.5 C17 16, 14.5 18.5, 9.5 20" />
      <path d="M25 36.5 L30.5 23.5 L36 36.5" />
      <line x1="27" x2="34" y1="32.5" y2="32.5" />
      <path d="M24 11 C31 11, 35 15, 35 20.5" />
      <polyline points="32.5,18.5 35,21 37.5,18.5" />
      <path d="M20 33 C13 33, 9 29, 9 23.5" />
      <polyline points="6.5,25.5 9,23 11.5,25.5" />
    </svg>
  );
}

function ColorAppGlyph() {
  return (
    <svg viewBox="0 0 1024 1024" width="16" height="16" aria-hidden="true">
      <defs>
        <linearGradient
          id="tray-preview-bg"
          gradientUnits="userSpaceOnUse"
          x1="100"
          x2="924"
          y1="100"
          y2="924"
        >
          <stop offset="0%" stopColor="#141824" />
          <stop offset="100%" stopColor="#1E293B" />
        </linearGradient>
        <linearGradient
          id="tray-preview-accent"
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
        fill="url(#tray-preview-bg)"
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
        strokeWidth="42"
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
        stroke="url(#tray-preview-accent)"
        strokeLinecap="round"
        strokeLinejoin="round"
        strokeWidth="32"
        fill="none"
      >
        <path d="M518 308 C638 308, 708 378, 708 486" />
        <path d="M506 716 C386 716, 316 646, 316 538" />
      </g>
    </svg>
  );
}

function TrayPreview({ mode }: { mode: TrayIconMode }) {
  const active = TRAY_MODES.find((item) => item.id === mode);
  return (
    <div
      className="tray-preview"
      role="img"
      aria-label={`当前托盘图标预览：${active?.label ?? mode}`}
    >
      <span
        className={`tray-chip ${mode === "template" ? "is-active" : ""}`}
        title="单色模板：透明背景，跟随系统反色"
      >
        <span className="tray-chip-art tray-chip-art-dark">
          <MonochromeTrayGlyph />
        </span>
        模板
      </span>
      <span
        className={`tray-chip ${mode === "dark" ? "is-active" : ""}`}
        title="深色单色：黑色图标，适合浅色任务栏"
      >
        <span className="tray-chip-art tray-chip-art-light">
          <MonochromeTrayGlyph />
        </span>
        深色
      </span>
      <span
        className={`tray-chip ${mode === "app" ? "is-active" : ""}`}
        title="应用彩色图标"
      >
        <span className="tray-chip-art tray-chip-art-app">
          <ColorAppGlyph />
        </span>
        彩色
      </span>
      <span
        className={`tray-chip ${mode === "custom" ? "is-active" : ""}`}
        title="自定义 PNG / ICO 文件"
      >
        <span className="tray-chip-art">
          <FileImage size={13} aria-hidden="true" />
        </span>
        自定义
      </span>
    </div>
  );
}

export default function SettingsTab({
  notify,
  onSaved,
  updateInfo,
  onUpdateInfoChange,
}: SettingsTabProps) {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [draft, setDraft] = useState<Settings | null>(null);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [clearing, setClearing] = useState(false);
  const [showToken, setShowToken] = useState(false);
  const [showKey, setShowKey] = useState(false);
  const [tokenAction, setTokenAction] = useState<SecretAction>("keep");
  const [tokenValue, setTokenValue] = useState("");
  const [keyAction, setKeyAction] = useState<SecretAction>("keep");
  const [keyValue, setKeyValue] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [installingUpdate, setInstallingUpdate] = useState(false);
  const [updateProgress, setUpdateProgress] =
    useState<UpdateProgressEvent | null>(null);
  const [updateError, setUpdateError] = useState<string | null>(null);

  const load = useCallback(async () => {
    setLoading(true);
    try {
      const next = await api.getSettings();
      setSettings(next);
      setDraft(next);
      setTokenAction("keep");
      setTokenValue("");
      setKeyAction("keep");
      setKeyValue("");
      setError(null);
    } catch (err) {
      setError(errorText(err));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void onUpdateProgress((event) => {
      if (!disposed) {
        setUpdateProgress(event);
      }
    }).then((fn) => {
      if (disposed) {
        fn();
      } else {
        unlisten = fn;
      }
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  function update<K extends keyof Settings>(key: K, value: Settings[K]) {
    setDraft((prev) => (prev ? { ...prev, [key]: value } : prev));
  }

  if (loading && !draft) {
    return (
      <div className="panel">
        <div className="empty">正在读取本机设置…</div>
      </div>
    );
  }

  if (!draft) {
    return (
      <div className="panel">
        <div className="empty">
          {error ?? "无法读取设置"}
          <button type="button" className="btn btn-sm" onClick={() => void load()}>
            重试
          </button>
        </div>
      </div>
    );
  }

  const secretDirty = tokenAction !== "keep" || keyAction !== "keep";
  const dirty =
    settings !== null &&
    (JSON.stringify(settings) !== JSON.stringify(draft) || secretDirty);

  const save = async () => {
    if (saving) {
      return;
    }
    const port = Number(draft.listen_port);
    if (!Number.isInteger(port) || port < 1 || port > 65535) {
      setError("监听端口必须是 1–65535 之间的整数");
      return;
    }
    const interval = Number(draft.sync_interval_secs);
    if (!Number.isInteger(interval) || interval < 1) {
      setError("同步间隔必须大于等于 1 秒");
      return;
    }
    const ttl = Number(draft.cache_ttl_days);
    if (!Number.isInteger(ttl) || ttl < 1 || ttl > 3650) {
      setError("缓存 TTL 必须在 1–3650 天之间");
      return;
    }
    if (
      draft.show_tray_icon &&
      draft.tray_icon_mode === "custom" &&
      draft.custom_tray_icon_path.trim() === ""
    ) {
      setError("请填写自定义托盘图标路径，或改用内置图标样式");
      return;
    }
    if (draft.custom_tray_icon_path.includes("\0")) {
      setError("自定义托盘图标路径不能包含 NUL 字符");
      return;
    }
    if (tokenAction === "replace" && tokenValue.trim() === "") {
      setError("请输入新的同步令牌，或选择保留/清除");
      return;
    }
    if (keyAction === "replace" && keyValue.trim() === "") {
      setError("请输入新的本地密钥，或选择保留/清除");
      return;
    }

    setSaving(true);
    setError(null);
    try {
      const payload: SettingsUpdate = {
        arm_base_url: draft.arm_base_url,
        client_id: draft.client_id,
        listen_port: port,
        routing_mode: draft.routing_mode,
        cache_enabled: draft.cache_enabled,
        cache_ttl_days: ttl,
        autostart: draft.autostart,
        sync_interval_secs: interval,
        show_tray_icon: draft.show_tray_icon,
        tray_icon_mode: draft.tray_icon_mode,
        custom_tray_icon_path: draft.custom_tray_icon_path.trim(),
        edge_sync_token: {
          action: tokenAction,
          value: tokenAction === "replace" ? tokenValue : null,
        },
        local_api_key: {
          action: keyAction,
          value: keyAction === "replace" ? keyValue : null,
        },
      };
      await api.saveSettings(payload);
      await load();
      await onSaved();
      notify("设置已保存");
    } catch (err) {
      setError(errorText(err));
    } finally {
      setSaving(false);
    }
  };

  const clearCache = async () => {
    if (clearing) {
      return;
    }
    const confirmed = window.confirm(
      "确定清理本地翻译缓存？此操作不会影响已上报的用量。",
    );
    if (!confirmed) {
      return;
    }
    setClearing(true);
    try {
      const removed = await api.clearCache();
      await onSaved();
      notify(`已清理 ${removed.toLocaleString("en-US")} 条缓存`);
    } catch (err) {
      setError(errorText(err));
    } finally {
      setClearing(false);
    }
  };

  const checkForUpdates = async () => {
    if (checkingUpdate || installingUpdate) {
      return;
    }
    setCheckingUpdate(true);
    setUpdateError(null);
    try {
      const next = await api.checkUpdate();
      onUpdateInfoChange(next);
      if (!next.available) {
        notify("当前已是最新版本");
      }
    } catch (err) {
      setUpdateError(errorText(err));
    } finally {
      setCheckingUpdate(false);
    }
  };

  const installUpdate = async () => {
    if (installingUpdate) {
      return;
    }
    setInstallingUpdate(true);
    setUpdateError(null);
    setUpdateProgress({
      stage: "downloading",
      downloaded: 0,
      total: null,
      percent: 0,
    });
    try {
      // On success the Rust side releases port 19009 and restarts the app,
      // so this promise normally never resolves with the old process alive.
      await api.installUpdate();
    } catch (err) {
      setInstallingUpdate(false);
      setUpdateProgress(null);
      setUpdateError(errorText(err));
    }
  };

  const openReleasePage = async (url: string) => {
    try {
      await api.openExternalUrl(url);
    } catch (err) {
      setUpdateError(errorText(err));
    }
  };

  const currentVersion = updateInfo?.current_version ?? "—";
  const updateStatus = checkingUpdate
    ? { label: "检查中…", className: "badge-accent" }
    : updateInfo?.available
      ? {
          label: `发现新版本 v${updateInfo.latest_version ?? ""}`,
          className: "badge-warn",
        }
      : updateInfo
        ? { label: "已是最新", className: "badge-ok" }
        : { label: "未检查", className: "" };
  const progressPercent = Math.max(
    0,
    Math.min(100, updateProgress?.percent ?? 0),
  );
  const installing = updateProgress?.stage === "installing";

  return (
    <div className="stack">
      {error && <div className="error-banner">{error}</div>}

      <section className="panel">
        <div className="panel-head">
          <span className="panel-title">
            <Globe2 size={12} aria-hidden="true" />
            ARM 同步
          </span>
          <span className="badge">EDGE_SYNC_TOKEN</span>
        </div>
        <div className="panel-body">
          <div className="settings-grid">
            <div className="field" style={{ gridColumn: "1 / -1" }}>
              <label htmlFor="arm-url">ARM 同步地址</label>
              <input
                id="arm-url"
                className="input input-mono"
                value={draft.arm_base_url}
                placeholder="https://your-sync-server.example.com/translate-api"
                onChange={(event) => update("arm_base_url", event.target.value)}
                spellCheck={false}
              />
              <span className="hint">
                仅用于拉取渠道配置与上报用量，翻译请求由本机直连上游。
              </span>
            </div>
            <div className="field" style={{ gridColumn: "1 / -1" }}>
              <label htmlFor="sync-token">EDGE_SYNC_TOKEN</label>
              <div className="input-wrap">
                <input
                  id="sync-token"
                  className="input input-mono"
                  type={showToken ? "text" : "password"}
                  value={tokenAction === "clear" ? "" : tokenValue}
                  placeholder={
                    settings?.edge_sync_token_configured
                      ? "已配置（留空保持不变）"
                      : "tr-sync-..."
                  }
                  onChange={(event) => {
                    const value = event.target.value;
                    setTokenValue(value);
                    setTokenAction(value === "" ? "keep" : "replace");
                  }}
                  disabled={tokenAction === "clear"}
                  autoComplete="new-password"
                  spellCheck={false}
                />
                <button
                  type="button"
                  className="input-addon"
                  onClick={() => setShowToken((value) => !value)}
                  title={showToken ? "隐藏令牌" : "显示令牌"}
                >
                  {showToken ? (
                    <EyeOff size={12} aria-hidden="true" />
                  ) : (
                    <Eye size={12} aria-hidden="true" />
                  )}
                  {showToken ? "隐藏" : "显示"}
                </button>
              </div>
              <div
                style={{
                  display: "flex",
                  alignItems: "flex-start",
                  justifyContent: "space-between",
                  gap: 8,
                }}
              >
                <span className="hint">
                  当前：{settings?.edge_sync_token_masked ?? "未配置"}。留空保持不变；
                  输入新值将替换；清除后停止同步。
                </span>
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => {
                    setTokenValue("");
                    setTokenAction((current) =>
                      current === "clear" ? "keep" : "clear",
                    );
                  }}
                >
                  <Trash2 size={11} aria-hidden="true" />
                  {tokenAction === "clear" ? "撤销清除" : "清除令牌"}
                </button>
              </div>
              <span className="hint">
                与普通 PROXY_API_KEY 隔离；仅保存在本机配置文件（0600）与内存中，
                不再通过 IPC 回传明文。
              </span>
            </div>
            <div className="field">
              <label htmlFor="sync-interval">同步间隔（秒）</label>
              <input
                id="sync-interval"
                className="input input-mono"
                type="number"
                min={5}
                max={3600}
                step={5}
                value={draft.sync_interval_secs}
                onChange={(event) =>
                  update("sync_interval_secs", Number(event.target.value) || 0)
                }
              />
              <span className="hint">建议 60 秒；配置变更保存后会立即触发一次同步。</span>
            </div>
            <div className="field">
              <label>client_id</label>
              <input
                className="input input-mono"
                value={draft.client_id}
                readOnly
              />
              <span className="hint">设备唯一标识，用于 ARM 后台区分各桌面端。</span>
            </div>
          </div>
        </div>
      </section>

      <section className="panel">
        <div className="panel-head">
          <span className="panel-title">
            <Server size={12} aria-hidden="true" />
            本地服务
          </span>
          <span className="badge badge-accent">127.0.0.1 only</span>
        </div>
        <div className="panel-body">
          <div className="settings-grid">
            <div className="field">
              <label htmlFor="listen-port">监听端口</label>
              <input
                id="listen-port"
                className="input input-mono"
                type="number"
                min={1}
                max={65535}
                value={draft.listen_port}
                onChange={(event) =>
                  update("listen_port", Number(event.target.value) || 0)
                }
              />
              <span className="hint">服务严格绑定 127.0.0.1，不提供外部访问。</span>
            </div>
            <div className="field">
              <label htmlFor="local-key">本地 Bearer 密钥（可选）</label>
              <div className="input-wrap">
                <input
                  id="local-key"
                  className="input input-mono"
                  type={showKey ? "text" : "password"}
                  value={keyAction === "clear" ? "" : keyValue}
                  placeholder={
                    settings?.local_api_key_configured
                      ? "已配置（留空保持不变）"
                      : "留空表示不校验"
                  }
                  onChange={(event) => {
                    const value = event.target.value;
                    setKeyValue(value);
                    setKeyAction(value === "" ? "keep" : "replace");
                  }}
                  disabled={keyAction === "clear"}
                  autoComplete="new-password"
                  spellCheck={false}
                />
                <button
                  type="button"
                  className="input-addon"
                  onClick={() => setShowKey((value) => !value)}
                  title={showKey ? "隐藏密钥" : "显示密钥"}
                >
                  {showKey ? (
                    <EyeOff size={12} aria-hidden="true" />
                  ) : (
                    <Eye size={12} aria-hidden="true" />
                  )}
                  {showKey ? "隐藏" : "显示"}
                </button>
              </div>
              <div
                style={{
                  display: "flex",
                  alignItems: "flex-start",
                  justifyContent: "space-between",
                  gap: 8,
                }}
              >
                <span className="hint">
                  当前：{settings?.local_api_key_masked ?? "未配置"}。留空保持不变；
                  输入新值将替换；清除后不再校验 Bearer。
                </span>
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => {
                    setKeyValue("");
                    setKeyAction((current) =>
                      current === "clear" ? "keep" : "clear",
                    );
                  }}
                >
                  <Trash2 size={11} aria-hidden="true" />
                  {keyAction === "clear" ? "撤销清除" : "清除密钥"}
                </button>
              </div>
              <span className="hint">启用后 FluentRead 需携带同一 Bearer 密钥。</span>
            </div>
          </div>

          <div className="divider" style={{ margin: "10px 0" }} />

          <div className="field">
            <label>路由模式</label>
            <div className="segmented">
              <button
                type="button"
                aria-pressed={draft.routing_mode === "auto"}
                onClick={() => update("routing_mode", "auto")}
              >
                auto · 优先级
              </button>
              <button
                type="button"
                aria-pressed={draft.routing_mode === "fast"}
                onClick={() => update("routing_mode", "fast")}
              >
                fast · EWMA 极速
              </button>
            </div>
            <span className="hint">
              {draft.routing_mode === "auto"
                ? "按渠道优先级故障转移，额度或错误触发 30 秒冷却。"
                : "按 EWMA 延迟择优，优先选择当前最快渠道。"}
            </span>
          </div>

          <div className="settings-note" style={{ marginTop: 9 }}>
            修改端口或本地密钥会重启本地监听；翻译缓存保存在本机 SQLite
            （WAL 模式），不会上传。
          </div>
        </div>
      </section>

      <section className="panel">
        <div className="panel-head">
          <span className="panel-title">
            <Database size={12} aria-hidden="true" />
            缓存与启动
          </span>
          <span className="badge">{draft.cache_ttl_days} 天 TTL</span>
        </div>
        <div className="panel-body">
          <div className="settings-grid">
            <div>
              <label className="check-row">
                <input
                  type="checkbox"
                  checked={draft.cache_enabled}
                  onChange={(event) =>
                    update("cache_enabled", event.target.checked)
                  }
                />
                <span className="check-copy">
                  <strong>启用本地翻译缓存</strong>
                  <span>相同文本与目标语言直接命中，减少字符消耗。</span>
                </span>
              </label>
              <label className="check-row">
                <input
                  type="checkbox"
                  checked={draft.autostart}
                  onChange={(event) =>
                    update("autostart", event.target.checked)
                  }
                />
                <span className="check-copy">
                  <strong>开机自动启动</strong>
                  <span>登录系统后静默驻留系统托盘。</span>
                </span>
              </label>
            </div>
            <div className="stack" style={{ gap: 8 }}>
              <div className="field">
                <label htmlFor="cache-ttl">缓存 TTL（天）</label>
                <input
                  id="cache-ttl"
                  className="input input-mono"
                  type="number"
                  min={1}
                  max={3650}
                  value={draft.cache_ttl_days}
                  onChange={(event) =>
                    update("cache_ttl_days", Number(event.target.value) || 0)
                  }
                />
              </div>
              <button
                type="button"
                className="btn btn-danger"
                onClick={() => void clearCache()}
                disabled={clearing}
              >
                <Trash2 size={12} aria-hidden="true" />
                {clearing ? "清理中…" : "清理本地缓存"}
              </button>
            </div>
          </div>

          <div className="divider" style={{ margin: "10px 0" }} />
          <div className="field">
            <label>数据目录</label>
            <input className="input input-mono" value={draft.data_dir} readOnly />
            <span className="hint">
              config.json、translateroute.db 与本地事件日志均保存在此目录。
            </span>
          </div>
        </div>
      </section>

      <section className="panel">
        <div className="panel-head">
          <span className="panel-title">
            <Monitor size={12} aria-hidden="true" />
            系统托盘
          </span>
          <span className={`badge ${draft.show_tray_icon ? "badge-ok" : ""}`}>
            {draft.show_tray_icon
              ? TRAY_MODES.find((item) => item.id === draft.tray_icon_mode)?.label
              : "已隐藏"}
          </span>
        </div>
        <div className="panel-body">
          <label className="check-row">
            <input
              type="checkbox"
              checked={draft.show_tray_icon}
              onChange={(event) =>
                update("show_tray_icon", event.target.checked)
              }
            />
            <span className="check-copy">
              <strong>显示系统托盘图标</strong>
              <span>
                关闭后隐藏菜单栏 / 托盘图标；macOS 关闭窗口后仍在后台运行并隐藏程序坞图标，可从启动台或应用程序重新打开；Windows
                下关闭主窗口将直接退出服务。
              </span>
            </span>
          </label>

          <div className="divider" style={{ margin: "10px 0" }} />

          <div className="field">
            <label>托盘图标样式</label>
            <div className="tray-settings">
              <TrayPreview mode={draft.tray_icon_mode} />
              <div className="segmented" role="group" aria-label="托盘图标样式">
                {TRAY_MODES.map((option) => (
                  <button
                    key={option.id}
                    type="button"
                    aria-pressed={draft.tray_icon_mode === option.id}
                    disabled={!draft.show_tray_icon}
                    onClick={() => update("tray_icon_mode", option.id)}
                  >
                    {option.label}
                  </button>
                ))}
              </div>
            </div>
            <span className="hint">
              {
                TRAY_MODES.find((item) => item.id === draft.tray_icon_mode)
                  ?.hint
              }
            </span>
          </div>

          {draft.tray_icon_mode === "custom" && (
            <div className="field" style={{ marginTop: 9 }}>
              <label htmlFor="tray-custom-path">自定义图标文件</label>
              <input
                id="tray-custom-path"
                className="input input-mono"
                value={draft.custom_tray_icon_path}
                placeholder={"/path/to/icon.png 或 C:\\path\\to\\icon.png"}
                onChange={(event) =>
                  update("custom_tray_icon_path", event.target.value)
                }
                disabled={!draft.show_tray_icon}
                spellCheck={false}
              />
              <span className="hint">
                支持 PNG / ICO，大小 ≤ 2 MB，保存后立即生效（不会重启应用）。
              </span>
            </div>
          )}

        </div>
      </section>

      <section className="panel">
        <div className="panel-head">
          <span className="panel-title">
            <ArrowUpCircle size={12} aria-hidden="true" />
            软件更新
          </span>
          <span className={`badge ${updateStatus.className}`}>
            {updateStatus.label}
          </span>
        </div>
        <div className="panel-body">
          <div className="update-row">
            <div className="update-version">
              <strong>v{currentVersion}</strong>
              <span className="hint">
                安装包来自 GitHub Releases，自动更新会校验签名。
              </span>
            </div>
            <button
              type="button"
              className="btn"
              onClick={() => void checkForUpdates()}
              disabled={checkingUpdate || installingUpdate}
            >
              <RefreshCw
                size={11}
                aria-hidden="true"
                className={checkingUpdate ? "spin" : undefined}
              />
              {checkingUpdate ? "检查中…" : "检查更新"}
            </button>
          </div>

          {updateError && (
            <div className="error-banner" style={{ marginTop: 9 }}>
              {updateError}
            </div>
          )}

          {updateError && !updateInfo?.available && (
            <div className="update-actions">
              <button
                type="button"
                className="btn"
                onClick={() => void openReleasePage(updateInfo?.release_url || RELEASE_PAGE_URL)}
              >
                <ExternalLink size={11} aria-hidden="true" />
                打开 Release 页面
              </button>
            </div>
          )}

          {updateInfo?.available && (
            <>
              {updateInfo.fallback_reason && (
                <div className="update-note" style={{ marginTop: 9 }}>
                  {updateInfo.fallback_reason}
                </div>
              )}
              {updateInfo.notes && (
                <div className="update-notes" style={{ marginTop: 9 }}>
                  <div className="update-notes-head">
                    更新说明
                    {updateInfo.pub_date && (
                      <span className="muted">
                        {" "}
                        · {updateInfo.pub_date.slice(0, 10)}
                      </span>
                    )}
                  </div>
                  <pre>{updateInfo.notes}</pre>
                </div>
              )}

              {installingUpdate && (
                <div className="update-progress" style={{ marginTop: 9 }}>
                  <div className="progress">
                    <span style={{ width: `${progressPercent}%` }} />
                  </div>
                  <span className="update-progress-label">
                    {installing
                      ? "正在安装并重启…"
                      : updateProgress?.percent == null
                        ? "下载中…"
                        : `下载中 ${progressPercent}%`}
                  </span>
                </div>
              )}

              <div className="update-actions">
                {updateInfo.can_auto_install && (
                  <button
                    type="button"
                    className="btn btn-primary"
                    onClick={() => void installUpdate()}
                    disabled={installingUpdate}
                  >
                    <Download size={11} aria-hidden="true" />
                    {installingUpdate ? "正在更新…" : "立即更新并重启"}
                  </button>
                )}
                <button
                  type="button"
                  className="btn"
                  onClick={() => void openReleasePage(updateInfo.release_url || RELEASE_PAGE_URL)}
                >
                  <ExternalLink size={11} aria-hidden="true" />
                  打开 Release 页面
                </button>
              </div>
            </>
          )}
        </div>
      </section>

      <div className="panel">
        <div className="settings-actions">
          <span className="muted" style={{ fontSize: 10.5 }}>
            <ShieldCheck
              size={11}
              aria-hidden="true"
              style={{ verticalAlign: "-1px", marginRight: 4 }}
            />
            密钥不会写入日志，也不会随用量上报。
          </span>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => void save()}
            disabled={saving || !dirty}
          >
            <Save size={12} aria-hidden="true" />
            {saving ? "保存中…" : dirty ? "保存设置" : "已保存"}
          </button>
        </div>
      </div>

      <div className="muted" style={{ fontSize: 10, padding: "0 2px 4px" }}>
        <Power size={10} aria-hidden="true" style={{ verticalAlign: "-1px" }} />{" "}
        {draft.show_tray_icon
          ? "关闭窗口会隐藏到系统托盘；真正退出请使用托盘菜单「退出」。"
          : "未启用托盘图标：Windows / Linux 下关闭窗口即退出服务，macOS 可从程序坞重新打开。"}
      </div>
    </div>
  );
}

import { useCallback, useEffect, useState } from "react";
import {
  Database,
  Eye,
  EyeOff,
  Globe2,
  Power,
  Save,
  Server,
  ShieldCheck,
  Trash2,
} from "lucide-react";
import {
  api,
  type SecretAction,
  type Settings,
  type SettingsUpdate,
} from "../api/tauri";
import { errorText } from "../lib/utils";

interface SettingsTabProps {
  notify: (message: string) => void;
  onSaved: () => Promise<void>;
}

export default function SettingsTab({ notify, onSaved }: SettingsTabProps) {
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
        关闭窗口会隐藏到系统托盘；真正退出请使用托盘菜单「退出」。
      </div>
    </div>
  );
}

import { useCallback, useEffect, useState } from "react";
import {
  Activity,
  CheckCircle2,
  CircleAlert,
  Copy,
  RefreshCw,
  RotateCw,
  ShieldCheck,
  Zap,
} from "lucide-react";
import { api, type DeepLxPanelView, type DeepLxTranslation } from "../api/tauri";
import { errorText } from "../lib/utils";

interface DeepLxTabProps {
  notify: (message: string) => void;
}

function formatDate(value: string | null): string {
  if (!value) return "—";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return "—";
  return date.toLocaleString();
}

function NodeState({ node }: { node: DeepLxPanelView["config"]["nodes"][number] }) {
  const cooling = Boolean(node.cooldown_until && new Date(node.cooldown_until).getTime() > Date.now());
  if (!node.enabled) return <span className="badge">已禁用</span>;
  if (cooling) return <span className="badge badge-warn">冷却中</span>;
  if (node.last_error && node.consecutive_failures > 0) return <span className="badge badge-warn">最近失败</span>;
  if (node.success_count > 0) return <span className="badge badge-ok">正常</span>;
  return <span className="badge badge-accent">待测速</span>;
}

export default function DeepLxTab({ notify }: DeepLxTabProps) {
  const [view, setView] = useState<DeepLxPanelView | null>(null);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [testing, setTesting] = useState(false);
  const [togglingDlx, setTogglingDlx] = useState(false);
  const [sourceText, setSourceText] = useState("Hello, world!");
  const [sourceLang, setSourceLang] = useState("auto");
  const [targetLang, setTargetLang] = useState("ZH");
  const [result, setResult] = useState<DeepLxTranslation | null>(null);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(async (quiet = false) => {
    if (quiet) setRefreshing(true);
    else setLoading(true);
    try {
      const next = await api.getDeepLxStatus();
      setView(next);
      setError(null);
    } catch (err) {
      setError(errorText(err));
    } finally {
      setLoading(false);
      setRefreshing(false);
    }
  }, []);

  useEffect(() => {
    void refresh();
    const timer = window.setInterval(() => void refresh(true), 8000);
    return () => window.clearInterval(timer);
  }, [refresh]);

  const syncNow = async () => {
    setRefreshing(true);
    try {
      const outcome = await api.triggerSync();
      const syncError = outcome.bootstrap_error ?? outcome.usage_error;
      if (syncError) notify("同步部分失败：" + syncError);
      else notify("同步完成，DeepLX 配置已刷新");
      await refresh(true);
    } catch (err) {
      notify("同步失败：" + errorText(err));
    } finally {
      setRefreshing(false);
    }
  };

  const copyEndpoint = async () => {
    if (!view?.local_endpoint) return;
    try {
      await navigator.clipboard.writeText(view.local_endpoint);
      notify("DeepLX 聚合地址已复制");
    } catch {
      notify("复制失败，请手动复制地址");
    }
  };

  const runTest = async () => {
    if (!sourceText.trim()) {
      notify("请输入需要测试的文本");
      return;
    }
    setTesting(true);
    setResult(null);
    try {
      const next = await api.testDeepLx(sourceText, sourceLang, targetLang);
      setResult(next);
      await refresh(true);
    } catch (err) {
      notify("DeepLX 测试失败：" + errorText(err));
    } finally {
      setTesting(false);
    }
  };

  const toggleBuiltinDlx = async () => {
    setTogglingDlx(true);
    try {
      await api.setBuiltinDlx(!view?.builtin_dlx.enabled);
      await refresh(true);
      notify("内置 DLX 设置已保存");
    } catch (err) {
      notify("内置 DLX 设置失败：" + errorText(err));
    } finally {
      setTogglingDlx(false);
    }
  };
  const builtin = view?.builtin_dlx;
  const config = view?.config;
  const enabledNodes = config?.nodes.filter((node) => node.enabled).length ?? 0;
  const availableNodes = config?.nodes.filter((node) =>
    node.enabled && !(node.cooldown_until && new Date(node.cooldown_until).getTime() > Date.now()),
  ).length ?? 0;

  if (loading && !view) {
    return <div className="stack"><div className="panel"><div className="panel-body muted">正在读取 DeepLX 状态…</div></div></div>;
  }

  return (
    <div className="stack deeplx-tab">
      {error && (
        <div className="error-banner">
          <span>{error}</span>
          <button type="button" className="btn btn-sm btn-quiet" onClick={() => void refresh()}>重试</button>
        </div>
      )}

      <section className="panel">
        <div className="panel-head">
          <span className="panel-title"><Activity size={13} /> DeepLX 聚合服务</span>
          <div className="inline-actions">
            <span className={config?.enabled ? "badge badge-ok" : "badge badge-warn"}>
              {config?.enabled ? "已启用" : "未启用"}
            </span>
            <button type="button" className="btn btn-sm" onClick={() => void refresh(true)} disabled={refreshing}>
              <RefreshCw size={12} className={refreshing ? "spin" : undefined} /> 刷新
            </button>
            <button type="button" className="btn btn-sm btn-primary" onClick={() => void syncNow()} disabled={refreshing}>
              <RotateCw size={12} /> 从云端同步
            </button>
          </div>
        </div>
        <div className="panel-body">
          <div className="grid-3 deeplx-metrics">
            <div><span className="stat-label">已启用节点</span><strong className="stat-value">{enabledNodes}</strong><span className="stat-note">配置版本 {config?.revision ?? 0}</span></div>
            <div><span className="stat-label">当前可尝试</span><strong className="stat-value">{availableNodes}</strong><span className="stat-note">冷却结束后自动恢复</span></div>
            <div><span className="stat-label">最大失败切换</span><strong className="stat-value">{config?.max_attempts ?? 0}</strong><span className="stat-note">每次请求最多尝试的节点数</span></div>
          </div>
          <div className="deeplx-endpoint">
            <div>
              <span className="stat-label">FluentRead DeepLX 地址</span>
              <code>{view?.local_endpoint ?? "本地服务未启动"}</code>
              <span className="stat-note">填写到 FluentRead 的 DeepLX API 地址，桌面端仅监听 127.0.0.1。若设置中启用了本地 API Key，FluentRead 也需要填写同一密钥。</span>
            </div>
            <button type="button" className="btn btn-sm" onClick={() => void copyEndpoint()} disabled={!view?.local_endpoint}>
              <Copy size={12} /> 复制地址
            </button>
          </div>
          <div className="deeplx-sync-note">
            <ShieldCheck size={14} />
            {view?.sync_configured
              ? "已配置云端同步：节点、Token 和调度参数由管理后台统一维护，桌面端自动拉取。"
              : "尚未配置云端同步；可独立启用内置 DLX，远程节点仍需配置 ARM 服务。"}
          </div>
        </div>
      </section>

      <section className="panel">
        <div className="panel-head">
          <span className="panel-title"><Activity size={13} /> 内置 DLX 服务</span>
          <button type="button" className="btn btn-sm" disabled={togglingDlx || !builtin} onClick={() => void toggleBuiltinDlx()}>
            {builtin?.enabled ? "停用" : "启用"}
          </button>
        </div>
        <div className="panel-body stack">
          <div className="inline-actions">
            <span className={builtin?.state === "running" ? "badge badge-ok" : "badge"}>
              {builtin?.state === "running" ? "进程运行中" : builtin?.state === "starting" ? "启动中" : builtin?.state === "retrying" ? "启动失败，等待重试" : "已停止"}
            </span>
            <span className="muted">版本：{builtin?.version.slice(0, 8) ?? "—"}</span>
          </div>
          <p className="muted">仅本机保存启用状态；就绪后自动加入节点池，无需云端配置。使用上游在线翻译，不是离线模型。单次最多 1500 UTF-16 单元；不兼容请求跳过此节点。进程运行不代表上游可用，请使用下方翻译测试。</p>
        </div>
      </section>

      <section className="panel">
        <div className="panel-head">
          <span className="panel-title"><Zap size={13} /> 节点调度状态</span>
          <span className="muted">优先选择平均延迟最低的节点，失败后冷却并切换</span>
        </div>
        <div className="panel-body">
          {!config?.nodes.length ? (
            <div className="empty-state">
              <CircleAlert size={18} />
              <strong>尚未配置 DeepLX 节点</strong>
              <span>启用内置 DLX，或在服务器管理后台添加远程节点后同步。</span>
            </div>
          ) : (
            <div className="table-wrap">
              <table className="table deeplx-table">
                <thead><tr><th>节点</th><th>状态</th><th>平均延迟</th><th>成功 / 失败</th><th>Token</th><th>最近成功</th><th>异常</th></tr></thead>
                <tbody>
                  {config.nodes.map((node) => (
                    <tr key={node.id}>
                      <td><div className="provider-name"><strong>{node.name}</strong><span className="stat-note code">{node.url}</span></div></td>
                      <td><NodeState node={node} /></td>
                      <td className="num">{node.avg_latency_ms == null ? "未测速" : node.avg_latency_ms + " ms"}</td>
                      <td className="num">{node.success_count} / {node.failure_count}</td>
                      <td>{node.token_configured ? <span className="badge badge-ok">已配置</span> : <span className="muted">无</span>}</td>
                      <td className="muted">{formatDate(node.last_success_at)}</td>
                      <td className="muted">{node.cooldown_until ? "冷却至 " + formatDate(node.cooldown_until) : (node.last_error || "—")}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
          <div className="deeplx-policy">
            <span>超时：{config?.timeout_ms ?? 0} ms</span>
            <span>失败冷却：{config?.cooldown_secs ?? 0} 秒</span>
            <span>节点总数：{config?.nodes.length ?? 0}</span>
          </div>
        </div>
      </section>

      <section className="panel">
        <div className="panel-head">
          <span className="panel-title">端到端翻译测试</span>
          <span className="muted">真实调用节点池，会产生一次上游翻译请求</span>
        </div>
        <div className="panel-body stack">
          <div className="deeplx-test-controls">
            <label className="field">
              <span>源语言</span>
              <select className="select" value={sourceLang} onChange={(event) => setSourceLang(event.target.value)}>
                <option value="auto">自动检测</option>
                <option value="ZH">中文</option>
                <option value="EN">英语</option>
                <option value="JA">日语</option>
              </select>
            </label>
            <label className="field">
              <span>目标语言</span>
              <select className="select" value={targetLang} onChange={(event) => setTargetLang(event.target.value)}>
                <option value="ZH">中文</option>
                <option value="EN">英语</option>
                <option value="JA">日语</option>
                <option value="KO">韩语</option>
                <option value="FR">法语</option>
                <option value="DE">德语</option>
              </select>
            </label>
          </div>
          <label className="field">
            <span>测试文本</span>
            <textarea className="textarea deeplx-test-input" rows={3} value={sourceText} onChange={(event) => setSourceText(event.target.value)} maxLength={200000} />
          </label>
          <div className="inline-actions">
            <button type="button" className="btn btn-primary" onClick={() => void runTest()} disabled={testing || !config?.enabled || enabledNodes === 0}>
              <Zap size={12} /> {testing ? "翻译测试中…" : "测试聚合翻译"}
            </button>
            {result && <span className="muted">命中节点：{result.node_id} · {result.latency_ms} ms</span>}
          </div>
          {result && (
            <div className="deeplx-result">
              <div className="stat-label">翻译结果</div>
              <p>{result.response.data ?? "上游返回成功，但没有 data 字段"}</p>
            </div>
          )}
        </div>
      </section>

      <div className="deeplx-footer-note">
        <CheckCircle2 size={13} />
        远程节点配置由云端管理；内置 DLX 由本机管理，此处展示实际运行统计。
      </div>
    </div>
  );
}

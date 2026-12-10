import {
  Copy,
  Database,
  Gauge,
  RefreshCw,
  Route,
  Server,
  Zap,
} from "lucide-react";
import type { Overview, ProviderStatusView } from "../api/tauri";
import {
  clampPercent,
  copyText,
  formatLatency,
  formatNumber,
  formatPercent,
  formatTime,
  formatUptime,
} from "../lib/utils";

interface OverviewTabProps {
  overview: Overview | null;
  syncing: boolean;
  onSync: () => void;
  onRefresh: () => Promise<void>;
  notify: (message: string) => void;
}

function stateBadgeClass(status: ProviderStatusView["status"]): string {
  if (status === "blocked") {
    return "badge badge-err";
  }
  if (status === "warn") {
    return "badge badge-warn";
  }
  return "badge badge-ok";
}

function stateLabel(status: ProviderStatusView["status"]): string {
  if (status === "blocked") {
    return "熔断";
  }
  if (status === "warn") {
    return "预警";
  }
  return "正常";
}

export default function OverviewTab({
  overview,
  syncing,
  onSync,
  onRefresh,
  notify,
}: OverviewTabProps) {
  if (!overview) {
    return (
      <div className="panel">
        <div className="empty">正在读取本机运行状态…</div>
      </div>
    );
  }

  const { status, usage } = overview;
  const providers = usage.providers;
  const endpoint = `http://127.0.0.1:${status.port}/v1`;
  const used =
    usage.total_remote_effective_used +
    usage.total_local_unflushed_chars +
    usage.total_unpersisted_debt_chars +
    usage.total_in_flight_reserved_chars;
  const limit = usage.total_monthly_limit || 6000000;
  const percent = clampPercent(used, limit);
  const remaining = Math.max(0, limit - used);
  const poolFill =
    percent >= 95 ? "fill-err" : percent >= 90 ? "fill-warn" : "";

  const copy = async (value: string, label: string) => {
    try {
      await copyText(value);
      notify(`已复制${label}`);
    } catch {
      notify("复制失败，请手动选择文本");
    }
  };

  return (
    <div className="stack">
      <div className="grid-3">
        <section className="panel">
          <div className="panel-head">
            <span className="panel-title">
              <Server size={12} aria-hidden="true" />
              本地服务
            </span>
            <span className={`badge ${status.running ? "badge-ok" : "badge-err"}`}>
              {status.running ? "监听中" : "未启动"}
            </span>
          </div>
          <div className="panel-body">
            <span className="stat-label">OpenAI 兼容端点</span>
            <div className="copy-line" style={{ marginTop: 4 }}>
              <code>{endpoint}</code>
              <button
                type="button"
                className="btn btn-sm btn-quiet"
                title="复制 Base URL"
                onClick={() => void copy(endpoint, " Base URL")}
              >
                <Copy size={11} aria-hidden="true" />
              </button>
            </div>
            <div className="pool-meta">
              <span>
                已运行 <b>{formatUptime(status.uptime_secs)}</b>
              </span>
              <span>
                路由 <b>{status.routing_mode}</b>
              </span>
              <span>
                本地密钥 <b>{status.local_api_key_required ? "启用" : "未启用"}</b>
              </span>
            </div>
          </div>
        </section>

        <section className="panel">
          <div className="panel-head">
            <span className="panel-title">
              <RefreshCw size={12} aria-hidden="true" />
              边缘同步
            </span>
            <span
              className={`badge ${status.sync_configured ? "badge-ok" : "badge-warn"}`}
            >
              {status.sync_configured ? "已配置" : "待配置"}
            </span>
          </div>
          <div className="panel-body">
            <span className="stat-label">本地待上报字符</span>
            <span className="stat-value">{formatNumber(overview.status.pending_chars)}</span>
            <span className="stat-note">
              上次同步 {formatTime(overview.last_sync_at)}
            </span>
            <div className="inline-actions" style={{ marginTop: 7 }}>
              <button
                type="button"
                className="btn btn-sm"
                onClick={onSync}
                disabled={syncing}
              >
                <RefreshCw
                  size={10}
                  aria-hidden="true"
                  className={syncing ? "spin" : undefined}
                />
                {syncing ? "同步中" : "立即同步"}
              </button>
              <button
                type="button"
                className="btn btn-sm btn-quiet"
                onClick={() => void onRefresh()}
              >
                刷新
              </button>
            </div>
            <div className="pool-meta">
              <span>
                client_id <b>{overview.client_id}</b>
              </span>
            </div>
          </div>
        </section>

        <section className="panel">
          <div className="panel-head">
            <span className="panel-title">
              <Database size={12} aria-hidden="true" />
              本地缓存
            </span>
            <span
              className={`badge ${status.cache_enabled ? "badge-ok" : "badge"}`}
            >
              {status.cache_enabled ? `${status.cache_ttl_days} 天` : "关闭"}
            </span>
          </div>
          <div className="panel-body">
            <span className="stat-label">缓存条目</span>
            <span className="stat-value">{formatNumber(status.cache.entries)}</span>
            <span className="stat-note">
              命中 {formatNumber(status.cache.total_hits)} 次 · 节省{" "}
              {formatNumber(status.cache.saved_chars)} 字符
            </span>
            <div className="pool-meta">
              <span>
                待上报批次 <b>{status.pending_batches}</b>
              </span>
              <span>
                配置版本 <b>{status.config_version ?? "—"}</b>
              </span>
            </div>
          </div>
        </section>
      </div>

      <section className="panel">
        <div className="panel-head">
          <span className="panel-title">
            <Gauge size={12} aria-hidden="true" />
            600 万字符总池
          </span>
          <span
            className={`badge ${percent >= 95 ? "badge-err" : percent >= 90 ? "badge-warn" : "badge-accent"}`}
          >
            {percent.toFixed(1)}% 已用
          </span>
        </div>
        <div className="panel-body">
          <div className="pool-head">
            <div>
              <span className="stat-label">当月已用 / 总池</span>
              <div>
                <span className="pool-value">{formatNumber(used)}</span>
                <span className="muted num" style={{ marginLeft: 6 }}>
                  / {formatNumber(limit)}
                </span>
              </div>
            </div>
            <div style={{ textAlign: "right" }}>
              <span className="stat-label">剩余可用</span>
              <span className="pool-value" style={{ fontSize: 18 }}>
                {formatNumber(remaining)}
              </span>
            </div>
          </div>
          <div className="progress" role="progressbar" aria-valuenow={percent} aria-valuemin={0} aria-valuemax={100}>
            <span className={poolFill} style={{ width: `${percent}%` }} />
          </div>
          <div className="pool-meta">
            <span>
              远端已计费 <b>{formatNumber(usage.total_remote_effective_used)}</b>
            </span>
            <span>
              本地待上报 <b>{formatNumber(usage.total_local_unflushed_chars)}</b>
            </span>
            {usage.total_unpersisted_debt_chars > 0 && (
              <span>
                待落库 <b>{formatNumber(usage.total_unpersisted_debt_chars)}</b>
              </span>
            )}
            <span>
              请求预扣 <b>{formatNumber(usage.total_in_flight_reserved_chars)}</b>
            </span>
            <span>
              月份 <b>{providers[0]?.month_key ?? "—"}</b>
            </span>
            <span>
              渠道 <b>{providers.length}</b>
            </span>
          </div>
        </div>
      </section>

      <section className="panel">
        <div className="panel-head">
          <span className="panel-title">
            <Zap size={12} aria-hidden="true" />
            渠道状态与额度
          </span>
          <span className="muted" style={{ fontSize: 10 }}>
            {status.routing_mode === "fast" ? "EWMA 延迟择优" : "优先级故障转移"}
          </span>
        </div>
        <div className="table-wrap">
          <table className="table">
            <thead>
              <tr>
                <th style={{ width: 54 }}>优先级</th>
                <th>渠道</th>
                <th style={{ width: 64 }}>状态</th>
                <th style={{ width: 76 }}>EWMA</th>
                <th style={{ width: 200 }}>当月已用 / 上限</th>
                <th style={{ width: 96 }}>本地未上报</th>
              </tr>
            </thead>
            <tbody>
              {providers.length === 0 && (
                <tr>
                  <td colSpan={6}>
                    <div className="empty">
                      尚未从 ARM 同步渠道配置。请先在「设置」中填入同步地址与令牌。
                    </div>
                  </td>
                </tr>
              )}
              {providers.map((provider) => {
                const providerUsed =
                  provider.remote_effective_used +
                  provider.local_unflushed_chars +
                  provider.unpersisted_debt_chars +
                  provider.in_flight_reserved_chars;
                const providerPercent = clampPercent(
                  providerUsed,
                  provider.monthly_limit,
                );
                const fill =
                  provider.status === "blocked"
                    ? "fill-err"
                    : provider.status === "warn"
                      ? "fill-warn"
                      : "";
                return (
                  <tr key={provider.id}>
                    <td>
                      <span className="badge">P{provider.priority}</span>
                    </td>
                    <td>
                      <div className="provider-name">
                        <strong>{provider.name || provider.id}</strong>
                        {!provider.enabled && <span className="badge">停用</span>}
                        {provider.enabled && !provider.configured && (
                          <span className="badge badge-warn">未配置</span>
                        )}
                      </div>
                      <span className="muted code">{provider.id}</span>
                    </td>
                    <td>
                      <span className={stateBadgeClass(provider.status)}>
                        {stateLabel(provider.status)}
                      </span>
                    </td>
                    <td className="num">{formatLatency(provider.avg_latency_ms)}</td>
                    <td className="usage-cell">
                      <div className="usage-line">
                        <span>{formatNumber(providerUsed)}</span>
                        <span className="muted">
                          {formatPercent(providerUsed, provider.monthly_limit)}
                        </span>
                      </div>
                      <div className="progress slim">
                        <span
                          className={fill}
                          style={{ width: `${providerPercent}%` }}
                        />
                      </div>
                      <div className="muted code" style={{ marginTop: 2 }}>
                        上限 {formatNumber(provider.monthly_limit)}
                      </div>
                    </td>
                    <td className="num">
                      {formatNumber(provider.local_unflushed_chars)}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      </section>

      <section className="panel">
        <div className="panel-head">
          <span className="panel-title">
            <Route size={12} aria-hidden="true" />
            FluentRead 接入
          </span>
          <span className="badge badge-accent">OpenAI 兼容</span>
        </div>
        <div className="panel-body">
          <div className="soft" style={{ fontSize: 11, marginBottom: 8 }}>
            将流畅阅读的翻译服务指向本机端点，请求由桌面端直连云厂商，不再绕行海外 ARM
            节点。
          </div>
          <div className="copy-line">
            <span className="label">Base URL</span>
            <code>{endpoint}</code>
            <button
              type="button"
              className="btn btn-sm btn-primary"
              onClick={() => void copy(endpoint, " Base URL")}
            >
              <Copy size={10} aria-hidden="true" />
              复制
            </button>
          </div>
          <div className="grid-2" style={{ marginTop: 8 }}>
            <div className="copy-line">
              <span className="label">Model</span>
              <code>auto</code>
              <button
                type="button"
                className="btn btn-sm btn-quiet"
                title="复制模型 auto"
                onClick={() => void copy("auto", "模型 auto")}
              >
                <Copy size={10} aria-hidden="true" />
              </button>
              <span className="muted" style={{ fontSize: 10 }}>
                优先级
              </span>
            </div>
            <div className="copy-line">
              <span className="label">Model</span>
              <code>fast</code>
              <button
                type="button"
                className="btn btn-sm btn-quiet"
                title="复制模型 fast"
                onClick={() => void copy("fast", "模型 fast")}
              >
                <Copy size={10} aria-hidden="true" />
              </button>
              <span className="muted" style={{ fontSize: 10 }}>
                EWMA 极速
              </span>
            </div>
          </div>
          <div className="settings-note" style={{ marginTop: 8 }}>
            在 FluentRead 的 OpenAI 兼容服务中填入上方 Base URL，模型选择{" "}
            <span className="code">auto</span> 或 <span className="code">fast</span>。
            {status.local_api_key_required
              ? " 本地已启用 Bearer 校验，请在 API Key 中填入「设置」里配置的本地密钥。"
              : " 本地未启用 Bearer 校验，API Key 可留空。"}
            端点仅监听 127.0.0.1，不向局域网或公网暴露。
          </div>
        </div>
      </section>
    </div>
  );
}

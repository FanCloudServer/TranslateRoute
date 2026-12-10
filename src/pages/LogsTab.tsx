import { useCallback, useEffect, useState } from "react";
import { ChevronRight, Copy, RefreshCw, ScrollText, X } from "lucide-react";
import { api, type EventLog, type LogLevel } from "../api/tauri";
import { copyText, errorText, formatTime } from "../lib/utils";

interface LogsTabProps {
  notify: (message: string) => void;
}

const LEVELS: LogLevel[] = ["ALL", "INFO", "WARN", "ERROR"];

function levelClass(level: string): string {
  switch (level.toUpperCase()) {
    case "ERROR":
      return "badge badge-err";
    case "WARN":
      return "badge badge-warn";
    default:
      return "badge";
  }
}

function displayJson(log: EventLog): string {
  let details: unknown = null;
  if (log.details_json) {
    try {
      details = JSON.parse(log.details_json);
    } catch {
      details = log.details_json;
    }
  }
  return JSON.stringify(
    {
      id: log.id,
      level: log.level,
      provider_id: log.provider_id,
      message: log.message,
      created_at: log.created_at,
      details,
    },
    null,
    2,
  );
}

export default function LogsTab({ notify }: LogsTabProps) {
  const [level, setLevel] = useState<LogLevel>("ALL");
  const [logs, setLogs] = useState<EventLog[]>([]);
  const [loading, setLoading] = useState(true);
  const [selected, setSelected] = useState<EventLog | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async (nextLevel: LogLevel) => {
    setLoading(true);
    try {
      const next = await api.getLogs(nextLevel, 300);
      setLogs(next);
      setError(null);
    } catch (err) {
      setError(errorText(err));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void load(level);
  }, [level, load]);

  useEffect(() => {
    if (!selected) {
      return;
    }
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setSelected(null);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [selected]);

  const raw = selected ? displayJson(selected) : "";

  const copyRaw = async () => {
    try {
      await copyText(raw);
      notify("已复制日志 JSON");
    } catch {
      notify("复制失败");
    }
  };

  return (
    <div className="stack">
      {error && <div className="error-banner">{error}</div>}

      <section className="panel">
        <div className="log-toolbar">
          <div className="inline-actions">
            <div className="segmented" aria-label="日志级别筛选">
              {LEVELS.map((item) => (
                <button
                  key={item}
                  type="button"
                  aria-pressed={level === item}
                  onClick={() => setLevel(item)}
                >
                  {item}
                </button>
              ))}
            </div>
            <span className="muted" style={{ fontSize: 10 }}>
              {logs.length} 条事件
            </span>
          </div>
          <button
            type="button"
            className="btn btn-sm"
            onClick={() => void load(level)}
            disabled={loading}
          >
            <RefreshCw
              size={11}
              aria-hidden="true"
              className={loading ? "spin" : undefined}
            />
            刷新
          </button>
        </div>

        {logs.length === 0 && !loading ? (
          <div className="empty">
            <ScrollText size={18} aria-hidden="true" />
            当前筛选条件下没有事件日志
          </div>
        ) : (
          <div className="log-list">
            {logs.map((log) => (
              <button
                key={log.id}
                type="button"
                className="log-row"
                onClick={() => setSelected(log)}
                title="查看原始 JSON"
              >
                <span className="log-time">{formatTime(log.created_at)}</span>
                <span className={levelClass(log.level)}>{log.level}</span>
                <span className="log-provider">{log.provider_id ?? "system"}</span>
                <span className="log-msg">{log.message}</span>
                <ChevronRight size={12} className="muted" aria-hidden="true" />
              </button>
            ))}
          </div>
        )}
        {loading && logs.length === 0 && (
          <div className="empty">正在读取事件日志…</div>
        )}
      </section>

      {selected && (
        <div
          className="modal-backdrop"
          onClick={() => setSelected(null)}
          role="presentation"
        >
          <div
            className="modal"
            role="dialog"
            aria-modal="true"
            aria-label={`事件 ${selected.id} 详情`}
            onClick={(event) => event.stopPropagation()}
          >
            <div className="modal-head">
              <div className="inline-actions">
                <span className="modal-title">事件 #{selected.id}</span>
                <span className={levelClass(selected.level)}>{selected.level}</span>
                <span className="muted code">{selected.provider_id ?? "system"}</span>
              </div>
              <button
                type="button"
                className="btn btn-sm btn-quiet"
                onClick={() => setSelected(null)}
                aria-label="关闭"
              >
                <X size={13} aria-hidden="true" />
              </button>
            </div>
            <pre>{raw}</pre>
            <div className="modal-foot">
              <span className="muted" style={{ marginRight: "auto", fontSize: 10 }}>
                {formatTime(selected.created_at)} · 原始 JSON
              </span>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => void copyRaw()}
              >
                <Copy size={11} aria-hidden="true" />
                复制 JSON
              </button>
              <button
                type="button"
                className="btn btn-sm btn-quiet"
                onClick={() => setSelected(null)}
              >
                关闭
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}

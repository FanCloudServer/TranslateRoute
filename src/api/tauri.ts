import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type RoutingMode = "auto" | "fast";
export type TrayIconMode = "template" | "dark" | "app" | "custom";
export type ProviderState = "normal" | "warn" | "blocked";
export type LogLevel = "ALL" | "INFO" | "WARN" | "ERROR";

export interface SyncStatus {
  last_bootstrap_at: string | null;
  last_usage_flush_at: string | null;
  config_version: string | null;
  last_error: string | null;
  pending_batches: number;
  pending_chars: number;
}

export interface CacheStats {
  entries: number;
  total_hits: number;
  saved_chars: number;
}

export interface ProviderStatusView {
  id: string;
  name: string;
  enabled: boolean;
  configured: boolean;
  priority: number;
  monthly_limit: number;
  warn_ratio: number;
  block_ratio: number;
  reset_timezone: string;
  month_key: string;
  remote_effective_used: number;
  local_unflushed_chars: number;
  unpersisted_debt_chars: number;
  in_flight_reserved_chars: number;
  block_limit: number;
  status: ProviderState;
  avg_latency_ms: number | null;
  cooldown_until: string | null;
}

export interface UsageSummary {
  total_monthly_limit: number;
  total_remote_effective_used: number;
  total_local_unflushed_chars: number;
  total_unpersisted_debt_chars: number;
  total_in_flight_reserved_chars: number;
  providers: ProviderStatusView[];
}

export interface RuntimeStatus {
  running: boolean;
  listen_addr: string | null;
  port: number;
  client_id: string;
  arm_base_url: string;
  sync_configured: boolean;
  local_api_key_required: boolean;
  routing_mode: RoutingMode;
  cache_enabled: boolean;
  cache_ttl_days: number;
  autostart: boolean;
  sync_interval_secs: number;
  started_at: string;
  uptime_secs: number;
  config_version: string | null;
  sync: SyncStatus;
  provider_count: number;
  pending_batches: number;
  pending_chars: number;
  cache: CacheStats;
}

export interface Overview {
  status: RuntimeStatus;
  usage: UsageSummary;
  client_id: string;
  last_sync_at: string | null;
}

export interface Settings {
  arm_base_url: string;
  edge_sync_token_configured: boolean;
  edge_sync_token_masked: string | null;
  client_id: string;
  listen_port: number;
  local_api_key_configured: boolean;
  local_api_key_masked: string | null;
  routing_mode: RoutingMode;
  cache_enabled: boolean;
  cache_ttl_days: number;
  autostart: boolean;
  sync_interval_secs: number;
  show_tray_icon: boolean;
  tray_icon_mode: TrayIconMode;
  custom_tray_icon_path: string;
  data_dir: string;
}

export type SecretAction = "keep" | "replace" | "clear";

export interface SecretUpdate {
  action: SecretAction;
  value?: string | null;
}

export interface SettingsUpdate {
  arm_base_url: string;
  client_id: string;
  listen_port: number;
  routing_mode: RoutingMode;
  cache_enabled: boolean;
  cache_ttl_days: number;
  autostart: boolean;
  sync_interval_secs: number;
  show_tray_icon: boolean;
  tray_icon_mode: TrayIconMode;
  custom_tray_icon_path: string;
  edge_sync_token: SecretUpdate;
  local_api_key: SecretUpdate;
}

export interface SyncOutcome {
  config_changed: boolean;
  not_modified: boolean;
  provider_count: number;
  flushed_batches: number;
  flushed_items: number;
  flushed_chars: number;
  duplicate: boolean;
  bootstrap_error?: string | null;
  usage_error?: string | null;
}

export interface EventLog {
  id: number;
  level: string;
  provider_id: string | null;
  message: string;
  details_json: string | null;
  created_at: string;
}


export interface DeepLxNodeStatus {
  id: string;
  name: string;
  url: string;
  enabled: boolean;
  token_configured: boolean;
  token_masked: string | null;
  avg_latency_ms: number | null;
  success_count: number;
  failure_count: number;
  consecutive_failures: number;
  in_flight: number;
  cooldown_until: string | null;
  last_success_at: string | null;
  last_error: string | null;
}

export interface DeepLxStatusView {
  enabled: boolean;
  timeout_ms: number;
  cooldown_secs: number;
  max_attempts: number;
  revision: number;
  nodes: DeepLxNodeStatus[];
}

export interface DeepLxPanelView {
  config: DeepLxStatusView;
  builtin_dlx: { enabled: boolean; state: string; version: string };
  local_endpoint: string;
  sync_configured: boolean;
}

export interface DeepLxTranslation {
  response: { code?: number; data?: string; [key: string]: unknown };
  node_id: string;
  latency_ms: number;
}

export interface TranslationResult {
  translated_text: string;
  cached: boolean;
  provider_id: string | null;
  model: string;
  target_lang: string;
  target_language: string;
  chars: number;
  billed_chars: number;
  attempts: { provider_id: string; ok: boolean; error?: string; retryable: boolean }[];
}

export interface UpdateCheckResult {
  current_version: string;
  available: boolean;
  latest_version: string | null;
  notes: string | null;
  pub_date: string | null;
  can_auto_install: boolean;
  release_url: string;
  fallback_reason: string | null;
}

export type UpdateStage = "downloading" | "installing";

export interface UpdateProgressEvent {
  stage: UpdateStage;
  downloaded: number;
  total: number | null;
  percent: number | null;
}

export const RELEASE_PAGE_URL =
  "https://github.com/FanCloudServer/TranslateRoute/releases/latest";

const DEMO_CURRENT_VERSION = "0.1.2";

const runningInTauri = typeof window !== "undefined" && isTauri();

export const isTauriRuntime = runningInTauri;

const now = Date.now();
const isoAgo = (seconds: number) => new Date(now - seconds * 1000).toISOString();


const demoDeepLx: DeepLxPanelView = {
  builtin_dlx: { enabled: false, state: "stopped", version: "demo" },
  config: {
    enabled: true,
    timeout_ms: 8000,
    cooldown_secs: 30,
    max_attempts: 4,
    revision: 3,
    nodes: [
      {
        id: "mac-local",
        name: "Mac 本机",
        url: "http://127.0.0.1:1188",
        enabled: true,
        token_configured: false,
        token_masked: null,
        avg_latency_ms: 82,
        success_count: 28,
        failure_count: 1,
        consecutive_failures: 0,
        in_flight: 0,
        cooldown_until: null,
        last_success_at: isoAgo(20),
        last_error: null,
      },
      {
        id: "cloud-node",
        name: "Cloud DeepLX",
        url: "https://deeplx.example.test/translate",
        enabled: true,
        token_configured: true,
        token_masked: "••••1234",
        avg_latency_ms: 145,
        success_count: 16,
        failure_count: 0,
        consecutive_failures: 0,
        in_flight: 0,
        cooldown_until: null,
        last_success_at: isoAgo(65),
        last_error: null,
      },
    ],
  },
  local_endpoint: "http://127.0.0.1:19009/translate",
  sync_configured: true,
};

const demoLogs: EventLog[] = [
  {
    id: 1084,
    level: "INFO",
    provider_id: "aliyun-pro",
    message: "翻译完成 · 1,240 字符 · 86 ms",
    details_json: JSON.stringify({
      request_id: "req_9f2c1a",
      provider: "aliyun-pro",
      chars: 1240,
      latency_ms: 86,
      cached: false,
    }),
    created_at: isoAgo(24),
  },
  {
    id: 1083,
    level: "INFO",
    provider_id: null,
    message: "同步成功 · 配置版本已更新 · 无待上报批次",
    details_json: JSON.stringify({ config_version: "2026-12-09T08:00:00Z-4f2a", flushed_chars: 0 }),
    created_at: isoAgo(46),
  },
  {
    id: 1082,
    level: "WARN",
    provider_id: "azure",
    message: "Azure 当月额度已达到 94%，进入预警区间",
    details_json: JSON.stringify({ effective_used: 1410000, monthly_limit: 1500000, warn_ratio: 0.9 }),
    created_at: isoAgo(310),
  },
  {
    id: 1081,
    level: "INFO",
    provider_id: "volcengine",
    message: "翻译完成 · 486 字符 · 104 ms",
    details_json: JSON.stringify({ request_id: "req_71ab03", chars: 486, latency_ms: 104 }),
    created_at: isoAgo(420),
  },
  {
    id: 1080,
    level: "ERROR",
    provider_id: "aliyun-general",
    message: "上游返回 429，渠道进入 30 秒冷却",
    details_json: JSON.stringify({ status: 429, code: "Throttling.User", request_id: "req_5d0e88" }),
    created_at: isoAgo(1320),
  },
  {
    id: 1079,
    level: "INFO",
    provider_id: null,
    message: "本地服务启动 · 127.0.0.1:19009",
    details_json: JSON.stringify({ listen_addr: "127.0.0.1:19009", version: "0.1.0" }),
    created_at: isoAgo(4380),
  },
];

let demoCache: CacheStats = { entries: 1842, total_hits: 9631, saved_chars: 2483900 };
let demoPending = { batches: 2, chars: 12480 };

let demoSecrets: { edge_sync_token: string; local_api_key: string | null } = {
  edge_sync_token: "tr-sync-demo-only",
  local_api_key: null,
};

function maskDemoSecret(value: string | null): string | null {
  if (!value || value.trim() === "") {
    return null;
  }
  if (value.length < 12) {
    return "••••••••";
  }
  return `••••${value.slice(-4)}`;
}

function applyDemoSecret(
  current: string | null,
  update: SecretUpdate | undefined,
): string | null {
  if (!update || update.action === "keep") {
    return current;
  }
  if (update.action === "clear") {
    return null;
  }
  const value = update.value?.trim() ?? "";
  if (value === "") {
    throw new Error("新的密钥不能为空；如需删除请选择清除");
  }
  return value;
}

let demoSettings: Settings = {
  arm_base_url: "https://your-sync-server.example.com/translate-api",
  edge_sync_token_configured: Boolean(demoSecrets.edge_sync_token),
  edge_sync_token_masked: maskDemoSecret(demoSecrets.edge_sync_token),
  client_id: "desktop-7f3a91c2",
  listen_port: 19009,
  local_api_key_configured: Boolean(demoSecrets.local_api_key),
  local_api_key_masked: maskDemoSecret(demoSecrets.local_api_key),
  routing_mode: "auto",
  cache_enabled: true,
  cache_ttl_days: 14,
  autostart: false,
  sync_interval_secs: 60,
  show_tray_icon: true,
  tray_icon_mode: "template",
  custom_tray_icon_path: "",
  data_dir: "~/Library/Application Support/xyz.fancloud.translateroute",
};

function demoProviders(): ProviderStatusView[] {
  const monthKey = new Date().toISOString().slice(0, 7);
  return [
    {
      id: "aliyun-pro",
      name: "阿里云专业版",
      enabled: true,
      configured: true,
      priority: 1,
      monthly_limit: 1500000,
      warn_ratio: 0.9,
      block_ratio: 0.95,
      reset_timezone: "Asia/Shanghai",
      month_key: monthKey,
      remote_effective_used: 728400,
      local_unflushed_chars: 4860,
      unpersisted_debt_chars: 0,
      in_flight_reserved_chars: 0,
      block_limit: 1425000,
      status: "normal",
      avg_latency_ms: 86,
      cooldown_until: null,
    },
    {
      id: "volcengine",
      name: "火山引擎",
      enabled: true,
      configured: true,
      priority: 2,
      monthly_limit: 1500000,
      warn_ratio: 0.9,
      block_ratio: 0.95,
      reset_timezone: "Asia/Shanghai",
      month_key: monthKey,
      remote_effective_used: 412600,
      local_unflushed_chars: 3240,
      unpersisted_debt_chars: 0,
      in_flight_reserved_chars: 0,
      block_limit: 1425000,
      status: "normal",
      avg_latency_ms: 104,
      cooldown_until: null,
    },
    {
      id: "aliyun-general",
      name: "阿里云通用版",
      enabled: true,
      configured: true,
      priority: 3,
      monthly_limit: 1500000,
      warn_ratio: 0.9,
      block_ratio: 0.95,
      reset_timezone: "Asia/Shanghai",
      month_key: monthKey,
      remote_effective_used: 236900,
      local_unflushed_chars: 4380,
      unpersisted_debt_chars: 0,
      in_flight_reserved_chars: 0,
      block_limit: 1425000,
      status: "normal",
      avg_latency_ms: 121,
      cooldown_until: isoAgo(-18),
    },
    {
      id: "azure",
      name: "Azure Translator",
      enabled: true,
      configured: true,
      priority: 4,
      monthly_limit: 1500000,
      warn_ratio: 0.9,
      block_ratio: 0.95,
      reset_timezone: "UTC",
      month_key: monthKey,
      remote_effective_used: 1410000,
      local_unflushed_chars: 0,
      unpersisted_debt_chars: 0,
      in_flight_reserved_chars: 0,
      block_limit: 1425000,
      status: "warn",
      avg_latency_ms: 196,
      cooldown_until: null,
    },
  ];
}

function demoRuntimeStatus(): RuntimeStatus {
  const providers = demoProviders();
  const sync: SyncStatus = {
    last_bootstrap_at: isoAgo(46),
    last_usage_flush_at: isoAgo(28),
    config_version: "2026-12-09T08:00:00Z-4f2a",
    last_error: null,
    pending_batches: demoPending.batches,
    pending_chars: demoPending.chars,
  };
  return {
    running: true,
    listen_addr: `127.0.0.1:${demoSettings.listen_port}`,
    port: demoSettings.listen_port,
    client_id: demoSettings.client_id,
    arm_base_url: demoSettings.arm_base_url,
    sync_configured: Boolean(demoSettings.arm_base_url && demoSecrets.edge_sync_token),
    local_api_key_required: Boolean(demoSecrets.local_api_key),
    routing_mode: demoSettings.routing_mode,
    cache_enabled: demoSettings.cache_enabled,
    cache_ttl_days: demoSettings.cache_ttl_days,
    autostart: demoSettings.autostart,
    sync_interval_secs: demoSettings.sync_interval_secs,
    started_at: isoAgo(4380),
    uptime_secs: 4380,
    config_version: sync.config_version,
    sync,
    provider_count: providers.length,
    pending_batches: demoPending.batches,
    pending_chars: demoPending.chars,
    cache: demoCache,
  };
}

function demoUsage(): UsageSummary {
  const providers = demoProviders();
  return {
    total_monthly_limit: providers.reduce((sum, item) => sum + item.monthly_limit, 0),
    total_remote_effective_used: providers.reduce(
      (sum, item) => sum + item.remote_effective_used,
      0,
    ),
    total_local_unflushed_chars: providers.reduce(
      (sum, item) => sum + item.local_unflushed_chars,
      0,
    ),
    total_unpersisted_debt_chars: providers.reduce(
      (sum, item) => sum + item.unpersisted_debt_chars,
      0,
    ),
    total_in_flight_reserved_chars: providers.reduce(
      (sum, item) => sum + item.in_flight_reserved_chars,
      0,
    ),
    providers,
  };
}

function demoOverview(): Overview {
  const status = demoRuntimeStatus();
  return {
    status,
    usage: demoUsage(),
    client_id: status.client_id,
    last_sync_at: status.sync.last_usage_flush_at ?? status.sync.last_bootstrap_at,
  };
}

function demoGetLogs(level?: string | null, limit = 200): EventLog[] {
  const filtered =
    !level || level === "ALL"
      ? demoLogs
      : demoLogs.filter((log) => log.level === level);
  return filtered.slice(0, limit);
}

async function demoInvoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  await new Promise((resolve) => setTimeout(resolve, 90));
  switch (command) {
    case "get_overview":
      return demoOverview() as T;
    case "get_settings":
      return { ...demoSettings } as T;
    case "save_settings": {
      const next = (args as { config?: SettingsUpdate } | undefined)?.config;
      if (!next) {
        throw new Error("缺少设置内容");
      }
      if (next.show_tray_icon && next.tray_icon_mode === "custom") {
        const path = next.custom_tray_icon_path.trim();
        if (path === "") {
          throw new Error("自定义托盘图标路径不能为空");
        }
        if (path.includes("\0")) {
          throw new Error("自定义托盘图标路径不能包含 NUL 字符");
        }
      }
      demoSecrets = {
        edge_sync_token:
          applyDemoSecret(demoSecrets.edge_sync_token, next.edge_sync_token) ?? "",
        local_api_key: applyDemoSecret(demoSecrets.local_api_key, next.local_api_key),
      };
      demoSettings = {
        arm_base_url: next.arm_base_url,
        edge_sync_token_configured: Boolean(demoSecrets.edge_sync_token),
        edge_sync_token_masked: maskDemoSecret(demoSecrets.edge_sync_token),
        client_id: next.client_id,
        listen_port: next.listen_port,
        local_api_key_configured: Boolean(demoSecrets.local_api_key),
        local_api_key_masked: maskDemoSecret(demoSecrets.local_api_key),
        routing_mode: next.routing_mode,
        cache_enabled: next.cache_enabled,
        cache_ttl_days: next.cache_ttl_days,
        autostart: next.autostart,
        sync_interval_secs: next.sync_interval_secs,
        show_tray_icon: next.show_tray_icon,
        tray_icon_mode: next.tray_icon_mode,
        custom_tray_icon_path: next.custom_tray_icon_path.trim(),
        data_dir: demoSettings.data_dir,
      };
      return demoRuntimeStatus() as T;
    }
    case "trigger_sync":
      demoPending = { batches: 0, chars: 0 };
      return {
        config_changed: false,
        not_modified: true,
        provider_count: demoProviders().length,
        flushed_batches: 2,
        flushed_items: 4,
        flushed_chars: 12480,
        duplicate: false,
      } as T;
    case "clear_cache":
      demoCache = { entries: 0, total_hits: 0, saved_chars: 0 };
      return 1842 as T;
    case "set_builtin_dlx":
      demoDeepLx.builtin_dlx.enabled = Boolean(args?.enabled);
      demoDeepLx.builtin_dlx.state = args?.enabled ? "running" : "stopped";
      return undefined as T;
    case "get_deeplx_status":
      return JSON.parse(JSON.stringify(demoDeepLx)) as T;
    case "test_deeplx":
      return {
        response: { code: 200, data: "这是来自 DeepLX 聚合节点的测试翻译。" },
        node_id: demoDeepLx.config.nodes[0]?.id ?? "demo-node",
        latency_ms: 82,
      } as T;
    case "get_logs":
      return demoGetLogs(
        (args as { level?: string | null } | undefined)?.level,
        (args as { limit?: number } | undefined)?.limit,
      ) as T;
    case "quick_translate":
      return {
        translated_text: "这是一条本地翻译链路测试结果。",
        cached: false,
        provider_id: "aliyun-pro",
        model: "auto",
        target_lang: "zh-Hans",
        target_language: "简体中文",
        chars: 18,
        billed_chars: 18,
        attempts: [{ provider_id: "aliyun-pro", ok: true, retryable: false }],
      } as T;
    case "check_update":
      return {
        current_version: DEMO_CURRENT_VERSION,
        available: false,
        latest_version: DEMO_CURRENT_VERSION,
        notes: null,
        pub_date: null,
        can_auto_install: false,
        release_url: RELEASE_PAGE_URL,
        fallback_reason: null,
      } as T;
    case "install_update":
      throw new Error("浏览器演示模式无法安装更新，请在桌面应用中操作");
    case "open_external_url": {
      const url = typeof args?.url === "string" ? args.url : RELEASE_PAGE_URL;
      if (typeof window !== "undefined") {
        window.open(url, "_blank", "noopener,noreferrer");
      }
      return undefined as T;
    }
    default:
      throw new Error(`演示模式不支持命令：${command}`);
  }
}

async function invokeCommand<T>(
  command: string,
  args?: Record<string, unknown>,
): Promise<T> {
  if (runningInTauri) {
    return invoke<T>(command, args);
  }
  return demoInvoke<T>(command, args);
}

export const api = {
  getOverview: () => invokeCommand<Overview>("get_overview"),
  getSettings: () => invokeCommand<Settings>("get_settings"),
  saveSettings: (config: SettingsUpdate) =>
    invokeCommand<RuntimeStatus>("save_settings", { config }),
  triggerSync: () => invokeCommand<SyncOutcome>("trigger_sync"),
  clearCache: () => invokeCommand<number>("clear_cache"),
  getDeepLxStatus: () => invokeCommand<DeepLxPanelView>("get_deeplx_status"),
  setBuiltinDlx: (enabled: boolean) => invokeCommand<void>("set_builtin_dlx", { enabled }),
  testDeepLx: (text: string, sourceLang = "auto", targetLang = "ZH") =>
    invokeCommand<DeepLxTranslation>("test_deeplx", {
      text,
      source_lang: sourceLang,
      target_lang: targetLang,
    }),
  getLogs: (level: LogLevel = "ALL", limit = 200) =>
    invokeCommand<EventLog[]>("get_logs", {
      level: level === "ALL" ? null : level,
      limit,
    }),
  quickTranslate: (text: string, targetLang = "zh-Hans", model?: string) =>
    invokeCommand<TranslationResult>("quick_translate", {
      text,
      target_lang: targetLang,
      model: model ?? null,
    }),
  checkUpdate: () => invokeCommand<UpdateCheckResult>("check_update"),
  installUpdate: () => invokeCommand<void>("install_update"),
  openExternalUrl: (url: string) =>
    invokeCommand<void>("open_external_url", { url }),
};

/**
 * Subscribe to `update-progress` events emitted by the Rust updater.
 * Returns a no-op unsubscribe function in browser preview mode.
 */
export async function onUpdateProgress(
  callback: (event: UpdateProgressEvent) => void,
): Promise<() => void> {
  if (!runningInTauri) {
    return () => {};
  }
  try {
    return await listen<UpdateProgressEvent>("update-progress", (event) => {
      callback(event.payload);
    });
  } catch {
    return () => {};
  }
}


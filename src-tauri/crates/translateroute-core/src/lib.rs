//! TranslateRoute Rust proxy core.
//!
//! This crate is intentionally free of Tauri/GTK dependencies so the entire
//! proxy engine compiles and tests on Linux, Windows, and macOS. The Phase 3
//! Tauri shell owns the tray/window lifecycle and calls [`ProxyRuntime`].

pub mod config;
pub mod db;
pub mod deeplx;
pub mod dlx_supervisor;
pub mod lang;
pub mod orchestrator;
pub mod parser;
pub mod providers;
pub mod server;
pub mod sync;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Serialize;
use thiserror::Error;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

pub use config::{ConfigError, ConfigStore, LocalConfig, RoutingMode, TrayIconMode};
pub use db::{CacheStats, Db, DbError, EventLog};
pub use deeplx::{DeepLxConfig, DeepLxError, DeepLxManager, DeepLxNode, DeepLxNodeStatus, DeepLxStatusView, DeepLxTranslation};
pub use orchestrator::{
    Attempt, Orchestrator, OrchestratorOptions, QuotaSnapshot, TranslationError, TranslationResult,
};
pub use parser::{
    parse_chat_payload, parse_translation_request, ParseOutcome, ParsedRequest, ParserError,
    SummaryPreflight,
};
pub use providers::{
    ProviderError, ProviderKind, ProviderSnapshot, ProviderUsage, ReqwestTransport,
    TranslateRequest, TranslateResponse, Transport,
};
pub use server::{start_server, ServerHandle};
pub use sync::{BootstrapResult, FlushResult, SyncClient, SyncError, SyncOutcome, SyncStatus};

pub const CORE_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Error)]
pub enum CoreError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Db(#[from] DbError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("transport initialization failed: {0}")]
    Transport(String),
    #[error("local server error: {0}")]
    Server(String),
    #[error("runtime is not started")]
    NotRunning,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct CachePolicy {
    pub enabled: bool,
    pub ttl_days: u32,
}

impl Default for CachePolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            ttl_days: config::DEFAULT_CACHE_TTL_DAYS,
        }
    }
}

/// In-memory state shared by the orchestrator, sync client, and local server.
///
/// Cloud provider credentials live only here (never in `config.json` and never
/// in logs).
pub struct RuntimeShared {
    providers: RwLock<Vec<ProviderSnapshot>>,
    cache: RwLock<CachePolicy>,
    config_version: RwLock<Option<String>>,
    sync_status: RwLock<SyncStatus>,
    pub deeplx: DeepLxManager,
    /// Serializes billing admission (`Orchestrator`) with usage baseline /
    /// pending-row updates (`SyncClient`).
    accounting: Mutex<()>,
    /// Billed characters that could not be written to SQLite yet, keyed by
    /// `(provider_id, month_key)`. Never discarded; admissions fail closed
    /// until this is durably persisted. All access happens under `accounting`.
    unpersisted_debt: RwLock<HashMap<(String, String), i64>>,
}

impl std::fmt::Debug for RuntimeShared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeShared")
            .field("providers", &self.providers().len())
            .field("cache", &self.cache_policy())
            .field("config_version", &self.config_version())
            .field("sync_status", &self.sync_status())
            .field("deeplx", &self.deeplx.status())
            .field(
                "unpersisted_debt_entries",
                &self.unpersisted_debt_entry_count(),
            )
            .finish()
    }
}

impl RuntimeShared {
    pub fn new(cache: CachePolicy) -> Self {
        Self {
            providers: RwLock::new(Vec::new()),
            cache: RwLock::new(cache),
            config_version: RwLock::new(None),
            sync_status: RwLock::new(SyncStatus::default()),
            deeplx: DeepLxManager::new(),
            accounting: Mutex::new(()),
            unpersisted_debt: RwLock::new(HashMap::new()),
        }
    }

    /// Lock guarding billing admission and usage-baseline updates. Callers
    /// must never hold this across an `.await`.
    pub fn accounting_guard(&self) -> MutexGuard<'_, ()> {
        self.accounting.lock().expect("accounting lock")
    }

    pub fn add_unpersisted_debt(&self, provider_id: &str, month_key: &str, chars: i64) -> i64 {
        let chars = chars.max(0);
        let mut debt = self.unpersisted_debt.write().expect("unpersisted debt");
        let entry = debt
            .entry((provider_id.to_string(), month_key.to_string()))
            .or_insert(0);
        *entry += chars;
        *entry
    }

    pub fn unpersisted_debt_chars(&self, provider_id: &str, month_key: &str) -> i64 {
        self.unpersisted_debt
            .read()
            .expect("unpersisted debt")
            .get(&(provider_id.to_string(), month_key.to_string()))
            .copied()
            .unwrap_or(0)
    }

    pub fn unpersisted_debt_total(&self) -> i64 {
        self.unpersisted_debt
            .read()
            .expect("unpersisted debt")
            .values()
            .copied()
            .sum()
    }

    pub fn unpersisted_debt_entry_count(&self) -> usize {
        self.unpersisted_debt
            .read()
            .expect("unpersisted debt")
            .len()
    }

    /// Retry persisting in-memory billing debt into the durable queue.
    ///
    /// Entries whose insert fails are retained, so no billed character is ever
    /// lost. The caller must hold [`Self::accounting_guard`].
    pub fn flush_unpersisted_debt(&self, db: &Db) {
        let mut debt = self.unpersisted_debt.write().expect("unpersisted debt");
        if debt.is_empty() {
            return;
        }
        let now = Utc::now();
        let mut remaining = HashMap::with_capacity(debt.len());
        for (key, chars) in debt.drain() {
            if chars <= 0 {
                continue;
            }
            match db.pending_usage_insert(&key.0, &key.1, chars, now) {
                Ok(_) => {}
                Err(_) => {
                    remaining.insert(key, chars);
                }
            }
        }
        *debt = remaining;
    }

    pub fn providers(&self) -> Vec<ProviderSnapshot> {
        self.providers.read().expect("providers").clone()
    }

    pub fn provider(&self, provider_id: &str) -> Option<ProviderSnapshot> {
        self.providers
            .read()
            .expect("providers")
            .iter()
            .find(|provider| provider.id == provider_id)
            .cloned()
    }

    pub fn replace_providers(&self, providers: Vec<ProviderSnapshot>) {
        *self.providers.write().expect("providers") = providers;
    }

    pub fn apply_usage(&self, updates: &[(String, ProviderUsage)]) {
        if updates.is_empty() {
            return;
        }
        let mut providers = self.providers.write().expect("providers");
        for (provider_id, usage) in updates {
            if let Some(provider) = providers.iter_mut().find(|item| item.id == *provider_id) {
                provider.usage = usage.clone();
            }
        }
    }

    pub fn cache_policy(&self) -> CachePolicy {
        *self.cache.read().expect("cache policy")
    }

    pub fn set_cache_policy(&self, policy: CachePolicy) {
        *self.cache.write().expect("cache policy") = policy;
    }

    pub fn config_version(&self) -> Option<String> {
        self.config_version.read().expect("config version").clone()
    }

    pub fn set_config_version(&self, version: Option<String>) {
        *self.config_version.write().expect("config version") = version;
    }

    pub fn sync_status(&self) -> SyncStatus {
        self.sync_status.read().expect("sync status").clone()
    }

    pub fn update_sync_status(&self, update: impl FnOnce(&mut SyncStatus)) {
        let mut status = self.sync_status.write().expect("sync status");
        update(&mut status);
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ProviderStatusView {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub configured: bool,
    pub priority: i64,
    pub monthly_limit: i64,
    pub warn_ratio: f64,
    pub block_ratio: f64,
    pub reset_timezone: String,
    pub month_key: String,
    pub remote_effective_used: i64,
    pub local_unflushed_chars: i64,
    pub unpersisted_debt_chars: i64,
    pub in_flight_reserved_chars: i64,
    pub block_limit: i64,
    pub status: String,
    pub avg_latency_ms: Option<u64>,
    pub cooldown_until: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UsageSummary {
    pub total_monthly_limit: i64,
    pub total_remote_effective_used: i64,
    pub total_local_unflushed_chars: i64,
    pub total_unpersisted_debt_chars: i64,
    pub total_in_flight_reserved_chars: i64,
    pub providers: Vec<ProviderStatusView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RuntimeStatus {
    pub running: bool,
    pub listen_addr: Option<String>,
    pub port: u16,
    pub client_id: String,
    pub arm_base_url: String,
    pub sync_configured: bool,
    pub local_api_key_required: bool,
    pub routing_mode: RoutingMode,
    pub cache_enabled: bool,
    pub cache_ttl_days: u32,
    pub autostart: bool,
    pub sync_interval_secs: u64,
    pub started_at: String,
    pub uptime_secs: i64,
    pub config_version: Option<String>,
    pub sync: SyncStatus,
    pub provider_count: usize,
    pub pending_batches: i64,
    pub pending_chars: i64,
    pub cache: CacheStats,
}

/// Shared state passed to Axum handlers.
pub struct AppState {
    pub config: RwLock<LocalConfig>,
    pub db: Db,
    pub shared: Arc<RuntimeShared>,
    pub orchestrator: Orchestrator,
    pub sync: SyncClient,
    pub transport: Arc<dyn Transport>,
    pub started_at: DateTime<Utc>,
}

impl AppState {
    pub fn new(config: LocalConfig, db: Db, transport: Arc<dyn Transport>) -> Arc<Self> {
        let cache = CachePolicy {
            enabled: config.cache_enabled,
            ttl_days: config.cache_ttl_days,
        };
        let shared = Arc::new(RuntimeShared::new(cache));
        if let Ok(Some((config_json, revision))) = db.deeplx_state_get() {
            match serde_json::from_str::<DeepLxConfig>(&config_json) {
                Ok(config) => {
                    if let Err(error) = shared.deeplx.apply_config(config, revision) {
                        tracing::warn!(%error, "ignored invalid locally cached DeepLX config");
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "ignored malformed locally cached DeepLX config");
                }
            }
        }
        let sync = SyncClient::new(db.clone(), shared.clone());
        sync.update_endpoint(
            &config.arm_base_url,
            &config.edge_sync_token,
            &config.client_id,
        );
        let orchestrator = Orchestrator::new(db.clone(), shared.clone(), transport.clone());
        Arc::new(Self {
            config: RwLock::new(config),
            db,
            shared,
            orchestrator,
            sync,
            transport,
            started_at: Utc::now(),
        })
    }

    pub fn config(&self) -> LocalConfig {
        self.config.read().expect("config").clone()
    }

    pub fn apply_config(&self, config: &LocalConfig) {
        *self.config.write().expect("config") = config.clone();
        self.shared.set_cache_policy(CachePolicy {
            enabled: config.cache_enabled,
            ttl_days: config.cache_ttl_days,
        });
        self.sync.update_endpoint(
            &config.arm_base_url,
            &config.edge_sync_token,
            &config.client_id,
        );
    }

    pub fn providers_view(&self) -> Vec<ProviderStatusView> {
        let now = Utc::now();
        self.shared
            .providers()
            .into_iter()
            .map(|provider| {
                let month_key = db::month_key(&provider.reset_timezone, now);
                let remote = provider.effective_used_for(&month_key);
                let local = self
                    .db
                    .pending_usage_unflushed_chars(&provider.id, &month_key)
                    .unwrap_or(0);
                let debt = self.shared.unpersisted_debt_chars(&provider.id, &month_key);
                let in_flight = self.orchestrator.in_flight_chars(&provider.id, &month_key);
                let block_limit = provider.block_limit();
                let warn_limit = provider.warn_limit();
                let used = remote + local + debt + in_flight;
                let status = if block_limit > 0 && used >= block_limit {
                    "blocked"
                } else if warn_limit > 0 && used >= warn_limit {
                    "warn"
                } else {
                    "normal"
                };
                ProviderStatusView {
                    id: provider.id.clone(),
                    name: provider.name.clone(),
                    enabled: provider.enabled,
                    configured: provider.configured(),
                    priority: provider.priority,
                    monthly_limit: provider.monthly_limit,
                    warn_ratio: provider.warn_ratio,
                    block_ratio: provider.block_ratio,
                    reset_timezone: provider.reset_timezone.clone(),
                    month_key,
                    remote_effective_used: remote,
                    local_unflushed_chars: local,
                    unpersisted_debt_chars: debt,
                    in_flight_reserved_chars: in_flight,
                    block_limit,
                    status: status.to_string(),
                    avg_latency_ms: self.orchestrator.avg_latency_ms(&provider.id),
                    cooldown_until: self.orchestrator.cooldown_until(&provider.id).map(db::iso),
                }
            })
            .collect()
    }

    pub fn usage_summary(&self) -> UsageSummary {
        let providers = self.providers_view();
        UsageSummary {
            total_monthly_limit: providers.iter().map(|item| item.monthly_limit).sum(),
            total_remote_effective_used: providers
                .iter()
                .map(|item| item.remote_effective_used)
                .sum(),
            total_local_unflushed_chars: providers
                .iter()
                .map(|item| item.local_unflushed_chars)
                .sum(),
            // Report the complete retained-debt map, not just the current
            // month's view of providers that are still configured. Debt for a
            // removed provider or a rolled-over month still blocks admissions.
            total_unpersisted_debt_chars: self.shared.unpersisted_debt_total(),
            total_in_flight_reserved_chars: providers
                .iter()
                .map(|item| item.in_flight_reserved_chars)
                .sum(),
            providers,
        }
    }

    pub fn runtime_status(
        &self,
        running: bool,
        listen_addr: Option<String>,
        port: u16,
    ) -> RuntimeStatus {
        let config = self.config();
        let (pending_batches, pending_chars) = self.db.pending_usage_totals().unwrap_or((0, 0));
        RuntimeStatus {
            running,
            listen_addr,
            port,
            client_id: config.client_id,
            arm_base_url: config.arm_base_url,
            sync_configured: self.sync.configured(),
            local_api_key_required: config.local_api_key.is_some(),
            routing_mode: config.routing_mode,
            cache_enabled: config.cache_enabled,
            cache_ttl_days: config.cache_ttl_days,
            autostart: config.autostart,
            sync_interval_secs: config.sync_interval_secs,
            started_at: db::iso(self.started_at),
            uptime_secs: (Utc::now() - self.started_at).num_seconds().max(0),
            config_version: self.shared.config_version(),
            sync: self.sync.status(),
            provider_count: self.shared.providers().len(),
            pending_batches,
            pending_chars,
            cache: self.db.cache_stats().unwrap_or(CacheStats {
                entries: 0,
                total_hits: 0,
                saved_chars: 0,
            }),
        }
    }
}

struct SyncTaskHandle {
    shutdown: Option<oneshot::Sender<()>>,
    join: JoinHandle<()>,
}

/// Tauri-facing runtime facade.
pub struct ProxyRuntime {
    state: Arc<AppState>,
    store: ConfigStore,
    data_dir: PathBuf,
    server: Mutex<Option<ServerHandle>>,
    sync_task: Mutex<Option<SyncTaskHandle>>,
}

impl ProxyRuntime {
    pub fn new(data_dir: impl AsRef<Path>) -> Result<Self, CoreError> {
        let transport =
            ReqwestTransport::new().map_err(|error| CoreError::Transport(error.to_string()))?;
        Self::with_transport(data_dir, Arc::new(transport))
    }

    pub fn with_transport(
        data_dir: impl AsRef<Path>,
        transport: Arc<dyn Transport>,
    ) -> Result<Self, CoreError> {
        let data_dir = data_dir.as_ref().to_path_buf();
        config::create_private_dir(&data_dir)?;
        let store = ConfigStore::new(&data_dir);
        let config = store.load_or_create()?;
        let db = Db::open(data_dir.join("translateroute.db"))?;
        let state = AppState::new(config, db, transport);
        Ok(Self {
            state,
            store,
            data_dir,
            server: Mutex::new(None),
            sync_task: Mutex::new(None),
        })
    }

    pub fn state(&self) -> Arc<AppState> {
        self.state.clone()
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn config(&self) -> LocalConfig {
        self.state.config()
    }

    pub async fn start(&self) -> Result<RuntimeStatus, CoreError> {
        {
            let server = self.server.lock().expect("server");
            if let Some(handle) = server.as_ref() {
                let addr = handle.local_addr().to_string();
                let port = handle.local_addr().port();
                drop(server);
                return Ok(self.state.runtime_status(true, Some(addr), port));
            }
        }
        let config = self.state.config();
        let handle = start_server(self.state.clone(), config.listen_port)
            .await
            .map_err(|error| CoreError::Server(error.to_string()))?;
        let port = handle.local_addr().port();
        let addr = handle.local_addr().to_string();
        *self.server.lock().expect("server") = Some(handle);

        if self.state.sync.configured() {
            let (shutdown, receiver) = oneshot::channel();
            let client = self.state.sync.clone();
            let interval = Duration::from_secs(config.sync_interval_secs.max(1));
            let join = tokio::spawn(async move {
                client.run_periodic(interval, receiver).await;
            });
            *self.sync_task.lock().expect("sync task") = Some(SyncTaskHandle {
                shutdown: Some(shutdown),
                join,
            });
        }
        Ok(self.state.runtime_status(true, Some(addr), port))
    }

    pub async fn stop(&self) {
        let server = { self.server.lock().expect("server").take() };
        if let Some(handle) = server {
            handle.stop().await;
        }
        let task = { self.sync_task.lock().expect("sync task").take() };
        if let Some(mut task) = task {
            if let Some(sender) = task.shutdown.take() {
                let _ = sender.send(());
            }
            let _ = tokio::time::timeout(Duration::from_secs(5), task.join).await;
        }
    }

    pub async fn restart(&self) -> Result<RuntimeStatus, CoreError> {
        self.stop().await;
        self.start().await
    }

    pub fn status(&self) -> RuntimeStatus {
        let server = self.server.lock().expect("server");
        match server.as_ref() {
            Some(handle) => {
                let addr = handle.local_addr();
                self.state
                    .runtime_status(true, Some(addr.to_string()), addr.port())
            }
            None => {
                let config = self.state.config();
                self.state.runtime_status(false, None, config.listen_port)
            }
        }
    }

    pub fn providers(&self) -> Vec<ProviderStatusView> {
        self.state.providers_view()
    }

    pub fn usage(&self) -> UsageSummary {
        self.state.usage_summary()
    }

    pub fn logs(&self, limit: usize) -> Result<Vec<EventLog>, CoreError> {
        Ok(self.state.db.recent_logs(limit)?)
    }

    pub fn clear_cache(&self) -> Result<usize, CoreError> {
        Ok(self.state.db.cache_clear()?)
    }

    pub fn purge_expired_cache(&self) -> Result<usize, CoreError> {
        let config = self.state.config();
        Ok(self
            .state
            .db
            .cache_purge_expired(config.cache_ttl_days, Utc::now())?)
    }

    pub async fn sync_now(&self) -> Result<SyncOutcome, CoreError> {
        self.state
            .sync
            .sync_once()
            .await
            .map_err(|error| CoreError::Server(error.to_string()))
    }

    pub async fn update_config(&self, config: LocalConfig) -> Result<RuntimeStatus, CoreError> {
        let previous = self.state.config();
        // `client_id` is this installation's identity for idempotent batch
        // submission. Changing it between retries would let the same batch be
        // counted twice, so caller mutations are always ignored.
        let mut candidate = config;
        candidate.client_id = previous.client_id.clone();
        let normalized = candidate.normalized()?;
        self.store.save(&normalized)?;
        self.state.apply_config(&normalized);
        let running = self.server.lock().expect("server").is_some();
        let sync_changed = normalized.arm_base_url != previous.arm_base_url
            || normalized.edge_sync_token != previous.edge_sync_token
            || normalized.sync_interval_secs != previous.sync_interval_secs;
        if running && (normalized.listen_port != previous.listen_port || sync_changed) {
            return self.restart().await;
        }
        Ok(self.status())
    }

    pub fn deeplx_status(&self) -> DeepLxStatusView {
        self.state.shared.deeplx.status()
    }

    pub async fn test_deeplx(
        &self,
        text: &str,
        source_lang: &str,
        target_lang: &str,
    ) -> Result<DeepLxTranslation, DeepLxError> {
        self.state.shared.deeplx.translate_text(text, source_lang, target_lang).await
    }

    pub async fn translate_quick(
        &self,
        text: &str,
        target_lang: &str,
        model: Option<&str>,
    ) -> Result<TranslationResult, TranslationError> {
        let config = self.state.config();
        let model = model.unwrap_or_else(|| config.routing_mode.as_str());
        self.state
            .orchestrator
            .translate_quick(text, target_lang, model)
            .await
    }
}

/// Convenience for embedding tests that need a local-only runtime.
pub fn default_data_dir() -> PathBuf {
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".translateroute")
}

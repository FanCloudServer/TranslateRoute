//! ARM edge-sync client: bootstrap configuration and idempotent usage flush.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{oneshot, Mutex as AsyncMutex};
use url::Url;

use crate::db::Db;
use crate::deeplx::DeepLxConfig;
use crate::providers::{ProviderSnapshot, ProviderUsage};
use crate::RuntimeShared;

pub const MAX_BATCH_ITEMS: usize = 100;
pub const MAX_BATCHES_PER_SYNC: usize = 20;

#[derive(Debug, Error, Clone)]
pub enum SyncError {
    #[error("ARM sync is not configured (address or token is empty)")]
    NotConfigured,
    #[error("sync request timed out")]
    Timeout,
    #[error("sync network error")]
    Network,
    #[error("sync HTTP {status} ({code})")]
    Status { status: u16, code: String },
    #[error("sync response was not valid JSON")]
    InvalidResponse,
    #[error("sync response was inconsistent: {0}")]
    InvalidPayload(String),
    #[error("sync local storage error: {0}")]
    Database(String),
    /// The configured endpoint (base URL or token) changed while the request
    /// was in flight. The response belongs to a superseded endpoint and must
    /// not be applied to the runtime.
    #[error("sync endpoint changed while the request was in flight")]
    Superseded,
}

impl SyncError {
    pub fn code(&self) -> &str {
        match self {
            Self::NotConfigured => "sync_not_configured",
            Self::Timeout => "sync_timeout",
            Self::Network => "sync_network_error",
            Self::Status { .. } => "sync_http_error",
            Self::InvalidResponse => "sync_invalid_response",
            Self::InvalidPayload(_) => "sync_invalid_payload",
            Self::Database(_) => "sync_database_error",
            Self::Superseded => "sync_superseded",
        }
    }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct SyncStatus {
    pub last_bootstrap_at: Option<String>,
    pub last_usage_flush_at: Option<String>,
    pub config_version: Option<String>,
    pub last_error: Option<String>,
    pub pending_batches: i64,
    pub pending_chars: i64,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct SyncOutcome {
    pub config_changed: bool,
    pub not_modified: bool,
    pub provider_count: usize,
    pub flushed_batches: usize,
    pub flushed_items: usize,
    pub flushed_chars: i64,
    pub duplicate: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bootstrap_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BootstrapResult {
    pub changed: bool,
    pub not_modified: bool,
    pub provider_count: usize,
    pub config_version: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FlushResult {
    pub batches: usize,
    pub items: usize,
    pub chars: i64,
    pub duplicate: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BootstrapResponse {
    #[serde(default)]
    pub config_version: Option<String>,
    #[serde(default)]
    pub server_time: Option<String>,
    #[serde(default)]
    pub providers: Vec<ProviderSnapshot>,
    #[serde(default)]
    pub deeplx: Option<DeepLxConfig>,
    #[serde(default)]
    pub deeplx_revision: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProviderUsageSnapshot {
    #[serde(default)]
    pub provider_id: String,
    #[serde(default)]
    pub month_key: String,
    #[serde(default)]
    pub effective_used: i64,
    #[serde(default)]
    pub status: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UsageResponse {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub duplicate: bool,
    #[serde(default)]
    pub accepted_chars: i64,
    #[serde(default)]
    pub usage: Vec<ProviderUsageSnapshot>,
}

#[derive(Clone, Default)]
struct SyncEndpoint {
    base_url: String,
    token: String,
    client_id: String,
}

impl fmt::Debug for SyncEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print the bearer token. Strip URL credentials, query, and
        // fragment too: a user could paste a URL with a token parameter.
        let safe_base_url = Url::parse(&self.base_url)
            .map(|mut url| {
                let _ = url.set_username("");
                let _ = url.set_password(None);
                url.set_query(None);
                url.set_fragment(None);
                url.to_string()
            })
            .unwrap_or_else(|_| "[invalid url redacted]".to_string());
        f.debug_struct("SyncEndpoint")
            .field("base_url", &safe_base_url)
            .field(
                "token",
                &if self.token.is_empty() {
                    ""
                } else {
                    "[REDACTED]"
                },
            )
            .field("client_id", &self.client_id)
            .finish()
    }
}

impl SyncEndpoint {
    fn configured(&self) -> bool {
        !self.base_url.is_empty() && !self.token.is_empty() && !self.client_id.is_empty()
    }

    fn url(&self, path: &str) -> String {
        format!(
            "{}{}",
            self.base_url.trim_end_matches('/'),
            if path.starts_with('/') {
                path.to_string()
            } else {
                format!("/{path}")
            }
        )
    }
}

struct SyncInner {
    db: Db,
    shared: Arc<RuntimeShared>,
    http: reqwest::Client,
    endpoint: RwLock<SyncEndpoint>,
    etag: RwLock<Option<String>>,
    /// Serializes every sync operation so overlapping calls cannot apply
    /// bootstrap or usage responses out of order.
    sync_op_lock: AsyncMutex<()>,
    /// Incremented whenever the base URL or sync token changes. A sync
    /// response is only applied when the generation still matches the one
    /// captured when the operation started.
    endpoint_generation: AtomicU64,
}

#[derive(Clone)]
pub struct SyncClient {
    inner: Arc<SyncInner>,
}

impl fmt::Debug for SyncClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyncClient")
            .field("configured", &self.configured())
            .finish_non_exhaustive()
    }
}

impl SyncClient {
    pub fn new(db: Db, shared: Arc<RuntimeShared>) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            // Never follow redirects: a 3xx could downgrade HTTPS to HTTP or
            // replay the Bearer token to a different host.
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("TranslateRoute/0.1")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            inner: Arc::new(SyncInner {
                db,
                shared,
                http,
                endpoint: RwLock::new(SyncEndpoint::default()),
                etag: RwLock::new(None),
                sync_op_lock: AsyncMutex::new(()),
                endpoint_generation: AtomicU64::new(0),
            }),
        }
    }

    pub fn update_endpoint(&self, base_url: &str, token: &str, client_id: &str) {
        // Coordinate with admission/bootstrap application: a generation bump
        // must not land between a sync operation's generation check and its
        // runtime mutation.
        let _accounting = self.inner.shared.accounting_guard();
        let endpoint = SyncEndpoint {
            base_url: base_url.trim().trim_end_matches('/').to_string(),
            token: token.trim().to_string(),
            client_id: client_id.trim().to_string(),
        };
        let (changed, endpoint_changed) = {
            let current = self.inner.endpoint.read().expect("sync endpoint");
            (
                current.base_url != endpoint.base_url
                    || current.token != endpoint.token
                    || current.client_id != endpoint.client_id,
                // A changed `client_id` is part of the submission identity:
                // an in-flight batch must be discarded rather than applied
                // under the new identity.
                current.base_url != endpoint.base_url
                    || current.token != endpoint.token
                    || current.client_id != endpoint.client_id,
            )
        };
        *self.inner.endpoint.write().expect("sync endpoint") = endpoint;
        if endpoint_changed {
            self.inner
                .endpoint_generation
                .fetch_add(1, Ordering::SeqCst);
        }
        if changed {
            *self.inner.etag.write().expect("sync etag") = None;
        }
    }

    fn endpoint_generation(&self) -> u64 {
        self.inner.endpoint_generation.load(Ordering::SeqCst)
    }

    pub fn configured(&self) -> bool {
        self.inner
            .endpoint
            .read()
            .expect("sync endpoint")
            .configured()
    }

    pub fn status(&self) -> SyncStatus {
        let mut status = self.inner.shared.sync_status();
        if let Ok((batches, chars)) = self.inner.db.pending_usage_totals() {
            status.pending_batches = batches;
            status.pending_chars = chars;
        }
        status
    }

    fn endpoint(&self) -> Result<SyncEndpoint, SyncError> {
        let endpoint = self.inner.endpoint.read().expect("sync endpoint").clone();
        if !endpoint.configured() {
            return Err(SyncError::NotConfigured);
        }
        Ok(endpoint)
    }

    async fn response_json(
        &self,
        response: reqwest::Response,
    ) -> Result<serde_json::Value, SyncError> {
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let code = match status {
                401 => "invalid_sync_token".to_string(),
                403 => "edge_sync_disabled".to_string(),
                _ => format!("sync_http_{status}"),
            };
            return Err(SyncError::Status { status, code });
        }
        // Bodies are parsed but never stored in error messages.
        response
            .json::<serde_json::Value>()
            .await
            .map_err(|_| SyncError::InvalidResponse)
    }

    pub async fn bootstrap(&self) -> Result<BootstrapResult, SyncError> {
        let _op = self.inner.sync_op_lock.lock().await;
        self.bootstrap_locked().await
    }

    async fn bootstrap_locked(&self) -> Result<BootstrapResult, SyncError> {
        // Capture the generation before reading the endpoint: if the endpoint
        // changes at any point after this, the response is stale.
        let generation = self.endpoint_generation();
        let endpoint = self.endpoint()?;
        let mut request = self
            .inner
            .http
            .get(endpoint.url("/v1/sync/bootstrap"))
            .bearer_auth(&endpoint.token);
        if let Some(etag) = self.inner.etag.read().expect("sync etag").clone() {
            request = request.header(reqwest::header::IF_NONE_MATCH, etag);
        }
        let response = request.send().await.map_err(|error| {
            if error.is_timeout() {
                SyncError::Timeout
            } else {
                SyncError::Network
            }
        })?;
        if response.status().as_u16() == 304 {
            if self.endpoint_generation() != generation {
                return Err(SyncError::Superseded);
            }
            self.inner.shared.update_sync_status(|status| {
                status.last_bootstrap_at = Some(crate::db::iso(Utc::now()));
                status.last_error = None;
            });
            return Ok(BootstrapResult {
                changed: false,
                not_modified: true,
                provider_count: self.inner.shared.providers().len(),
                config_version: self.inner.shared.config_version(),
            });
        }

        let response_etag = response
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let payload = self.response_json(response).await?;
        let bootstrap: BootstrapResponse =
            serde_json::from_value(payload).map_err(|_| SyncError::InvalidResponse)?;
        if bootstrap.providers.is_empty() {
            return Err(SyncError::InvalidPayload(
                "bootstrap contained no providers".to_string(),
            ));
        }
        if let Some(config) = bootstrap.deeplx.as_ref() {
            config.validate().map_err(SyncError::InvalidPayload)?;
            if bootstrap.deeplx_revision.unwrap_or(0) < 0 {
                return Err(SyncError::InvalidPayload(
                    "DeepLX revision must be non-negative".to_string(),
                ));
            }
        }

        let config_version = bootstrap.config_version.clone();
        // Local settings (`LocalConfig.cache_enabled` / `cache_ttl_days`) are
        // the single source of truth for the cache policy. Bootstrap must not
        // overwrite it, otherwise the UI and the orchestrator disagree.
        let etag = response_etag.or_else(|| {
            config_version
                .as_ref()
                .map(|version| format!("\"{version}\""))
        });
        {
            let _accounting = self.inner.shared.accounting_guard();
            if self.endpoint_generation() != generation {
                return Err(SyncError::Superseded);
            }
            self.inner
                .shared
                .replace_providers(bootstrap.providers.clone());
            if let Some(deeplx) = bootstrap.deeplx.clone() {
                let revision = bootstrap.deeplx_revision.unwrap_or(0);
                let encoded = serde_json::to_string(&deeplx)
                    .map_err(|_| SyncError::InvalidResponse)?;
                self.inner.db.deeplx_state_set(&encoded, revision)
                    .map_err(|error| SyncError::Database(error.to_string()))?;
                self.inner.shared.deeplx.apply_config(deeplx, revision)
                    .map_err(SyncError::InvalidPayload)?;
            }
            self.inner.shared.set_config_version(config_version.clone());
            *self.inner.etag.write().expect("sync etag") = etag;
        }
        let bootstrap_at = bootstrap
            .server_time
            .clone()
            .unwrap_or_else(|| crate::db::iso(Utc::now()));
        self.inner.shared.update_sync_status(|status| {
            status.last_bootstrap_at = Some(bootstrap_at);
            status.config_version = config_version.clone();
            status.last_error = None;
        });
        Ok(BootstrapResult {
            changed: true,
            not_modified: false,
            provider_count: bootstrap.providers.len(),
            config_version,
        })
    }

    pub async fn flush_usage(&self) -> Result<FlushResult, SyncError> {
        let _op = self.inner.sync_op_lock.lock().await;
        self.flush_usage_locked().await
    }

    async fn flush_usage_locked(&self) -> Result<FlushResult, SyncError> {
        // Retry any in-memory usage debt first; translations fail closed until
        // this succeeds, so a sync tick is a natural recovery point.
        self.try_flush_unpersisted_debt();
        let generation = self.endpoint_generation();
        let endpoint = self.endpoint()?;
        let mut batches = 0usize;
        let mut items = 0usize;
        let mut chars = 0i64;
        let mut duplicate = false;

        for _ in 0..MAX_BATCHES_PER_SYNC {
            if self.endpoint_generation() != generation {
                break;
            }
            let batch = self
                .inner
                .db
                .pending_usage_take_batch(MAX_BATCH_ITEMS)
                .map_err(|error| SyncError::Database(error.to_string()))?;
            let Some(batch) = batch else {
                break;
            };

            // Aggregate duplicate provider/month rows. The row set is still
            // bounded by MAX_BATCH_ITEMS, and the batch id covers all rows.
            let mut aggregated: std::collections::BTreeMap<(String, String), i64> =
                std::collections::BTreeMap::new();
            for item in &batch.items {
                *aggregated
                    .entry((item.provider_id.clone(), item.month_key.clone()))
                    .or_insert(0) += item.chars;
            }
            let items_payload: Vec<serde_json::Value> = aggregated
                .iter()
                .map(|((provider_id, month_key), chars)| {
                    serde_json::json!({
                        "provider_id": provider_id,
                        "month_key": month_key,
                        "chars": chars,
                    })
                })
                .collect();
            let body = serde_json::json!({
                "client_id": endpoint.client_id,
                "batch_id": batch.batch_id,
                "items": items_payload,
            });
            let response = self
                .inner
                .http
                .post(endpoint.url("/v1/sync/usage"))
                .bearer_auth(&endpoint.token)
                .json(&body)
                .send()
                .await
                .map_err(|error| {
                    if error.is_timeout() {
                        SyncError::Timeout
                    } else {
                        SyncError::Network
                    }
                })?;
            let payload = self.response_json(response).await?;
            let usage: UsageResponse =
                serde_json::from_value(payload).map_err(|_| SyncError::InvalidResponse)?;
            if !usage.ok {
                return Err(SyncError::InvalidPayload(
                    "usage endpoint did not acknowledge the batch".to_string(),
                ));
            }
            // The response is only valid for the endpoint generation that was
            // current when the request started. On a superseded endpoint the
            // snapshot is discarded and the batch rows stay queued (the batch
            // id makes a retry idempotent).
            {
                let _accounting = self.inner.shared.accounting_guard();
                if self.endpoint_generation() != generation {
                    return Err(SyncError::Superseded);
                }
                // Applying the new remote baseline and deleting the
                // acknowledged rows must be atomic with admission, otherwise
                // an admission could pair a pre-flush baseline with pending
                // rows that were already cleared.
                self.apply_usage_snapshots(&usage.usage);
                self.inner
                    .db
                    .pending_usage_delete_batch(&batch.batch_id)
                    .map_err(|error| SyncError::Database(error.to_string()))?;
            }
            batches += 1;
            items += batch.items.len();
            chars += batch.total_chars();
            duplicate |= usage.duplicate;
        }

        let now = crate::db::iso(Utc::now());
        self.inner.shared.update_sync_status(|status| {
            status.last_usage_flush_at = Some(now);
            status.last_error = None;
        });
        self.refresh_pending_status();
        Ok(FlushResult {
            batches,
            items,
            chars,
            duplicate,
        })
    }

    fn try_flush_unpersisted_debt(&self) {
        let _accounting = self.inner.shared.accounting_guard();
        self.inner.shared.flush_unpersisted_debt(&self.inner.db);
    }

    fn apply_usage_snapshots(&self, snapshots: &[ProviderUsageSnapshot]) {
        let updates: Vec<(String, ProviderUsage)> = snapshots
            .iter()
            .filter(|snapshot| !snapshot.provider_id.is_empty() && !snapshot.month_key.is_empty())
            .map(|snapshot| {
                (
                    snapshot.provider_id.clone(),
                    ProviderUsage {
                        effective_used: snapshot.effective_used.max(0),
                        month_key: snapshot.month_key.clone(),
                        status: snapshot
                            .status
                            .clone()
                            .unwrap_or_else(|| "normal".to_string()),
                    },
                )
            })
            .collect();
        self.inner.shared.apply_usage(&updates);
    }

    fn refresh_pending_status(&self) {
        if let Ok((batches, chars)) = self.inner.db.pending_usage_totals() {
            self.inner.shared.update_sync_status(|status| {
                status.pending_batches = batches;
                status.pending_chars = chars;
            });
        }
    }

    /// Run bootstrap followed by a usage flush. Partial failures are reported
    /// in the outcome instead of discarding a successful half of the work.
    pub async fn sync_once(&self) -> Result<SyncOutcome, SyncError> {
        if !self.configured() {
            return Err(SyncError::NotConfigured);
        }
        let _op = self.inner.sync_op_lock.lock().await;
        self.refresh_pending_status();
        let mut outcome = SyncOutcome::default();
        match self.bootstrap_locked().await {
            Ok(result) => {
                outcome.config_changed = result.changed;
                outcome.not_modified = result.not_modified;
                outcome.provider_count = result.provider_count;
            }
            // Endpoint superseded: not an error, the next tick uses the new
            // endpoint. Nothing was mutated by the stale response.
            Err(SyncError::Superseded) => {}
            Err(error) => {
                let message = error.to_string();
                outcome.bootstrap_error = Some(message.clone());
                self.inner.shared.update_sync_status(|status| {
                    status.last_error = Some(message);
                });
            }
        }
        match self.flush_usage_locked().await {
            Ok(result) => {
                outcome.flushed_batches = result.batches;
                outcome.flushed_items = result.items;
                outcome.flushed_chars = result.chars;
                outcome.duplicate = result.duplicate;
            }
            Err(SyncError::Superseded) => {}
            Err(error) => {
                let message = error.to_string();
                outcome.usage_error = Some(message.clone());
                self.inner.shared.update_sync_status(|status| {
                    status.last_error = Some(message);
                });
            }
        }
        if let Some(error) = outcome
            .bootstrap_error
            .clone()
            .or_else(|| outcome.usage_error.clone())
        {
            self.inner.shared.update_sync_status(|status| {
                status.last_error = Some(error);
            });
        }
        self.refresh_pending_status();
        Ok(outcome)
    }

    /// Background loop used by `ProxyRuntime`. Runs until the shutdown sender
    /// fires; every iteration is independent and never blocks translations.
    pub async fn run_periodic(self, interval: Duration, mut shutdown: oneshot::Receiver<()>) {
        let mut ticker = tokio::time::interval(interval.max(Duration::from_secs(1)));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    if self.configured() {
                        if let Err(error) = self.sync_once().await {
                            tracing::debug!(error = %error, "periodic sync skipped");
                        }
                    }
                }
                _ = &mut shutdown => break,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_endpoint_debug_redacts_token_and_url_secrets() {
        let endpoint = SyncEndpoint {
            base_url: "https://manage.example.test/translate-api?token=SECRET_QUERY_999"
                .to_string(),
            token: "SECRET_SYNC_TOKEN_999".to_string(),
            client_id: "desktop-test1234".to_string(),
        };
        let rendered = format!("{endpoint:?}");
        assert!(!rendered.contains("SECRET_SYNC_TOKEN_999"));
        assert!(!rendered.contains("SECRET_QUERY_999"));
        assert!(rendered.contains("[REDACTED]"));
        assert!(rendered.contains("manage.example.test"));

        let empty = SyncEndpoint {
            base_url: String::new(),
            token: String::new(),
            client_id: String::new(),
        };
        assert!(!format!("{empty:?}").contains("REDACTED"));
    }
}

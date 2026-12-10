//! Provider routing, cooldowns, EWMA latency scoring, and the local
//! pre-deduction hard circuit breaker.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use thiserror::Error;
use tokio::time::Instant;

use crate::db::Db;
use crate::lang::{normalize_language, provider_language_code};
use crate::providers::{
    reservation_units, translate as call_provider, ProviderError, ProviderKind, ProviderSnapshot,
    TranslateRequest, Transport,
};
use crate::{CachePolicy, RuntimeShared};

pub const DEFAULT_COOLDOWN: Duration = Duration::from_secs(30);
pub const DEFAULT_TOTAL_TIMEOUT: Duration = Duration::from_secs(55);
pub const DEFAULT_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(20);

pub type ClockFn = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

#[derive(Debug, Clone, Error)]
#[error("{message}")]
pub struct TranslationError {
    pub status: u16,
    pub code: String,
    pub message: String,
    pub retryable: bool,
    pub details: Option<Value>,
}

impl TranslationError {
    pub fn new(
        status: u16,
        code: impl Into<String>,
        message: impl Into<String>,
        retryable: bool,
        details: Option<Value>,
    ) -> Self {
        Self {
            status,
            code: code.into(),
            message: message.into(),
            retryable,
            details,
        }
    }

    fn from_provider(error: ProviderError) -> Self {
        let details = error.details();
        Self {
            // Match the reference proxy: provider failures surface as 502.
            status: 502,
            code: error.code,
            message: error.message,
            retryable: error.retryable,
            details: Some(details),
        }
    }

    fn quota_exceeded(snapshot: &ProviderSnapshot, quota: &QuotaSnapshot) -> Self {
        Self::new(
            429,
            "quota_exceeded",
            format!("Monthly quota exhausted for provider {}", snapshot.id),
            false,
            Some(json!({
                "provider_id": snapshot.id,
                "month_key": quota.month_key,
                "remote_effective_used": quota.remote_effective_used,
                "local_unflushed_chars": quota.local_unflushed_chars,
                "unpersisted_debt_chars": quota.unpersisted_debt_chars,
                "in_flight_reserved_chars": quota.in_flight_reserved_chars,
                "request_units": quota.request_units,
                "block_limit": quota.block_limit,
            })),
        )
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Attempt {
    pub provider_id: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub retryable: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct TranslationResult {
    pub translated_text: String,
    pub cached: bool,
    pub provider_id: Option<String>,
    pub model: String,
    pub target_lang: String,
    pub target_language: String,
    pub chars: i64,
    pub billed_chars: i64,
    pub attempts: Vec<Attempt>,
}

#[derive(Debug, Clone, Serialize)]
pub struct QuotaSnapshot {
    pub month_key: String,
    pub remote_effective_used: i64,
    pub local_unflushed_chars: i64,
    pub unpersisted_debt_chars: i64,
    pub in_flight_reserved_chars: i64,
    /// Conservative billing units reserved for this request (UTF-16 code
    /// units for Azure, Unicode scalar values for Volcengine/Aliyun).
    pub request_units: i64,
    pub block_limit: i64,
}

#[derive(Debug, Clone)]
struct Reservation {
    provider_id: String,
    month_key: String,
    reserved: i64,
}

#[derive(Clone)]
pub struct OrchestratorOptions {
    pub cooldown: Duration,
    pub total_timeout: Duration,
    pub attempt_timeout: Duration,
    pub clock: Option<ClockFn>,
}

impl Default for OrchestratorOptions {
    fn default() -> Self {
        Self {
            cooldown: DEFAULT_COOLDOWN,
            total_timeout: DEFAULT_TOTAL_TIMEOUT,
            attempt_timeout: DEFAULT_ATTEMPT_TIMEOUT,
            clock: None,
        }
    }
}

#[derive(Clone)]
pub struct Orchestrator {
    db: Db,
    shared: Arc<RuntimeShared>,
    transport: Arc<dyn Transport>,
    clock: ClockFn,
    cooldowns: Arc<Mutex<HashMap<String, DateTime<Utc>>>>,
    latencies: Arc<Mutex<HashMap<String, u64>>>,
    in_flight: Arc<Mutex<HashMap<(String, String), i64>>>,
    fast_counter: Arc<AtomicU64>,
    cooldown: Duration,
    total_timeout: Duration,
    attempt_timeout: Duration,
}

impl Orchestrator {
    pub fn new(db: Db, shared: Arc<RuntimeShared>, transport: Arc<dyn Transport>) -> Self {
        Self::with_options(db, shared, transport, OrchestratorOptions::default())
    }

    pub fn with_options(
        db: Db,
        shared: Arc<RuntimeShared>,
        transport: Arc<dyn Transport>,
        options: OrchestratorOptions,
    ) -> Self {
        Self {
            db,
            shared,
            transport,
            clock: options.clock.unwrap_or_else(|| Arc::new(Utc::now)),
            cooldowns: Arc::new(Mutex::new(HashMap::new())),
            latencies: Arc::new(Mutex::new(HashMap::new())),
            in_flight: Arc::new(Mutex::new(HashMap::new())),
            fast_counter: Arc::new(AtomicU64::new(0)),
            cooldown: options.cooldown,
            total_timeout: options.total_timeout,
            attempt_timeout: options.attempt_timeout,
        }
    }

    pub fn now(&self) -> DateTime<Utc> {
        (self.clock)()
    }

    pub fn shared(&self) -> &Arc<RuntimeShared> {
        &self.shared
    }

    pub fn db(&self) -> &Db {
        &self.db
    }

    // ------------------------------------------------------------------
    // Latency EWMA
    // ------------------------------------------------------------------

    pub fn record_latency(&self, provider_id: &str, latency_ms: u64) -> u64 {
        let clamped = latency_ms.max(1);
        let mut latencies = self.latencies.lock().expect("latencies");
        let next = match latencies.get(provider_id) {
            Some(previous) => ((*previous as f64) * 0.7 + (clamped as f64) * 0.3).round() as u64,
            None => clamped,
        };
        latencies.insert(provider_id.to_string(), next.max(1));
        next.max(1)
    }

    pub fn avg_latency_ms(&self, provider_id: &str) -> Option<u64> {
        self.latencies
            .lock()
            .expect("latencies")
            .get(provider_id)
            .copied()
    }

    fn penalize_latency(&self, provider_id: &str) {
        let mut latencies = self.latencies.lock().expect("latencies");
        let next = latencies.get(provider_id).copied().unwrap_or(600).max(3000);
        latencies.insert(provider_id.to_string(), next);
    }

    // ------------------------------------------------------------------
    // Cooldowns
    // ------------------------------------------------------------------

    pub fn cooldown_until(&self, provider_id: &str) -> Option<DateTime<Utc>> {
        let now = self.now();
        let mut cooldowns = self.cooldowns.lock().expect("cooldowns");
        match cooldowns.get(provider_id).copied() {
            Some(until) if until > now => Some(until),
            Some(_) => {
                cooldowns.remove(provider_id);
                None
            }
            None => None,
        }
    }

    pub fn is_cooling_down(&self, provider_id: &str) -> bool {
        self.cooldown_until(provider_id).is_some()
    }

    pub fn set_cooldown(&self, provider_id: &str) {
        let until = self.now()
            + chrono::Duration::from_std(self.cooldown)
                .unwrap_or_else(|_| chrono::Duration::zero());
        self.cooldowns
            .lock()
            .expect("cooldowns")
            .insert(provider_id.to_string(), until);
    }

    pub fn clear_cooldown(&self, provider_id: &str) {
        self.cooldowns
            .lock()
            .expect("cooldowns")
            .remove(provider_id);
    }

    // ------------------------------------------------------------------
    // Quota pre-deduction
    // ------------------------------------------------------------------

    pub fn in_flight_chars(&self, provider_id: &str, month_key: &str) -> i64 {
        self.in_flight
            .lock()
            .expect("in-flight")
            .get(&(provider_id.to_string(), month_key.to_string()))
            .copied()
            .unwrap_or(0)
    }

    pub fn quota_snapshot(
        &self,
        provider: &ProviderSnapshot,
        request_units: i64,
    ) -> Result<QuotaSnapshot, TranslationError> {
        // Prefer the current snapshot from `RuntimeShared` so the view never
        // pairs an old baseline with fresh local counters.
        let current = self
            .shared
            .provider(&provider.id)
            .unwrap_or_else(|| provider.clone());
        let month_key = crate::db::month_key(&current.reset_timezone, self.now());
        let remote_effective_used = current.effective_used_for(&month_key);
        let local_unflushed_chars = self
            .db
            .pending_usage_unflushed_chars(&current.id, &month_key)
            .map_err(|error| {
                TranslationError::new(
                    500,
                    "local_storage_error",
                    format!("Unable to read local usage queue: {error}"),
                    false,
                    None,
                )
            })?;
        let unpersisted_debt_chars = self.shared.unpersisted_debt_chars(&current.id, &month_key);
        let in_flight_reserved_chars = self.in_flight_chars(&current.id, &month_key);
        Ok(QuotaSnapshot {
            month_key,
            remote_effective_used,
            local_unflushed_chars,
            unpersisted_debt_chars,
            in_flight_reserved_chars,
            request_units,
            block_limit: current.block_limit(),
        })
    }

    /// Atomically admit a billable request.
    ///
    /// Everything that decides whether the request fits under the hard block
    /// limit happens under the shared accounting lock and against the *current*
    /// provider policy/usage snapshot, never the candidate clone captured
    /// before a concurrent sync flush.
    fn try_reserve(
        &self,
        provider: &ProviderSnapshot,
        request_units: i64,
    ) -> Result<(Option<(Reservation, ProviderSnapshot)>, QuotaSnapshot), TranslationError> {
        let _accounting = self.shared.accounting_guard();
        // Broke out of the last successful write? Retry first so a transient
        // SQLite failure does not permanently block the proxy. While debt
        // remains, refuse to admit new billable calls (fail closed).
        self.shared.flush_unpersisted_debt(&self.db);
        let debt_total = self.shared.unpersisted_debt_total();

        let current = self.shared.provider(&provider.id).ok_or_else(|| {
            TranslationError::new(
                503,
                "provider_not_available",
                format!("Provider is no longer configured: {}", provider.id),
                true,
                None,
            )
        })?;
        if !current.enabled {
            return Err(TranslationError::new(
                400,
                "provider_disabled",
                format!("Provider is disabled: {}", current.id),
                false,
                None,
            ));
        }

        let mut in_flight = self.in_flight.lock().expect("in-flight");
        let month_key = crate::db::month_key(&current.reset_timezone, self.now());
        let remote_effective_used = current.effective_used_for(&month_key);
        let local_unflushed_chars = self
            .db
            .pending_usage_unflushed_chars(&current.id, &month_key)
            .map_err(|error| {
                TranslationError::new(
                    500,
                    "local_storage_error",
                    format!("Unable to read local usage queue: {error}"),
                    false,
                    None,
                )
            })?;
        let unpersisted_debt_chars = self.shared.unpersisted_debt_chars(&current.id, &month_key);
        let key = (current.id.clone(), month_key.clone());
        let in_flight_reserved_chars = in_flight.get(&key).copied().unwrap_or(0);
        let quota = QuotaSnapshot {
            month_key: month_key.clone(),
            remote_effective_used,
            local_unflushed_chars,
            unpersisted_debt_chars,
            in_flight_reserved_chars,
            request_units,
            block_limit: current.block_limit(),
        };
        if debt_total > 0 {
            return Err(TranslationError::new(
                503,
                "usage_accounting_unavailable",
                "Billed usage is not yet durably persisted; refusing new billable requests",
                true,
                Some(json!({
                    "unpersisted_debt_chars": debt_total,
                })),
            ));
        }
        let total = quota.remote_effective_used
            + quota.local_unflushed_chars
            + quota.unpersisted_debt_chars
            + quota.in_flight_reserved_chars
            + request_units;
        if total > quota.block_limit {
            return Ok((None, quota));
        }
        in_flight.insert(key, in_flight_reserved_chars + request_units);
        Ok((
            Some((
                Reservation {
                    provider_id: current.id.clone(),
                    month_key,
                    reserved: request_units,
                },
                // Dispatch must use the snapshot that was admitted under the
                // accounting lock. The candidate captured by `candidates()`
                // may already be stale after a concurrent `replace_providers`
                // (for example a credential rotation).
                current,
            )),
            quota,
        ))
    }

    /// Release a reservation. The caller must hold the accounting lock.
    fn release_reservation_locked(&self, reservation: &Reservation) {
        let mut in_flight = self.in_flight.lock().expect("in-flight");
        let key = (
            reservation.provider_id.clone(),
            reservation.month_key.clone(),
        );
        let current = in_flight.get(&key).copied().unwrap_or(0);
        if current <= reservation.reserved {
            in_flight.remove(&key);
        } else {
            in_flight.insert(key, current - reservation.reserved);
        }
    }

    fn settle_success(&self, reservation: &Reservation, billed_chars: i64, now: DateTime<Utc>) {
        let _accounting = self.shared.accounting_guard();
        let billed_chars = billed_chars.max(0);
        if let Err(error) = self.db.pending_usage_insert(
            &reservation.provider_id,
            &reservation.month_key,
            billed_chars,
            now,
        ) {
            // The translation already succeeded and has been billed upstream.
            // Keep the chars in memory so they are retried; admissions fail
            // closed until the retry succeeds.
            let retained = self.shared.add_unpersisted_debt(
                &reservation.provider_id,
                &reservation.month_key,
                billed_chars,
            );
            self.db.log_event_safe(
                "ERROR",
                Some(&reservation.provider_id),
                &format!(
                    "Failed to persist pending usage; retained {retained} chars in memory: {error}"
                ),
                None,
                now,
            );
        }
        self.release_reservation_locked(reservation);
    }

    fn settle_failure(&self, reservation: &Reservation) {
        let _accounting = self.shared.accounting_guard();
        self.release_reservation_locked(reservation);
    }

    // ------------------------------------------------------------------
    // Candidate selection
    // ------------------------------------------------------------------

    fn cooling_error(&self, provider: &ProviderSnapshot) -> TranslationError {
        let until = self.cooldown_until(&provider.id);
        let retry_after = until
            .map(|until| {
                ((until - self.now()).num_milliseconds().max(0) as f64 / 1000.0).ceil() as i64
            })
            .unwrap_or(1)
            .max(1);
        TranslationError::new(
            503,
            "provider_cooldown",
            format!(
                "Provider is cooling down after a retryable error: {}",
                provider.id
            ),
            true,
            Some(json!({
                "provider_id": provider.id,
                "retry_after_seconds": retry_after,
            })),
        )
    }

    fn candidates(&self, model: &str) -> Result<Vec<ProviderSnapshot>, TranslationError> {
        let requested = if model.trim().is_empty() {
            "auto"
        } else {
            model.trim()
        };
        let providers = self.shared.providers();
        if requested != "auto" && requested != "fast" {
            let provider = providers.iter().find(|item| item.id == requested);
            let Some(provider) = provider else {
                return Err(TranslationError::new(
                    400,
                    "model_not_found",
                    format!("Unknown model/provider: {requested}"),
                    false,
                    None,
                ));
            };
            if !provider.enabled {
                return Err(TranslationError::new(
                    400,
                    "provider_disabled",
                    format!("Provider is disabled: {requested}"),
                    false,
                    None,
                ));
            }
            if !provider.configured() {
                return Err(TranslationError::new(
                    503,
                    "provider_not_configured",
                    format!("Provider is not configured: {requested}"),
                    false,
                    None,
                ));
            }
            if self.is_cooling_down(&provider.id) {
                return Err(self.cooling_error(provider));
            }
            return Ok(vec![provider.clone()]);
        }

        let mut eligible: Vec<ProviderSnapshot> = providers
            .into_iter()
            .filter(|provider| provider.enabled && provider.configured())
            .collect();
        if requested == "fast" {
            eligible.sort_by(|left, right| {
                let left_latency = self.avg_latency_ms(&left.id).unwrap_or(600);
                let right_latency = self.avg_latency_ms(&right.id).unwrap_or(600);
                left_latency
                    .cmp(&right_latency)
                    .then(left.priority.cmp(&right.priority))
                    .then(left.id.cmp(&right.id))
            });
        } else {
            eligible.sort_by(|left, right| {
                left.priority
                    .cmp(&right.priority)
                    .then(left.id.cmp(&right.id))
            });
        }

        let mut available: Vec<ProviderSnapshot> = eligible
            .iter()
            .filter(|provider| !self.is_cooling_down(&provider.id))
            .cloned()
            .collect();
        if eligible.is_empty() {
            return Err(TranslationError::new(
                503,
                "no_provider_available",
                "No translation provider is enabled and configured",
                false,
                None,
            ));
        }
        if available.is_empty() {
            let items: Vec<Value> = eligible
                .iter()
                .map(|provider| {
                    let retry_after = self
                        .cooldown_until(&provider.id)
                        .map(|until| {
                            ((until - self.now()).num_milliseconds().max(0) as f64 / 1000.0).ceil()
                                as i64
                        })
                        .unwrap_or(1)
                        .max(1);
                    json!({
                        "provider_id": provider.id,
                        "retry_after_seconds": retry_after,
                    })
                })
                .collect();
            return Err(TranslationError::new(
                503,
                "all_providers_cooldown",
                "All configured providers are cooling down",
                true,
                Some(json!({ "providers": items })),
            ));
        }

        if requested == "fast" && available.len() > 1 {
            let tick = self.fast_counter.fetch_add(1, Ordering::Relaxed);
            // Deterministic exploration: every fifth fast request probes an
            // unmeasured provider, or else the slowest candidate.
            if tick % 5 == 4 {
                let unmeasured = available
                    .iter()
                    .position(|provider| self.avg_latency_ms(&provider.id).is_none());
                let index = unmeasured.unwrap_or(available.len() - 1);
                if index != 0 {
                    let probe = available.remove(index);
                    available.insert(0, probe);
                }
            }
        }
        Ok(available)
    }

    // ------------------------------------------------------------------
    // Translation
    // ------------------------------------------------------------------

    #[allow(clippy::too_many_lines)]
    pub async fn translate(
        &self,
        model: &str,
        target_lang: &str,
        origin_text: &str,
        bypass_cache: bool,
    ) -> Result<TranslationResult, TranslationError> {
        if origin_text.trim().is_empty() {
            return Err(TranslationError::new(
                400,
                "empty_source_text",
                "Text to translate is required",
                false,
                None,
            ));
        }
        let language = normalize_language(target_lang).ok_or_else(|| {
            TranslationError::new(
                400,
                "unsupported_language",
                format!("Unsupported target language: {target_lang}"),
                false,
                None,
            )
        })?;
        let requested_model = if model.trim().is_empty() {
            "auto"
        } else {
            model.trim()
        };
        let chars = origin_text.chars().count() as i64;
        let policy = self.shared.cache_policy();
        let now = self.now();

        if policy.enabled && !bypass_cache {
            match self
                .db
                .cache_get(language.canonical, origin_text, policy.ttl_days, now)
            {
                Ok(Some(cached)) => {
                    return Ok(TranslationResult {
                        translated_text: cached,
                        cached: true,
                        provider_id: None,
                        model: requested_model.to_string(),
                        target_lang: language.canonical.to_string(),
                        target_language: language.label.to_string(),
                        chars,
                        billed_chars: 0,
                        attempts: Vec::new(),
                    });
                }
                Ok(None) => {}
                Err(error) => {
                    self.db.log_event_safe(
                        "WARN",
                        None,
                        &format!("Cache read failed: {error}"),
                        None,
                        now,
                    );
                }
            }
        }

        let candidates = self.candidates(requested_model)?;
        let deadline = Instant::now() + self.total_timeout;
        let mut attempts = Vec::new();
        let mut last_error: Option<TranslationError> = None;
        let is_dynamic = requested_model == "auto" || requested_model == "fast";

        for provider in candidates {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(TranslationError::new(
                    504,
                    "translation_timeout",
                    format!(
                        "Translation timed out after {}ms across providers",
                        self.total_timeout.as_millis()
                    ),
                    true,
                    Some(json!({
                        "total_timeout_ms": self.total_timeout.as_millis() as u64,
                        "provider_id": provider.id,
                        "attempts": attempts,
                    })),
                ));
            }

            let Some(kind) = ProviderKind::from_id(&provider.id) else {
                last_error = Some(TranslationError::new(
                    400,
                    "unsupported_provider",
                    format!("Unsupported provider: {}", provider.id),
                    false,
                    None,
                ));
                if !is_dynamic {
                    return Err(last_error.clone().expect("set above"));
                }
                continue;
            };
            let Some(target_code) = provider_language_code(kind.id(), language.canonical) else {
                last_error = Some(TranslationError::new(
                    400,
                    "unsupported_language",
                    format!("Unsupported language for provider {}", provider.id),
                    false,
                    None,
                ));
                if !is_dynamic {
                    return Err(last_error.clone().expect("set above"));
                }
                continue;
            };

            // Conservative pre-deduction units must match the provider's
            // billing unit, not the user-visible character count: Azure bills
            // UTF-16 code units, while Volcengine/Aliyun bill Unicode scalar
            // values (Rust `chars()`).
            let request_units = reservation_units(kind, origin_text);
            let (admission, quota) = self.try_reserve(&provider, request_units)?;
            let Some((reservation, admitted)) = admission else {
                let error = TranslationError::quota_exceeded(&provider, &quota);
                attempts.push(Attempt {
                    provider_id: provider.id.clone(),
                    ok: false,
                    error: Some("quota_exceeded".to_string()),
                    retryable: false,
                });
                last_error = Some(error.clone());
                if !is_dynamic {
                    return Err(error);
                }
                continue;
            };

            let started = Instant::now();
            let timeout = self.attempt_timeout.min(remaining);
            let result = call_provider(
                kind,
                &admitted.credentials,
                &TranslateRequest {
                    target_lang: target_code.to_string(),
                    text: origin_text.to_string(),
                    source_lang: None,
                },
                self.transport.as_ref(),
                timeout,
            )
            .await;

            match result {
                Ok(response) => {
                    self.record_latency(&provider.id, started.elapsed().as_millis() as u64);
                    self.clear_cooldown(&provider.id);
                    self.settle_success(&reservation, response.billed_chars, now);
                    if policy.enabled {
                        if let Err(error) = self.db.cache_put(
                            language.canonical,
                            origin_text,
                            &response.translated_text,
                            now,
                        ) {
                            // A cache failure must never roll back billed
                            // chars or fail the already-successful response.
                            self.db.log_event_safe(
                                "WARN",
                                Some(&provider.id),
                                &format!("Cache write failed; translation kept: {error}"),
                                None,
                                now,
                            );
                        }
                    }
                    attempts.push(Attempt {
                        provider_id: provider.id.clone(),
                        ok: true,
                        error: None,
                        retryable: false,
                    });
                    return Ok(TranslationResult {
                        translated_text: response.translated_text,
                        cached: false,
                        provider_id: Some(provider.id.clone()),
                        model: requested_model.to_string(),
                        target_lang: language.canonical.to_string(),
                        target_language: language.label.to_string(),
                        chars,
                        billed_chars: response.billed_chars,
                        attempts,
                    });
                }
                Err(error) => {
                    self.settle_failure(&reservation);
                    attempts.push(Attempt {
                        provider_id: provider.id.clone(),
                        ok: false,
                        error: Some(error.code.clone()),
                        retryable: error.retryable,
                    });
                    if error.retryable {
                        self.set_cooldown(&provider.id);
                        self.penalize_latency(&provider.id);
                        self.db.log_event_safe(
                            "WARN",
                            Some(&provider.id),
                            &format!(
                                "Provider failed with retryable error; cooling down {}s: {}",
                                self.cooldown.as_secs(),
                                error.code
                            ),
                            None,
                            now,
                        );
                    } else {
                        self.db.log_event_safe(
                            "ERROR",
                            Some(&provider.id),
                            &format!("Provider failed with non-retryable error: {}", error.code),
                            None,
                            now,
                        );
                    }
                    last_error = Some(TranslationError::from_provider(error));
                    if !is_dynamic {
                        return Err(last_error.clone().expect("set above"));
                    }
                }
            }
        }

        Err(last_error.unwrap_or_else(|| {
            TranslationError::new(
                502,
                "provider_error",
                "All translation providers failed",
                false,
                None,
            )
        }))
    }

    pub async fn translate_quick(
        &self,
        text: &str,
        target_lang: &str,
        model: &str,
    ) -> Result<TranslationResult, TranslationError> {
        self.translate(model, target_lang, text, false).await
    }

    pub fn cache_policy(&self) -> CachePolicy {
        self.shared.cache_policy()
    }
}

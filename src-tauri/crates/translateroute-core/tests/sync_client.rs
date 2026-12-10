use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, TimeZone, Utc};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use translateroute_core::db::Db;
use translateroute_core::orchestrator::{Orchestrator, OrchestratorOptions};
use translateroute_core::providers::testing::MockTransport;
use translateroute_core::providers::{HttpRequest, HttpResponse};
use translateroute_core::sync::SyncClient;
use translateroute_core::{CachePolicy, RuntimeShared, SyncError};

const TOKEN: &str = "tr-sync-test-token";
const BODY_CANARY: &str = "SYNC_BODY_CANARY_999";

struct ArmState {
    token: String,
    config_version: Mutex<String>,
    effective: Mutex<HashMap<String, i64>>,
    seen_batches: Mutex<HashSet<String>>,
    usage_requests: Mutex<Vec<Value>>,
    fail_after_ingest: AtomicBool,
    unauthorized_requests: AtomicUsize,
    active_bootstrap: AtomicUsize,
    max_active_bootstrap: AtomicUsize,
    bootstrap_delay_ms: AtomicU64,
    bootstrap_started: Notify,
}

impl ArmState {
    fn new(fail_after_ingest: bool) -> Arc<Self> {
        let mut effective = HashMap::new();
        effective.insert("azure".to_string(), 0);
        effective.insert("volcengine".to_string(), 0);
        Arc::new(Self {
            token: TOKEN.to_string(),
            config_version: Mutex::new("sha256-abc".to_string()),
            effective: Mutex::new(effective),
            seen_batches: Mutex::new(HashSet::new()),
            usage_requests: Mutex::new(Vec::new()),
            fail_after_ingest: AtomicBool::new(fail_after_ingest),
            unauthorized_requests: AtomicUsize::new(0),
            active_bootstrap: AtomicUsize::new(0),
            max_active_bootstrap: AtomicUsize::new(0),
            bootstrap_delay_ms: AtomicU64::new(0),
            bootstrap_started: Notify::new(),
        })
    }
}

struct ActiveBootstrap(Arc<ArmState>);

impl Drop for ActiveBootstrap {
    fn drop(&mut self) {
        self.0.active_bootstrap.fetch_sub(1, Ordering::SeqCst);
    }
}

fn authorized(headers: &HeaderMap, state: &ArmState) -> bool {
    let value = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    value == format!("Bearer {}", state.token)
}

fn unauthorized(state: &ArmState) -> Response {
    state.unauthorized_requests.fetch_add(1, Ordering::SeqCst);
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({"error": {
            "message": format!("{BODY_CANARY} invalid token"),
            "code": "invalid_sync_token"
        }})),
    )
        .into_response()
}

fn usage_snapshot(state: &ArmState) -> Vec<Value> {
    let effective = state.effective.lock().unwrap();
    effective
        .iter()
        .map(|(provider_id, used)| {
            json!({
                "provider_id": provider_id,
                "month_key": "2026-12",
                "effective_used": used,
                "status": "normal"
            })
        })
        .collect()
}

async fn bootstrap(State(state): State<Arc<ArmState>>, headers: HeaderMap) -> Response {
    let active = state.active_bootstrap.fetch_add(1, Ordering::SeqCst) + 1;
    state
        .max_active_bootstrap
        .fetch_max(active, Ordering::SeqCst);
    state.bootstrap_started.notify_one();
    let _guard = ActiveBootstrap(state.clone());
    let delay = state.bootstrap_delay_ms.load(Ordering::SeqCst);
    if delay > 0 {
        tokio::time::sleep(Duration::from_millis(delay)).await;
    }
    if !authorized(&headers, &state) {
        return unauthorized(&state);
    }
    let version = state.config_version.lock().unwrap().clone();
    if let Some(value) = headers
        .get("if-none-match")
        .and_then(|value| value.to_str().ok())
    {
        if value.trim_matches('"') == version {
            return (
                StatusCode::NOT_MODIFIED,
                [(axum::http::header::ETAG, format!("\"{version}\""))],
            )
                .into_response();
        }
    }
    let effective = state.effective.lock().unwrap().clone();
    let response = json!({
        "config_version": version,
        "server_time": "2026-12-09T12:00:00.000Z",
        "providers": [
            {
                "id": "azure",
                "name": "Azure Translator",
                "enabled": true,
                "priority": 1,
                "monthly_limit": 2000000,
                "warn_ratio": 0.8,
                "block_ratio": 0.98,
                "reset_timezone": "UTC",
                "credentials": {"api_key": "cloud-azure-key", "region": "eastasia"},
                "usage": {
                    "effective_used": effective.get("azure").copied().unwrap_or(0),
                    "month_key": "2026-12",
                    "status": "normal"
                }
            },
            {
                "id": "volcengine",
                "name": "Volcengine",
                "enabled": true,
                "priority": 2,
                "monthly_limit": 2000000,
                "warn_ratio": 0.8,
                "block_ratio": 0.95,
                "reset_timezone": "Asia/Shanghai",
                "credentials": {"access_key_id": "cloud-ak", "secret_access_key": "cloud-sk"},
                "usage": {
                    "effective_used": effective.get("volcengine").copied().unwrap_or(0),
                    "month_key": "2026-12",
                    "status": "normal"
                }
            }
        ],
        "cache_settings": {"cache_enabled": true, "cache_ttl_days": 21},
        "deeplx": {
            "enabled": true,
            "timeout_ms": 8000,
            "cooldown_secs": 30,
            "max_attempts": 2,
            "nodes": [{
                "id": "edge-node-a",
                "name": "Edge DeepLX",
                "url": "https://deeplx.example.test/translate",
                "enabled": true,
                "token": "cloud-deeplx-token-canary"
            }]
        },
        "deeplx_revision": 7
    });
    (
        StatusCode::OK,
        [(axum::http::header::ETAG, format!("\"{version}\""))],
        Json(response),
    )
        .into_response()
}

async fn usage(
    State(state): State<Arc<ArmState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if !authorized(&headers, &state) {
        return unauthorized(&state);
    }
    state.usage_requests.lock().unwrap().push(body.clone());
    let batch_id = body
        .get("batch_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let items = body
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let first_failure = state.fail_after_ingest.swap(false, Ordering::SeqCst);
    let already_seen = {
        let mut seen = state.seen_batches.lock().unwrap();
        if seen.contains(&batch_id) {
            true
        } else {
            seen.insert(batch_id.clone());
            false
        }
    };
    if !already_seen {
        let mut effective = state.effective.lock().unwrap();
        for item in &items {
            if let Some(provider_id) = item.get("provider_id").and_then(Value::as_str) {
                let chars = item.get("chars").and_then(Value::as_i64).unwrap_or(0);
                *effective.entry(provider_id.to_string()).or_insert(0) += chars;
            }
        }
    }
    if first_failure {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": {"message": BODY_CANARY}})),
        )
            .into_response();
    }
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "duplicate": already_seen,
            "accepted_chars": if already_seen { 0 } else { items.iter().filter_map(|item| item.get("chars").and_then(Value::as_i64)).sum::<i64>() },
            "usage": usage_snapshot(&state),
        })),
    )
        .into_response()
}

async fn start_arm(state: Arc<ArmState>) -> String {
    let app = Router::new()
        .route("/v1/sync/bootstrap", get(bootstrap))
        .route("/v1/sync/usage", post(usage))
        .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

fn client(shared: Arc<RuntimeShared>) -> (SyncClient, Db) {
    let db = Db::open_in_memory().unwrap();
    let client = SyncClient::new(db.clone(), shared);
    (client, db)
}

fn shared() -> Arc<RuntimeShared> {
    Arc::new(RuntimeShared::new(CachePolicy {
        enabled: false,
        ttl_days: 14,
    }))
}

#[tokio::test]
async fn bootstrap_etag_304_and_baseline_refresh() {
    let arm = ArmState::new(false);
    let base = start_arm(arm.clone()).await;
    let shared = shared();
    let (client, db) = client(shared.clone());
    client.update_endpoint(&base, TOKEN, "desktop-test1234");

    let first = client.bootstrap().await.unwrap();
    assert!(first.changed);
    assert_eq!(first.provider_count, 2);
    assert_eq!(first.config_version.as_deref(), Some("sha256-abc"));
    assert_eq!(shared.provider("azure").unwrap().usage.effective_used, 0);
    assert!(shared.provider("azure").unwrap().configured());
    // Local config is authoritative for the cache policy; the remote
    // `cache_settings` payload must not silently override it.
    assert_eq!(shared.cache_policy().ttl_days, 14);
    assert!(!shared.cache_policy().enabled);
    assert_eq!(shared.config_version().as_deref(), Some("sha256-abc"));
    let deeplx = shared.deeplx.status();
    assert!(deeplx.enabled);
    assert_eq!(deeplx.revision, 7);
    assert_eq!(deeplx.nodes.len(), 1);
    assert_eq!(deeplx.nodes[0].id, "edge-node-a");
    assert!(deeplx.nodes[0].token_configured);
    assert!(!format!("{:?}", shared.deeplx).contains("cloud-deeplx-token-canary"));
    let persisted = db.deeplx_state_get().unwrap().unwrap();
    assert_eq!(persisted.1, 7);
    assert!(persisted.0.contains("cloud-deeplx-token-canary"));

    let second = client.bootstrap().await.unwrap();
    assert!(second.not_modified);
    assert!(!second.changed);

    {
        let mut version = arm.config_version.lock().unwrap();
        *version = "sha256-def".to_string();
        let mut effective = arm.effective.lock().unwrap();
        effective.insert("azure".to_string(), 456);
    }
    let third = client.bootstrap().await.unwrap();
    assert!(third.changed);
    assert_eq!(third.config_version.as_deref(), Some("sha256-def"));
    assert_eq!(shared.provider("azure").unwrap().usage.effective_used, 456);
    assert_eq!(shared.provider("azure").unwrap().usage.month_key, "2026-12");

    let debug = format!("{:?}", shared.provider("azure").unwrap());
    assert!(!debug.contains("cloud-azure-key"));
    assert!(!debug.contains("cloud-sk"));
}

#[tokio::test]
async fn usage_flush_retries_same_batch_and_accepts_duplicate_ack() {
    let arm = ArmState::new(true);
    let base = start_arm(arm.clone()).await;
    let shared = shared();
    let (client, db) = client(shared.clone());
    client.update_endpoint(&base, TOKEN, "desktop-test1234");
    client.bootstrap().await.unwrap();

    let now = chrono::Utc::now();
    db.pending_usage_insert("azure", "2026-12", 10, now)
        .unwrap();
    db.pending_usage_insert("azure", "2026-12", 15, now)
        .unwrap();
    db.pending_usage_insert("volcengine", "2026-12", 5, now)
        .unwrap();

    let error = client.flush_usage().await.unwrap_err();
    assert!(matches!(
        error,
        translateroute_core::SyncError::Status { status: 503, .. }
    ));
    assert!(!format!("{error:?}").contains(BODY_CANARY));
    assert_eq!(db.pending_usage_totals().unwrap(), (3, 30));

    let retry = client.flush_usage().await.unwrap();
    assert_eq!(retry.batches, 1);
    assert_eq!(retry.items, 3);
    assert_eq!(retry.chars, 30);
    assert!(retry.duplicate);
    assert_eq!(db.pending_usage_totals().unwrap(), (0, 0));
    assert_eq!(shared.provider("azure").unwrap().usage.effective_used, 25);
    assert_eq!(
        shared.provider("volcengine").unwrap().usage.effective_used,
        5
    );

    let requests = arm.usage_requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0].get("batch_id").and_then(Value::as_str),
        requests[1].get("batch_id").and_then(Value::as_str)
    );
    assert_eq!(
        requests[0].get("client_id").and_then(Value::as_str),
        Some("desktop-test1234")
    );
    let empty = client.flush_usage().await.unwrap();
    assert_eq!(empty.batches, 0);
}

#[tokio::test]
async fn sync_errors_never_include_upstream_body_and_token_isolation_holds() {
    let arm = ArmState::new(false);
    let base = start_arm(arm.clone()).await;
    let shared = shared();
    let (client, _db) = client(shared);
    client.update_endpoint(&base, "wrong-token", "desktop-test1234");

    let error = client.bootstrap().await.unwrap_err();
    assert!(matches!(
        error,
        translateroute_core::SyncError::Status { status: 401, .. }
    ));
    assert!(!format!("{error:?}").contains(BODY_CANARY));
    assert!(!error.to_string().contains(BODY_CANARY));
    assert_eq!(arm.unauthorized_requests.load(Ordering::SeqCst), 1);

    let outcome = client.sync_once().await.unwrap();
    assert!(outcome.bootstrap_error.is_some());
    assert!(!format!("{outcome:?}").contains(BODY_CANARY));
}

#[tokio::test]
async fn overlapping_sync_operations_serialize() {
    let arm = ArmState::new(false);
    arm.bootstrap_delay_ms.store(60, Ordering::SeqCst);
    let base = start_arm(arm.clone()).await;
    let shared = shared();
    let (client, _db) = client(shared);
    client.update_endpoint(&base, TOKEN, "desktop-test1234");

    let first_client = client.clone();
    let second_client = client.clone();
    let (first, second) = tokio::join!(
        tokio::spawn(async move { first_client.bootstrap().await }),
        tokio::spawn(async move { second_client.bootstrap().await }),
    );
    first.unwrap().unwrap();
    second.unwrap().unwrap();
    assert_eq!(
        arm.max_active_bootstrap.load(Ordering::SeqCst),
        1,
        "sync operations must never overlap"
    );
}

#[tokio::test]
async fn endpoint_change_discards_superseded_bootstrap_response() {
    let old_arm = ArmState::new(false);
    old_arm.bootstrap_delay_ms.store(150, Ordering::SeqCst);
    let old_base = start_arm(old_arm.clone()).await;
    let new_base = start_arm(ArmState::new(false)).await;

    let shared = shared();
    let (client, _db) = client(shared.clone());
    client.update_endpoint(&old_base, TOKEN, "desktop-test1234");

    let in_flight = {
        let client = client.clone();
        tokio::spawn(async move { client.bootstrap().await })
    };
    tokio::time::timeout(Duration::from_secs(2), old_arm.bootstrap_started.notified())
        .await
        .expect("bootstrap request reached the old endpoint");

    // Supersede the endpoint while the old response is still in flight.
    client.update_endpoint(&new_base, TOKEN, "desktop-test1234");
    let result = tokio::time::timeout(Duration::from_secs(2), in_flight)
        .await
        .expect("in-flight bootstrap completed")
        .unwrap();
    assert!(matches!(result, Err(SyncError::Superseded)));
    assert!(
        shared.providers().is_empty(),
        "a superseded response must not install providers"
    );

    let fresh = client.bootstrap().await.unwrap();
    assert!(fresh.changed);
    assert_eq!(shared.providers().len(), 2);
}

#[tokio::test]
async fn client_id_change_supersedes_inflight_sync_response() {
    let arm = ArmState::new(false);
    arm.bootstrap_delay_ms.store(150, Ordering::SeqCst);
    let base = start_arm(arm.clone()).await;

    let shared = shared();
    let (client, _db) = client(shared.clone());
    client.update_endpoint(&base, TOKEN, "desktop-test1234");

    let in_flight = {
        let client = client.clone();
        tokio::spawn(async move { client.bootstrap().await })
    };
    tokio::time::timeout(Duration::from_secs(2), arm.bootstrap_started.notified())
        .await
        .expect("bootstrap request reached the endpoint");

    // The base URL and token are unchanged; only the batch-submission
    // identity changes. That still invalidates the in-flight response.
    client.update_endpoint(&base, TOKEN, "desktop-replacement");
    let result = tokio::time::timeout(Duration::from_secs(2), in_flight)
        .await
        .expect("in-flight bootstrap completed")
        .unwrap();
    assert!(matches!(result, Err(SyncError::Superseded)));
    assert!(
        shared.providers().is_empty(),
        "a response from the previous client identity must not be applied"
    );

    let fresh = client.bootstrap().await.unwrap();
    assert!(fresh.changed);
    assert_eq!(shared.providers().len(), 2);
}

async fn redirect_bootstrap() -> Response {
    (
        StatusCode::FOUND,
        [(header::LOCATION, "/v1/bootstrap-followed")],
    )
        .into_response()
}

async fn bootstrap_followed(State(hits): State<Arc<AtomicUsize>>) -> Json<Value> {
    hits.fetch_add(1, Ordering::SeqCst);
    Json(json!({"ok": true}))
}

#[tokio::test]
async fn sync_client_never_follows_redirects() {
    let hits = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route("/v1/sync/bootstrap", get(redirect_bootstrap))
        .route("/v1/bootstrap-followed", get(bootstrap_followed))
        .with_state(hits.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let shared = shared();
    let (client, _db) = client(shared);
    client.update_endpoint(&format!("http://{addr}"), TOKEN, "desktop-test1234");
    let error = client.bootstrap().await.unwrap_err();
    assert!(matches!(error, SyncError::Status { status: 302, .. }));
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "the redirected host must never be contacted"
    );
}

fn fixed_now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 9, 12, 0, 0).unwrap()
}

fn volc_ok() -> HttpResponse {
    HttpResponse::json(
        200,
        &json!({
            "ResponseMetadata": {"RequestId": "race"},
            "Result": {"TranslationList": [{"Translation": "ok"}]}
        }),
    )
}

#[tokio::test]
async fn sync_flush_and_fallback_admission_cannot_bypass_hard_limit() {
    for round in 0..4 {
        let arm = ArmState::new(false);
        arm.effective
            .lock()
            .unwrap()
            .insert("azure".to_string(), 1_900);
        let base = start_arm(arm.clone()).await;
        let shared = shared();
        let (client, db) = client(shared.clone());
        client.update_endpoint(&base, TOKEN, "desktop-test1234");
        client.bootstrap().await.unwrap();

        // Tighten the policy from the test bootstrap values and pin the month
        // key to the orchestrator's fixed clock.
        let mut providers = shared.providers();
        for provider in &mut providers {
            provider.monthly_limit = 1_000;
            provider.warn_ratio = 0.8;
            provider.block_ratio = 0.95;
            provider.reset_timezone = "UTC".to_string();
            provider.usage.month_key = "2026-12".to_string();
            provider.usage.effective_used = if provider.id == "azure" { 1_900 } else { 0 };
        }
        shared.replace_providers(providers);

        // 800 locally pending chars will be acknowledged by the flush, which
        // makes the remote baseline jump to 800 while the queue empties.
        db.pending_usage_insert("volcengine", "2026-12", 800, fixed_now())
            .unwrap();

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_for_mock = calls.clone();
        let transport = Arc::new(MockTransport::new(move |request: HttpRequest| {
            let calls = calls_for_mock.clone();
            async move {
                if request.url.host_str().unwrap_or("").contains("cognitive") {
                    Ok(HttpResponse::json(
                        200,
                        &json!([{"translations": [{"text": "azure"}]}]),
                    ))
                } else {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok(volc_ok())
                }
            }
        }));
        let orchestrator = Arc::new(Orchestrator::with_options(
            db.clone(),
            shared.clone(),
            transport,
            OrchestratorOptions {
                cooldown: Duration::from_secs(30),
                total_timeout: Duration::from_secs(5),
                attempt_timeout: Duration::from_secs(5),
                clock: Some(Arc::new(fixed_now)),
            },
        ));

        let flush_client = client.clone();
        let flush = tokio::spawn(async move { flush_client.flush_usage().await });
        let mut admissions = Vec::new();
        for index in 0..5 {
            let orchestrator = orchestrator.clone();
            admissions.push(tokio::spawn(async move {
                let text = format!("r{round}-{index}-{}", "x".repeat(94));
                orchestrator.translate("auto", "English", &text, true).await
            }));
        }

        flush
            .await
            .expect("flush task joined")
            .expect("usage flush succeeded");

        let mut admitted = 0;
        for admission in admissions {
            match admission.await.expect("admission task joined") {
                Ok(_) => admitted += 1,
                Err(error) => {
                    assert_eq!(
                        error.code, "quota_exceeded",
                        "unexpected admission failure: {error:?}"
                    );
                }
            }
        }
        assert!(
            admitted <= 1,
            "round {round}: hard limit bypassed, {admitted} admissions were allowed"
        );
        assert!(calls.load(Ordering::SeqCst) <= 1);
        let remote = shared
            .provider("volcengine")
            .unwrap()
            .effective_used_for("2026-12");
        let pending = db
            .pending_usage_unflushed_chars("volcengine", "2026-12")
            .unwrap();
        assert!(
            remote + pending <= 950,
            "round {round}: accounted usage exceeded the hard limit"
        );
    }
}

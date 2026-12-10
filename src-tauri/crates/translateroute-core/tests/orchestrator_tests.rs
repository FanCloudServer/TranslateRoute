use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use serde_json::{json, Value};
use tokio::sync::Notify;
use translateroute_core::db::Db;
use translateroute_core::orchestrator::{
    Orchestrator, OrchestratorOptions, DEFAULT_ATTEMPT_TIMEOUT, DEFAULT_COOLDOWN,
    DEFAULT_TOTAL_TIMEOUT,
};
use translateroute_core::providers::testing::MockTransport;
use translateroute_core::providers::{
    HttpRequest, HttpResponse, ProviderSnapshot, ProviderUsage, Transport,
};
use translateroute_core::{CachePolicy, RuntimeShared};

fn fixed_now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 9, 12, 0, 0).unwrap()
}

fn provider(
    id: &str,
    priority: i64,
    monthly_limit: i64,
    block_ratio: f64,
    credentials: Value,
    usage: ProviderUsage,
) -> ProviderSnapshot {
    serde_json::from_value(json!({
        "id": id,
        "name": id,
        "enabled": true,
        "priority": priority,
        "monthly_limit": monthly_limit,
        "warn_ratio": 0.8,
        "block_ratio": block_ratio,
        "reset_timezone": "UTC",
        "credentials": credentials,
        "usage": usage,
    }))
    .unwrap()
}

fn default_usage() -> ProviderUsage {
    ProviderUsage {
        effective_used: 0,
        month_key: "2026-12".to_string(),
        status: "normal".to_string(),
    }
}

fn azure_creds() -> Value {
    json!({"api_key": "k-1", "region": "eastasia"})
}

fn volc_creds() -> Value {
    json!({"access_key_id": "dummy-access-key", "secret_access_key": "sk-1"})
}

fn aliyun_creds() -> Value {
    json!({"access_key_id": "dummy-access-key", "access_key_secret": "sk-1"})
}

fn azure_ok(text: &str) -> HttpResponse {
    HttpResponse::json(
        200,
        &json!([{
            "detectedLanguage": {"language": "zh"},
            "translations": [{"text": text, "to": "en"}]
        }]),
    )
    .with_header("X-Metered-Usage", &text.chars().count().to_string())
}

fn volc_ok(text: &str) -> HttpResponse {
    HttpResponse::json(
        200,
        &json!({
            "ResponseMetadata": {"RequestId": "volc-test"},
            "Result": {"TranslationList": [{"Translation": text, "DetectedLanguage": "zh"}]}
        }),
    )
}

fn aliyun_ok(text: &str) -> HttpResponse {
    HttpResponse::json(200, &json!({"Code": "200", "Data": {"Translated": text}}))
}

fn shared(providers: Vec<ProviderSnapshot>) -> Arc<RuntimeShared> {
    let shared = Arc::new(RuntimeShared::new(CachePolicy {
        enabled: true,
        ttl_days: 14,
    }));
    shared.replace_providers(providers);
    shared
}

fn options() -> OrchestratorOptions {
    OrchestratorOptions {
        cooldown: DEFAULT_COOLDOWN,
        total_timeout: DEFAULT_TOTAL_TIMEOUT,
        attempt_timeout: DEFAULT_ATTEMPT_TIMEOUT,
        clock: Some(Arc::new(fixed_now)),
    }
}

fn orchestrator(db: Db, shared: Arc<RuntimeShared>, transport: Arc<dyn Transport>) -> Orchestrator {
    Orchestrator::with_options(db, shared, transport, options())
}

#[tokio::test]
async fn auto_failover_cooldown_and_cache() {
    let db = Db::open_in_memory().unwrap();
    let shared = shared(vec![
        provider("azure", 1, 2_000_000, 0.98, azure_creds(), default_usage()),
        provider(
            "volcengine",
            2,
            2_000_000,
            0.95,
            volc_creds(),
            default_usage(),
        ),
    ]);
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_mock = calls.clone();
    let transport = Arc::new(MockTransport::new(move |request: HttpRequest| {
        let calls = calls_for_mock.clone();
        async move {
            calls.fetch_add(1, Ordering::SeqCst);
            let host = request.url.host_str().unwrap_or("");
            if host.contains("cognitive") {
                Ok(HttpResponse::new(429, "rate limited"))
            } else if host.contains("volcengineapi") {
                Ok(volc_ok("Hello from Volcengine"))
            } else {
                panic!("unexpected upstream {host}");
            }
        }
    }));
    let orchestrator = orchestrator(db.clone(), shared, transport);

    let first = orchestrator
        .translate("auto", "English", "你好，世界", false)
        .await
        .unwrap();
    assert_eq!(first.provider_id.as_deref(), Some("volcengine"));
    assert_eq!(first.translated_text, "Hello from Volcengine");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(orchestrator.is_cooling_down("azure"));
    assert!(!orchestrator.is_cooling_down("volcengine"));
    assert_eq!(
        db.pending_usage_unflushed_chars("azure", "2026-12")
            .unwrap(),
        0
    );
    assert_eq!(
        db.pending_usage_unflushed_chars("volcengine", "2026-12")
            .unwrap(),
        5
    );

    let cached = orchestrator
        .translate("auto", "English", "你好，世界", false)
        .await
        .unwrap();
    assert!(cached.cached);
    assert_eq!(cached.provider_id, None);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn explicit_model_never_falls_over_and_cooldown_blocks() {
    let db = Db::open_in_memory().unwrap();
    let shared = shared(vec![
        provider("azure", 1, 2_000_000, 0.98, azure_creds(), default_usage()),
        provider(
            "volcengine",
            2,
            2_000_000,
            0.95,
            volc_creds(),
            default_usage(),
        ),
    ]);
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_mock = calls.clone();
    let transport = Arc::new(MockTransport::new(move |request: HttpRequest| {
        let calls = calls_for_mock.clone();
        async move {
            calls.fetch_add(1, Ordering::SeqCst);
            if request.url.host_str().unwrap_or("").contains("cognitive") {
                Ok(HttpResponse::new(429, "rate limited"))
            } else {
                Ok(volc_ok("Volc"))
            }
        }
    }));
    let orchestrator = orchestrator(db, shared, transport);

    let error = orchestrator
        .translate("azure", "English", "只走 Azure", false)
        .await
        .unwrap_err();
    assert_eq!(error.code, "provider_http_429");
    assert!(error.retryable);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let cooldown = orchestrator
        .translate("azure", "English", "冷却期", false)
        .await
        .unwrap_err();
    assert_eq!(cooldown.code, "provider_cooldown");
    assert_eq!(cooldown.status, 503);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let routed = orchestrator
        .translate("volcengine", "English", "另一个请求", false)
        .await
        .unwrap();
    assert_eq!(routed.provider_id.as_deref(), Some("volcengine"));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn fast_mode_prefers_lowest_ewma_latency() {
    let db = Db::open_in_memory().unwrap();
    let shared = shared(vec![
        provider("azure", 1, 2_000_000, 0.98, azure_creds(), default_usage()),
        provider(
            "volcengine",
            2,
            2_000_000,
            0.95,
            volc_creds(),
            default_usage(),
        ),
        provider(
            "aliyun-general",
            3,
            1_000_000,
            0.95,
            aliyun_creds(),
            default_usage(),
        ),
    ]);
    let transport = Arc::new(MockTransport::new(|request: HttpRequest| async move {
        let host = request.url.host_str().unwrap_or("").to_string();
        if host.contains("cognitive") {
            Ok(azure_ok("Azure"))
        } else if host.contains("volcengineapi") {
            Ok(volc_ok("Volc"))
        } else {
            Ok(aliyun_ok("Aliyun"))
        }
    }));
    let orchestrator = orchestrator(db, shared, transport);
    orchestrator.record_latency("azure", 900);
    orchestrator.record_latency("volcengine", 100);
    orchestrator.record_latency("aliyun-general", 400);
    let result = orchestrator
        .translate("fast", "English", "延迟择优", false)
        .await
        .unwrap();
    assert_eq!(result.provider_id.as_deref(), Some("volcengine"));
}

#[tokio::test]
async fn fast_mode_periodically_explores_a_non_fastest_provider() {
    let db = Db::open_in_memory().unwrap();
    let shared = shared(vec![
        provider("azure", 1, 2_000_000, 0.98, azure_creds(), default_usage()),
        provider(
            "volcengine",
            2,
            2_000_000,
            0.95,
            volc_creds(),
            default_usage(),
        ),
    ]);
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let calls_for_mock = calls.clone();
    let transport = Arc::new(MockTransport::new(move |request: HttpRequest| {
        let calls = calls_for_mock.clone();
        async move {
            let host = request.url.host_str().unwrap_or("").to_string();
            calls.lock().unwrap().push(host.clone());
            if host.contains("cognitive") {
                Ok(azure_ok("Azure"))
            } else {
                Ok(volc_ok("Volc"))
            }
        }
    }));
    let orchestrator = orchestrator(db, shared, transport);
    orchestrator.record_latency("azure", 100);
    orchestrator.record_latency("volcengine", 500);
    for index in 0..4 {
        let text = format!("request-{index}");
        let result = orchestrator
            .translate("fast", "English", &text, false)
            .await
            .unwrap();
        assert_eq!(result.provider_id.as_deref(), Some("azure"));
    }
    // Fifth fast request probes the slowest candidate deterministically.
    let result = orchestrator
        .translate("fast", "English", "request-explore", false)
        .await
        .unwrap();
    assert_eq!(result.provider_id.as_deref(), Some("volcengine"));
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 5);
    assert!(calls[4].contains("volcengineapi"));
}

#[tokio::test]
async fn retryable_cooldown_expires_after_thirty_seconds() {
    let db = Db::open_in_memory().unwrap();
    let shared = shared(vec![provider(
        "azure",
        1,
        2_000_000,
        0.98,
        azure_creds(),
        default_usage(),
    )]);
    let clock = Arc::new(Mutex::new(fixed_now()));
    let clock_for_orchestrator = clock.clone();
    let should_fail = Arc::new(AtomicBool::new(true));
    let should_fail_for_mock = should_fail.clone();
    let transport = Arc::new(MockTransport::new(move |_| {
        let should_fail = should_fail_for_mock.clone();
        async move {
            if should_fail.load(Ordering::SeqCst) {
                Ok(HttpResponse::new(503, "maintenance"))
            } else {
                Ok(azure_ok("Recovered"))
            }
        }
    }));
    let orchestrator = Orchestrator::with_options(
        db,
        shared,
        transport,
        OrchestratorOptions {
            cooldown: Duration::from_secs(30),
            total_timeout: DEFAULT_TOTAL_TIMEOUT,
            attempt_timeout: DEFAULT_ATTEMPT_TIMEOUT,
            clock: Some(Arc::new(move || *clock_for_orchestrator.lock().unwrap())),
        },
    );

    let error = orchestrator
        .translate("azure", "English", "first", false)
        .await
        .unwrap_err();
    assert!(error.retryable);
    assert!(orchestrator.is_cooling_down("azure"));

    *clock.lock().unwrap() = fixed_now() + chrono::Duration::seconds(29);
    let error = orchestrator
        .translate("azure", "English", "second", false)
        .await
        .unwrap_err();
    assert_eq!(error.code, "provider_cooldown");

    *clock.lock().unwrap() = fixed_now() + chrono::Duration::seconds(31);
    should_fail.store(false, Ordering::SeqCst);
    let result = orchestrator
        .translate("azure", "English", "third", false)
        .await
        .unwrap();
    assert_eq!(result.translated_text, "Recovered");
    assert!(!orchestrator.is_cooling_down("azure"));
}

#[tokio::test]
async fn concurrent_pre_deduction_breaker_allows_only_one_reservation() {
    let db = Db::open_in_memory().unwrap();
    let shared = shared(vec![provider(
        "azure",
        1,
        1_000,
        0.95,
        azure_creds(),
        default_usage(),
    )]);
    let calls = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let calls_for_mock = calls.clone();
    let entered_for_mock = entered.clone();
    let release_for_mock = release.clone();
    let transport = Arc::new(MockTransport::new(move |_| {
        let calls = calls_for_mock.clone();
        let entered = entered_for_mock.clone();
        let release = release_for_mock.clone();
        async move {
            calls.fetch_add(1, Ordering::SeqCst);
            entered.notify_one();
            release.notified().await;
            Ok(azure_ok("First").with_header("X-Metered-Usage", "500"))
        }
    }));
    let orchestrator = Arc::new(orchestrator(db.clone(), shared, transport));
    let first_text = "a".repeat(500);
    let second_text = "b".repeat(500);

    let first = {
        let orchestrator = orchestrator.clone();
        let text = first_text.clone();
        tokio::spawn(async move {
            orchestrator
                .translate("auto", "English", &text, false)
                .await
        })
    };
    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .expect("first request reached provider");

    let second = {
        let orchestrator = orchestrator.clone();
        let text = second_text.clone();
        tokio::spawn(async move {
            orchestrator
                .translate("auto", "English", &text, false)
                .await
        })
    };
    let second_result = tokio::time::timeout(Duration::from_secs(2), second)
        .await
        .expect("second gate resolved promptly")
        .unwrap();
    let error = second_result.unwrap_err();
    assert_eq!(error.code, "quota_exceeded");
    assert_eq!(error.status, 429);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    release.notify_one();
    let first_result = tokio::time::timeout(Duration::from_secs(2), first)
        .await
        .expect("first request completed")
        .unwrap()
        .unwrap();
    assert_eq!(first_result.billed_chars, 500);
    assert_eq!(
        db.pending_usage_unflushed_chars("azure", "2026-12")
            .unwrap(),
        500
    );
    assert_eq!(orchestrator.in_flight_chars("azure", "2026-12"), 0);
}

#[tokio::test]
async fn local_pending_and_remote_baseline_count_toward_block_limit() {
    let db = Db::open_in_memory().unwrap();
    db.pending_usage_insert("azure", "2026-12", 400, Utc::now())
        .unwrap();
    let mut usage = default_usage();
    usage.effective_used = 100;
    let shared = shared(vec![provider(
        "azure",
        1,
        1_000,
        0.95,
        azure_creds(),
        usage,
    )]);
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_mock = calls.clone();
    let transport = Arc::new(MockTransport::new(move |_| {
        let calls = calls_for_mock.clone();
        async move {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(azure_ok("ok"))
        }
    }));
    let orchestrator = orchestrator(db.clone(), shared, transport);

    // 100 remote + 400 local + 460 request > 950.
    let error = orchestrator
        .translate("azure", "English", &"x".repeat(460), false)
        .await
        .unwrap_err();
    assert_eq!(error.code, "quota_exceeded");
    let details = error.details.unwrap();
    assert_eq!(details["remote_effective_used"], 100);
    assert_eq!(details["local_unflushed_chars"], 400);
    assert_eq!(details["block_limit"], 950);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // 100 + 400 + 450 = 950 is allowed at the boundary.
    let result = orchestrator
        .translate("azure", "English", &"y".repeat(450), false)
        .await
        .unwrap();
    assert_eq!(result.billed_chars, 2);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn failed_request_rolls_back_reservation_and_pending_usage() {
    let db = Db::open_in_memory().unwrap();
    let shared = shared(vec![provider(
        "azure",
        1,
        2_000_000,
        0.98,
        azure_creds(),
        default_usage(),
    )]);
    let transport = Arc::new(MockTransport::new(|_| async {
        Ok(HttpResponse::new(500, "upstream exploded"))
    }));
    let orchestrator = orchestrator(db.clone(), shared, transport);
    let error = orchestrator
        .translate("azure", "English", "hello", false)
        .await
        .unwrap_err();
    assert!(error.retryable);
    assert_eq!(db.pending_usage_totals().unwrap(), (0, 0));
    assert_eq!(orchestrator.in_flight_chars("azure", "2026-12"), 0);
}

#[tokio::test]
async fn actual_metered_usage_adjusts_reservation() {
    let db = Db::open_in_memory().unwrap();
    let shared = shared(vec![provider(
        "azure",
        1,
        2_000_000,
        0.98,
        azure_creds(),
        default_usage(),
    )]);
    let text = "a".repeat(500);
    let transport = Arc::new(MockTransport::new(|_| async {
        Ok(azure_ok("ok").with_header("X-Metered-Usage", "300"))
    }));
    let orchestrator = orchestrator(db.clone(), shared, transport);
    let result = orchestrator
        .translate("azure", "English", &text, false)
        .await
        .unwrap();
    assert_eq!(result.billed_chars, 300);
    assert_eq!(
        db.pending_usage_unflushed_chars("azure", "2026-12")
            .unwrap(),
        300
    );
    assert_eq!(orchestrator.in_flight_chars("azure", "2026-12"), 0);
}

#[tokio::test]
async fn cache_write_failure_does_not_rollback_billing_or_fail_response() {
    let db = Db::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_cache_insert BEFORE INSERT ON translation_cache \
         BEGIN SELECT RAISE(ABORT, 'cache write failed'); END;",
    )
    .unwrap();
    let shared = shared(vec![provider(
        "azure",
        1,
        2_000_000,
        0.98,
        azure_creds(),
        default_usage(),
    )]);
    let transport = Arc::new(MockTransport::new(|_| async { Ok(azure_ok("cached")) }));
    let orchestrator = orchestrator(db.clone(), shared, transport);
    let result = orchestrator
        .translate("azure", "English", "cache failure", false)
        .await
        .unwrap();
    assert_eq!(result.translated_text, "cached");
    assert_eq!(
        db.pending_usage_unflushed_chars("azure", "2026-12")
            .unwrap(),
        6
    );
    let logs = db.recent_logs(10).unwrap();
    assert!(logs
        .iter()
        .any(|log| log.message.contains("Cache write failed")));
}

#[tokio::test]
async fn raw_upstream_body_never_reaches_errors_or_logs() {
    let db = Db::open_in_memory().unwrap();
    let shared = shared(vec![provider(
        "azure",
        1,
        2_000_000,
        0.98,
        azure_creds(),
        default_usage(),
    )]);
    let canary = "SECRET_CANARY_UPSTREAM_BODY_999";
    let transport = Arc::new(MockTransport::new(move |_| async move {
        Ok(HttpResponse::new(
            401,
            format!(r#"{{"error":{{"code":"{canary}","message":"{canary} secret"}}}}"#),
        ))
    }));
    let orchestrator = orchestrator(db.clone(), shared, transport);
    let error = orchestrator
        .translate("azure", "English", "hello", false)
        .await
        .unwrap_err();
    assert!(!format!("{error:?}").contains(canary));
    assert!(!error.message.contains(canary));
    assert!(!error.details.unwrap().to_string().contains(canary));
    for log in db.recent_logs(50).unwrap() {
        assert!(!log.message.contains(canary));
        assert!(!log.details_json.unwrap_or_default().contains(canary));
    }
}

#[tokio::test]
async fn attempt_timeout_fails_over_within_total_budget() {
    let db = Db::open_in_memory().unwrap();
    let shared = shared(vec![
        provider("azure", 1, 2_000_000, 0.98, azure_creds(), default_usage()),
        provider(
            "volcengine",
            2,
            2_000_000,
            0.95,
            volc_creds(),
            default_usage(),
        ),
    ]);
    let transport = Arc::new(MockTransport::new(|request: HttpRequest| async move {
        if request.url.host_str().unwrap_or("").contains("cognitive") {
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        Ok(volc_ok("After timeout"))
    }));
    let orchestrator = Orchestrator::with_options(
        db,
        shared,
        transport,
        OrchestratorOptions {
            cooldown: DEFAULT_COOLDOWN,
            total_timeout: Duration::from_secs(2),
            attempt_timeout: Duration::from_millis(30),
            clock: Some(Arc::new(fixed_now)),
        },
    );
    let started = std::time::Instant::now();
    let result = orchestrator
        .translate("auto", "English", "超时切换", false)
        .await
        .unwrap();
    assert_eq!(result.provider_id.as_deref(), Some("volcengine"));
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(orchestrator.is_cooling_down("azure"));
}

#[tokio::test]
async fn unknown_model_and_unsupported_language_are_rejected() {
    let db = Db::open_in_memory().unwrap();
    let shared = shared(vec![provider(
        "azure",
        1,
        2_000_000,
        0.98,
        azure_creds(),
        default_usage(),
    )]);
    let transport = Arc::new(MockTransport::new(|_| async { Ok(azure_ok("ok")) }));
    let orchestrator = orchestrator(db, shared, transport);
    let error = orchestrator
        .translate("nope", "English", "hello", false)
        .await
        .unwrap_err();
    assert_eq!(error.code, "model_not_found");
    let error = orchestrator
        .translate("auto", "Klingon", "hello", false)
        .await
        .unwrap_err();
    assert_eq!(error.code, "unsupported_language");
}

#[tokio::test]
async fn azure_reservation_counts_utf16_code_units() {
    let db = Db::open_in_memory().unwrap();
    let shared = shared(vec![
        provider("azure", 1, 1_000, 0.95, azure_creds(), default_usage()),
        provider("volcengine", 2, 1_000, 0.95, volc_creds(), default_usage()),
    ]);
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_mock = calls.clone();
    let transport = Arc::new(MockTransport::new(move |request: HttpRequest| {
        let calls = calls_for_mock.clone();
        async move {
            calls.fetch_add(1, Ordering::SeqCst);
            if request.url.host_str().unwrap_or("").contains("cognitive") {
                Ok(azure_ok("ok"))
            } else {
                Ok(volc_ok("ok"))
            }
        }
    }));
    let orchestrator = orchestrator(db, shared, transport);

    // 600 supplementary-plane characters = 600 scalar values but 1200 UTF-16
    // code units. The hard limit is 950, so Azure must refuse before calling
    // upstream instead of admitting and overflowing after settlement.
    let text = "😀".repeat(600);
    let error = orchestrator
        .translate("azure", "English", &text, true)
        .await
        .unwrap_err();
    assert_eq!(error.code, "quota_exceeded");
    let details = error.details.unwrap();
    assert_eq!(details["request_units"], 1_200);
    assert_eq!(details["block_limit"], 950);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // Volcengine bills scalar values, so the same text is 600 units and fits.
    let result = orchestrator
        .translate("volcengine", "English", &text, true)
        .await
        .unwrap();
    assert_eq!(result.chars, 600);
    assert_eq!(result.billed_chars, 600);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn unpersisted_billing_is_retained_and_admissions_fail_closed_until_recovered() {
    let db = Db::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_pending_usage BEFORE INSERT ON pending_usage \
         BEGIN SELECT RAISE(ABORT, 'simulated disk failure'); END;",
    )
    .unwrap();
    let shared = shared(vec![provider(
        "azure",
        1,
        2_000_000,
        0.98,
        azure_creds(),
        default_usage(),
    )]);
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_mock = calls.clone();
    let transport = Arc::new(MockTransport::new(move |_| {
        let calls = calls_for_mock.clone();
        async move {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(azure_ok("ok").with_header("X-Metered-Usage", "300"))
        }
    }));
    let orchestrator = orchestrator(db.clone(), shared.clone(), transport);

    // (a) The translation itself still succeeds even though billing cannot be
    // persisted, and (b) the billed chars are retained as debt.
    let first = orchestrator
        .translate("azure", "English", "first request", true)
        .await
        .unwrap();
    assert_eq!(first.translated_text, "ok");
    assert_eq!(first.billed_chars, 300);
    assert_eq!(db.pending_usage_totals().unwrap(), (0, 0));
    assert_eq!(shared.unpersisted_debt_chars("azure", "2026-12"), 300);
    assert_eq!(shared.unpersisted_debt_total(), 300);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(db
        .recent_logs(10)
        .unwrap()
        .iter()
        .any(|log| log.message.contains("retained 300 chars")));

    // (c) New billable calls fail closed while the debt is not durable.
    let blocked = orchestrator
        .translate("azure", "English", "second request", true)
        .await
        .unwrap_err();
    assert_eq!(blocked.code, "usage_accounting_unavailable");
    assert_eq!(blocked.status, 503);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Once SQLite recovers, the next admission retries the debt write and may
    // proceed; nothing was lost.
    db.execute_batch("DROP TRIGGER fail_pending_usage").unwrap();
    let third = orchestrator
        .translate("azure", "English", "third request", true)
        .await
        .unwrap();
    assert_eq!(third.billed_chars, 300);
    assert_eq!(shared.unpersisted_debt_total(), 0);
    assert_eq!(
        db.pending_usage_unflushed_chars("azure", "2026-12")
            .unwrap(),
        600
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn fallback_dispatch_uses_credentials_admitted_after_candidate_snapshot() {
    let db = Db::open_in_memory().unwrap();
    let shared = shared(vec![
        provider("azure", 1, 2_000_000, 0.98, azure_creds(), default_usage()),
        provider(
            "volcengine",
            2,
            2_000_000,
            0.98,
            json!({"access_key_id": "old-ak", "secret_access_key": "old-sk"}),
            default_usage(),
        ),
    ]);
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let started_for_mock = started.clone();
    let release_for_mock = release.clone();
    let transport = Arc::new(MockTransport::new(move |request| {
        let started = started_for_mock.clone();
        let release = release_for_mock.clone();
        async move {
            if request.url.host_str().unwrap_or("").contains("cognitive") {
                started.notify_one();
                release.notified().await;
                Ok(HttpResponse::json(
                    500,
                    &json!({"error": {"message": "upstream unavailable"}}),
                ))
            } else {
                Ok(volc_ok("fallback"))
            }
        }
    }));
    let orchestrator = orchestrator(db, shared.clone(), transport.clone());

    let translating = {
        let orchestrator = orchestrator.clone();
        tokio::spawn(async move {
            orchestrator
                .translate("auto", "English", "hello fallback", true)
                .await
        })
    };
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("first provider attempt reached the transport");

    // Rotate the second provider's credentials while the first attempt is
    // suspended. The fallback admission must pick up this snapshot.
    let mut providers = shared.providers();
    for provider in &mut providers {
        if provider.id == "volcengine" {
            provider.credentials = serde_json::from_value(
                json!({"access_key_id": "new-ak", "secret_access_key": "new-sk"}),
            )
            .unwrap();
        }
    }
    shared.replace_providers(providers);
    release.notify_one();

    let result = tokio::time::timeout(Duration::from_secs(2), translating)
        .await
        .expect("translation completed")
        .unwrap()
        .unwrap();
    assert_eq!(result.provider_id.as_deref(), Some("volcengine"));

    let calls = transport.calls();
    assert_eq!(calls.len(), 2);
    let authorization = calls[1]
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
        .map(|(_, value)| value.as_str())
        .expect("volcengine request is signed");
    assert!(
        authorization.contains("new-ak"),
        "fallback must send the admitted credentials: {authorization}"
    );
    assert!(!authorization.contains("old-ak"));
}

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::Utc;
use serde_json::{json, Value};
use translateroute_core::db::{month_key, Db};
use translateroute_core::providers::testing::MockTransport;
use translateroute_core::providers::{HttpRequest, HttpResponse, ProviderSnapshot, Transport};
use translateroute_core::{
    start_server, AppState, DeepLxConfig, DeepLxNode, LocalConfig, ServerHandle,
};

fn provider(id: &str, priority: i64, credentials: Value) -> ProviderSnapshot {
    serde_json::from_value(json!({
        "id": id,
        "name": id,
        "enabled": true,
        "priority": priority,
        "monthly_limit": 2_000_000,
        "warn_ratio": 0.8,
        "block_ratio": 0.98,
        "reset_timezone": "UTC",
        "credentials": credentials,
        "usage": {
            "effective_used": 0,
            "month_key": month_key("UTC", Utc::now()),
            "status": "normal"
        }
    }))
    .unwrap()
}

fn azure_ok(text: &str) -> HttpResponse {
    HttpResponse::json(
        200,
        &json!([{
            "detectedLanguage": {"language": "zh"},
            "translations": [{"text": text, "to": "en"}]
        }]),
    )
}

fn state_with(
    local_api_key: Option<&str>,
    transport: Arc<dyn Transport>,
    routing_mode: &str,
) -> Arc<AppState> {
    let config = LocalConfig {
        listen_port: 0,
        local_api_key: local_api_key.map(str::to_string),
        routing_mode: routing_mode.parse().unwrap(),
        arm_base_url: String::new(),
        edge_sync_token: String::new(),
        ..LocalConfig::default()
    };
    let db = Db::open_in_memory().unwrap();
    let state = AppState::new(config, db, transport);
    state.shared.replace_providers(vec![
        provider("azure", 1, json!({"api_key": "k-1", "region": "eastasia"})),
        provider(
            "volcengine",
            2,
            json!({"access_key_id": "ak", "secret_access_key": "sk"}),
        ),
    ]);
    state
}

async fn start(state: Arc<AppState>) -> (ServerHandle, String) {
    let handle = start_server(state, 0).await.unwrap();
    let base = format!("http://{}", handle.local_addr());
    (handle, base)
}

fn chat_body(text: &str, target: &str, stream: bool) -> Value {
    json!({
        "model": "auto",
        "stream": stream,
        "messages": [
            {"role": "system", "content": target},
            {"role": "user", "content": text}
        ]
    })
}

#[tokio::test]
async fn health_models_json_sse_and_optional_auth() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_mock = calls.clone();
    let transport = Arc::new(MockTransport::new(move |_: HttpRequest| {
        let calls = calls_for_mock.clone();
        async move {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(azure_ok("Hello"))
        }
    }));
    let state = state_with(Some("k-local-123"), transport, "auto");
    let (handle, base) = start(state).await;
    let http = reqwest::Client::new();

    let health = http.get(format!("{base}/healthz")).send().await.unwrap();
    assert_eq!(health.status(), 200);
    assert_eq!(health.headers().get("cache-control").unwrap(), "no-store");
    assert_eq!(
        health.headers().get("x-content-type-options").unwrap(),
        "nosniff"
    );
    assert_eq!(health.json::<Value>().await.unwrap(), json!({"ok": true}));

    let unauthorized = http.get(format!("{base}/v1/models")).send().await.unwrap();
    assert_eq!(unauthorized.status(), 401);
    assert_eq!(
        unauthorized.headers().get("www-authenticate").unwrap(),
        "Bearer"
    );

    let models = http
        .get(format!("{base}/v1/models"))
        .bearer_auth("k-local-123")
        .send()
        .await
        .unwrap();
    assert_eq!(models.status(), 200);
    let models = models.json::<Value>().await.unwrap();
    let ids: Vec<&str> = models["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["auto", "fast", "azure", "volcengine"]);

    let no_auth_chat = http
        .post(format!("{base}/v1/chat/completions"))
        .json(&chat_body("你好", "English", false))
        .send()
        .await
        .unwrap();
    assert_eq!(no_auth_chat.status(), 401);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let completion = http
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth("k-local-123")
        .json(&chat_body("你好", "English", false))
        .send()
        .await
        .unwrap();
    assert_eq!(completion.status(), 200);
    assert_eq!(
        completion.headers().get("x-translate-provider").unwrap(),
        "azure"
    );
    assert_eq!(
        completion.headers().get("x-translate-cache").unwrap(),
        "miss"
    );
    let completion = completion.json::<Value>().await.unwrap();
    assert_eq!(completion["object"], "chat.completion");
    assert_eq!(completion["choices"][0]["message"]["content"], "Hello");
    assert_eq!(completion["choices"][0]["finish_reason"], "stop");
    assert!(completion["usage"]["total_tokens"].as_i64().unwrap() > 0);

    let cached = http
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth("k-local-123")
        .json(&chat_body("你好", "English", false))
        .send()
        .await
        .unwrap();
    assert_eq!(cached.headers().get("x-translate-cache").unwrap(), "hit");
    assert_eq!(
        cached.headers().get("x-translate-provider").unwrap(),
        "cache"
    );
    assert_eq!(
        (cached.json::<Value>().await.unwrap())["choices"][0]["message"]["content"],
        "Hello"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let streamed = http
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth("k-local-123")
        .json(&chat_body("你好，流式", "English", true))
        .send()
        .await
        .unwrap();
    assert_eq!(streamed.status(), 200);
    assert!(streamed
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .starts_with("text/event-stream"));
    assert_eq!(
        streamed
            .headers()
            .get("cache-control")
            .unwrap()
            .to_str()
            .unwrap(),
        "no-cache, no-transform"
    );
    let sse = streamed.text().await.unwrap();
    assert!(sse.contains(r#""object":"chat.completion.chunk""#));
    assert!(sse.contains(r#""content":"Hello""#));
    assert!(sse.contains(r#""finish_reason":"stop""#));
    assert!(sse.ends_with("data: [DONE]\n\n"));

    let preflight = http
        .request(reqwest::Method::OPTIONS, format!("{base}/v1/models"))
        .send()
        .await
        .unwrap();
    assert_eq!(preflight.status(), 204);
    assert_eq!(
        preflight
            .headers()
            .get("access-control-allow-origin")
            .unwrap(),
        "*"
    );

    let wrong_method = http
        .get(format!("{base}/v1/chat/completions"))
        .bearer_auth("k-local-123")
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_method.status(), 405);

    handle.stop().await;
}

#[tokio::test]
async fn summary_skip_placeholder_fallback_and_validation_errors() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_mock = calls.clone();
    let transport = Arc::new(MockTransport::new(move |_: HttpRequest| {
        let calls = calls_for_mock.clone();
        async move {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(azure_ok("Hello"))
        }
    }));
    let state = state_with(None, transport.clone(), "auto");
    let (handle, base) = start(state).await;
    let http = reqwest::Client::new();

    let summary = http
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({
            "model": "auto",
            "messages": [
                {"role": "system", "content": "Please summarize webpage reference material."},
                {"role": "user", "content": "A very long page"}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(summary.status(), 200);
    let summary = summary.json::<Value>().await.unwrap();
    assert_eq!(summary["choices"][0]["message"]["content"], "");
    assert_eq!(summary["usage"]["total_tokens"], 0);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let summary_sse = http
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({
            "model": "auto",
            "stream": true,
            "messages": [
                {"role": "system", "content": "summarize webpage reference material"},
                {"role": "user", "content": "A very long page"}
            ]
        }))
        .send()
        .await
        .unwrap();
    let body = summary_sse.text().await.unwrap();
    assert!(body.contains(r#""content":"""#));
    assert!(body.ends_with("data: [DONE]\n\n"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let placeholder = http
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({
            "messages": [
                {"role": "system", "content": "{{to}}"},
                {"role": "user", "content": "Hello"}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(placeholder.status(), 200);
    let captured = transport.calls().pop().unwrap();
    assert!(captured.url.query().unwrap().contains("to=zh-Hans"));

    let bad_language = http
        .post(format!("{base}/v1/chat/completions"))
        .json(&chat_body("hello", "Klingon", false))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_language.status(), 400);
    assert_eq!(
        bad_language.json::<Value>().await.unwrap()["error"]["code"],
        "unsupported_language"
    );

    let missing_target = http
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({"messages": [{"role": "user", "content": "hello"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(missing_target.status(), 400);
    assert_eq!(
        missing_target.json::<Value>().await.unwrap()["error"]["code"],
        "missing_target_language"
    );

    let invalid_json = http
        .post(format!("{base}/v1/chat/completions"))
        .header("content-type", "application/json")
        .body("{not json")
        .send()
        .await
        .unwrap();
    assert_eq!(invalid_json.status(), 400);
    assert_eq!(
        invalid_json.json::<Value>().await.unwrap()["error"]["code"],
        "invalid_json"
    );

    handle.stop().await;
}

#[tokio::test]
async fn upstream_body_never_leaks_through_http_error() {
    let canary = "HTTP_CANARY_UPSTREAM_999";
    let transport = Arc::new(MockTransport::new(move |_| async move {
        Ok(HttpResponse::new(
            401,
            format!(r#"{{"error":{{"message":"{canary}"}}}}"#),
        ))
    }));
    let state = state_with(None, transport, "auto");
    let (handle, base) = start(state).await;
    let response = reqwest::Client::new()
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({
            "model": "azure",
            "messages": [
                {"role": "system", "content": "English"},
                {"role": "user", "content": "hello"}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 502);
    let text = response.text().await.unwrap();
    assert!(!text.contains(canary));
    handle.stop().await;
}

#[tokio::test]
async fn server_binds_loopback_only() {
    let transport = Arc::new(MockTransport::new(|_| async { Ok(azure_ok("ok")) }));
    let state = state_with(None, transport, "auto");
    let (handle, _base) = start(state).await;
    assert!(handle.local_addr().ip().is_loopback());
    assert_eq!(handle.local_addr().ip().to_string(), "127.0.0.1");
    handle.stop().await;
}

#[tokio::test]
async fn deeplx_compatible_translate_route_uses_local_auth_and_returns_upstream_payload() {
    use axum::http::StatusCode;
    use axum::routing::post;
    use tokio::net::TcpListener;
    use axum::{Json, Router};

    let app = Router::new().route(
        "/translate",
        post(|| async {
            (
                StatusCode::OK,
                Json(json!({
                    "code": 200,
                    "id": 12345,
                    "data": "Hello from DeepLX",
                    "source_lang": "ZH",
                    "target_lang": "EN"
                })),
            )
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let transport = Arc::new(MockTransport::new(|_: HttpRequest| async {
        Ok(azure_ok("unused"))
    }));
    let state = state_with(Some("k-local-123"), transport, "auto");
    state.shared.deeplx.apply_config(DeepLxConfig {
        enabled: true,
        nodes: vec![DeepLxNode {
            id: "local-node".to_string(),
            name: "Local test".to_string(),
            url: format!("http://{upstream_addr}/translate"),
            enabled: true,
            token: String::new(),
        }],
        timeout_ms: 2_000,
        cooldown_secs: 30,
        max_attempts: 1,
    }, 1).unwrap();

    let (handle, base) = start(state).await;
    let http = reqwest::Client::new();
    let denied = http
        .post(format!("{base}/translate"))
        .json(&json!({"text": "你好", "target_lang": "EN"}))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 401);

    let response = http
        .post(format!("{base}/translate"))
        .bearer_auth("k-local-123")
        .json(&json!({
            "text": "你好",
            "source_lang": "ZH",
            "target_lang": "EN"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.headers().get("x-translateroute-deeplx-node").unwrap(),
        "local-node"
    );
    let body = response.json::<Value>().await.unwrap();
    assert_eq!(body["code"], 200);
    assert_eq!(body["data"], "Hello from DeepLX");

    let alias = http
        .post(format!("{base}/deeplx/translate"))
        .bearer_auth("k-local-123")
        .json(&json!({"text": "你好", "target_lang": "EN"}))
        .send()
        .await
        .unwrap();
    assert_eq!(alias.status(), 200);
    handle.stop().await;
}


//! Local OpenAI-compatible Axum server, bound strictly to 127.0.0.1.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use thiserror::Error;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::parser::{parse_chat_payload, ParseOutcome};
use crate::{AppState, TranslationError};

pub const BODY_LIMIT_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_SOURCE_CHARS: usize = 200_000;

#[derive(Debug, Error)]
pub enum ServerError {
    #[error("failed to bind 127.0.0.1: {0}")]
    Bind(#[from] std::io::Error),
}

pub struct ServerHandle {
    addr: SocketAddr,
    shutdown: Option<oneshot::Sender<()>>,
    join: JoinHandle<()>,
}

impl ServerHandle {
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    pub async fn stop(mut self) {
        if let Some(sender) = self.shutdown.take() {
            let _ = sender.send(());
        }
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), self.join).await;
    }
}

pub async fn start_server(state: Arc<AppState>, port: u16) -> Result<ServerHandle, ServerError> {
    // Strictly loopback. Never derive this from user-provided host input.
    let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let listener = TcpListener::bind(address).await?;
    let addr = listener.local_addr()?;
    let (shutdown, receiver) = oneshot::channel::<()>();
    let app = router(state);
    let join = tokio::spawn(async move {
        let result = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = receiver.await;
            })
            .await;
        if let Err(error) = result {
            tracing::error!(error = %error, "local TranslateRoute server stopped");
        }
    });
    Ok(ServerHandle {
        addr,
        shutdown: Some(shutdown),
        join,
    })
}

fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/healthz", get(healthz).options(options))
        .route("/v1/models", get(models).options(options))
        .route("/translate", post(deeplx_translate).options(options))
        .route("/deeplx/translate", post(deeplx_translate).options(options))
        .route(
            "/v1/chat/completions",
            post(chat_completions).options(options),
        )
        .layer(DefaultBodyLimit::max(BODY_LIMIT_BYTES))
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

async fn security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    if !headers.contains_key(header::CACHE_CONTROL) {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        HeaderName::from_static("x-frame-options"),
        HeaderValue::from_static("DENY"),
    );
    // The local endpoint is intentionally usable by browser extensions.
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, PUT, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Authorization, Content-Type"),
    );
    headers.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        HeaderValue::from_static("86400"),
    );
    response
}

async fn options() -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn healthz() -> Response {
    Json(json!({ "ok": true })).into_response()
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    let (scheme, token) = raw.split_once(' ')?;
    if scheme.eq_ignore_ascii_case("bearer") {
        let token = token.trim();
        if !token.is_empty() {
            return Some(token);
        }
    }
    None
}

fn constant_time_equal(left: &str, right: &str) -> bool {
    let left = Sha256::digest(left.as_bytes());
    let right = Sha256::digest(right.as_bytes());
    left.as_slice().ct_eq(right.as_slice()).into()
}

fn unauthorized() -> Response {
    let mut response = error_response(
        StatusCode::UNAUTHORIZED,
        "invalid_api_key",
        "Invalid API key",
        "invalid_request_error",
    );
    response
        .headers_mut()
        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    response
}

fn authorize(state: &AppState, headers: &HeaderMap) -> Result<(), Response> {
    let expected = state.config.read().expect("config").local_api_key.clone();
    let Some(expected) = expected else {
        return Ok(());
    };
    match bearer_token(headers) {
        Some(token) if constant_time_equal(token, &expected) => Ok(()),
        _ => Err(unauthorized()),
    }
}

fn error_response(
    status: StatusCode,
    code: impl Into<String>,
    message: impl Into<String>,
    error_type: &str,
) -> Response {
    (
        status,
        Json(json!({
            "error": {
                "message": message.into(),
                "type": error_type,
                "code": code.into(),
            }
        })),
    )
        .into_response()
}

fn translation_error_response(error: TranslationError) -> Response {
    let error_type = match error.code.as_str() {
        "model_not_found"
        | "provider_disabled"
        | "unsupported_language"
        | "unsupported_provider"
        | "empty_source_text" => "invalid_request_error",
        "provider_timeout"
        | "provider_network_error"
        | "provider_api_error"
        | "provider_invalid_response"
        | "provider_invalid_configuration" => "provider_error",
        code if code.starts_with("provider_http_") => "provider_error",
        _ => "server_error",
    };
    let mut body = json!({
        "error": {
            "message": error.message,
            "type": error_type,
            "code": error.code,
            "retryable": error.retryable,
        }
    });
    if let Some(details) = error.details {
        if let Some(object) = body.get_mut("error").and_then(Value::as_object_mut) {
            object.insert("details".to_string(), details);
        }
    }
    (
        StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_GATEWAY),
        Json(body),
    )
        .into_response()
}

async fn models(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(response) = authorize(&state, &headers) {
        return response;
    }
    let mut ids = vec!["auto".to_string(), "fast".to_string()];
    for provider in state.shared.providers() {
        if provider.enabled && provider.configured() {
            ids.push(provider.id);
        }
    }
    let data: Vec<Value> = ids
        .into_iter()
        .map(|id| {
            json!({
                "id": id,
                "object": "model",
                "created": 1_700_000_000,
                "owned_by": "translateroute",
            })
        })
        .collect();
    Json(json!({ "object": "list", "data": data })).into_response()
}

fn completion_id() -> String {
    let simple = Uuid::new_v4().simple().to_string();
    format!("chatcmpl-{}", &simple[..24])
}

fn estimate_tokens(text: &str) -> i64 {
    let length = text.chars().count();
    if length == 0 {
        0
    } else {
        ((length as f64) / 4.0).ceil().max(1.0) as i64
    }
}

fn completion_json(model: &str, content: &str, origin_text: &str) -> Value {
    let prompt_tokens = estimate_tokens(origin_text);
    let completion_tokens = estimate_tokens(content);
    json!({
        "id": completion_id(),
        "object": "chat.completion",
        "created": Utc::now().timestamp(),
        "model": model,
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": content},
            "finish_reason": "stop",
        }],
        "usage": {
            "prompt_tokens": prompt_tokens,
            "completion_tokens": completion_tokens,
            "total_tokens": prompt_tokens + completion_tokens,
        },
    })
}

fn sse_chunk(
    id: &str,
    model: &str,
    created: i64,
    delta: Value,
    finish_reason: Option<&str>,
) -> String {
    let chunk = json!({
        "id": id,
        "object": "chat.completion.chunk",
        "created": created,
        "model": model,
        "choices": [{
            "index": 0,
            "delta": delta,
            "finish_reason": finish_reason,
        }],
    });
    format!("data: {chunk}\n\n")
}

fn sse_body(model: &str, content: &str) -> String {
    let id = completion_id();
    let created = Utc::now().timestamp();
    let mut body = String::new();
    body.push_str(&sse_chunk(
        &id,
        model,
        created,
        json!({"role": "assistant", "content": ""}),
        None,
    ));
    body.push_str(&sse_chunk(
        &id,
        model,
        created,
        json!({"content": content}),
        None,
    ));
    body.push_str(&sse_chunk(&id, model, created, json!({}), Some("stop")));
    body.push_str("data: [DONE]\n\n");
    body
}

fn sse_response(model: &str, content: &str) -> Response {
    let body = sse_body(model, content);
    let chunks: Vec<Result<Bytes, std::convert::Infallible>> = body
        .as_bytes()
        .chunks(4096)
        .map(|chunk| Ok(Bytes::copy_from_slice(chunk)))
        .collect();
    let mut response = Response::new(Body::from_stream(tokio_stream::iter(chunks)));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-transform"),
    );
    headers.insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
    headers.insert(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    response
}

fn json_completion_response(model: &str, content: &str, origin_text: &str) -> Response {
    Json(completion_json(model, content, origin_text)).into_response()
}


fn deeplx_error_response(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(json!({
            "code": status.as_u16(),
            "message": message,
            "error_code": code,
            "data": null,
        })),
    ).into_response()
}

async fn deeplx_translate(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    if let Err(response) = authorize(&state, &headers) {
        return response;
    }
    let Json(payload) = match body {
        Ok(body) => body,
        Err(rejection) => {
            let status = rejection.status();
            let (code, message) = if status == StatusCode::PAYLOAD_TOO_LARGE {
                ("request_too_large", "Request body is too large")
            } else {
                ("invalid_json", "Request body must be valid JSON")
            };
            return deeplx_error_response(status, code, message);
        }
    };
    match state.shared.deeplx.translate(payload).await {
        Ok(result) => {
            state.db.log_event_safe(
                "INFO",
                None,
                &format!("DeepLX translated via node {}", result.node_id),
                Some(&json!({
                    "node_id": result.node_id.clone(),
                    "latency_ms": result.latency_ms,
                })),
                Utc::now(),
            );
            let mut response = Json(result.response).into_response();
            response.headers_mut().insert(
                HeaderName::from_static("x-translateroute-deeplx-node"),
                HeaderValue::try_from(result.node_id.as_str())
                    .unwrap_or_else(|_| HeaderValue::from_static("unknown")),
            );
            response.headers_mut().insert(
                HeaderName::from_static("x-translateroute-deeplx-latency-ms"),
                HeaderValue::try_from(result.latency_ms.to_string().as_str())
                    .unwrap_or_else(|_| HeaderValue::from_static("0")),
            );
            response
        }
        Err(error) => {
            let status = StatusCode::from_u16(error.status_code())
                .unwrap_or(StatusCode::BAD_GATEWAY);
            let error_details = error.details();
            state.db.log_event_safe(
                "WARN",
                None,
                &format!("DeepLX request failed ({})", error.code()),
                Some(&error_details),
                Utc::now(),
            );
            deeplx_error_response(status, error.code(), &error.to_string())
        }
    }
}

async fn chat_completions(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    if let Err(response) = authorize(&state, &headers) {
        return response;
    }
    let Json(payload) = match body {
        Ok(body) => body,
        Err(rejection) => {
            let status = rejection.status();
            let (code, message) = if status == StatusCode::PAYLOAD_TOO_LARGE {
                ("request_too_large", "Request body is too large")
            } else {
                ("invalid_json", "Request body must be valid JSON")
            };
            state.db.log_event_safe(
                "WARN",
                None,
                &format!("Chat {} ({code})", status.as_u16()),
                None,
                Utc::now(),
            );
            return error_response(status, code, message, "invalid_request_error");
        }
    };

    let outcome = match parse_chat_payload(&payload) {
        Ok(outcome) => outcome,
        Err(error) => {
            state.db.log_event_safe(
                "WARN",
                None,
                &format!("Chat {} ({}): {}", error.status, error.code, error.message),
                None,
                Utc::now(),
            );
            return error_response(
                StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_REQUEST),
                error.code,
                error.message,
                "invalid_request_error",
            );
        }
    };

    match outcome {
        ParseOutcome::SkipSummary(summary) => {
            state.db.log_event_safe(
                "INFO",
                None,
                "Skipped webpage summary preflight request (0 chars)",
                None,
                Utc::now(),
            );
            if summary.stream {
                sse_response(&summary.model, "")
            } else {
                json_completion_response(&summary.model, "", "")
            }
        }
        ParseOutcome::Translate(parsed) => {
            if parsed.origin_text.chars().count() > MAX_SOURCE_CHARS {
                return error_response(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "text_too_long",
                    "Text is too long (maximum 200,000 characters)",
                    "invalid_request_error",
                );
            }
            let config = state.config.read().expect("config").clone();
            let model = if parsed.model_explicit {
                parsed.model.clone()
            } else {
                config.routing_mode.as_str().to_string()
            };
            let bypass_cache = payload
                .get("bypass_cache")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            match state
                .orchestrator
                .translate(
                    &model,
                    &parsed.target_lang,
                    &parsed.origin_text,
                    bypass_cache,
                )
                .await
            {
                Ok(result) => {
                    if parsed.stream {
                        let mut response = sse_response(&model, &result.translated_text);
                        let provider = if result.cached {
                            "cache".to_string()
                        } else {
                            result
                                .provider_id
                                .clone()
                                .unwrap_or_else(|| "unknown".to_string())
                        };
                        response.headers_mut().insert(
                            HeaderName::from_static("x-translate-provider"),
                            HeaderValue::from_str(&provider)
                                .unwrap_or(HeaderValue::from_static("unknown")),
                        );
                        response.headers_mut().insert(
                            HeaderName::from_static("x-translate-cache"),
                            HeaderValue::from_static(if result.cached { "hit" } else { "miss" }),
                        );
                        response
                    } else {
                        let mut response = json_completion_response(
                            &model,
                            &result.translated_text,
                            &parsed.origin_text,
                        );
                        let provider = if result.cached {
                            "cache".to_string()
                        } else {
                            result.provider_id.unwrap_or_else(|| "unknown".to_string())
                        };
                        response.headers_mut().insert(
                            HeaderName::from_static("x-translate-provider"),
                            HeaderValue::from_str(&provider)
                                .unwrap_or(HeaderValue::from_static("unknown")),
                        );
                        response.headers_mut().insert(
                            HeaderName::from_static("x-translate-cache"),
                            HeaderValue::from_static(if result.cached { "hit" } else { "miss" }),
                        );
                        response
                    }
                }
                Err(error) => {
                    state.db.log_event_safe(
                        "WARN",
                        None,
                        &format!(
                            "Chat translation failed ({}): {}",
                            error.code, error.message
                        ),
                        None,
                        Utc::now(),
                    );
                    translation_error_response(error)
                }
            }
        }
    }
}

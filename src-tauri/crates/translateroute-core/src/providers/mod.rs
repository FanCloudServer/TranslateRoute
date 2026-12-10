//! Translation provider adapters (Azure, Volcengine, Aliyun).
//!
//! Provider errors are deliberately lossy: upstream HTTP bodies and API error
//! messages never enter `ProviderError`, event logs, or the local HTTP API.

pub mod aliyun;
pub mod azure;
pub mod volcengine;

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::header::{HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use thiserror::Error;
use url::Url;

pub const PROVIDER_TIMEOUT_MESSAGE: &str = "translation provider request timed out";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKind {
    Azure,
    Volcengine,
    AliyunGeneral,
    AliyunPro,
}

impl ProviderKind {
    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "azure" => Some(Self::Azure),
            "volcengine" => Some(Self::Volcengine),
            "aliyun-general" => Some(Self::AliyunGeneral),
            "aliyun-pro" => Some(Self::AliyunPro),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Azure => "azure",
            Self::Volcengine => "volcengine",
            Self::AliyunGeneral => "aliyun-general",
            Self::AliyunPro => "aliyun-pro",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Azure => "Azure Translator",
            Self::Volcengine => "Volcengine",
            Self::AliyunGeneral => "Aliyun General",
            Self::AliyunPro => "Aliyun Pro",
        }
    }
}

/// Conservative billing units reserved before an upstream call.
///
/// Azure bills UTF-16 code units (surrogate pairs count twice); Volcengine and
/// Aliyun bill Unicode scalar values. Settlement still prefers the provider's
/// authoritative usage header when it is available.
pub fn reservation_units(kind: ProviderKind, text: &str) -> i64 {
    match kind {
        ProviderKind::Azure => text.encode_utf16().count() as i64,
        ProviderKind::Volcengine | ProviderKind::AliyunGeneral | ProviderKind::AliyunPro => {
            text.chars().count() as i64
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderUsage {
    pub effective_used: i64,
    pub month_key: String,
    pub status: String,
}

impl Default for ProviderUsage {
    fn default() -> Self {
        Self {
            effective_used: 0,
            month_key: String::new(),
            status: "normal".to_string(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ProviderSnapshot {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_priority")]
    pub priority: i64,
    #[serde(default)]
    pub monthly_limit: i64,
    #[serde(default = "default_warn_ratio")]
    pub warn_ratio: f64,
    #[serde(default = "default_block_ratio")]
    pub block_ratio: f64,
    #[serde(default = "default_timezone")]
    pub reset_timezone: String,
    // Credentials are deliberately excluded from serialization. They are
    // received from the ARM bootstrap endpoint and then kept in memory only;
    // accidental JSON logging or IPC serialization must never expose them.
    #[serde(default, skip_serializing)]
    pub credentials: Map<String, Value>,
    #[serde(default)]
    pub usage: ProviderUsage,
}

fn default_true() -> bool {
    true
}

fn default_priority() -> i64 {
    100
}

fn default_warn_ratio() -> f64 {
    0.8
}

fn default_block_ratio() -> f64 {
    0.95
}

fn default_timezone() -> String {
    "UTC".to_string()
}

impl fmt::Debug for ProviderSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderSnapshot")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("enabled", &self.enabled)
            .field("priority", &self.priority)
            .field("monthly_limit", &self.monthly_limit)
            .field("warn_ratio", &self.warn_ratio)
            .field("block_ratio", &self.block_ratio)
            .field("reset_timezone", &self.reset_timezone)
            .field(
                "credentials",
                &if self.credentials.is_empty() {
                    "<none>"
                } else {
                    "<redacted>"
                },
            )
            .field("usage", &self.usage)
            .finish()
    }
}

impl ProviderSnapshot {
    pub fn configured(&self) -> bool {
        match self.id.as_str() {
            "azure" => self
                .credential("api_key")
                .or_else(|| self.credential("subscription_key"))
                .is_some(),
            "volcengine" => {
                self.credential("access_key_id").is_some()
                    && self.credential("secret_access_key").is_some()
            }
            "aliyun-general" | "aliyun-pro" => {
                self.credential("access_key_id").is_some()
                    && self.credential("access_key_secret").is_some()
            }
            _ => false,
        }
    }

    pub fn credential(&self, name: &str) -> Option<String> {
        credential_value(&self.credentials, &[name])
    }

    /// Effective used baseline for a month. Stale month snapshots count as 0
    /// until the next sync refreshes them.
    pub fn effective_used_for(&self, month_key: &str) -> i64 {
        if self.usage.month_key == month_key {
            self.usage.effective_used.max(0)
        } else {
            0
        }
    }

    pub fn block_limit(&self) -> i64 {
        ((self.monthly_limit as f64) * self.block_ratio).floor() as i64
    }

    pub fn warn_limit(&self) -> i64 {
        ((self.monthly_limit as f64) * self.warn_ratio).floor() as i64
    }
}

pub fn credential_value(credentials: &Map<String, Value>, names: &[&str]) -> Option<String> {
    for name in names {
        if let Some(value) = credentials.get(*name) {
            if let Some(text) = value.as_str() {
                let text = text.trim();
                if !text.is_empty() {
                    return Some(text.to_string());
                }
            }
        }
    }
    None
}

#[derive(Debug, Clone)]
pub struct TranslateRequest {
    pub target_lang: String,
    pub text: String,
    pub source_lang: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TranslateResponse {
    pub translated_text: String,
    pub billed_chars: i64,
    pub detected_source_lang: Option<String>,
}

#[derive(Debug, Error)]
#[error("{message}")]
pub struct ProviderError {
    pub provider_id: String,
    pub status: u16,
    pub code: String,
    pub message: String,
    pub retryable: bool,
    pub provider_status: Option<u16>,
    pub request_id: Option<String>,
}

impl ProviderError {
    pub fn new(
        provider_id: impl Into<String>,
        status: u16,
        code: impl Into<String>,
        message: impl Into<String>,
        retryable: bool,
        provider_status: Option<u16>,
        request_id: Option<String>,
    ) -> Self {
        Self {
            provider_id: provider_id.into(),
            status,
            code: code.into(),
            message: message.into(),
            retryable,
            provider_status,
            request_id,
        }
    }

    pub fn not_configured(provider_id: &str, message: &str) -> Self {
        Self::new(
            provider_id,
            503,
            "provider_not_configured",
            message,
            false,
            None,
            None,
        )
    }

    pub fn timeout(provider_id: &str) -> Self {
        Self::new(
            provider_id,
            504,
            "provider_timeout",
            format!(
                "{} timed out",
                ProviderKind::from_id(provider_id)
                    .map(ProviderKind::display_name)
                    .unwrap_or("Translation provider")
            ),
            true,
            Some(504),
            None,
        )
    }

    pub fn network(provider_id: &str) -> Self {
        Self::new(
            provider_id,
            502,
            "provider_network_error",
            format!(
                "{} network error",
                ProviderKind::from_id(provider_id)
                    .map(ProviderKind::display_name)
                    .unwrap_or("Translation provider")
            ),
            true,
            Some(502),
            None,
        )
    }

    pub fn details(&self) -> Value {
        serde_json::json!({
            "provider_id": self.provider_id,
            "provider_status": self.provider_status,
            "request_id": self.request_id,
        })
    }
}

pub fn is_retryable_status(status: u16) -> bool {
    status == 408 || status == 425 || status == 429 || status >= 500
}

/// Keep only short, alphanumeric diagnostic tokens. Never accept free-form
/// upstream text that could contain secrets or body fragments.
pub fn safe_diagnostic_token(value: Option<&str>, max_length: usize) -> Option<String> {
    let value = value?.trim();
    if value.is_empty() || value.len() > max_length {
        return None;
    }
    if value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        Some(value.to_string())
    } else {
        None
    }
}

pub fn diagnostic_suffix(code: Option<&str>, request_id: Option<&str>) -> String {
    let mut parts = Vec::new();
    if let Some(code) = code {
        parts.push(format!("code: {code}"));
    }
    if let Some(request_id) = request_id {
        parts.push(format!("request ID: {request_id}"));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" ({})", parts.join(", "))
    }
}

#[derive(Clone)]
pub struct HttpRequest {
    pub method: String,
    pub url: Url,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

impl fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let headers: Vec<(&str, &str)> = self
            .headers
            .iter()
            .map(|(name, value)| {
                let visible = if is_sensitive_header(name) {
                    "<redacted>"
                } else {
                    value.as_str()
                };
                (name.as_str(), visible)
            })
            .collect();
        f.debug_struct("HttpRequest")
            .field("method", &self.method)
            .field("url", &safe_debug_url(&self.url))
            .field("headers", &headers)
            .field(
                "body",
                &self
                    .body
                    .as_ref()
                    .map(|body| format!("<{} bytes redacted>", body.len())),
            )
            .finish()
    }
}

fn safe_debug_url(url: &Url) -> String {
    let mut safe = url.clone();
    let _ = safe.set_username("");
    let _ = safe.set_password(None);
    safe.set_query(None);
    safe.set_fragment(None);
    safe.to_string()
}

fn is_sensitive_header(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "authorization"
            | "proxy-authorization"
            | "cookie"
            | "set-cookie"
            | "ocp-apim-subscription-key"
            | "x-acs-signature"
            | "x-api-key"
    )
}

#[derive(Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut header_names: Vec<&str> = self.headers.keys().map(String::as_str).collect();
        header_names.sort_unstable();
        f.debug_struct("HttpResponse")
            .field("status", &self.status)
            .field("headers", &header_names)
            .field("body", &format!("<{} bytes redacted>", self.body.len()))
            .finish()
    }
}

impl HttpResponse {
    pub fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            headers: HashMap::new(),
            body: body.into(),
        }
    }

    pub fn json(status: u16, value: &Value) -> Self {
        let mut response = Self::new(status, serde_json::to_vec(value).unwrap_or_default());
        response
            .headers
            .insert("content-type".to_string(), "application/json".to_string());
        response
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers
            .insert(name.to_ascii_lowercase(), value.to_string());
        self
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }

    pub fn json_value(&self) -> Result<Value, ProviderError> {
        serde_json::from_slice(&self.body).map_err(|_| {
            ProviderError::new(
                "unknown",
                502,
                "provider_invalid_response",
                "Translation provider returned invalid JSON",
                true,
                Some(self.status),
                None,
            )
        })
    }
}

#[derive(Debug, Clone)]
pub struct TransportError {
    pub timeout: bool,
    pub message: String,
}

impl TransportError {
    pub fn timeout() -> Self {
        Self {
            timeout: true,
            message: "transport timeout".to_string(),
        }
    }

    pub fn network(message: impl Into<String>) -> Self {
        Self {
            timeout: false,
            message: message.into(),
        }
    }
}

pub type TransportFuture<'a> =
    Pin<Box<dyn Future<Output = Result<HttpResponse, TransportError>> + Send + 'a>>;

pub trait Transport: Send + Sync {
    fn send<'a>(&'a self, request: HttpRequest) -> TransportFuture<'a>;
}

#[derive(Clone)]
pub struct ReqwestTransport {
    client: reqwest::Client,
}

impl fmt::Debug for ReqwestTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReqwestTransport").finish_non_exhaustive()
    }
}

impl ReqwestTransport {
    pub fn new() -> Result<Self, reqwest::Error> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .pool_idle_timeout(Duration::from_secs(90))
            .user_agent("TranslateRoute/0.1")
            .build()?;
        Ok(Self { client })
    }

    pub fn from_client(client: reqwest::Client) -> Self {
        Self { client }
    }
}

impl Transport for ReqwestTransport {
    fn send<'a>(&'a self, request: HttpRequest) -> TransportFuture<'a> {
        Box::pin(async move {
            let method = reqwest::Method::from_bytes(request.method.as_bytes())
                .map_err(|_| TransportError::network("invalid HTTP method"))?;
            let mut builder = self.client.request(method, request.url);
            for (name, value) in &request.headers {
                let name = HeaderName::from_bytes(name.as_bytes())
                    .map_err(|_| TransportError::network("invalid header name"))?;
                let value = HeaderValue::from_str(value)
                    .map_err(|_| TransportError::network("invalid header value"))?;
                builder = builder.header(name, value);
            }
            if let Some(body) = request.body {
                builder = builder.body(body);
            }
            let response = builder.send().await.map_err(|error| {
                if error.is_timeout() {
                    TransportError::timeout()
                } else {
                    TransportError::network(format!(
                        "request failed: {}",
                        if error.is_connect() {
                            "connection error"
                        } else if error.is_body() {
                            "body error"
                        } else if error.is_decode() {
                            "decode error"
                        } else {
                            "network error"
                        }
                    ))
                }
            })?;
            let status = response.status().as_u16();
            let mut headers = HashMap::new();
            for (name, value) in response.headers() {
                if let Ok(value) = value.to_str() {
                    headers.insert(name.as_str().to_ascii_lowercase(), value.to_string());
                }
            }
            // Read the whole body under the same future so a provider that
            // stalls after headers cannot escape the caller's timeout.
            let body = response.bytes().await.map_err(|error| {
                if error.is_timeout() {
                    TransportError::timeout()
                } else {
                    TransportError::network("response body error")
                }
            })?;
            Ok(HttpResponse {
                status,
                headers,
                body: body.to_vec(),
            })
        })
    }
}

pub async fn send_with_timeout(
    transport: &dyn Transport,
    request: HttpRequest,
    timeout: Duration,
    provider_id: &str,
) -> Result<HttpResponse, ProviderError> {
    match tokio::time::timeout(timeout, transport.send(request)).await {
        Ok(Ok(response)) => Ok(response),
        Ok(Err(error)) if error.timeout => Err(ProviderError::timeout(provider_id)),
        Ok(Err(_)) => Err(ProviderError::network(provider_id)),
        Err(_) => Err(ProviderError::timeout(provider_id)),
    }
}

pub async fn translate(
    kind: ProviderKind,
    credentials: &Map<String, Value>,
    request: &TranslateRequest,
    transport: &dyn Transport,
    timeout: Duration,
) -> Result<TranslateResponse, ProviderError> {
    match kind {
        ProviderKind::Azure => azure::translate(credentials, request, transport, timeout).await,
        ProviderKind::Volcengine => {
            volcengine::translate(credentials, request, transport, timeout).await
        }
        ProviderKind::AliyunGeneral | ProviderKind::AliyunPro => {
            aliyun::translate(kind, credentials, request, transport, timeout).await
        }
    }
}

/// Small in-process transport used by unit/integration tests.
#[doc(hidden)]
pub mod testing {
    use super::*;

    type Handler = Arc<
        dyn Fn(
                HttpRequest,
            )
                -> Pin<Box<dyn Future<Output = Result<HttpResponse, TransportError>> + Send>>
            + Send
            + Sync,
    >;

    pub struct MockTransport {
        handler: Handler,
        calls: Mutex<Vec<HttpRequest>>,
    }

    impl MockTransport {
        pub fn new<F, Fut>(handler: F) -> Self
        where
            F: Fn(HttpRequest) -> Fut + Send + Sync + 'static,
            Fut: Future<Output = Result<HttpResponse, TransportError>> + Send + 'static,
        {
            Self {
                handler: Arc::new(move |request| Box::pin(handler(request))),
                calls: Mutex::new(Vec::new()),
            }
        }

        pub fn json(status: u16, value: &Value) -> HttpResponse {
            HttpResponse::json(status, value)
        }

        pub fn calls(&self) -> Vec<HttpRequest> {
            self.calls.lock().expect("mock calls").clone()
        }

        pub fn call_count(&self) -> usize {
            self.calls.lock().expect("mock calls").len()
        }
    }

    impl Transport for MockTransport {
        fn send<'a>(&'a self, request: HttpRequest) -> TransportFuture<'a> {
            self.calls.lock().expect("mock calls").push(request.clone());
            (self.handler)(request)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::MockTransport;
    use super::*;
    use serde_json::json;

    fn credentials() -> Map<String, Value> {
        serde_json::from_value(json!({
            "api_key": "k-1",
            "access_key_id": "dummy-access-key",
            "secret_access_key": "sk-1",
            "access_key_secret": "sk-1"
        }))
        .unwrap()
    }

    fn request(target: &str, text: &str) -> TranslateRequest {
        TranslateRequest {
            target_lang: target.to_string(),
            text: text.to_string(),
            source_lang: None,
        }
    }

    #[test]
    fn provider_ids_and_limits() {
        assert_eq!(ProviderKind::from_id("azure"), Some(ProviderKind::Azure));
        assert_eq!(
            ProviderKind::from_id("aliyun-pro"),
            Some(ProviderKind::AliyunPro)
        );
        assert_eq!(ProviderKind::from_id("unknown"), None);
        assert_eq!(ProviderKind::Azure.id(), "azure");
    }

    #[test]
    fn reservation_units_follow_provider_billing_units() {
        // U+1F600 is a surrogate pair in UTF-16 and one scalar value.
        let text = "😀".repeat(600);
        assert_eq!(text.chars().count(), 600);
        assert_eq!(reservation_units(ProviderKind::Azure, &text), 1200);
        assert_eq!(reservation_units(ProviderKind::Volcengine, &text), 600);
        assert_eq!(reservation_units(ProviderKind::AliyunGeneral, &text), 600);
        assert_eq!(reservation_units(ProviderKind::AliyunPro, &text), 600);

        // BMP characters are one code unit in both accounting schemes.
        assert_eq!(reservation_units(ProviderKind::Azure, "你好abc"), 5);
    }

    #[test]
    fn azure_uses_metered_usage_header_and_detected_language() {
        let transport = MockTransport::new(|_| async {
            Ok(HttpResponse::json(
                200,
                &json!([{
                    "detectedLanguage": {"language": "zh-Hans", "score": 1.0},
                    "translations": [{"text": "Hello, world", "to": "en"}]
                }]),
            )
            .with_header("X-Metered-Usage", "7"))
        });
        let result = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(azure::translate(
                &credentials(),
                &request("en", "你好，世界"),
                &transport,
                Duration::from_secs(2),
            ))
            .unwrap();
        assert_eq!(result.translated_text, "Hello, world");
        assert_eq!(result.billed_chars, 7);
        assert_eq!(result.detected_source_lang.as_deref(), Some("zh-Hans"));
    }

    #[test]
    fn azure_falls_back_to_utf16_count_without_metered_header() {
        let transport = MockTransport::new(|_| async {
            Ok(HttpResponse::json(
                200,
                &json!([{"translations": [{"text": "ok"}]}]),
            ))
        });
        let result = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(azure::translate(
                &credentials(),
                &request("en", "a😀"),
                &transport,
                Duration::from_secs(2),
            ))
            .unwrap();
        assert_eq!(result.billed_chars, 3); // 'a' + surrogate pair
    }

    #[test]
    fn custom_endpoint_is_preserved() {
        let transport = MockTransport::new(|_| async {
            Ok(HttpResponse::json(
                200,
                &json!([{"translations": [{"text": "ok"}]}]),
            ))
        });
        let mut creds = credentials();
        creds.insert(
            "endpoint".to_string(),
            json!("https://example.test/custom/translate?foo=bar"),
        );
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(azure::translate(
                &creds,
                &request("ja", "hello"),
                &transport,
                Duration::from_secs(2),
            ))
            .unwrap();
        let call = transport.calls().pop().unwrap();
        assert_eq!(call.url.path(), "/custom/translate");
        assert!(call.url.query().unwrap().contains("foo=bar"));
        assert!(call.url.query().unwrap().contains("to=ja"));

        let mut creds = credentials();
        creds.insert(
            "endpoint".to_string(),
            json!("https://example.test/custom/translate?foo=bar&to=fr&api-version=2.0"),
        );
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(azure::translate(
                &creds,
                &request("ja", "hello"),
                &transport,
                Duration::from_secs(2),
            ))
            .unwrap();
        let call = transport.calls().pop().unwrap();
        let pairs: Vec<(String, String)> = call
            .url
            .query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        assert_eq!(
            pairs
                .iter()
                .filter(|(key, _)| key == "to")
                .map(|(_, value)| value.as_str())
                .collect::<Vec<_>>(),
            vec!["ja"]
        );
        assert_eq!(
            pairs
                .iter()
                .filter(|(key, _)| key == "api-version")
                .map(|(_, value)| value.as_str())
                .collect::<Vec<_>>(),
            vec!["3.0"]
        );
        assert_eq!(
            pairs
                .iter()
                .filter(|(key, _)| key == "foo")
                .map(|(_, value)| value.as_str())
                .collect::<Vec<_>>(),
            vec!["bar"]
        );
    }

    #[test]
    fn volcengine_v4_signature_matches_reference_vector() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-01-02T03:04:05Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let built =
            volcengine::build_request(&credentials(), &request("en", "你好，世界"), now).unwrap();
        assert_eq!(built.signed.amz_date, "20260102T030405Z");
        assert_eq!(
            built.signed.payload_hash,
            "bd43d944f5f74720f542b2013010418405c008a6f7043e882ef19a30778cca3a"
        );
        assert_eq!(
            built.signed.signature,
            "2b888f896102d42dde348aef9f15ad3bbafe5739586c4749d3059ce2db9a098b"
        );
        assert_eq!(
            built.body,
            r#"{"TargetLanguage":"en","TextList":["你好，世界"]}"#
        );
        assert!(built
            .signed
            .authorization
            .starts_with("HMAC-SHA256 Credential="));
        assert!(built
            .signed
            .authorization
            .contains("SignedHeaders=content-type;host;x-content-sha256;x-date"));
    }

    #[test]
    fn volcengine_omits_source_language_for_auto() {
        let now = chrono::Utc::now();
        let mut req = request("en", "hello");
        req.source_lang = Some("auto".to_string());
        let built = volcengine::build_request(&credentials(), &req, now).unwrap();
        assert!(!built.body.contains("SourceLanguage"));

        req.source_lang = Some("zh".to_string());
        let built = volcengine::build_request(&credentials(), &req, now).unwrap();
        assert!(built.body.contains(r#""SourceLanguage":"zh""#));
    }

    #[test]
    fn aliyun_rpc_signatures_match_reference_vectors() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-01-02T03:04:05Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let general = aliyun::build_request(
            ProviderKind::AliyunGeneral,
            &credentials(),
            &request("en", "你好，世界"),
            now,
            "nonce-fixed-123",
        )
        .unwrap();
        assert_eq!(general.signature, "H/fAQ9okJVlvuGbt1kCsRhVQSnc=");
        assert!(general.string_to_sign.starts_with("POST&%2F&"));
        assert_eq!(general.params.get("Action").unwrap(), "TranslateGeneral");
        assert_eq!(general.params.get("Scene").unwrap(), "general");
        assert_eq!(general.params.get("FormatType").unwrap(), "text");
        assert_eq!(general.params.get("SourceLanguage").unwrap(), "auto");

        let pro = aliyun::build_request(
            ProviderKind::AliyunPro,
            &credentials(),
            &request("en", "你好，世界"),
            now,
            "nonce-fixed-123",
        )
        .unwrap();
        assert_eq!(pro.signature, "Hev9xR8cSPCo17wat+IdXTObMDA=");
        assert_eq!(pro.params.get("Action").unwrap(), "Translate");
        assert_eq!(pro.params.get("Scene").unwrap(), "social");
    }

    #[test]
    fn provider_errors_never_contain_upstream_body_or_messages() {
        let canary = "SECRET_CANARY_999";
        let runtime = tokio::runtime::Runtime::new().unwrap();

        let body_error = runtime.block_on(async {
            let transport = MockTransport::new(move |_| async move {
                Ok(HttpResponse::new(
                    401,
                    format!(r#"{{"error":{{"code":"{canary}","message":"{canary} bad key"}}}}"#),
                ))
            });
            azure::translate(
                &credentials(),
                &request("en", "hello"),
                &transport,
                Duration::from_secs(2),
            )
            .await
            .unwrap_err()
        });
        assert!(!format!("{body_error:?}").contains(canary));
        assert!(!body_error.details().to_string().contains(canary));
        assert_eq!(body_error.provider_status, Some(401));
        assert!(!body_error.retryable);

        let volc_error = runtime.block_on(async {
            let transport = MockTransport::new(move |_| async move {
                Ok(HttpResponse::json(
                    200,
                    &json!({"ResponseMetadata": {"RequestId": "req-safe-1", "Error": {
                        "Code": "InvalidCredential", "Message": format!("{canary} bad key")
                    }}}),
                ))
            });
            volcengine::translate(
                &credentials(),
                &request("en", "hello"),
                &transport,
                Duration::from_secs(2),
            )
            .await
            .unwrap_err()
        });
        assert!(!format!("{volc_error:?}").contains(canary));
        assert!(volc_error.message.contains("InvalidCredential"));

        let aliyun_error = runtime.block_on(async {
            let transport = MockTransport::new(move |_| async move {
                Ok(HttpResponse::json(
                    200,
                    &json!({"Code": "InvalidAccessKeyId.NotFound", "Message": format!("{canary} bad key"), "RequestId": "req-safe-2"}),
                ))
            });
            aliyun::translate(
                ProviderKind::AliyunGeneral,
                &credentials(),
                &request("en", "hello"),
                &transport,
                Duration::from_secs(2),
            )
            .await
            .unwrap_err()
        });
        assert!(!format!("{aliyun_error:?}").contains(canary));
        assert!(aliyun_error.message.contains("InvalidAccessKeyId.NotFound"));
    }

    #[test]
    fn end_to_end_timeout_covers_stalled_transport() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let started = std::time::Instant::now();
        let error = runtime.block_on(async {
            let transport = MockTransport::new(|_| async {
                tokio::time::sleep(Duration::from_secs(2)).await;
                Ok(HttpResponse::new(200, "{}"))
            });
            azure::translate(
                &credentials(),
                &request("en", "hello"),
                &transport,
                Duration::from_millis(30),
            )
            .await
            .unwrap_err()
        });
        assert_eq!(error.code, "provider_timeout");
        assert!(error.retryable);
        assert!(started.elapsed() < Duration::from_millis(800));
    }

    #[test]
    fn volcengine_and_aliyun_parse_success_payloads() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let volc = runtime.block_on(async {
            let transport = MockTransport::new(|_| async {
                Ok(HttpResponse::json(
                    200,
                    &json!({"ResponseMetadata": {"RequestId": "req-1"}, "Result": {
                        "TranslationList": [{"Translation": "Hello", "DetectedLanguage": "zh"}]
                    }}),
                ))
            });
            volcengine::translate(
                &credentials(),
                &request("en", "你好"),
                &transport,
                Duration::from_secs(2),
            )
            .await
            .unwrap()
        });
        assert_eq!(volc.translated_text, "Hello");
        assert_eq!(volc.detected_source_lang.as_deref(), Some("zh"));
        assert_eq!(volc.billed_chars, 2);

        let ali = runtime.block_on(async {
            let transport = MockTransport::new(|_| async {
                Ok(HttpResponse::json(
                    200,
                    &json!({"Code": "200", "Data": {"Translated": "Hello"}}),
                ))
            });
            aliyun::translate(
                ProviderKind::AliyunGeneral,
                &credentials(),
                &request("en", "你好"),
                &transport,
                Duration::from_secs(2),
            )
            .await
            .unwrap()
        });
        assert_eq!(ali.translated_text, "Hello");
        assert_eq!(ali.billed_chars, 2);
    }

    #[test]
    fn snapshot_debug_and_configured_checks_do_not_leak_credentials() {
        let snapshot: ProviderSnapshot = serde_json::from_value(json!({
            "id": "volcengine",
            "credentials": {"access_key_id": "secret-ak", "secret_access_key": "secret-sk"}
        }))
        .unwrap();
        assert!(snapshot.configured());
        let rendered = format!("{snapshot:?}");
        assert!(!rendered.contains("secret-ak"));
        assert!(!rendered.contains("secret-sk"));
        assert_eq!(snapshot.block_limit(), 0);

        let serialized = serde_json::to_value(&snapshot).unwrap();
        assert!(serialized.get("credentials").is_none());
        assert!(!serialized.to_string().contains("secret-ak"));
        assert!(!serialized.to_string().contains("secret-sk"));
    }

    #[test]
    fn request_and_response_debug_redact_secrets_and_bodies() {
        let request = HttpRequest {
            method: "POST".to_string(),
            url: Url::parse("https://example.test/translate?token=SECRET_URL_999").unwrap(),
            headers: vec![
                (
                    "Authorization".to_string(),
                    "Bearer SECRET_AUTH_999".to_string(),
                ),
                (
                    "Ocp-Apim-Subscription-Key".to_string(),
                    "SECRET_KEY_999".to_string(),
                ),
                ("Content-Type".to_string(), "application/json".to_string()),
            ],
            body: Some(b"SECRET_BODY_999".to_vec()),
        };
        let rendered = format!("{request:?}");
        assert!(!rendered.contains("SECRET_AUTH_999"));
        assert!(!rendered.contains("SECRET_KEY_999"));
        assert!(!rendered.contains("SECRET_BODY_999"));
        assert!(!rendered.contains("SECRET_URL_999"));
        assert!(rendered.contains("application/json"));

        let response = HttpResponse::new(500, "SECRET_UPSTREAM_BODY_999");
        let rendered = format!("{response:?}");
        assert!(!rendered.contains("SECRET_UPSTREAM_BODY_999"));
        assert!(rendered.contains("redacted"));
    }
}

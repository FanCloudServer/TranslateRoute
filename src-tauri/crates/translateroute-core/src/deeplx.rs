//! DeepLX multi-node aggregation, failover, automatic retry, and latency tracking.

use std::collections::HashMap;
use std::fmt;
use std::net::IpAddr;
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use url::Url;

const MAX_NODES: usize = 8;
pub const BUILTIN_DLX_ID: &str = "builtin-dlx";
const DLX_MAX_UTF16: usize = 1500;
const MAX_TEXT_CHARS: usize = 200_000;
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const DEFAULT_RETRIES: usize = 1;

fn default_true() -> bool { true }
fn default_timeout_ms() -> u64 { 8_000 }
fn default_cooldown_secs() -> u64 { 30 }
fn default_max_attempts() -> usize { 4 }

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct DeepLxNode {
    pub id: String,
    pub name: String,
    pub url: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub token: String,
}

impl Default for DeepLxNode {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            url: String::new(),
            enabled: true,
            token: String::new(),
        }
    }
}

impl fmt::Debug for DeepLxNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeepLxNode")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("url", &self.url)
            .field("enabled", &self.enabled)
            .field("token", &if self.token.is_empty() { "" } else { "[REDACTED]" })
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct DeepLxConfig {
    pub enabled: bool,
    pub nodes: Vec<DeepLxNode>,
    pub timeout_ms: u64,
    pub cooldown_secs: u64,
    pub max_attempts: usize,
}

impl Default for DeepLxConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            nodes: Vec::new(),
            timeout_ms: default_timeout_ms(),
            cooldown_secs: default_cooldown_secs(),
            max_attempts: default_max_attempts(),
        }
    }
}

impl DeepLxConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.nodes.len() > MAX_NODES {
            return Err(format!("DeepLX 最多支持 {MAX_NODES} 个节点"));
        }
        if !(1_000..=60_000).contains(&self.timeout_ms) {
            return Err("DeepLX timeout_ms 必须在 1000–60000 之间".to_string());
        }
        if !(5..=3_600).contains(&self.cooldown_secs) {
            return Err("DeepLX cooldown_secs 必须在 5–3600 之间".to_string());
        }
        if !(1..=MAX_NODES).contains(&self.max_attempts) {
            return Err(format!("DeepLX max_attempts 必须在 1–{MAX_NODES} 之间"));
        }
        let mut ids = std::collections::HashSet::new();
        for (index, node) in self.nodes.iter().enumerate() {
            if node.id == BUILTIN_DLX_ID || node.id.is_empty()
                || node.id.len() > 64
                || !node.id.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-')
                })
                || !ids.insert(node.id.as_str())
            {
                return Err(format!("第 {} 个 DeepLX 节点 ID 无效或重复", index + 1));
            }
            if node.name.trim().is_empty() || node.name.chars().count() > 64 {
                return Err(format!("第 {} 个 DeepLX 节点名称无效", index + 1));
            }
            if node.token.len() > 4_096 {
                return Err(format!("第 {} 个 DeepLX 节点 Token 过长", index + 1));
            }
            if node.url.trim().len() > 2_048 {
                return Err(format!("第 {} 个 DeepLX 节点 URL 过长", index + 1));
            }
            let template = node.url.trim();
            let parsed = Url::parse(&template.replace("{{apiKey}}", "deeplx-api-key-placeholder"))
                .map_err(|_| format!("第 {} 个 DeepLX 节点 URL 无效", index + 1))?;
            if !matches!(parsed.scheme(), "http" | "https")
                || parsed.host_str().is_none()
                || !parsed.username().is_empty()
                || parsed.password().is_some()
                || parsed.fragment().is_some()
                || (template.contains("{{apiKey}}")
                    && parsed.host_str().unwrap_or_default().contains("deeplx-api-key-placeholder"))
            {
                return Err(format!("第 {} 个 DeepLX 节点 URL 格式不受支持", index + 1));
            }
            if template.contains("{{apiKey}}") && node.token.trim().is_empty() {
                return Err(format!("第 {} 个 DeepLX 节点 URL 使用占位符时必须配置 API Key", index + 1));
            }
            let host = parsed.host_str().unwrap_or_default()
                .trim_start_matches('[')
                .trim_end_matches(']');
            let loopback = host.eq_ignore_ascii_case("localhost")
                || host.parse::<IpAddr>().map(|ip| ip.is_loopback()).unwrap_or(false);
            if parsed.scheme() == "http" && !loopback {
                return Err(format!("第 {} 个公网 DeepLX 节点必须使用 HTTPS", index + 1));
            }
        }
        if self.enabled && !self.nodes.iter().any(|node| node.enabled) {
            return Err("启用 DeepLX 聚合服务时，至少需要一个启用的节点".to_string());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DeepLxNodeStatus {
    pub id: String,
    pub name: String,
    pub url: String,
    pub enabled: bool,
    pub token_configured: bool,
    pub token_masked: Option<String>,
    pub avg_latency_ms: Option<u64>,
    pub success_count: u64,
    pub failure_count: u64,
    pub consecutive_failures: u32,
    pub in_flight: u32,
    pub cooldown_until: Option<String>,
    pub last_success_at: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeepLxStatusView {
    pub enabled: bool,
    pub timeout_ms: u64,
    pub cooldown_secs: u64,
    pub max_attempts: usize,
    pub revision: i64,
    pub nodes: Vec<DeepLxNodeStatus>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeepLxTranslation {
    pub response: Value,
    pub node_id: String,
    pub latency_ms: u64,
}

#[derive(Debug, Clone, Default)]
struct NodeStats {
    avg_latency_ms: Option<u64>,
    success_count: u64,
    failure_count: u64,
    consecutive_failures: u32,
    in_flight: u32,
    cooldown_until: Option<DateTime<Utc>>,
    last_success_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum DeepLxError {
    #[error("DeepLX 聚合服务未启用")]
    Disabled,
    #[error("没有启用的 DeepLX 节点")]
    NoNodes,
    #[error("所有 DeepLX 节点均失败（已发起 {attempted} 次请求）")]
    Unavailable { attempted: usize },
    #[error("{0}")]
    InvalidRequest(String),
}

impl DeepLxError {
    pub fn status_code(&self) -> u16 {
        match self {
            Self::InvalidRequest(_) => 400,
            Self::Disabled | Self::NoNodes => 503,
            Self::Unavailable { .. } => 502,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::Disabled => "deeplx_disabled",
            Self::NoNodes => "deeplx_no_nodes",
            Self::Unavailable { .. } => "deeplx_upstream_unavailable",
            Self::InvalidRequest(_) => "invalid_request",
        }
    }

    pub fn details(&self) -> Value {
        let mut details = json!({ "code": self.code() });
        if let Self::Unavailable { attempted } = self {
            details["attempted"] = json!(attempted);
            details["automatic_retries"] = json!(DEFAULT_RETRIES);
        }
        details
    }
}

pub struct DeepLxManager {
    config: RwLock<DeepLxConfig>,
    builtin: RwLock<Option<DeepLxNode>>,
    local_http: reqwest::Client,
    revision: RwLock<i64>,
    stats: Mutex<HashMap<String, NodeStats>>,
    http: reqwest::Client,
}

impl fmt::Debug for DeepLxManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeepLxManager")
            .field("enabled", &self.config().enabled)
            .field("node_count", &self.config().nodes.len())
            .field("revision", &self.revision())
            .finish()
    }
}

impl Default for DeepLxManager {
    fn default() -> Self { Self::new() }
}

impl DeepLxManager {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .pool_idle_timeout(Duration::from_secs(60))
            .redirect(Policy::none())
            .user_agent("TranslateRoute/0.1")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            config: RwLock::new(DeepLxConfig::default()),
            builtin: RwLock::new(None),
            local_http: reqwest::Client::builder().no_proxy().redirect(Policy::none())
                .connect_timeout(Duration::from_secs(2)).build().expect("loopback HTTP client"),
            revision: RwLock::new(0),
            stats: Mutex::new(HashMap::new()),
            http,
        }
    }

    pub fn config(&self) -> DeepLxConfig {
        // Local process state is never persisted to the synced configuration.
        let mut config = self.config.read().expect("DeepLX config").clone();
        if let Some(node) = self.builtin.read().expect("builtin DLX").as_ref() {
            if !config.enabled {
                for remote in &mut config.nodes { remote.enabled = false; }
            }
            config.nodes.push(node.clone());
            config.enabled = true;
        }
        config
    }

    pub fn set_builtin(&self, endpoint: Option<(u16, String)>) {
        let next = endpoint.map(|(port, token)| DeepLxNode {
            id: BUILTIN_DLX_ID.to_string(), name: "内置 DLX".to_string(),
            url: format!("http://127.0.0.1:{port}/translate"), enabled: true, token,
        });
        let mut builtin = self.builtin.write().expect("builtin DLX");
        if *builtin == next { return; }
        *builtin = next;
        self.stats.lock().expect("DeepLX stats").remove(BUILTIN_DLX_ID);
    }

    pub fn revision(&self) -> i64 {
        *self.revision.read().expect("DeepLX revision")
    }

    pub fn apply_config(&self, config: DeepLxConfig, revision: i64) -> Result<(), String> {
        config.validate()?;
        if revision < 0 {
            return Err("DeepLX revision 不能为负数".to_string());
        }
        let mut current_config = self.config.write().expect("DeepLX config");
        let previous = current_config.clone();
        let mut stats = self.stats.lock().expect("DeepLX stats");
        stats.retain(|id, _| {
            if id == BUILTIN_DLX_ID { return true; }
            let old = previous.nodes.iter().find(|node| node.id == *id);
            let next = config.nodes.iter().find(|node| node.id == *id);
            matches!((old, next), (Some(a), Some(b)) if a.url == b.url)
        });
        for node in &config.nodes {
            stats.entry(node.id.clone()).or_default();
        }
        *current_config = config;
        *self.revision.write().expect("DeepLX revision") = revision;
        Ok(())
    }

    pub fn status(&self) -> DeepLxStatusView {
        let config = self.config();
        let revision = self.revision();
        let stats = self.stats.lock().expect("DeepLX stats");
        let nodes = config.nodes.iter().map(|node| {
            let stat = stats.get(&node.id).cloned().unwrap_or_default();
            DeepLxNodeStatus {
                id: node.id.clone(),
                name: node.name.clone(),
                url: node.url.clone(),
                enabled: node.enabled,
                token_configured: !node.token.is_empty(),
                token_masked: if node.id == BUILTIN_DLX_ID { None } else { mask_secret(&node.token) },
                avg_latency_ms: stat.avg_latency_ms,
                success_count: stat.success_count,
                failure_count: stat.failure_count,
                consecutive_failures: stat.consecutive_failures,
                in_flight: stat.in_flight,
                cooldown_until: None,
                last_success_at: stat.last_success_at.map(crate::db::iso),
                last_error: stat.last_error,
            }
        }).collect();
        DeepLxStatusView {
            enabled: config.enabled,
            timeout_ms: config.timeout_ms,
            cooldown_secs: config.cooldown_secs,
            max_attempts: config.max_attempts,
            revision,
            nodes,
        }
    }

    pub async fn translate_text(
        &self,
        text: &str,
        source_lang: &str,
        target_lang: &str,
    ) -> Result<DeepLxTranslation, DeepLxError> {
        self.translate(json!({
            "text": text,
            "source_lang": source_lang,
            "target_lang": target_lang,
        })).await
    }

    pub async fn translate(&self, payload: Value) -> Result<DeepLxTranslation, DeepLxError> {
        let text = payload.get("text").and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| DeepLxError::InvalidRequest("text 必须是非空字符串".to_string()))?;
        if text.chars().count() > MAX_TEXT_CHARS {
            return Err(DeepLxError::InvalidRequest("text 超过 200000 字符限制".to_string()));
        }
        let target_lang = payload.get("target_lang").and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty());
        if target_lang.is_none() {
            return Err(DeepLxError::InvalidRequest("target_lang 必须是非空字符串".to_string()));
        }
        if payload.get("source_lang").is_some_and(|value| !value.is_string()) {
            return Err(DeepLxError::InvalidRequest("source_lang 必须是字符串".to_string()));
        }

        let mut config = self.config();
        if !config.enabled {
            return Err(DeepLxError::Disabled);
        }
        if !config.nodes.iter().any(|node| node.enabled) {
            return Err(DeepLxError::NoNodes);
        }

        // Capability mismatch is not a health failure.
        config.nodes.retain(|node| node.id != BUILTIN_DLX_ID || builtin_compatible(&payload));
        if !config.nodes.iter().any(|node| node.enabled) {
            return Err(DeepLxError::InvalidRequest("没有支持此语言、文本长度或标签模式的节点".to_string()));
        }
        let candidates = {
            let stats = self.stats.lock().expect("DeepLX stats");
            let mut ready: Vec<(usize, DeepLxNode, Option<u64>)> = config.nodes.iter()
                .enumerate()
                .filter(|(_, node)| node.enabled)
                .map(|(index, node)| {
                    let latency = stats.get(&node.id).and_then(|stat| stat.avg_latency_ms);
                    (index, node.clone(), latency)
                })
                .collect();
            ready.sort_by_key(|(index, _, latency)| (latency.is_some(), latency.unwrap_or(u64::MAX), *index));
            ready.into_iter().map(|(_, node, _)| node).collect::<Vec<_>>()
        };
        if candidates.is_empty() {
            return Err(DeepLxError::NoNodes);
        }

        let mut attempted = 0usize;
        let mut pending_retry = candidates;
        for retry_round in 0..=DEFAULT_RETRIES {
            let mut retry_candidates = Vec::new();
            for node in pending_retry {
                attempted += 1;
                self.mark_in_flight(&node.id, 1);
                let started = Instant::now();
                let result = self.request_node(&node, &payload, config.timeout_ms).await;
                let latency_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
                match result {
                    Ok(response) => {
                        self.record_success(&node, latency_ms);
                        return Ok(DeepLxTranslation {
                            response,
                            node_id: node.id,
                            latency_ms,
                        });
                    }
                    Err(code) => {
                        if matches!(code.as_str(), "http_400" | "http_413" | "http_415" | "http_422" |
                            "upstream_code_400" | "upstream_code_413" | "upstream_code_415" | "upstream_code_422") {
                            // A client-side request error will not improve by retrying this node.
                            self.mark_in_flight(&node.id, -1);
                        } else {
                            self.record_failure(&node, &code);
                            retry_candidates.push(node);
                        }
                    }
                }
            }
            if retry_round == DEFAULT_RETRIES || retry_candidates.is_empty() {
                break;
            }
            // Retry only nodes that failed transiently. Every enabled node is still
            // considered on the next incoming translation request, regardless of prior failures.
            pending_retry = retry_candidates;
        }
        Err(DeepLxError::Unavailable { attempted })
    }

    async fn request_node(
        &self,
        node: &DeepLxNode,
        payload: &Value,
        timeout_ms: u64,
    ) -> Result<Value, String> {
        let endpoint = node_endpoint(node)?;
        let client = if node.id == BUILTIN_DLX_ID { &self.local_http } else { &self.http };
        let mut request = client.post(endpoint)
            .timeout(Duration::from_millis(timeout_ms))
            .json(payload);
        if !node.url.contains("{{apiKey}}") && !node.token.is_empty() {
            request = request.bearer_auth(&node.token);
        }
        let response = request.send().await.map_err(|error| {
            if error.is_timeout() { "timeout".to_string() } else { "network_error".to_string() }
        })?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("http_{}", status.as_u16()));
        }
        if response.content_length().is_some_and(|length| length > MAX_RESPONSE_BYTES as u64) {
            return Err("response_too_large".to_string());
        }
        let mut stream = response.bytes_stream();
        let mut body = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| "response_read_error".to_string())?;
            if body.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                return Err("response_too_large".to_string());
            }
            body.extend_from_slice(&chunk);
        }
        let mut value: Value = serde_json::from_slice(&body)
            .map_err(|_| "invalid_json_response".to_string())?;
        if !value.is_object() {
            return Err("invalid_json_response".to_string());
        }
        let response_code = value.get("code").and_then(Value::as_i64).or_else(|| {
            value.get("code").and_then(Value::as_str).and_then(|code| code.parse().ok())
        });
        if value.get("code").is_some() && response_code.is_none() {
            return Err("invalid_response_code".to_string());
        }
        if let Some(code) = response_code {
            if code != 200 {
                return Err(format!("upstream_code_{code}"));
            }
        }
        let translated = value.get("data").and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty());
        if translated.is_none() {
            return Err("missing_translation_data".to_string());
        }
        // FluentRead strictly compares the numeric code to 200.
        value["code"] = json!(200);
        Ok(value)
    }

    fn mark_in_flight(&self, node_id: &str, delta: i32) {
        let mut stats = self.stats.lock().expect("DeepLX stats");
        let stat = stats.entry(node_id.to_string()).or_default();
        if delta >= 0 {
            stat.in_flight = stat.in_flight.saturating_add(delta as u32);
        } else {
            stat.in_flight = stat.in_flight.saturating_sub(delta.unsigned_abs());
        }
    }

    fn record_success(&self, node: &DeepLxNode, latency_ms: u64) {
        let current = self.config();
        if !current.nodes.iter().any(|item| item.id == node.id && item.url == node.url) {
            self.mark_in_flight(&node.id, -1);
            return;
        }
        let mut stats = self.stats.lock().expect("DeepLX stats");
        let stat = stats.entry(node.id.clone()).or_default();
        stat.in_flight = stat.in_flight.saturating_sub(1);
        stat.success_count = stat.success_count.saturating_add(1);
        stat.consecutive_failures = 0;
        stat.last_error = None;
        stat.last_success_at = Some(Utc::now());
        stat.avg_latency_ms = Some(match stat.avg_latency_ms {
            Some(previous) => ((previous as f64 * 0.75) + (latency_ms as f64 * 0.25)).round() as u64,
            None => latency_ms,
        });
    }

    fn record_failure(&self, node: &DeepLxNode, code: &str) {
        let current = self.config();
        if !current.nodes.iter().any(|item| item.id == node.id && item.url == node.url) {
            self.mark_in_flight(&node.id, -1);
            return;
        }
        let mut stats = self.stats.lock().expect("DeepLX stats");
        let stat = stats.entry(node.id.clone()).or_default();
        stat.in_flight = stat.in_flight.saturating_sub(1);
        stat.failure_count = stat.failure_count.saturating_add(1);
        stat.consecutive_failures = stat.consecutive_failures.saturating_add(1);
        stat.last_error = Some(code.to_string());
    }
}

// Capabilities of the pinned DLX /translate implementation.
fn builtin_compatible(payload: &Value) -> bool {
    let text = payload.get("text").and_then(Value::as_str).unwrap_or_default();
    if text.encode_utf16().count() > DLX_MAX_UTF16 { return false; }
    // Upstream does not guarantee requested HTML/XML tag preservation.
    if payload.get("tag_handling").is_some_and(|v| v.as_str() != Some("")) { return false; }
    let supported = |lang: &str| matches!(lang.to_ascii_uppercase().as_str(),
        "AR" | "BG" | "CS" | "DA" | "DE" | "DE-CH" | "EL" | "EN" | "EN-GB" | "EN-US" |
        "ES" | "ES-419" | "ET" | "FI" | "FR" | "FR-CA" | "HE" | "HU" | "ID" | "IT" |
        "JA" | "KO" | "LT" | "LV" | "NB" | "NL" | "PL" | "PT" | "PT-BR" | "PT-PT" |
        "RO" | "RU" | "SK" | "SL" | "SV" | "TR" | "UK" | "VI" | "ZH" | "ZH-HANS" | "ZH-HANT");
    let source = payload.get("source_lang").and_then(Value::as_str).unwrap_or_default();
    let target = payload.get("target_lang").and_then(Value::as_str).unwrap_or_default();
    (source.is_empty() || source.eq_ignore_ascii_case("auto") || supported(source)) && supported(target)
}

fn node_endpoint(node: &DeepLxNode) -> Result<Url, String> {
    // Encode the token as a URL component so &, /, #, etc. cannot change routing.
    let mut encoded = String::new();
    for byte in node.token.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(byte as char);
        } else {
            use std::fmt::Write;
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    let endpoint = node.url.trim().replace("{{apiKey}}", &encoded);
    // Use the exact configured endpoint; never append /translate.
    Url::parse(&endpoint).map_err(|_| "invalid_url".to_string())
}

fn mask_secret(value: &str) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    if value.chars().count() < 12 {
        return Some("••••••••".to_string());
    }
    let tail: String = value.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
    Some(format!("••••{tail}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::{Json, Router};
    use tokio::net::TcpListener;

    async fn mock_node(status: StatusCode, body: Value) -> String {
        mock_node_with_delay(status, body, 0).await
    }

    async fn mock_node_with_delay(status: StatusCode, body: Value, delay_ms: u64) -> String {
        let app = Router::new().route(
            "/translate",
            post(move || {
                let body = body.clone();
                async move {
                    if delay_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    }
                    (status, Json(body))
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{address}/translate")
    }

    fn node(id: &str, url: String) -> DeepLxNode {
        DeepLxNode {
            id: id.to_string(),
            name: id.to_string(),
            url,
            enabled: true,
            token: String::new(),
        }
    }

    #[tokio::test]
    async fn failed_node_is_retried_on_next_request_and_fails_over() {
        let bad = mock_node(StatusCode::SERVICE_UNAVAILABLE, json!({"message": "down"})).await;
        let good = mock_node(StatusCode::OK, json!({"code": 200, "data": "Hello"})).await;
        let manager = DeepLxManager::new();
        manager.apply_config(DeepLxConfig {
            enabled: true,
            nodes: vec![node("bad", bad), node("good", good)],
            timeout_ms: 2_000,
            cooldown_secs: 30,
            // Legacy cap is ignored: all enabled nodes are tried in each pass.
            max_attempts: 1,
        }, 1).unwrap();

        let first = manager.translate_text("你好", "auto", "EN").await.unwrap();
        assert_eq!(first.node_id, "good");
        assert_eq!(first.response["data"], "Hello");
        let second = manager.translate_text("你好", "auto", "EN").await.unwrap();
        assert_eq!(second.node_id, "good");

        let status = manager.status();
        assert_eq!(status.nodes[0].failure_count, 2);
        assert_eq!(status.nodes[0].cooldown_until, None);
        assert_eq!(status.nodes[1].success_count, 2);
    }

    #[tokio::test]
    async fn single_node_gets_one_automatic_retry_then_is_tried_again_next_request() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let calls = Arc::new(AtomicUsize::new(0));
        let route_calls = calls.clone();
        let app = Router::new().route("/translate", post(move || {
            let attempt = route_calls.fetch_add(1, Ordering::SeqCst);
            async move {
                if attempt == 0 {
                    (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"message": "temporary"})))
                } else {
                    (StatusCode::OK, Json(json!({"code": 200, "data": "Hello"})))
                }
            }
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let manager = DeepLxManager::new();
        manager.apply_config(DeepLxConfig {
            enabled: true,
            nodes: vec![node("only", format!("http://{address}/translate"))],
            timeout_ms: 2_000,
            ..DeepLxConfig::default()
        }, 1).unwrap();

        let first = manager.translate_text("你好", "auto", "EN").await.unwrap();
        assert_eq!(first.response["data"], "Hello");
        assert_eq!(calls.load(Ordering::SeqCst), 2, "first failure must trigger exactly one retry");

        let second = manager.translate_text("你好", "auto", "EN").await.unwrap();
        assert_eq!(second.response["data"], "Hello");
        assert_eq!(calls.load(Ordering::SeqCst), 3, "a previous failure must not block the next request");

        let status = manager.status();
        assert_eq!(status.nodes[0].failure_count, 1);
        assert_eq!(status.nodes[0].success_count, 2);
        assert_eq!(status.nodes[0].consecutive_failures, 0);
        assert_eq!(status.nodes[0].cooldown_until, None);
    }

    #[tokio::test]
    async fn unmeasured_nodes_are_probed_before_measured_nodes_then_fastest_wins() {
        let slow = mock_node_with_delay(StatusCode::OK, json!({"code": 200, "data": "slow"}), 100).await;
        let fast = mock_node_with_delay(StatusCode::OK, json!({"code": 200, "data": "fast"}), 1).await;
        let manager = DeepLxManager::new();
        manager.apply_config(DeepLxConfig {
            enabled: true,
            nodes: vec![node("slow", slow), node("fast", fast)],
            timeout_ms: 2_000,
            cooldown_secs: 30,
            max_attempts: 2,
        }, 1).unwrap();
        let first = manager.translate_text("a", "auto", "EN").await.unwrap();
        assert_eq!(first.node_id, "slow");
        let second = manager.translate_text("b", "auto", "EN").await.unwrap();
        assert_eq!(second.node_id, "fast");
        let third = manager.translate_text("c", "auto", "EN").await.unwrap();
        assert_eq!(third.node_id, "fast");
        let status = manager.status();
        assert!(status.nodes.iter().all(|node| node.avg_latency_ms.is_some()));
        assert!(status.nodes.iter().all(|node| node.success_count >= 1));
    }

    #[test]
    fn builtin_capabilities_use_utf16_and_language_codes() {
        assert!(builtin_compatible(&json!({"text":"😀".repeat(750),"source_lang":"AUTO","target_lang":"ZH-HANT"})));
        assert!(!builtin_compatible(&json!({"text":"😀".repeat(751),"target_lang":"ZH"})));
        assert!(!builtin_compatible(&json!({"text":"hello","target_lang":"TL"})));
        assert!(!builtin_compatible(&json!({"text":"hello","target_lang":"ZH","tag_handling":"html"})));
    }

    #[tokio::test]
    async fn builtin_survives_sync_and_incompatible_requests_skip_it() {
        let remote = mock_node(StatusCode::OK, json!({"code":"200","data":"remote"})).await;
        let local = mock_node(StatusCode::OK, json!({"code":200,"data":"local"})).await;
        let port = Url::parse(&local).unwrap().port().unwrap();
        let manager = DeepLxManager::new();
        manager.set_builtin(Some((port, "private-token".to_string())));
        assert!(manager.status().enabled);
        let first = manager.translate_text("hello", "EN", "ZH").await.unwrap();
        assert_eq!(first.node_id, BUILTIN_DLX_ID);
        manager.apply_config(DeepLxConfig {
            enabled: true, nodes: vec![node("remote", remote)], ..DeepLxConfig::default()
        }, 1).unwrap();
        let result = manager.translate_text(&"x".repeat(1501), "EN", "ZH").await.unwrap();
        assert_eq!(result.node_id, "remote");
        assert_eq!(result.response["code"], 200);
        assert_eq!(manager.status().nodes.iter().find(|n| n.id == BUILTIN_DLX_ID).unwrap().failure_count, 0);
        manager.apply_config(DeepLxConfig::default(), 2).unwrap();
        assert!(manager.status().enabled);
        manager.set_builtin(None);
        assert!(!manager.status().enabled);
    }

    #[test]
    fn endpoint_builder_preserves_paths_and_encodes_token_templates() {
        let mut config = node("test", "https://deeplx.example.test/custom/".to_string());
        assert_eq!(node_endpoint(&config).unwrap().as_str(), "https://deeplx.example.test/custom/");
        config.token = "a/b&c +?#中".to_string();
        config.url = "https://deeplx.example.test/translate?token={{apiKey}}&mode=free".to_string();
        let url = node_endpoint(&config).unwrap();
        assert_eq!(url.query_pairs().find(|(key, _)| key == "token").unwrap().1, config.token);
        assert_eq!(url.query_pairs().find(|(key, _)| key == "mode").unwrap().1, "free");
        config.url = "https://deeplx.example.test/{{apiKey}}/translate".to_string();
        assert_eq!(node_endpoint(&config).unwrap().path(), "/a%2Fb%26c%20%2B%3F%23%E4%B8%AD/translate");
    }

    #[test]
    fn config_validation_rejects_public_plain_http_and_accepts_loopback() {
        let mut config = DeepLxConfig {
            enabled: true,
            nodes: vec![node("local", "http://127.0.0.1:1188".to_string())],
            ..DeepLxConfig::default()
        };
        assert!(config.validate().is_ok());
        config.nodes[0].url = "http://deeplx.example.test/translate".to_string();
        assert!(config.validate().is_err());
    }

    #[tokio::test]
    async fn full_endpoint_supports_header_query_and_path_authentication() {
        for mode in ["header", "query", "path"] {
            let encoded = ["a", "2Fb", "26c", "20", "2B", "3F", "23"].join("%");
            let expected_uri = match mode {
                "query" => format!("/custom/endpoint/?{}={encoded}&mode=free", "token"),
                "path" => "/a%2Fb%26c%20%2B%3F%23/translate".to_string(),
                _ => "/custom/endpoint/?mode=free".to_string(),
            };
            let app = Router::new().fallback(move |uri: axum::http::Uri, headers: axum::http::HeaderMap| async move {
                assert_eq!(uri.to_string(), expected_uri);
                if mode == "header" {
                    assert_eq!(headers["authorization"], "Bearer a/b&c +?#");
                } else {
                    assert!(headers.get("authorization").is_none());
                }
                Json(json!({"code": 200, "data": "translated"}))
            });
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let task = tokio::spawn(async move {
                let _ = axum::serve(listener, app).await;
            });
            let path = match mode {
                "query" => "/custom/endpoint/?token={{apiKey}}&mode=free",
                "path" => "/{{apiKey}}/translate",
                _ => "/custom/endpoint/?mode=free",
            };
            let mut upstream = node(mode, format!("http://{address}{path}"));
            upstream.token = "a/b&c +?#".to_string();
            let manager = DeepLxManager::new();
            manager.apply_config(DeepLxConfig {
                enabled: true,
                nodes: vec![upstream],
                ..DeepLxConfig::default()
            }, 1).unwrap();
            assert_eq!(manager.translate_text("hello", "EN", "ZH").await.unwrap().response["data"], "translated");
            task.abort();
        }
    }

    #[test]
    fn config_rejects_token_placeholders_in_hosts_and_missing_keys() {
        let mut config = DeepLxConfig {
            enabled: true,
            nodes: vec![node("template", "https://deeplx.example.test/translate?token={{apiKey}}".to_string())],
            ..DeepLxConfig::default()
        };
        assert!(config.validate().is_err());
        config.nodes[0].token = "secret".to_string();
        assert!(config.validate().is_ok());
        config.nodes[0].url = "https://{{apiKey}}.example.test/translate".to_string();
        assert!(config.validate().is_err());
    }
}

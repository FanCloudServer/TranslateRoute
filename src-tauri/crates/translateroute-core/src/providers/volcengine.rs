//! Volcengine machine translation adapter (V4 HMAC-SHA256 signing).

use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use url::Url;

use super::{
    credential_value, diagnostic_suffix, is_retryable_status, safe_diagnostic_token,
    send_with_timeout, HttpRequest, HttpResponse, ProviderError, TranslateRequest,
    TranslateResponse, Transport,
};

pub const PROVIDER_ID: &str = "volcengine";
pub const DEFAULT_HOST: &str = "translate.volcengineapi.com";
pub const DEFAULT_REGION: &str = "cn-north-1";
pub const DEFAULT_SERVICE: &str = "translate";

type HmacSha256 = Hmac<Sha256>;

#[derive(Clone)]
pub struct SignedVolcengine {
    pub amz_date: String,
    pub payload_hash: String,
    pub canonical_request: String,
    pub string_to_sign: String,
    pub signature: String,
    pub credential_scope: String,
    pub authorization: String,
    pub headers: Vec<(String, String)>,
}

impl fmt::Debug for SignedVolcengine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The authorization header embeds the access key id and signature;
        // the canonical request and string-to-sign are derived from the
        // secret access key. Only non-sensitive metadata may be printed.
        let header_names: Vec<&str> = self.headers.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("SignedVolcengine")
            .field("amz_date", &self.amz_date)
            .field("payload_hash", &self.payload_hash)
            .field("canonical_request", &"[REDACTED]")
            .field("string_to_sign", &"[REDACTED]")
            .field("signature", &"[REDACTED]")
            .field("credential_scope", &"[REDACTED]")
            .field("authorization", &"[REDACTED]")
            .field("header_names", &header_names)
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct BuiltVolcengine {
    pub http_request: HttpRequest,
    pub body: String,
    pub signed: SignedVolcengine,
}

#[derive(Serialize)]
struct TranslateTextPayload {
    #[serde(rename = "TargetLanguage")]
    target_language: String,
    #[serde(rename = "TextList")]
    text_list: Vec<String>,
    #[serde(rename = "SourceLanguage", skip_serializing_if = "Option::is_none")]
    source_language: Option<String>,
}

pub fn format_amz_date(date: DateTime<Utc>) -> String {
    date.format("%Y%m%dT%H%M%SZ").to_string()
}

pub fn sha256_hex(value: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(value);
    hex::encode(hasher.finalize())
}

fn hmac_sha256(key: &[u8], value: &str) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(value.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

/// RFC 3986 percent encoding equivalent to the reference's
/// `encodeURIComponent` + `!'()*` replacement.
pub fn percent_encode(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            output.push(*byte as char);
        } else {
            output.push_str(&format!("%{byte:02X}"));
        }
    }
    output
}

fn canonical_query(url: &Url) -> String {
    let mut pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    pairs.sort_by(|left, right| left.0.cmp(&right.0));
    pairs
        .into_iter()
        .map(|(key, value)| format!("{}={}", percent_encode(&key), percent_encode(&value)))
        .collect::<Vec<_>>()
        .join("&")
}

fn normalize_header_value(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn host_header(url: &Url) -> String {
    match (url.host_str(), url.port()) {
        (Some(host), Some(port)) => format!("{host}:{port}"),
        (Some(host), None) => host.to_string(),
        (None, _) => String::new(),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn sign_volcengine_request(
    method: &str,
    url: &Url,
    headers: &[(String, String)],
    body: &str,
    access_key_id: &str,
    secret_access_key: &str,
    region: &str,
    service: &str,
    date: DateTime<Utc>,
) -> SignedVolcengine {
    let amz_date = format_amz_date(date);
    let short_date = &amz_date[..8];
    let payload_hash = sha256_hex(body.as_bytes());
    let signed_header_names = ["content-type", "host", "x-content-sha256", "x-date"];
    let mut all_headers: HashMap<String, String> = headers
        .iter()
        .map(|(key, value)| (key.to_ascii_lowercase(), value.clone()))
        .collect();
    all_headers.insert("host".to_string(), host_header(url));
    all_headers.insert("x-content-sha256".to_string(), payload_hash.clone());
    all_headers.insert("x-date".to_string(), amz_date.clone());

    let canonical_headers: String = signed_header_names
        .iter()
        .map(|name| {
            format!(
                "{}:{}\n",
                name,
                normalize_header_value(all_headers.get(*name).map(String::as_str).unwrap_or(""))
            )
        })
        .collect();
    let canonical_request = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        method.to_ascii_uppercase(),
        if url.path().is_empty() {
            "/"
        } else {
            url.path()
        },
        canonical_query(url),
        canonical_headers,
        signed_header_names.join(";"),
        payload_hash
    );
    let credential_scope = format!("{short_date}/{region}/{service}/request");
    let string_to_sign = format!(
        "HMAC-SHA256\n{}\n{}\n{}",
        amz_date,
        credential_scope,
        sha256_hex(canonical_request.as_bytes())
    );
    let k_date = hmac_sha256(secret_access_key.as_bytes(), short_date);
    let k_region = hmac_sha256(&k_date, region);
    let k_service = hmac_sha256(&k_region, service);
    let k_signing = hmac_sha256(&k_service, "request");
    let signature = hex::encode(hmac_sha256(&k_signing, &string_to_sign));
    let authorization = format!(
        "HMAC-SHA256 Credential={access_key_id}/{credential_scope}, SignedHeaders={}, Signature={signature}",
        signed_header_names.join(";")
    );
    SignedVolcengine {
        amz_date: amz_date.clone(),
        payload_hash: payload_hash.clone(),
        canonical_request,
        string_to_sign,
        signature,
        credential_scope,
        authorization: authorization.clone(),
        headers: vec![
            (
                "Content-Type".to_string(),
                all_headers
                    .get("content-type")
                    .cloned()
                    .unwrap_or_else(|| "application/json".to_string()),
            ),
            ("Host".to_string(), all_headers["host"].clone()),
            ("X-Date".to_string(), amz_date),
            ("X-Content-Sha256".to_string(), payload_hash),
            ("Authorization".to_string(), authorization),
        ],
    }
}

pub fn build_request(
    credentials: &Map<String, Value>,
    request: &TranslateRequest,
    now: DateTime<Utc>,
) -> Result<BuiltVolcengine, ProviderError> {
    let access_key_id = credential_value(credentials, &["access_key_id"]).ok_or_else(|| {
        ProviderError::not_configured(PROVIDER_ID, "Volcengine credentials are not configured")
    })?;
    let secret_access_key =
        credential_value(credentials, &["secret_access_key"]).ok_or_else(|| {
            ProviderError::not_configured(PROVIDER_ID, "Volcengine credentials are not configured")
        })?;
    let host = credential_value(credentials, &["host"])
        .unwrap_or_else(|| DEFAULT_HOST.to_string())
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or(DEFAULT_HOST)
        .to_string();
    let region =
        credential_value(credentials, &["region"]).unwrap_or_else(|| DEFAULT_REGION.to_string());
    let service =
        credential_value(credentials, &["service"]).unwrap_or_else(|| DEFAULT_SERVICE.to_string());

    let mut url = Url::parse(&format!("https://{host}/"))
        .map_err(|_| ProviderError::not_configured(PROVIDER_ID, "Volcengine host is invalid"))?;
    url.query_pairs_mut()
        .append_pair("Action", "TranslateText")
        .append_pair("Version", "2020-06-01");

    // Never send the literal "auto" as SourceLanguage: Volcengine rejects it.
    let source_language = request
        .source_lang
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty() && !value.eq_ignore_ascii_case("auto"))
        .map(str::to_string);
    let body = serde_json::to_string(&TranslateTextPayload {
        target_language: request.target_lang.clone(),
        text_list: vec![request.text.clone()],
        source_language,
    })
    .expect("serializing a fixed payload cannot fail");
    let signed = sign_volcengine_request(
        "POST",
        &url,
        &[("Content-Type".to_string(), "application/json".to_string())],
        &body,
        &access_key_id,
        &secret_access_key,
        &region,
        &service,
        now,
    );
    Ok(BuiltVolcengine {
        http_request: HttpRequest {
            method: "POST".to_string(),
            url,
            headers: signed.headers.clone(),
            body: Some(body.clone().into_bytes()),
        },
        body,
        signed,
    })
}

pub async fn translate(
    credentials: &Map<String, Value>,
    request: &TranslateRequest,
    transport: &dyn Transport,
    timeout: Duration,
) -> Result<TranslateResponse, ProviderError> {
    let built = build_request(credentials, request, Utc::now())?;
    let response = send_with_timeout(transport, built.http_request, timeout, PROVIDER_ID).await?;
    parse_response(response, &request.text)
}

fn api_error_retryable(code: &str) -> bool {
    let code = code.to_ascii_lowercase();
    code.contains("throttl")
        || code.contains("internal")
        || code.contains("serviceunavailable")
        || code.contains("timeout")
        || code.contains("busy")
}

fn extract_translation(payload: &Value) -> Option<&str> {
    const PATHS: &[&str] = &[
        "/Result/Translation",
        "/Result/TranslationList/0/Translation",
        "/Result/TranslationList/0/TranslationText",
        "/TranslationList/0/Translation",
        "/TranslationList/0/TranslationText",
        "/Translation",
        "/data/translation",
        "/data/Translation",
    ];
    PATHS
        .iter()
        .find_map(|path| payload.pointer(path).and_then(Value::as_str))
}

pub(crate) fn parse_response(
    response: HttpResponse,
    source_text: &str,
) -> Result<TranslateResponse, ProviderError> {
    if !(200..300).contains(&response.status) {
        let request_id = safe_diagnostic_token(response.header("x-request-id"), 128);
        return Err(ProviderError::new(
            PROVIDER_ID,
            502,
            format!("provider_http_{}", response.status),
            format!(
                "Volcengine returned HTTP {}{}",
                response.status,
                diagnostic_suffix(None, request_id.as_deref())
            ),
            is_retryable_status(response.status),
            Some(response.status),
            request_id,
        ));
    }
    let payload: Value = response.json_value().map_err(|mut error| {
        error.provider_id = PROVIDER_ID.to_string();
        error.message = "Volcengine returned invalid JSON".to_string();
        error.provider_status = Some(502);
        error
    })?;
    if let Some(api_error) = payload.pointer("/ResponseMetadata/Error") {
        let code = safe_diagnostic_token(api_error.get("Code").and_then(Value::as_str), 64)
            .unwrap_or_else(|| "unknown_error".to_string());
        let request_id = safe_diagnostic_token(
            payload
                .pointer("/ResponseMetadata/RequestId")
                .or_else(|| payload.pointer("/ResponseMetadata/RequestID"))
                .and_then(Value::as_str),
            128,
        );
        return Err(ProviderError::new(
            PROVIDER_ID,
            502,
            "provider_api_error",
            format!(
                "Volcengine API error{}",
                diagnostic_suffix(Some(&code), request_id.as_deref())
            ),
            api_error_retryable(&code),
            Some(response.status),
            request_id,
        ));
    }
    let translated = extract_translation(&payload).ok_or_else(|| {
        ProviderError::new(
            PROVIDER_ID,
            502,
            "provider_invalid_response",
            "Volcengine response did not contain a translation",
            true,
            Some(502),
            None,
        )
    })?;
    let detected = payload
        .pointer("/Result/TranslationList/0/DetectedLanguage")
        .or_else(|| payload.pointer("/Result/DetectedLanguage"))
        .or_else(|| payload.pointer("/Result/SourceLanguage"))
        .and_then(Value::as_str)
        .map(str::to_string);
    Ok(TranslateResponse {
        translated_text: translated.to_string(),
        billed_chars: source_text.chars().count() as i64,
        detected_source_lang: detected,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn debug_redacts_secret_key_and_signing_material() {
        let credentials: Map<String, Value> = serde_json::from_value(json!({
            "access_key_id": "SECRET_AK_CANARY_999",
            "secret_access_key": "SECRET_SK_CANARY_999"
        }))
        .unwrap();
        let built = build_request(
            &credentials,
            &TranslateRequest {
                target_lang: "en".into(),
                text: "hello".into(),
                source_lang: None,
            },
            Utc::now(),
        )
        .unwrap();
        let rendered = format!("{built:?}");
        assert!(!rendered.contains("SECRET_AK_CANARY_999"));
        assert!(!rendered.contains("SECRET_SK_CANARY_999"));
        assert!(!rendered.contains(&built.signed.signature));
        assert!(!rendered.contains(&built.signed.string_to_sign));
        assert!(!rendered.contains(&built.signed.canonical_request));
        assert!(!rendered.contains("HMAC-SHA256 Credential="));
        assert!(rendered.contains("[REDACTED]"));

        let signed_only = format!("{:?}", built.signed);
        assert!(!signed_only.contains("SECRET_AK_CANARY_999"));
        assert!(!signed_only.contains(&built.signed.signature));
        assert!(!signed_only.contains("HMAC-SHA256 Credential="));
    }
}

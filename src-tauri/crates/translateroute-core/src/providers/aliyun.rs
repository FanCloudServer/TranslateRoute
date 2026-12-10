//! Aliyun machine translation adapters (RPC style, HMAC-SHA1 signing).

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use base64::Engine;
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use serde_json::{Map, Value};
use sha1::Sha1;
use url::Url;
use uuid::Uuid;

use super::{
    credential_value, diagnostic_suffix, is_retryable_status, safe_diagnostic_token,
    send_with_timeout, HttpRequest, HttpResponse, ProviderError, ProviderKind, TranslateRequest,
    TranslateResponse, Transport,
};

pub const DEFAULT_GENERAL_ENDPOINT: &str = "https://mt.cn-hangzhou.aliyuncs.com/";
pub const DEFAULT_PRO_ENDPOINT: &str = "https://mt.aliyuncs.com/";

type HmacSha1 = Hmac<Sha1>;

#[derive(Clone)]
pub struct BuiltAliyun {
    pub http_request: HttpRequest,
    pub params: BTreeMap<String, String>,
    pub canonicalized: String,
    pub string_to_sign: String,
    pub signature: String,
}

impl fmt::Debug for BuiltAliyun {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // `params` contains the access key id, the source text, and the final
        // signature; the canonicalized request and string-to-sign are signing
        // material derived from the secret key. None of it may be printable.
        f.debug_struct("BuiltAliyun")
            .field("http_request", &self.http_request)
            .field(
                "params",
                &format!("<{} params redacted>", self.params.len()),
            )
            .field("canonicalized", &"[REDACTED]")
            .field("string_to_sign", &"[REDACTED]")
            .field("signature", &"[REDACTED]")
            .finish()
    }
}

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

/// `application/x-www-form-urlencoded` serialization used by the reference
/// `URLSearchParams` body (space becomes `+`, `*` is left literal, `~` encoded).
fn form_encode(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(*byte, b'*' | b'-' | b'_' | b'.');
        if unreserved {
            output.push(*byte as char);
        } else if *byte == b' ' {
            output.push('+');
        } else {
            output.push_str(&format!("%{byte:02X}"));
        }
    }
    output
}

pub fn format_timestamp(date: DateTime<Utc>) -> String {
    date.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

pub fn compute_signature(
    params: &BTreeMap<String, String>,
    access_key_secret: &str,
) -> (String, String, String) {
    let canonicalized = params
        .iter()
        .map(|(key, value)| format!("{}={}", percent_encode(key), percent_encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    let string_to_sign = format!(
        "POST&{}&{}",
        percent_encode("/"),
        percent_encode(&canonicalized)
    );
    let mut mac = HmacSha1::new_from_slice(format!("{access_key_secret}&").as_bytes())
        .expect("HMAC accepts any key length");
    mac.update(string_to_sign.as_bytes());
    let signature = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
    (canonicalized, string_to_sign, signature)
}

pub fn build_request(
    kind: ProviderKind,
    credentials: &Map<String, Value>,
    request: &TranslateRequest,
    now: DateTime<Utc>,
    nonce: &str,
) -> Result<BuiltAliyun, ProviderError> {
    let provider_id = kind.id();
    let is_pro = kind == ProviderKind::AliyunPro;
    let access_key_id = credential_value(credentials, &["access_key_id"]).ok_or_else(|| {
        ProviderError::not_configured(provider_id, "Aliyun credentials are not configured")
    })?;
    let access_key_secret =
        credential_value(credentials, &["access_key_secret"]).ok_or_else(|| {
            ProviderError::not_configured(provider_id, "Aliyun credentials are not configured")
        })?;

    let scene = if is_pro {
        credential_value(credentials, &["scene"]).unwrap_or_else(|| "social".to_string())
    } else {
        "general".to_string()
    };
    let mut params = BTreeMap::new();
    params.insert("AccessKeyId".to_string(), access_key_id);
    params.insert(
        "Action".to_string(),
        if is_pro {
            "Translate"
        } else {
            "TranslateGeneral"
        }
        .to_string(),
    );
    params.insert("Format".to_string(), "JSON".to_string());
    params.insert("FormatType".to_string(), "text".to_string());
    params.insert("Scene".to_string(), scene);
    params.insert("SignatureMethod".to_string(), "HMAC-SHA1".to_string());
    params.insert("SignatureNonce".to_string(), nonce.to_string());
    params.insert("SignatureVersion".to_string(), "1.0".to_string());
    params.insert("SourceLanguage".to_string(), "auto".to_string());
    params.insert("SourceText".to_string(), request.text.clone());
    params.insert("TargetLanguage".to_string(), request.target_lang.clone());
    params.insert("Timestamp".to_string(), format_timestamp(now));
    params.insert("Version".to_string(), "2018-10-12".to_string());

    let (canonicalized, string_to_sign, signature) = compute_signature(&params, &access_key_secret);
    params.insert("Signature".to_string(), signature.clone());

    let endpoint = credential_value(credentials, &["endpoint"]).unwrap_or_else(|| {
        if is_pro {
            DEFAULT_PRO_ENDPOINT.to_string()
        } else {
            DEFAULT_GENERAL_ENDPOINT.to_string()
        }
    });
    let url = Url::parse(&endpoint)
        .map_err(|_| ProviderError::not_configured(provider_id, "Aliyun endpoint is invalid"))?;
    let body = params
        .iter()
        .map(|(key, value)| format!("{}={}", form_encode(key), form_encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    Ok(BuiltAliyun {
        http_request: HttpRequest {
            method: "POST".to_string(),
            url,
            headers: vec![
                (
                    "Content-Type".to_string(),
                    "application/x-www-form-urlencoded".to_string(),
                ),
                ("Accept".to_string(), "application/json".to_string()),
            ],
            body: Some(body.into_bytes()),
        },
        params,
        canonicalized,
        string_to_sign,
        signature,
    })
}

pub async fn translate(
    kind: ProviderKind,
    credentials: &Map<String, Value>,
    request: &TranslateRequest,
    transport: &dyn Transport,
    timeout: Duration,
) -> Result<TranslateResponse, ProviderError> {
    let nonce = Uuid::new_v4().to_string();
    let built = build_request(kind, credentials, request, Utc::now(), &nonce)?;
    let provider_id = kind.id();
    let response = send_with_timeout(transport, built.http_request, timeout, provider_id).await?;
    parse_response(provider_id, response, &request.text)
}

fn api_error_retryable(code: &str) -> bool {
    let code = code.to_ascii_lowercase();
    code.contains("throttling")
        || code.contains("serviceunavailable")
        || code.contains("internalerror")
        || code.contains("timeout")
}

fn extract_translation(payload: &Value) -> Option<&str> {
    const PATHS: &[&str] = &[
        "/Data/Translated",
        "/Data/Translation",
        "/Data/TranslatedText",
        "/Translated",
        "/Translation",
        "/data/translated",
    ];
    PATHS
        .iter()
        .find_map(|path| payload.pointer(path).and_then(Value::as_str))
}

pub(crate) fn parse_response(
    provider_id: &str,
    response: HttpResponse,
    source_text: &str,
) -> Result<TranslateResponse, ProviderError> {
    if !(200..300).contains(&response.status) {
        let code = safe_diagnostic_token(response.header("x-acs-error-code"), 64);
        let request_id = safe_diagnostic_token(response.header("x-acs-request-id"), 128);
        return Err(ProviderError::new(
            provider_id,
            502,
            format!("provider_http_{}", response.status),
            format!(
                "Aliyun returned HTTP {}{}",
                response.status,
                diagnostic_suffix(code.as_deref(), request_id.as_deref())
            ),
            is_retryable_status(response.status),
            Some(response.status),
            request_id,
        ));
    }
    let payload: Value = response.json_value().map_err(|mut error| {
        error.provider_id = provider_id.to_string();
        error.message = "Aliyun returned invalid JSON".to_string();
        error.provider_status = Some(502);
        error
    })?;
    if let Some(code_value) = payload.get("Code").or_else(|| payload.get("code")) {
        let code_text = match code_value {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            _ => String::new(),
        };
        let success = matches!(code_text.as_str(), "200" | "OK" | "success");
        if !success {
            let safe_code = safe_diagnostic_token(Some(&code_text), 64)
                .unwrap_or_else(|| "unknown_error".to_string());
            let request_id =
                safe_diagnostic_token(payload.get("RequestId").and_then(Value::as_str), 128);
            let retryable_hint = payload.get("Message").and_then(Value::as_str).unwrap_or("");
            return Err(ProviderError::new(
                provider_id,
                502,
                "provider_api_error",
                format!(
                    "Aliyun API error{}",
                    diagnostic_suffix(Some(&safe_code), request_id.as_deref())
                ),
                api_error_retryable(&format!("{code_text} {retryable_hint}")),
                Some(response.status),
                request_id,
            ));
        }
    }
    let translated = extract_translation(&payload).ok_or_else(|| {
        ProviderError::new(
            provider_id,
            502,
            "provider_invalid_response",
            "Aliyun response did not contain a translation",
            true,
            Some(502),
            None,
        )
    })?;
    Ok(TranslateResponse {
        translated_text: translated.to_string(),
        billed_chars: source_text.chars().count() as i64,
        detected_source_lang: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::testing::MockTransport;
    use serde_json::json;

    fn credentials() -> Map<String, Value> {
        serde_json::from_value(json!({
            "access_key_id": "dummy-access-key",
            "access_key_secret": "sk-1"
        }))
        .unwrap()
    }

    #[test]
    fn throttling_and_invalid_key_classification() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        for (code, retryable) in [
            ("Throttling", true),
            ("ServiceUnavailable", true),
            ("InvalidAccessKeyId.NotFound", false),
        ] {
            let transport = MockTransport::new(move |_| async move {
                Ok(HttpResponse::json(
                    200,
                    &json!({"Code": code, "Message": "slow down"}),
                ))
            });
            let error = runtime
                .block_on(translate(
                    ProviderKind::AliyunGeneral,
                    &credentials(),
                    &TranslateRequest {
                        target_lang: "en".into(),
                        text: "hello".into(),
                        source_lang: None,
                    },
                    &transport,
                    Duration::from_secs(2),
                ))
                .unwrap_err();
            assert_eq!(error.retryable, retryable, "code {code}");
            assert!(error.message.contains(code));
        }

        let transport = MockTransport::new(|_| async {
            Ok(HttpResponse::json(
                200,
                &json!({"Code": "UnknownError", "Message": "Throttling.User"}),
            ))
        });
        let error = runtime
            .block_on(translate(
                ProviderKind::AliyunGeneral,
                &credentials(),
                &TranslateRequest {
                    target_lang: "en".into(),
                    text: "hello".into(),
                    source_lang: None,
                },
                &transport,
                Duration::from_secs(2),
            ))
            .unwrap_err();
        assert!(error.retryable);
    }

    #[test]
    fn form_encoding_matches_url_search_params() {
        assert_eq!(form_encode("a b"), "a+b");
        assert_eq!(form_encode("a*b"), "a*b");
        assert_eq!(form_encode("a~b"), "a%7Eb");
        assert_eq!(percent_encode("a b"), "a%20b");
        assert_eq!(percent_encode("a*b"), "a%2Ab");
        assert_eq!(percent_encode("/"), "%2F");
    }

    #[test]
    fn debug_redacts_access_keys_and_signatures() {
        let credentials: Map<String, Value> = serde_json::from_value(json!({
            "access_key_id": "SECRET_AK_CANARY_999",
            "access_key_secret": "SECRET_SK_CANARY_999"
        }))
        .unwrap();
        let built = build_request(
            ProviderKind::AliyunGeneral,
            &credentials,
            &TranslateRequest {
                target_lang: "en".into(),
                text: "private text".into(),
                source_lang: None,
            },
            Utc::now(),
            "nonce-canary-123",
        )
        .unwrap();
        let rendered = format!("{built:?}");
        assert!(!rendered.contains("SECRET_AK_CANARY_999"));
        assert!(!rendered.contains("SECRET_SK_CANARY_999"));
        assert!(!rendered.contains(&built.signature));
        assert!(!rendered.contains(&built.string_to_sign));
        assert!(!rendered.contains(&built.canonicalized));
        assert!(!rendered.contains("Signature="));
        assert!(rendered.contains("[REDACTED]"));
    }
}

//! Azure Translator v3 adapter.

use std::time::Duration;

use serde_json::{json, Map, Value};
use url::Url;

use super::{
    credential_value, diagnostic_suffix, is_retryable_status, safe_diagnostic_token,
    send_with_timeout, HttpRequest, HttpResponse, ProviderError, TranslateRequest,
    TranslateResponse, Transport,
};

pub const PROVIDER_ID: &str = "azure";
pub const DEFAULT_ENDPOINT: &str = "https://api.cognitive.microsofttranslator.com";

fn invalid_configuration(message: &str) -> ProviderError {
    ProviderError::new(
        PROVIDER_ID,
        503,
        "provider_invalid_configuration",
        message,
        false,
        None,
        None,
    )
}

pub fn build_request(
    credentials: &Map<String, Value>,
    request: &TranslateRequest,
) -> Result<HttpRequest, ProviderError> {
    let endpoint = credential_value(credentials, &["endpoint"])
        .unwrap_or_else(|| DEFAULT_ENDPOINT.to_string());
    let mut url = Url::parse(&endpoint)
        .map_err(|_| invalid_configuration("Azure endpoint is not a valid URL"))?;
    let path = url.path().trim_end_matches('/');
    if !path.to_ascii_lowercase().ends_with("/translate") {
        url.set_path(&format!("{path}/translate"));
    }
    let api_version =
        credential_value(credentials, &["api_version"]).unwrap_or_else(|| "3.0".to_string());
    // Match URLSearchParams.set semantics: replace existing values instead of
    // appending duplicate api-version/to parameters to a custom endpoint.
    let mut pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    for (key, value) in [
        ("api-version".to_string(), api_version),
        ("to".to_string(), request.target_lang.clone()),
    ] {
        if let Some(pair) = pairs.iter_mut().find(|(name, _)| *name == key) {
            pair.1 = value;
        } else {
            pairs.push((key, value));
        }
    }
    url.set_query(None);
    {
        let mut query = url.query_pairs_mut();
        for (key, value) in pairs {
            query.append_pair(&key, &value);
        }
    }

    let api_key =
        credential_value(credentials, &["api_key", "subscription_key"]).ok_or_else(|| {
            ProviderError::not_configured(PROVIDER_ID, "Azure API key is not configured")
        })?;
    let mut headers = vec![
        ("Content-Type".to_string(), "application/json".to_string()),
        ("Ocp-Apim-Subscription-Key".to_string(), api_key),
    ];
    if let Some(region) = credential_value(credentials, &["region"]) {
        headers.push(("Ocp-Apim-Subscription-Region".to_string(), region));
    }

    let body = serde_json::to_vec(&json!([{ "Text": request.text }]))
        .expect("serializing a fixed JSON shape cannot fail");
    Ok(HttpRequest {
        method: "POST".to_string(),
        url,
        headers,
        body: Some(body),
    })
}

pub async fn translate(
    credentials: &Map<String, Value>,
    request: &TranslateRequest,
    transport: &dyn Transport,
    timeout: Duration,
) -> Result<TranslateResponse, ProviderError> {
    let built = build_request(credentials, request)?;
    let response = send_with_timeout(transport, built, timeout, PROVIDER_ID).await?;
    parse_response(response, &request.text)
}

pub(crate) fn parse_response(
    response: HttpResponse,
    source_text: &str,
) -> Result<TranslateResponse, ProviderError> {
    if !(200..300).contains(&response.status) {
        let error_code = safe_diagnostic_token(response.header("x-ms-error-code"), 64);
        let request_id = safe_diagnostic_token(response.header("x-request-id"), 128)
            .or_else(|| safe_diagnostic_token(response.header("apim-request-id"), 128));
        return Err(ProviderError::new(
            PROVIDER_ID,
            502,
            format!("provider_http_{}", response.status),
            format!(
                "Azure Translator returned HTTP {}{}",
                response.status,
                diagnostic_suffix(error_code.as_deref(), request_id.as_deref())
            ),
            is_retryable_status(response.status),
            Some(response.status),
            request_id,
        ));
    }

    let metered = response
        .header("x-metered-usage")
        .and_then(|value| value.trim().parse::<i64>().ok())
        .map(|value| value.max(0));
    let payload: Value = response.json_value().map_err(|mut error| {
        error.provider_id = PROVIDER_ID.to_string();
        error.message = "Azure Translator returned invalid JSON".to_string();
        error.provider_status = Some(502);
        error
    })?;
    let translated = payload
        .get(0)
        .and_then(|item| item.get("translations"))
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .and_then(|item| item.get("text"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ProviderError::new(
                PROVIDER_ID,
                502,
                "provider_invalid_response",
                "Azure Translator response did not contain a translation",
                true,
                Some(502),
                None,
            )
        })?;
    let detected = payload
        .get(0)
        .and_then(|item| item.get("detectedLanguage"))
        .and_then(|item| item.get("language"))
        .and_then(Value::as_str)
        .map(str::to_string);

    Ok(TranslateResponse {
        translated_text: translated.to_string(),
        // Azure bills UTF-16 code units; the header is authoritative when
        // present, and the fallback keeps local counts close when it is not.
        billed_chars: metered.unwrap_or_else(|| source_text.encode_utf16().count() as i64),
        detected_source_lang: detected,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::testing::MockTransport;

    fn credentials() -> Map<String, Value> {
        serde_json::from_value(json!({"api_key": "key"})).unwrap()
    }

    #[test]
    fn auth_and_rate_limit_statuses_are_classified() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        for (status, retryable) in [(401u16, false), (429u16, true), (503u16, true)] {
            let transport =
                MockTransport::new(move |_| async move { Ok(HttpResponse::new(status, "denied")) });
            let error = runtime
                .block_on(translate(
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
            assert_eq!(error.retryable, retryable, "status {status}");
            assert_eq!(error.provider_status, Some(status));
            assert!(!format!("{error:?}").contains("denied"));
        }
    }
}

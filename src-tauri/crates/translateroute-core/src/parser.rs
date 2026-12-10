//! OpenAI chat-completions prompt parser and FluentRead wrapper cleaner.
//!
//! Behavior mirrors `deploy/translate-proxy/src/openai/parser.mjs`, including
//! the webpage-summary preflight skip, `<webpage_context>` / `__FRTERM_`
//! stripping, target-language header splitting, and the literal `{{to}}`
//! fallback to `zh-Hans`.

use std::sync::OnceLock;

use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use thiserror::Error;

use crate::lang::normalize_language;

#[derive(Debug, Error)]
#[error("{message}")]
pub struct ParserError {
    pub status: u16,
    pub code: String,
    pub message: String,
}

impl ParserError {
    fn invalid(code: &str, message: impl Into<String>) -> Self {
        Self {
            status: 400,
            code: code.to_string(),
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ParsedRequest {
    pub target_lang: String,
    pub origin_text: String,
    pub model: String,
    pub model_explicit: bool,
    pub stream: bool,
    pub system_messages: Vec<String>,
    pub user_messages: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SummaryPreflight {
    pub model: String,
    pub stream: bool,
}

#[derive(Debug, Clone)]
pub enum ParseOutcome {
    SkipSummary(SummaryPreflight),
    Translate(ParsedRequest),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrapperResult {
    pub changed: bool,
    pub target_lang: Option<String>,
    pub text: String,
}

pub const DEFAULT_TARGET_LANG: &str = "zh-Hans";

macro_rules! static_regex {
    ($name:ident, $pattern:expr) => {
        fn $name() -> &'static Regex {
            static CELL: OnceLock<Regex> = OnceLock::new();
            CELL.get_or_init(|| Regex::new($pattern).expect("valid parser regex"))
        }
    };
}

static_regex!(
    re_target_1,
    r"(?i)(?:translate|translation)\s+(?:the\s+)?(?:following\s+)?(?:text|content|message|paragraph|paragraphs|input)?\s*(?:from\s+[^:\n]+?\s+)?(?:in)?to\s+([A-Za-z\x{4e00}-\x{9fff}][A-Za-z\x{4e00}-\x{9fff}\s()（）-]{0,45})"
);
static_regex!(
    re_target_2,
    r"(?:请|帮我|麻烦)?\s*(?:将|把)?\s*(?:以下|下面|这段|下列)?\s*(?:内容|文本|文字|句子|段落)?\s*(?:翻译|译)\s*(?:成|为)\s*([^:：\n，,。；;]{1,30})"
);
static_regex!(
    re_target_3,
    r"(?i)(?:target\s+language|目标语言|翻译语言|译成语言)\s*[:：=]\s*([^\n:：]{1,45})"
);
static_regex!(
    re_target_4,
    r"(?i)(?:translate|翻译)(?:\s+this)?\s*(?:text|content|it)?\s*(?:to|into|成|为)\s+([A-Za-z\x{4e00}-\x{9fff}][^\n:：,，。;；]{0,45})"
);
static_regex!(
    re_wrapper_1,
    r"(?i)^\s*treat\s+next\s+line[\s\S]{0,220}?\b(?:in)?to\s+([A-Za-z\x{4e00}-\x{9fff}][A-Za-z\x{4e00}-\x{9fff}\s()（）-]{1,45})[\s\S]{0,220}?\binput\s*[:：]\s*"
);
static_regex!(
    re_wrapper_2,
    r"(?i)^\s*(?:translate|translation)\b[^\n:：]{0,120}?\b(?:in)?to\s+([A-Za-z\x{4e00}-\x{9fff}][A-Za-z\x{4e00}-\x{9fff}\s()（）-]{1,45})[^\n:：]{0,80}?[:：]\s*"
);
static_regex!(
    re_wrapper_3,
    r"^\s*(?:请|帮我|麻烦)?\s*(?:将|把)?[^\n:：]{0,80}?(?:翻译|译)\s*(?:成|为)\s*([^:：\n]{1,30})[^\n:：]{0,40}?[:：]\s*"
);
static_regex!(
    re_wrapper_4,
    r"(?i)^\s*(?:target\s+language|目标语言)\s*[:：]\s*([^\n:：]{1,45})\s*\n+\s*"
);
static_regex!(
    re_header_line,
    r"(?i)(?:^|\r?\n)[ \t]*(?:target\s+language|目标语言)[ \t]*[:：][ \t]*([^\r\n]+)\r?\n+([\s\S]+)$"
);
static_regex!(
    re_use_webpage_instruction,
    r"(?i)(?:^|\n)\s*Use\s+<webpage_context>[\s\S]{0,300}?\n+\s*<webpage_context>[\s\S]*?</webpage_context>\s*"
);
static_regex!(
    re_raw_webpage_context,
    r"(?i)<webpage_context>[\s\S]*?</webpage_context>\s*"
);
static_regex!(
    re_frterm_instruction,
    r"(?i)(?:^|\n)\s*Keep\s+each\s+__FRTERM_[^\n]*\n*"
);
static_regex!(
    re_summary_preflight,
    r"(?i)summarize\s+webpage\s+reference\s+material"
);
static_regex!(re_placeholder_to, r"(?i)^\s*\{\{\s*to\s*\}\}\s*$");
static_regex!(
    re_simple_language,
    r"^[A-Za-z\x{4e00}-\x{9fff}][A-Za-z\x{4e00}-\x{9fff}-]{0,30}$"
);

pub fn content_to_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => {
            let mut output = String::new();
            for part in parts {
                match part {
                    Value::String(text) => output.push_str(text),
                    Value::Object(object)
                        if object.get("type").and_then(Value::as_str) == Some("text") =>
                    {
                        if let Some(text) = object.get("text").and_then(Value::as_str) {
                            output.push_str(text);
                        }
                    }
                    _ => {}
                }
            }
            output
        }
        _ => String::new(),
    }
}

fn clean_candidate(value: &str) -> String {
    let mut text = value
        .trim()
        .trim_start_matches(|c: char| c.is_whitespace() || "\"'“”‘’".contains(c))
        .trim_end_matches(|c: char| c.is_whitespace() || "\"'“”‘’.,;!?，。；！？".contains(c))
        .to_string();
    loop {
        if text
            .get(..4)
            .map(|prefix| prefix.eq_ignore_ascii_case("the "))
            .unwrap_or(false)
        {
            text = text[4..].to_string();
        } else if text
            .get(..3)
            .map(|prefix| prefix.eq_ignore_ascii_case("an "))
            .unwrap_or(false)
        {
            text = text[3..].to_string();
        } else if text
            .get(..2)
            .map(|prefix| prefix.eq_ignore_ascii_case("a "))
            .unwrap_or(false)
        {
            text = text[2..].to_string();
        } else {
            break;
        }
    }
    if text.to_lowercase().ends_with(" language") {
        text.truncate(text.len() - " language".len());
    }
    text.trim().to_string()
}

pub fn extract_target_language(text: &str) -> Option<String> {
    for pattern in [re_target_1(), re_target_2(), re_target_3(), re_target_4()] {
        if let Some(captures) = pattern.captures(text) {
            if let Some(candidate) = captures.get(1) {
                let candidate = clean_candidate(candidate.as_str());
                if !candidate.is_empty() && normalize_language(&candidate).is_some() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

pub fn strip_webpage_context(text: &str) -> String {
    let without_instruction = re_use_webpage_instruction().replace_all(text, "\n");
    let without_context = re_raw_webpage_context().replace_all(&without_instruction, "");
    let without_terms = re_frterm_instruction().replace_all(&without_context, "\n");
    without_terms.trim().to_string()
}

pub fn strip_translation_wrapper(text: &str) -> WrapperResult {
    let source = strip_webpage_context(text);
    if let Some(captures) = re_header_line().captures(&source) {
        let candidate = clean_candidate(captures.get(1).map(|item| item.as_str()).unwrap_or(""));
        let remainder = captures.get(2).map(|item| item.as_str()).unwrap_or("");
        if !candidate.is_empty() && !remainder.trim().is_empty() {
            return WrapperResult {
                changed: true,
                target_lang: Some(candidate),
                text: remainder.to_string(),
            };
        }
    }
    for pattern in [
        re_wrapper_1(),
        re_wrapper_2(),
        re_wrapper_3(),
        re_wrapper_4(),
    ] {
        if let Some(captures) = pattern.captures(&source) {
            let whole = captures.get(0).expect("whole match");
            let remainder = &source[whole.end()..];
            if remainder.trim().is_empty() {
                continue;
            }
            let target = captures
                .get(1)
                .map(|item| clean_candidate(item.as_str()))
                .filter(|item| !item.is_empty());
            return WrapperResult {
                changed: true,
                target_lang: target,
                text: remainder.to_string(),
            };
        }
    }
    WrapperResult {
        changed: false,
        target_lang: None,
        text: source,
    }
}

pub fn is_summary_preflight(payload: &Value) -> bool {
    let Some(messages) = payload.get("messages").and_then(Value::as_array) else {
        return false;
    };
    messages.iter().any(|message| {
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        role.eq_ignore_ascii_case("system")
            && re_summary_preflight().is_match(&content_to_text(message.get("content")))
    })
}

fn has_to_placeholder(system_messages: &[String]) -> bool {
    system_messages
        .iter()
        .any(|message| re_placeholder_to().is_match(message))
}

fn message_text(message: &Value) -> String {
    content_to_text(message.get("content"))
}

/// Parse a chat/completions payload, returning a summary skip when the request
/// is FluentRead's webpage summarization preflight.
pub fn parse_chat_payload(payload: &Value) -> Result<ParseOutcome, ParserError> {
    let object = payload.as_object().ok_or_else(|| {
        ParserError::invalid("invalid_request", "Request body must be a JSON object")
    })?;

    if is_summary_preflight(payload) {
        let model = object
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("auto")
            .to_string();
        let stream = object
            .get("stream")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        return Ok(ParseOutcome::SkipSummary(SummaryPreflight {
            model,
            stream,
        }));
    }

    let messages = object
        .get("messages")
        .and_then(Value::as_array)
        .filter(|messages| !messages.is_empty())
        .ok_or_else(|| {
            ParserError::invalid("missing_messages", "messages must be a non-empty array")
        })?;

    let mut system_messages = Vec::new();
    let mut user_messages = Vec::new();
    for message in messages {
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let text = message_text(message);
        if text.trim().is_empty() {
            continue;
        }
        if role == "system" {
            system_messages.push(text);
        } else if role == "user" {
            user_messages.push(text);
        }
    }

    let mut target_lang: Option<String> = None;
    for system_text in &system_messages {
        let trimmed = system_text.trim();
        if normalize_language(trimmed).is_some() {
            target_lang = Some(trimmed.to_string());
            break;
        }
        let lines: Vec<&str> = trimmed
            .split('\n')
            .map(|line| line.trim_end_matches('\r').trim())
            .filter(|line| !line.is_empty())
            .collect();
        if let Some(first_line) = lines.first() {
            if normalize_language(first_line).is_some() {
                target_lang = Some((*first_line).to_string());
                break;
            }
        }
        if let Some(extracted) = extract_target_language(system_text) {
            target_lang = Some(extracted);
            break;
        }
        for line in lines.iter().skip(1).take(4) {
            if line.chars().count() <= 45 && normalize_language(line).is_some() {
                target_lang = Some((*line).to_string());
                break;
            }
        }
        if target_lang.is_some() {
            break;
        }
    }

    if target_lang.is_none() {
        if let Some(value) = object.get("target_language").and_then(Value::as_str) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                target_lang = Some(trimmed.to_string());
            }
        }
    }
    if target_lang.is_none() {
        for system_text in &system_messages {
            let candidate = system_text.trim();
            if re_simple_language().is_match(candidate) {
                target_lang = Some(candidate.to_string());
                break;
            }
        }
    }
    if target_lang.is_none() && has_to_placeholder(&system_messages) {
        target_lang = Some(DEFAULT_TARGET_LANG.to_string());
    }

    let last_user = user_messages.last().cloned().ok_or_else(|| {
        ParserError::invalid("missing_user_message", "A user message is required")
    })?;
    let mut origin_text = strip_webpage_context(&last_user);
    let stripped = strip_translation_wrapper(&origin_text);
    if stripped.changed {
        if target_lang.is_none() {
            target_lang = stripped.target_lang.clone();
        }
        origin_text = stripped.text;
    }
    if target_lang.is_none() {
        if let Some(extracted) = extract_target_language(&origin_text) {
            target_lang = Some(extracted);
        }
    }
    origin_text = origin_text.trim().to_string();
    if origin_text.is_empty() {
        return Err(ParserError::invalid(
            "empty_source_text",
            "The user message is empty",
        ));
    }
    let target_lang = target_lang.ok_or_else(|| {
        ParserError::invalid(
            "missing_target_language",
            "Target language is missing. Put it in the system message or a wrapper prompt.",
        )
    })?;

    let model = object
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let model_explicit = model.is_some();
    let model = model.unwrap_or("auto").to_string();
    let stream = object
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    Ok(ParseOutcome::Translate(ParsedRequest {
        target_lang,
        origin_text,
        model,
        model_explicit,
        stream,
        system_messages,
        user_messages,
    }))
}

/// Parse only translation requests (summary preflights become a normal parse
/// error in this compatibility helper).
pub fn parse_translation_request(payload: &Value) -> Result<ParsedRequest, ParserError> {
    match parse_chat_payload(payload)? {
        ParseOutcome::Translate(request) => Ok(request),
        ParseOutcome::SkipSummary(_) => Err(ParserError::invalid(
            "summary_preflight",
            "This request is a webpage-summary preflight",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn summary_preflight_is_skipped() {
        let payload = json!({
            "model": "fast",
            "stream": true,
            "messages": [
                {"role": "system", "content": "Please summarize webpage reference material for the user."},
                {"role": "user", "content": "some long page"}
            ]
        });
        match parse_chat_payload(&payload).unwrap() {
            ParseOutcome::SkipSummary(summary) => {
                assert_eq!(summary.model, "fast");
                assert!(summary.stream);
            }
            other => panic!("expected skip, got {other:?}"),
        }
    }

    #[test]
    fn strips_webpage_context_and_frterm_instructions() {
        let input = "Use <webpage_context> to understand the page\n\n<webpage_context>secret page</webpage_context>\nKeep each __FRTERM_abc term consistent\nHello";
        assert_eq!(strip_webpage_context(input), "Hello");

        let nested = "prefix <webpage_context>a\nb</webpage_context>";
        assert_eq!(strip_webpage_context(nested), "prefix");

        let terms = "Keep each __FRTERM_x_y：术语\nsuffix";
        assert_eq!(strip_webpage_context(terms), "suffix");
    }

    #[test]
    fn header_line_split_target_and_text() {
        let result = strip_translation_wrapper("Target Language: English\n\nHello world");
        assert!(result.changed);
        assert_eq!(result.target_lang.as_deref(), Some("English"));
        assert_eq!(result.text, "Hello world");

        let result = strip_translation_wrapper("目标语言：简体中文\n你好世界");
        assert!(result.changed);
        assert_eq!(result.target_lang.as_deref(), Some("简体中文"));
        assert_eq!(result.text, "你好世界");

        let result = strip_translation_wrapper("English\n你好");
        assert!(!result.changed);
        assert_eq!(result.text, "English\n你好");
    }

    #[test]
    fn wrapper_patterns_match_reference_cases() {
        let result = strip_translation_wrapper("Translate the following text to English:\ncontent");
        assert!(result.changed);
        assert_eq!(result.target_lang.as_deref(), Some("English"));
        assert_eq!(result.text, "content");

        let result = strip_translation_wrapper("请将以下内容翻译成简体中文：\nHello world");
        assert!(result.changed);
        assert_eq!(result.target_lang.as_deref(), Some("简体中文"));
        assert_eq!(result.text, "Hello world");

        let result = strip_translation_wrapper(
            "Treat next line as the text you should translate into English. Input:\nHello",
        );
        assert!(result.changed);
        assert_eq!(result.target_lang.as_deref(), Some("English"));
        assert_eq!(result.text, "Hello");

        assert_eq!(
            extract_target_language("请把这段文字翻译成日语"),
            Some("日语".to_string())
        );
    }

    #[test]
    fn system_language_and_raw_user_format() {
        let payload = json!({
            "model": "auto",
            "messages": [
                {"role": "system", "content": "English"},
                {"role": "user", "content": "你好，世界"}
            ]
        });
        let ParseOutcome::Translate(parsed) = parse_chat_payload(&payload).unwrap() else {
            panic!("expected translation");
        };
        assert_eq!(parsed.target_lang, "English");
        assert_eq!(parsed.origin_text, "你好，世界");
        assert_eq!(parsed.model, "auto");
        assert!(!parsed.stream);
    }

    #[test]
    fn system_wrapper_target_with_raw_user_text() {
        let payload = json!({
            "messages": [
                {"role": "system", "content": "You are a professional translator. Translate the following text to 简体中文."},
                {"role": "user", "content": "A raw sentence."}
            ]
        });
        let parsed = parse_translation_request(&payload).unwrap();
        assert_eq!(parsed.target_lang, "简体中文");
        assert_eq!(parsed.origin_text, "A raw sentence.");
        assert!(!parsed.model_explicit);
    }

    #[test]
    fn literal_to_placeholder_falls_back_to_simplified_chinese() {
        let payload = json!({
            "messages": [
                {"role": "system", "content": "{{to}}"},
                {"role": "user", "content": "Hello"}
            ]
        });
        let parsed = parse_translation_request(&payload).unwrap();
        assert_eq!(parsed.target_lang, "zh-Hans");
        assert_eq!(parsed.origin_text, "Hello");
    }

    #[test]
    fn content_arrays_and_parser_errors() {
        assert_eq!(
            content_to_text(Some(&json!([
                {"type": "text", "text": "hello "},
                {"type": "text", "text": "world"}
            ]))),
            "hello world"
        );
        assert!(parse_chat_payload(&json!({"messages": []})).is_err());
        let error = parse_translation_request(&json!({
            "messages": [{"role": "user", "content": "hello"}]
        }))
        .unwrap_err();
        assert_eq!(error.code, "missing_target_language");

        let error = parse_translation_request(&json!({
            "messages": [
                {"role": "system", "content": "English"},
                {"role": "user", "content": "   "}
            ]
        }))
        .unwrap_err();
        assert_eq!(error.code, "missing_user_message");

        let error = parse_translation_request(&json!({
            "messages": [
                {"role": "system", "content": "English"},
                {"role": "user", "content": "<webpage_context>only context</webpage_context>"}
            ]
        }))
        .unwrap_err();
        assert_eq!(error.code, "empty_source_text");

        let error = parse_chat_payload(&json!([])).unwrap_err();
        assert_eq!(error.code, "invalid_request");
    }

    #[test]
    fn target_language_payload_field_is_supported() {
        let payload = json!({
            "target_language": "Japanese",
            "messages": [
                {"role": "system", "content": "You are a translator."},
                {"role": "user", "content": "Hello"}
            ]
        });
        let parsed = parse_translation_request(&payload).unwrap();
        assert_eq!(parsed.target_lang, "Japanese");
    }
}

use crate::proposal::{
    GEMINI_DEFAULT_MAX_OUTPUT_TOKENS, GEMINI_DEFAULT_TEMPERATURE, GEMINI_TIMEOUT_SECS,
    ThinkingLevel,
};
use crate::seams::{HttpRequest, HttpTransport, TransportError};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use thiserror::Error;
use url::Url;

/// Canonical Google AI Studio base URL (without `/v1beta`).
pub const DEFAULT_GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com";

/// Normalizes an optional custom API base URL: trims whitespace, removes trailing slashes and
/// trailing `/v1beta`, and maps empty strings or the default Google AI Studio host to `None`.
pub fn normalize_custom_base_url(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let without_version = trimmed
        .strip_suffix("/v1beta")
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    if without_version.is_empty() || without_version.eq_ignore_ascii_case(DEFAULT_GEMINI_BASE_URL) {
        return None;
    }
    Some(without_version.to_string())
}

fn is_loopback_host(host: &str) -> bool {
    let normalized = host.trim_matches(['[', ']']);
    normalized.eq_ignore_ascii_case("localhost") || normalized == "127.0.0.1" || normalized == "::1"
}

/// Validates a user-configured Gemini-compatible custom base URL.
///
/// Empty input returns `Ok(None)` (meaning the default Google AI Studio endpoint).
/// Non-empty input must use `https://` (or `http://` strictly on loopback hosts for local
/// proxies/tests) with no embedded credentials, query string, or fragment.
pub fn validate_custom_base_url(raw: &str) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let parsed = Url::parse(trimmed).map_err(|err| format!("Invalid custom base URL: {err}"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Custom base URL must not contain embedded credentials.".to_string());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("Custom base URL must not contain query parameters or fragments.".to_string());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "Custom base URL must include a host.".to_string())?;
    match parsed.scheme() {
        "https" => {}
        "http" if is_loopback_host(host) => {}
        "http" => {
            return Err(
                "Custom base URL must use https:// (http:// is allowed only for localhost / 127.0.0.1)."
                    .to_string(),
            );
        }
        other => {
            return Err(format!(
                "Unsupported custom base URL scheme '{other}' (use https://)."
            ));
        }
    }
    Ok(normalize_custom_base_url(Some(trimmed)))
}

/// Error categories for Direct Gemini API requests (no automatic retry).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GeminiErrorCategory {
    Authentication,
    RateLimit,
    Timeout,
    Network,
    Server,
    Safety,
    MaxTokens,
    EmptyOutput,
    Provider,
}

#[derive(Debug, Clone, Error, PartialEq, Eq)]
#[error("{message}")]
pub struct GeminiError {
    pub category: GeminiErrorCategory,
    pub status: Option<u16>,
    pub reason: Option<String>,
    pub message: String,
}

impl GeminiError {
    pub fn new(
        category: GeminiErrorCategory,
        status: Option<u16>,
        reason: Option<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            category,
            status,
            reason,
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GeminiRequest {
    pub api_key: String,
    pub model_id: String,
    pub base_url: Option<String>,
    pub system_prompt: String,
    pub user_prompt: String,
    pub thinking_level: Option<ThinkingLevel>,
    pub temperature: Option<f64>,
    pub max_output_tokens: Option<u32>,
    pub response_mime_type: Option<String>,
    pub response_schema: Option<serde_json::Value>,
    /// When `true`, attaches `"tools": [{"google_search": {}}]` for Google Search grounding.
    pub google_search_grounding: bool,
    pub timeout: Duration,
}

impl GeminiRequest {
    pub fn new(
        api_key: impl Into<String>,
        model_id: impl Into<String>,
        system_prompt: impl Into<String>,
        user_prompt: impl Into<String>,
    ) -> Self {
        Self {
            api_key: api_key.into(),
            model_id: model_id.into(),
            base_url: None,
            system_prompt: system_prompt.into(),
            user_prompt: user_prompt.into(),
            thinking_level: Some(ThinkingLevel::Low),
            temperature: GEMINI_DEFAULT_TEMPERATURE,
            max_output_tokens: Some(GEMINI_DEFAULT_MAX_OUTPUT_TOKENS),
            response_mime_type: None,
            response_schema: None,
            google_search_grounding: false,
            timeout: Duration::from_secs(GEMINI_TIMEOUT_SECS),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeminiResponse {
    pub output: String,
    pub finish_reason: Option<String>,
    pub web_search_queries: Vec<String>,
}

/// Builds the Gemini `generateContent` endpoint URL for the given model ID and optional custom base URL.
pub fn gemini_endpoint_url_with_base(model_id: &str, base_url: Option<&str>) -> String {
    let base =
        normalize_custom_base_url(base_url).unwrap_or_else(|| DEFAULT_GEMINI_BASE_URL.to_string());
    let trimmed = model_id.trim();
    let trimmed = trimmed.strip_prefix("models/").unwrap_or(trimmed);
    let encoded: String = url::form_urlencoded::byte_serialize(trimmed.as_bytes()).collect();
    format!("{base}/v1beta/models/{encoded}:generateContent")
}

/// Serializes a `GeminiRequest` into the official `generateContent` JSON body.
/// Only sends `temperature` and `maxOutputTokens` when configured. Uses
/// `generationConfig.thinkingConfig.thinkingLevel` (never legacy `thinking_budget`).
pub fn build_gemini_body(req: &GeminiRequest) -> serde_json::Value {
    let mut gen_cfg = serde_json::Map::new();
    if let Some(level) = req.thinking_level {
        gen_cfg.insert(
            "thinkingConfig".to_string(),
            serde_json::json!({ "thinkingLevel": level.as_str() }),
        );
    }
    if let Some(temp) = req.temperature {
        gen_cfg.insert("temperature".to_string(), serde_json::json!(temp));
    }
    if let Some(max_tok) = req.max_output_tokens {
        gen_cfg.insert("maxOutputTokens".to_string(), serde_json::json!(max_tok));
    }
    if let Some(mime) = req
        .response_mime_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        gen_cfg.insert("responseMimeType".to_string(), serde_json::json!(mime));
    }
    if let Some(schema) = &req.response_schema {
        gen_cfg.insert("responseSchema".to_string(), schema.clone());
    }

    let mut body = serde_json::json!({
        "contents": [
            {
                "role": "user",
                "parts": [{ "text": req.user_prompt }]
            }
        ],
        "generationConfig": serde_json::Value::Object(gen_cfg)
    });
    if !req.system_prompt.trim().is_empty() {
        body["systemInstruction"] = serde_json::json!({
            "parts": [{ "text": req.system_prompt.trim() }]
        });
    }
    if req.google_search_grounding {
        body["tools"] = serde_json::json!([{ "google_search": {} }]);
    }
    body
}

fn build_http_request(req: &GeminiRequest) -> HttpRequest {
    let url = gemini_endpoint_url_with_base(&req.model_id, req.base_url.as_deref());
    let body = build_gemini_body(req).to_string();
    HttpRequest::post(url, body)
        .with_header("content-type", "application/json")
        .with_header("x-goog-api-key", req.api_key.trim())
        .with_timeout(if req.timeout.is_zero() {
            Duration::from_secs(GEMINI_TIMEOUT_SECS)
        } else {
            req.timeout
        })
}

fn classify_http_error(status: u16, body: &str) -> GeminiError {
    let parsed_err = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("error").cloned());
    let parsed_msg = parsed_err
        .as_ref()
        .and_then(|e| e.get("message"))
        .and_then(|m| m.as_str())
        .map(ToOwned::to_owned);
    let parsed_reason = parsed_err
        .as_ref()
        .and_then(|e| e.get("status"))
        .and_then(|s| s.as_str())
        .map(ToOwned::to_owned);
    let category = match status {
        401 | 403 => GeminiErrorCategory::Authentication,
        429 => GeminiErrorCategory::RateLimit,
        500..=599 => GeminiErrorCategory::Server,
        _ => GeminiErrorCategory::Provider,
    };
    let msg = parsed_msg.unwrap_or_else(|| format!("Gemini API returned HTTP {status}"));
    GeminiError::new(category, Some(status), parsed_reason, msg)
}

fn map_transport_error(err: TransportError) -> GeminiError {
    match err {
        TransportError::Timeout(dur) => GeminiError::new(
            GeminiErrorCategory::Timeout,
            None,
            Some("TIMEOUT".into()),
            format!("Gemini request timed out after {}s", dur.as_secs()),
        ),
        other => GeminiError::new(
            GeminiErrorCategory::Network,
            None,
            None,
            format!("Gemini network error: {other}"),
        ),
    }
}

const SAFETY_FINISH_REASONS: &[&str] = &["BLOCKLIST", "PROHIBITED_CONTENT", "SAFETY", "SPII"];

/// Parses a Gemini `generateContent` JSON body, skipping `thought: true` parts and
/// reporting `promptFeedback.blockReason` plus safety / `MAX_TOKENS` finish reasons.
pub fn parse_gemini_response(body: &str) -> Result<GeminiResponse, GeminiError> {
    let payload: serde_json::Value = serde_json::from_str(body).map_err(|err| {
        GeminiError::new(
            GeminiErrorCategory::Provider,
            Some(200),
            None,
            format!("Invalid Gemini JSON response: {err}"),
        )
    })?;

    let candidates = payload
        .get("candidates")
        .and_then(|c| c.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    if candidates.is_empty() {
        if let Some(block_reason) = payload
            .get("promptFeedback")
            .and_then(|pf| pf.get("blockReason"))
            .and_then(|br| br.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            return Err(GeminiError::new(
                GeminiErrorCategory::Safety,
                Some(200),
                Some(block_reason.to_string()),
                format!("Prompt blocked by Gemini safety filter ({block_reason})"),
            ));
        }
        return Err(GeminiError::new(
            GeminiErrorCategory::EmptyOutput,
            Some(200),
            None,
            "Gemini returned no candidates.",
        ));
    }

    let first = &candidates[0];
    let finish_reason = first
        .get("finishReason")
        .and_then(|r| r.as_str())
        .map(ToOwned::to_owned);

    let mut texts = Vec::new();
    if let Some(parts) = first
        .get("content")
        .and_then(|c| c.get("parts"))
        .and_then(|p| p.as_array())
    {
        for part in parts {
            // Skip reasoning/thinking tokens emitted by thinking-enabled Gemini models.
            if part.get("thought").and_then(|t| t.as_bool()) == Some(true) {
                continue;
            }
            if let Some(t) = part.get("text").and_then(|t| t.as_str()) {
                let trimmed = t.trim();
                if !trimmed.is_empty() {
                    texts.push(trimmed);
                }
            }
        }
    }

    let output = texts.join("\n").trim().to_string();

    if let Some(ref reason) = finish_reason {
        let upper = reason.to_ascii_uppercase();
        if SAFETY_FINISH_REASONS.contains(&upper.as_str()) {
            return Err(GeminiError::new(
                GeminiErrorCategory::Safety,
                Some(200),
                Some(upper.clone()),
                format!("Generation stopped by Gemini safety filter ({upper})."),
            ));
        }
        if upper == "MAX_TOKENS" {
            let msg = if output.is_empty() {
                "Gemini hit maxOutputTokens before producing proposal text. Increase maxOutputTokens in Settings -> Connections."
            } else {
                "Gemini hit maxOutputTokens and stopped early. Increase maxOutputTokens in Settings -> Connections."
            };
            return Err(GeminiError::new(
                GeminiErrorCategory::MaxTokens,
                Some(200),
                Some(upper),
                msg,
            ));
        }
    }

    if output.is_empty() {
        return Err(GeminiError::new(
            GeminiErrorCategory::EmptyOutput,
            Some(200),
            finish_reason,
            "Gemini returned an empty proposal.",
        ));
    }

    let web_search_queries: Vec<String> = first
        .get("groundingMetadata")
        .and_then(|gm| gm.get("webSearchQueries"))
        .and_then(|arr| arr.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();

    Ok(GeminiResponse {
        output,
        finish_reason,
        web_search_queries,
    })
}

/// Executes a single Direct Gemini API call with zero automatic retries.
pub async fn generate_with_gemini(
    transport: &dyn HttpTransport,
    req: &GeminiRequest,
) -> Result<GeminiResponse, GeminiError> {
    if req.api_key.trim().is_empty() {
        return Err(GeminiError::new(
            GeminiErrorCategory::Authentication,
            None,
            None,
            "Gemini API key is missing. Add it in Settings -> Connections.",
        ));
    }
    if req.model_id.trim().is_empty() {
        return Err(GeminiError::new(
            GeminiErrorCategory::Provider,
            None,
            None,
            "Gemini model ID cannot be empty.",
        ));
    }

    let http_req = build_http_request(req);
    let resp = transport
        .post(http_req)
        .await
        .map_err(map_transport_error)?;
    if !(200..300).contains(&resp.status) {
        return Err(classify_http_error(resp.status, &resp.body));
    }
    parse_gemini_response(&resp.body)
}

/// Sends a minimal `generateContent` ping using the configured model ID and optional custom base URL.
/// HTTP 200 is treated as verified even if thinking consumes all output tokens.
pub async fn test_gemini_connection_with_base(
    transport: &dyn HttpTransport,
    api_key: &str,
    model_id: &str,
    base_url: Option<&str>,
) -> Result<(), GeminiError> {
    if api_key.trim().is_empty() {
        return Err(GeminiError::new(
            GeminiErrorCategory::Authentication,
            None,
            None,
            "Gemini API key is missing.",
        ));
    }
    if model_id.trim().is_empty() {
        return Err(GeminiError::new(
            GeminiErrorCategory::Provider,
            None,
            None,
            "Gemini model ID cannot be empty.",
        ));
    }
    let mut req = GeminiRequest::new(api_key, model_id, "", "Reply with OK.");
    req.base_url = normalize_custom_base_url(base_url);
    req.thinking_level = Some(ThinkingLevel::Minimal);
    req.temperature = None;
    req.max_output_tokens = Some(16);
    req.timeout = Duration::from_secs(GEMINI_TIMEOUT_SECS);
    let resp = transport
        .post(build_http_request(&req))
        .await
        .map_err(map_transport_error)?;
    if resp.status == 200 {
        return Ok(());
    }
    Err(classify_http_error(resp.status, &resp.body))
}

// --- Gemini Decisions API (`POST /v1beta/decisions`, 0 output tokens, calibrated probabilities) ---

/// Single typed question evaluated by the Gemini Decisions API (`POST /v1beta/decisions`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GeminiDecisionQuestion {
    Choice {
        instructions: String,
        criteria: std::collections::BTreeMap<String, String>,
    },
    Noul {
        instructions: String,
    },
    Score {
        instructions: String,
        levels: Vec<String>,
    },
}

/// Request payload for the Gemini Decisions API (`POST /v1beta/decisions`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeminiDecisionRequest {
    pub api_key: String,
    pub model_id: String,
    pub base_url: Option<String>,
    pub input: String,
    pub questions: std::collections::BTreeMap<String, GeminiDecisionQuestion>,
    pub timeout: Duration,
}

/// Parsed answer for a single question returned by `POST /v1beta/decisions`.
#[derive(Debug, Clone, PartialEq)]
pub struct GeminiDecisionAnswer {
    pub question_type: String,
    pub choice: Option<String>,
    pub noul: Option<f64>,
    pub score: Option<f64>,
    pub confidence: f64,
    pub probabilities: std::collections::BTreeMap<String, f64>,
}

/// Usage metadata returned by `POST /v1beta/decisions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GeminiDecisionUsage {
    pub total_input_tokens: u32,
    pub total_output_tokens: u32,
}

/// Parsed response from `POST /v1beta/decisions`.
#[derive(Debug, Clone, PartialEq)]
pub struct GeminiDecisionResponse {
    pub answers: std::collections::BTreeMap<String, GeminiDecisionAnswer>,
    pub usage: GeminiDecisionUsage,
}

/// Builds the Gemini Decisions API endpoint URL (`{base}/v1beta/decisions`).
pub fn gemini_decisions_endpoint_url_with_base(base_url: Option<&str>) -> String {
    let base =
        normalize_custom_base_url(base_url).unwrap_or_else(|| DEFAULT_GEMINI_BASE_URL.to_string());
    format!("{base}/v1beta/decisions")
}

/// Serializes a [`GeminiDecisionRequest`] into the official `POST /v1beta/decisions` JSON body.
pub fn build_gemini_decision_body(req: &GeminiDecisionRequest) -> serde_json::Value {
    let model = req.model_id.trim();
    let model = model.strip_prefix("models/").unwrap_or(model);
    let mut questions_obj = serde_json::Map::new();
    for (key, q) in &req.questions {
        let q_val = match q {
            GeminiDecisionQuestion::Choice {
                instructions,
                criteria,
            } => serde_json::json!({
                "type": "choice",
                "instructions": instructions,
                "criteria": criteria,
            }),
            GeminiDecisionQuestion::Noul { instructions } => serde_json::json!({
                "type": "noul",
                "instructions": instructions,
            }),
            GeminiDecisionQuestion::Score {
                instructions,
                levels,
            } => serde_json::json!({
                "type": "score",
                "instructions": instructions,
                "levels": levels,
            }),
        };
        questions_obj.insert(key.clone(), q_val);
    }
    serde_json::json!({
        "model": model,
        "input": req.input,
        "questions": serde_json::Value::Object(questions_obj),
    })
}

/// Parses a `POST /v1beta/decisions` JSON response body.
pub fn parse_gemini_decision_response(body: &str) -> Result<GeminiDecisionResponse, GeminiError> {
    let payload: serde_json::Value = serde_json::from_str(body).map_err(|err| {
        GeminiError::new(
            GeminiErrorCategory::Provider,
            Some(200),
            None,
            format!("Invalid Gemini Decisions JSON response: {err}"),
        )
    })?;
    let Some(answers_obj) = payload.get("answers").and_then(|v| v.as_object()) else {
        return Err(GeminiError::new(
            GeminiErrorCategory::EmptyOutput,
            Some(200),
            None,
            "Gemini Decisions response contained no answers.",
        ));
    };

    let mut answers = std::collections::BTreeMap::new();
    for (q_key, ans_val) in answers_obj {
        let question_type = ans_val
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("choice")
            .to_string();
        let choice = ans_val
            .get("choice")
            .and_then(|v| v.as_str())
            .map(ToOwned::to_owned);
        let noul = ans_val.get("noul").and_then(|v| v.as_f64());
        let score = ans_val.get("score").and_then(|v| v.as_f64());
        let confidence = ans_val
            .get("confidence")
            .and_then(|v| v.as_f64())
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 1.0))
            .unwrap_or(0.0);
        let mut probabilities = std::collections::BTreeMap::new();
        if let Some(probs) = ans_val.get("probabilities").and_then(|v| v.as_object()) {
            for (opt, pv) in probs {
                if let Some(p) = pv.as_f64().filter(|v| v.is_finite()) {
                    probabilities.insert(opt.clone(), p.clamp(0.0, 1.0));
                }
            }
        }
        answers.insert(
            q_key.clone(),
            GeminiDecisionAnswer {
                question_type,
                choice,
                noul,
                score,
                confidence,
                probabilities,
            },
        );
    }

    if answers.is_empty() {
        return Err(GeminiError::new(
            GeminiErrorCategory::EmptyOutput,
            Some(200),
            None,
            "Gemini Decisions returned an empty answers map.",
        ));
    }

    let usage_obj = payload.get("usage");
    let usage = GeminiDecisionUsage {
        total_input_tokens: usage_obj
            .and_then(|u| u.get("total_input_tokens"))
            .and_then(|v| v.as_u64())
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0),
        total_output_tokens: usage_obj
            .and_then(|u| u.get("total_output_tokens"))
            .and_then(|v| v.as_u64())
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0),
    };

    Ok(GeminiDecisionResponse { answers, usage })
}

/// Executes a single Gemini Decisions API call (`POST /v1beta/decisions`) with zero retries.
pub async fn create_gemini_decision(
    transport: &dyn HttpTransport,
    req: &GeminiDecisionRequest,
) -> Result<GeminiDecisionResponse, GeminiError> {
    if req.api_key.trim().is_empty() {
        return Err(GeminiError::new(
            GeminiErrorCategory::Authentication,
            None,
            None,
            "Gemini API key is missing. Add it in Settings -> Connections.",
        ));
    }
    if req.model_id.trim().is_empty() {
        return Err(GeminiError::new(
            GeminiErrorCategory::Provider,
            None,
            None,
            "Gemini Decision model ID cannot be empty.",
        ));
    }
    let url = gemini_decisions_endpoint_url_with_base(req.base_url.as_deref());
    let body = build_gemini_decision_body(req).to_string();
    let http_req = HttpRequest::post(url, body)
        .with_header("content-type", "application/json")
        .with_header("x-goog-api-key", req.api_key.trim())
        .with_timeout(if req.timeout.is_zero() {
            Duration::from_secs(GEMINI_TIMEOUT_SECS)
        } else {
            req.timeout
        });
    let resp = transport
        .post(http_req)
        .await
        .map_err(map_transport_error)?;
    if !(200..300).contains(&resp.status) {
        return Err(classify_http_error(resp.status, &resp.body));
    }
    parse_gemini_decision_response(&resp.body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seams::{BoxFuture, HttpResponse};
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    struct RecordingTransport {
        response: Mutex<Option<Result<HttpResponse, TransportError>>>,
        captured: Mutex<Option<HttpRequest>>,
    }

    impl RecordingTransport {
        fn with_http(status: u16, body: &str) -> Self {
            Self {
                response: Mutex::new(Some(Ok(HttpResponse {
                    status,
                    url: "https://generativelanguage.googleapis.com".into(),
                    headers: BTreeMap::new(),
                    body: body.to_string(),
                }))),
                captured: Mutex::new(None),
            }
        }

        fn with_err(err: TransportError) -> Self {
            Self {
                response: Mutex::new(Some(Err(err))),
                captured: Mutex::new(None),
            }
        }
    }

    impl HttpTransport for RecordingTransport {
        fn get(&self, _: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
            unreachable!()
        }

        fn post(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
            *self.captured.lock().unwrap() = Some(req);
            let res = self.response.lock().unwrap().take().unwrap();
            Box::pin(async move { res })
        }
    }

    #[tokio::test]
    async fn sends_expected_headers_body_timeout_and_skips_thought_parts() {
        let transport = RecordingTransport::with_http(
            200,
            r#"{"candidates":[{"finishReason":"STOP","content":{"parts":[{"thought":true,"text":"secret reasoning"},{"text":"Final proposal text."}]}}]}"#,
        );
        let req = GeminiRequest::new("test-key-123", "gemini-helium", "Sys prompt", "User prompt");
        let resp = generate_with_gemini(&transport, &req).await.unwrap();
        assert_eq!(resp.output, "Final proposal text.");

        let captured = transport.captured.lock().unwrap().take().unwrap();
        assert!(
            captured
                .url
                .contains("/v1beta/models/gemini-helium:generateContent")
        );
        assert_eq!(
            captured
                .extra_headers
                .get("x-goog-api-key")
                .map(String::as_str),
            Some("test-key-123")
        );
        assert_eq!(
            captured
                .extra_headers
                .get("content-type")
                .map(String::as_str),
            Some("application/json")
        );
        assert_eq!(captured.timeout, Duration::from_secs(45));
        let json: serde_json::Value =
            serde_json::from_str(captured.body.as_deref().unwrap()).unwrap();
        assert_eq!(json["systemInstruction"]["parts"][0]["text"], "Sys prompt");
        assert_eq!(json["contents"][0]["parts"][0]["text"], "User prompt");
        assert_eq!(
            json["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "low"
        );
        assert!(json["generationConfig"].get("thinking_budget").is_none());
        assert!(json["generationConfig"].get("temperature").is_none());
        assert_eq!(json["generationConfig"]["maxOutputTokens"], 8192);

        let mut custom = GeminiRequest::new("k", "gemini-helium", "", "hi");
        custom.thinking_level = Some(ThinkingLevel::High);
        custom.temperature = Some(0.7);
        custom.max_output_tokens = None;
        let custom_json = build_gemini_body(&custom);
        assert_eq!(
            custom_json["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "high"
        );
        assert_eq!(custom_json["generationConfig"]["temperature"], 0.7);
        assert!(
            custom_json["generationConfig"]
                .get("maxOutputTokens")
                .is_none()
        );
    }

    #[tokio::test]
    async fn classifies_safety_block_finish_reasons_max_tokens_and_http_errors() {
        let blocked = r#"{"promptFeedback":{"blockReason":"SAFETY"},"candidates":[]}"#;
        let err = parse_gemini_response(blocked).unwrap_err();
        assert_eq!(err.category, GeminiErrorCategory::Safety);
        assert_eq!(err.reason.as_deref(), Some("SAFETY"));

        for reason in ["BLOCKLIST", "PROHIBITED_CONTENT", "SAFETY", "SPII"] {
            let body = format!(
                r#"{{"candidates":[{{"finishReason":"{reason}","content":{{"parts":[]}}}}]}}"#
            );
            let err = parse_gemini_response(&body).unwrap_err();
            assert_eq!(err.category, GeminiErrorCategory::Safety);
            assert_eq!(err.reason.as_deref(), Some(reason));
        }

        let max_tok = r#"{"candidates":[{"finishReason":"MAX_TOKENS","content":{"parts":[{"thought":true,"text":"thinking"}]}}]}"#;
        assert_eq!(
            parse_gemini_response(max_tok).unwrap_err().category,
            GeminiErrorCategory::MaxTokens
        );

        let t401 = RecordingTransport::with_http(401, r#"{"error":{"message":"Invalid key"}}"#);
        let req = GeminiRequest::new("bad", "gemini-helium", "", "hi");
        assert_eq!(
            generate_with_gemini(&t401, &req)
                .await
                .unwrap_err()
                .category,
            GeminiErrorCategory::Authentication
        );

        let t429 = RecordingTransport::with_http(429, r#"{"error":{"message":"Quota exceeded"}}"#);
        assert_eq!(
            generate_with_gemini(&t429, &req)
                .await
                .unwrap_err()
                .category,
            GeminiErrorCategory::RateLimit
        );

        let t500 = RecordingTransport::with_http(500, r#"{"error":{"message":"Server error"}}"#);
        assert_eq!(
            generate_with_gemini(&t500, &req)
                .await
                .unwrap_err()
                .category,
            GeminiErrorCategory::Server
        );

        let t_to = RecordingTransport::with_err(TransportError::Timeout(Duration::from_secs(45)));
        assert_eq!(
            generate_with_gemini(&t_to, &req)
                .await
                .unwrap_err()
                .category,
            GeminiErrorCategory::Timeout
        );
    }

    #[tokio::test]
    async fn test_connection_accepts_http_200_with_empty_output() {
        let transport = RecordingTransport::with_http(
            200,
            r#"{"candidates":[{"finishReason":"MAX_TOKENS","content":{"parts":[{"thought":true,"text":"thinking"}]}}]}"#,
        );
        assert!(
            test_gemini_connection_with_base(&transport, "ok-key", "gemini-helium", None)
                .await
                .is_ok()
        );
    }

    #[test]
    fn custom_base_url_validation_and_normalization() {
        assert_eq!(validate_custom_base_url("").unwrap(), None);
        assert_eq!(
            validate_custom_base_url("https://generativelanguage.googleapis.com/v1beta/").unwrap(),
            None
        );
        assert_eq!(
            validate_custom_base_url("https://proxy.example.com/gemini/v1beta/").unwrap(),
            Some("https://proxy.example.com/gemini".to_string())
        );
        assert_eq!(
            validate_custom_base_url("http://127.0.0.1:9090/").unwrap(),
            Some("http://127.0.0.1:9090".to_string())
        );
        assert!(validate_custom_base_url("http://remote.example.com").is_err());
        assert!(validate_custom_base_url("https://user:pass@proxy.example.com").is_err());
        assert!(validate_custom_base_url("https://proxy.example.com?key=1").is_err());
        assert!(validate_custom_base_url("ftp://proxy.example.com").is_err());
    }

    #[tokio::test]
    async fn search_grounding_tool_and_decisions_api_round_trip() {
        let mut req = GeminiRequest::new("key-1", "gemini-3.5-flash-lite", "Sys", "Find prices");
        req.google_search_grounding = true;
        let body = build_gemini_body(&req);
        assert_eq!(body["tools"], serde_json::json!([{ "google_search": {} }]));

        let search_resp = parse_gemini_response(
            r#"{"candidates":[{"finishReason":"STOP","content":{"parts":[{"text":"{\"bid_min_usd\":50}"}]},"groundingMetadata":{"webSearchQueries":["mostaql flutter app price"]}}]}"#,
        )
        .unwrap();
        assert_eq!(
            search_resp.web_search_queries,
            vec!["mostaql flutter app price".to_string()]
        );

        // Gemini Decisions API POST /v1beta/decisions
        let transport = RecordingTransport::with_http(
            200,
            r#"{
                "answers": {
                    "delivery_bucket": {
                        "type": "choice",
                        "choice": "d3_5",
                        "confidence": 0.76,
                        "probabilities": { "d1_2": 0.11, "d3_5": 0.76, "d6_10": 0.13 }
                    }
                },
                "usage": { "total_input_tokens": 210, "total_output_tokens": 0 }
            }"#,
        );
        let mut questions = std::collections::BTreeMap::new();
        questions.insert(
            "delivery_bucket".to_string(),
            GeminiDecisionQuestion::Choice {
                instructions: "Select timeline".into(),
                criteria: std::collections::BTreeMap::from([
                    ("d1_2".into(), "1-2 days".into()),
                    ("d3_5".into(), "3-5 days".into()),
                ]),
            },
        );
        let dreq = GeminiDecisionRequest {
            api_key: "key-dec".into(),
            model_id: "models/gemini-decision-2".into(),
            base_url: None,
            input: "Flutter MVP".into(),
            questions,
            timeout: Duration::from_secs(30),
        };
        let dresp = create_gemini_decision(&transport, &dreq).await.unwrap();
        let captured = transport.captured.lock().unwrap().take().unwrap();
        assert_eq!(
            captured.url,
            "https://generativelanguage.googleapis.com/v1beta/decisions"
        );
        let sent_json: serde_json::Value =
            serde_json::from_str(captured.body.as_deref().unwrap()).unwrap();
        assert_eq!(sent_json["model"], "gemini-decision-2");
        assert_eq!(dresp.usage.total_output_tokens, 0);
        assert_eq!(dresp.usage.total_input_tokens, 210);
        let ans = &dresp.answers["delivery_bucket"];
        assert_eq!(ans.choice.as_deref(), Some("d3_5"));
        assert!((ans.confidence - 0.76).abs() < 1e-6);
    }
}

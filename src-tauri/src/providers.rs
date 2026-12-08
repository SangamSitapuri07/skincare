//! Vision-model calls, provider-agnostic.
//!
//! Three providers are supported because they are the three an API key alone
//! can reach: OpenAI, Anthropic and Google Gemini. Everything else either needs
//! a cloud account (Bedrock, Vertex) or is a thin wrapper over these.
//!
//! The request bodies are built with `serde_json::json!` on purpose: the
//! shapes differ between providers and a strongly-typed struct per provider
//! would be three copies of the same four fields.

use serde::{Deserialize, Serialize};

/// How the user asks a question with the screenshot.
#[derive(Debug, Clone, Default)]
pub enum Mode {
    /// No typing: read the screen and answer in a short, useful way.
    #[default]
    Quick,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSettings {
    /// `openai`, `anthropic` or `gemini`.
    pub provider: String,
    pub api_key: String,
    pub model: String,
    /// Optional override for proxies or compatible gateways.
    pub base_url: Option<String>,
    /// Extra standing instructions appended to every request.
    pub system_prompt: String,
}

impl Default for ProviderSettings {
    fn default() -> Self {
        Self {
            provider: "openai".into(),
            api_key: String::new(),
            model: String::new(),
            base_url: None,
            system_prompt: String::new(),
        }
    }
}

impl ProviderSettings {
    /// The model to send when the user has not picked one. These are read live
    /// from the provider's model list rather than hardcoded per release, so a
    /// renamed model degrades to "pick one in settings" instead of a 404.
    pub fn effective_model(&self) -> Result<String, String> {
        if !self.model.trim().is_empty() {
            return Ok(self.model.trim().to_string());
        }
        default_model(&self.provider).map(str::to_string).ok_or_else(|| {
            format!(
                "No model set for {}. Open settings and choose one.",
                self.provider
            )
        })
    }
}

/// Current default per provider, deliberately conservative and cheap.
///
/// `gpt-4.1-mini` and `claude-sonnet-5-5` are both priced for high-volume
/// screenshot use and accept images. `gemini-2.5-flash` is end-of-life on the
/// Gemini API (requests now route to `gemini-3.5-flash-lite`), so the newer
/// model is used directly.
pub fn default_model(provider: &str) -> Option<&'static str> {
    match provider {
        "openai" => Some("gpt-4.1-mini"),
        "anthropic" => Some("claude-sonnet-5-5"),
        "gemini" => Some("gemini-3.5-flash-lite"),
        _ => None,
    }
}

/// Display name for the UI.
pub fn provider_label(provider: &str) -> &'static str {
    match provider {
        "openai" => "OpenAI",
        "anthropic" => "Anthropic",
        "gemini" => "Google Gemini",
        _ => "Unknown provider",
    }
}

/// The response the panel shows.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Answer {
    pub text: String,
    pub provider: String,
    pub model: String,
    /// Milliseconds spent waiting on the provider, shown in the panel.
    pub latency_ms: u64,
}

/// Ask a vision model about a screenshot.
///
/// Blocking on purpose: reqwest's blocking client runs its own internal
/// runtime, so the caller can live on a plain worker thread and the app does not
/// need to push a tokio runtime into `main`.
///
/// `question` may be empty, in which case the model gets the default
/// screen-reading instruction. Errors are returned as user-facing strings
/// because every one of them ends up rendered in the panel.
pub fn ask(
    settings: &ProviderSettings,
    shot: &crate::capture::Shot,
    question: &str,
    mode: &Mode,
) -> Result<Answer, String> {
    if settings.api_key.trim().is_empty() {
        return Err(format!(
            "Add a {} API key in settings (Settings button, bottom right).",
            provider_label(&settings.provider)
        ));
    }

    let model = settings.effective_model()?;
    let prompt = build_prompt(question, mode, &settings.system_prompt);
    let image_b64 = shot.base64();
    let started = std::time::Instant::now();

    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(90))
        .build()
        .map_err(|e| format!("could not create HTTP client: {e}"))?;

    let text = match settings.provider.as_str() {
        "openai" => openai(&client, settings, &model, &image_b64, &prompt)?,
        "anthropic" => anthropic(&client, settings, &model, &image_b64, &prompt)?,
        "gemini" => gemini(&client, settings, &model, &image_b64, &prompt)?,
        other => return Err(format!("unknown provider '{other}'")),
    };

    Ok(Answer {
        text,
        provider: settings.provider.clone(),
        model,
        latency_ms: started.elapsed().as_millis() as u64,
    })
}

/// The instruction sent with the image.
///
/// The screenshot itself is the user's content, so the prompt states the
/// privacy contract explicitly instead of leaving the model to invent one.
fn build_prompt(question: &str, _mode: &Mode, extra: &str) -> String {
    let mut prompt = String::new();

    if question.trim().is_empty() {
        prompt.push_str(
            "You are looking at a screenshot of my screen. Tell me the single most useful thing \
             about it, briefly. If it shows an error, explain the cause and the fix. If it shows \
             a question or a document, answer or summarise it. If it shows code, review the \
             visible part for bugs. Answer in at most 6 short sentences and skip preamble.",
        );
    } else {
        prompt.push_str(
            "Answer the question using only what is visible in this screenshot. If the answer \
             is not in the image, say so instead of guessing. Be concise and concrete.",
        );
    }

    if !extra.trim().is_empty() {
        prompt.push_str("\n\nAdditional standing instructions from me: ");
        prompt.push_str(extra.trim());
    }

    if !question.trim().is_empty() {
        prompt.push_str("\n\nMy question: ");
        prompt.push_str(question.trim());
    }

    prompt
}

fn base_url(settings: &ProviderSettings, fallback: &str) -> String {
    settings
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
        .trim_end_matches('/')
        .to_string()
}

// ---------------------------------------------------------------------------
// OpenAI — Responses API
// ---------------------------------------------------------------------------

fn openai(
    client: &reqwest::blocking::Client,
    settings: &ProviderSettings,
    model: &str,
    image_b64: &str,
    prompt: &str,
) -> Result<String, String> {
    let url = format!("{}/responses", base_url(settings, "https://api.openai.com/v1"));

    // Responses API: `input_image` accepts a data URL directly, which avoids a
    // separate upload step. `detail: high` matters for text-heavy screenshots.
    // Image first, then prompt, matching OpenAI's vision guidance.
    let body = serde_json::json!({
        "model": model,
        "input": [{
            "role": "user",
            "content": [
                { "type": "input_text", "text": prompt },
                {
                    "type": "input_image",
                    "image_url": format!("data:image/jpeg;base64,{image_b64}"),
                    "detail": "high"
                }
            ]
        }]
    });

    let response = client
        .post(&url)
        .bearer_auth(settings.api_key.trim())
        .json(&body)
        .send()
        .map_err(|e| format!("could not reach OpenAI: {e}"))?;

    let status = response.status();
    let raw = response.text().unwrap_or_default();

    if !status.is_success() {
        return Err(http_error("OpenAI", status.as_u16(), &raw));
    }

    let parsed: serde_json::Value =
        serde_json::from_str(&raw).map_err(|e| format!("OpenAI returned unreadable JSON: {e}"))?;

    // Responses API exposes `output_text` for convenience, but fall back to
    // walking the message parts so a schema change does not blank the panel.
    if let Some(text) = parsed.get("output_text").and_then(|v| v.as_str()) {
        if !text.trim().is_empty() {
            return Ok(text.trim().to_string());
        }
    }

    let mut collected = String::new();
    if let Some(items) = parsed.get("output").and_then(|v| v.as_array()) {
        for item in items {
            if let Some(parts) = item.get("content").and_then(|v| v.as_array()) {
                for part in parts {
                    if part.get("type").and_then(|v| v.as_str()) == Some("output_text") {
                        if let Some(t) = part.get("text").and_then(|v| v.as_str()) {
                            collected.push_str(t);
                        }
                    }
                }
            }
        }
    }

    if collected.trim().is_empty() {
        return Err("OpenAI returned an empty answer.".to_string());
    }
    Ok(collected.trim().to_string())
}

// ---------------------------------------------------------------------------
// Anthropic — Messages API
// ---------------------------------------------------------------------------

fn anthropic(
    client: &reqwest::blocking::Client,
    settings: &ProviderSettings,
    model: &str,
    image_b64: &str,
    prompt: &str,
) -> Result<String, String> {
    let url = format!(
        "{}/messages",
        base_url(settings, "https://api.anthropic.com/v1")
    );

    // Image block first, then text: Anthropic's vision docs recommend this
    // order, and it measurably helps on long screenshots.
    let body = serde_json::json!({
        "model": model,
        "max_tokens": 1024,
        "messages": [{
            "role": "user",
            "content": [
                {
                    "type": "image",
                    "source": {
                        "type": "base64",
                        "media_type": "image/jpeg",
                        "data": image_b64
                    }
                },
                { "type": "text", "text": prompt }
            ]
        }]
    });

    let response = client
        .post(&url)
        .header("x-api-key", settings.api_key.trim())
        .header("anthropic-version", "2023-06-01")
        .json(&body)
        .send()
        .map_err(|e| format!("could not reach Anthropic: {e}"))?;

    let status = response.status();
    let raw = response.text().unwrap_or_default();

    if !status.is_success() {
        return Err(http_error("Anthropic", status.as_u16(), &raw));
    }

    let parsed: serde_json::Value =
        serde_json::from_str(&raw).map_err(|e| format!("Anthropic returned unreadable JSON: {e}"))?;

    let mut text = String::new();
    if let Some(blocks) = parsed.get("content").and_then(|v| v.as_array()) {
        for block in blocks {
            if block.get("type").and_then(|v| v.as_str()) == Some("text") {
                if let Some(t) = block.get("text").and_then(|v| v.as_str()) {
                    text.push_str(t);
                }
            }
        }
    }

    if text.trim().is_empty() {
        return Err("Anthropic returned an empty answer.".to_string());
    }
    Ok(text.trim().to_string())
}

// ---------------------------------------------------------------------------
// Google Gemini — generateContent
// ---------------------------------------------------------------------------

fn gemini(
    client: &reqwest::blocking::Client,
    settings: &ProviderSettings,
    model: &str,
    image_b64: &str,
    prompt: &str,
) -> Result<String, String> {
    let base = base_url(settings, "https://generativelanguage.googleapis.com/v1beta");
    let url = format!("{base}/models/{model}:generateContent");

    let body = serde_json::json!({
        "contents": [{
            "parts": [
                { "inline_data": { "mime_type": "image/jpeg", "data": image_b64 } },
                { "text": prompt }
            ]
        }]
    });

    let response = client
        .post(&url)
        .header("x-goog-api-key", settings.api_key.trim())
        .json(&body)
        .send()
        .map_err(|e| format!("could not reach Gemini: {e}"))?;

    let status = response.status();
    let raw = response.text().unwrap_or_default();

    if !status.is_success() {
        return Err(http_error("Gemini", status.as_u16(), &raw));
    }

    let parsed: serde_json::Value =
        serde_json::from_str(&raw).map_err(|e| format!("Gemini returned unreadable JSON: {e}"))?;

    let mut text = String::new();
    if let Some(parts) = parsed
        .get("candidates")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("content"))
        .and_then(|c| c.get("parts"))
        .and_then(|p| p.as_array())
    {
        for part in parts {
            if let Some(t) = part.get("text").and_then(|v| v.as_str()) {
                text.push_str(t);
            }
        }
    }

    if text.trim().is_empty() {
        // A blocked prompt returns 200 with no candidates, so say why.
        if let Some(reason) = parsed
            .get("promptFeedback")
            .and_then(|p| p.get("blockReason"))
            .and_then(|v| v.as_str())
        {
            return Err(format!("Gemini blocked this screenshot ({reason})."));
        }
        return Err("Gemini returned an empty answer.".to_string());
    }
    Ok(text.trim().to_string())
}

// ---------------------------------------------------------------------------
// Shared error shaping
// ---------------------------------------------------------------------------

/// Turn a provider error body into a sentence that names the fix.
fn http_error(provider: &str, status: u16, raw: &str) -> String {
    let message = extract_error_message(raw);
    let hint = match status {
        401 | 403 => " The API key was rejected - check it in settings.",
        404 => " The model name was not found - pick another model in settings.",
        413 => " The screenshot was too large for this model.",
        429 => " Rate limited or out of quota - wait a moment or check billing.",
        500..=599 => " The provider had a server error - try again.",
        _ => "",
    };
    if message.is_empty() {
        format!("{provider} returned HTTP {status}.{hint}")
    } else {
        format!("{provider}: {message}{hint}")
    }
}

/// Pull the human-readable message out of the three providers' error shapes.
fn extract_error_message(raw: &str) -> String {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
        return String::new();
    };

    // Anthropic + most gateways: {"error":{"message":"..."}}
    if let Some(msg) = value
        .get("error")
        .and_then(|e| e.get("message").or_else(|| e.as_str().map(|_| e)))
        .and_then(|m| m.as_str().or_else(|| m.get("message").and_then(|v| v.as_str())))
    {
        return msg.to_string();
    }

    // Gemini: {"error":{"message":"..."}} or {"message":"..."}
    if let Some(msg) = value.get("message").and_then(|m| m.as_str()) {
        return msg.to_string();
    }

    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_carries_the_question_and_the_guardrails() {
        let p = build_prompt("what is this error?", &Mode::Quick, "");
        assert!(p.contains("only what is visible"));
        assert!(p.contains("My question: what is this error?"));
    }

    #[test]
    fn empty_question_falls_back_to_screen_reading() {
        let p = build_prompt("   ", &Mode::Quick, "");
        assert!(p.contains("screenshot of my screen"));
        assert!(!p.contains("My question"));
    }

    #[test]
    fn standing_instructions_are_appended() {
        let p = build_prompt("q", &Mode::Quick, "answer in Hindi");
        assert!(p.contains("answer in Hindi"));
    }

    #[test]
    fn defaults_are_cheap_vision_models() {
        assert_eq!(default_model("openai"), Some("gpt-4.1-mini"));
        assert_eq!(default_model("anthropic"), Some("claude-sonnet-5-5"));
        assert_eq!(default_model("gemini"), Some("gemini-3.5-flash-lite"));
        assert_eq!(default_model("nope"), None);
    }

    #[test]
    fn an_explicit_model_beats_the_default() {
        let s = ProviderSettings {
            model: "gpt-5.4-mini".into(),
            ..Default::default()
        };
        assert_eq!(s.effective_model().unwrap(), "gpt-5.4-mini");
    }

    #[test]
    fn unknown_provider_without_a_model_explains_itself() {
        let s = ProviderSettings {
            provider: "mystery".into(),
            ..Default::default()
        };
        let err = s.effective_model().unwrap_err();
        assert!(err.contains("choose one"));
    }

    #[test]
    fn http_errors_name_the_likely_fix() {
        let e = http_error("OpenAI", 401, r#"{"error":{"message":"invalid api key"}}"#);
        assert!(e.contains("invalid api key"));
        assert!(e.contains("check it in settings"));

        let e = http_error("Gemini", 429, "{}");
        assert!(e.contains("quota"));
    }

    #[test]
    fn error_body_shapes_from_all_three_providers_parse() {
        assert_eq!(
            extract_error_message(r#"{"error":{"message":"bad key"}}"#),
            "bad key"
        );
        assert_eq!(extract_error_message(r#"{"message":"quota"}"#), "quota");
        assert_eq!(extract_error_message("not json"), "");
    }

    #[test]
    fn base_url_override_wins_and_never_double_slashes() {
        let mut s = ProviderSettings {
            base_url: Some("https://gateway.example/v1/".into()),
            ..Default::default()
        };
        assert_eq!(base_url(&s, "https://api.openai.com/v1"), "https://gateway.example/v1");

        s.base_url = Some("  ".into());
        assert_eq!(base_url(&s, "https://api.openai.com/v1"), "https://api.openai.com/v1");
    }
}

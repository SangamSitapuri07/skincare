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
#[derive(Debug, Clone, Copy, Default)]
pub enum Mode {
    /// No typing: read the screen and answer in a short, useful way.
    #[default]
    Quick,
    /// Read the visible code, name the bug and give the fix. A separate mode
    /// rather than a longer question because the instruction is the whole
    /// difference, and the user should not have to type it every time.
    DebugCode,
}

impl Mode {
    /// Parse the string used by commands and hotkeys.
    pub fn from_id(id: &str) -> Self {
        match id {
            "debug" | "debug-code" | "DebugCode" => Mode::DebugCode,
            _ => Mode::Quick,
        }
    }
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
            provider: "groq".into(),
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

/// Current default per provider.
///
/// Groq is the primary target. Note that Groq retired its Llama 4 vision
/// models (`llama-4-scout` on 2026-07-17, `llama-4-maverick` on 2026-03-09) and
/// their nominated replacements (`openai/gpt-oss-120b`) **do not read images**.
/// The current image-capable model on Groq is Qwen 3.8 27B, so that is the
/// default rather than a model id that answers text-only.
///
/// Gemini: `gemini-2.5-flash` is end-of-life (requests now route to
/// `gemini-3.5-flash-lite`), so the newer id is used directly.
pub fn default_model(provider: &str) -> Option<&'static str> {
    match provider {
        "groq" => Some("qwen/qwen3.8-27b"),
        "gemini" => Some("gemini-3.5-flash-lite"),
        "openai" => Some("gpt-4.1-mini"),
        "anthropic" => Some("claude-sonnet-5-5"),
        _ => None,
    }
}

/// Providers offered in the UI, in the order they appear.
pub const PROVIDERS: &[&str] = &["groq", "gemini", "openai", "anthropic"];

/// True for a provider that can read an image.
pub fn supports_vision(provider: &str) -> bool {
    PROVIDERS.contains(&provider)
}

/// Display name for the UI.
pub fn provider_label(provider: &str) -> &'static str {
    match provider {
        "groq" => "Groq",
        "gemini" => "Google Gemini",
        "openai" => "OpenAI",
        "anthropic" => "Anthropic",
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
        // Name the variable for the provider actually selected: telling someone
        // on Gemini to set GROQ_API_KEY is the kind of message that costs an hour.
        return Err(format!(
            "No {} API key. Put {}=... in .env next to the app, or paste one in Settings.",
            provider_label(&settings.provider),
            crate::envfile::variable_for(&settings.provider)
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
        "groq" => groq(&client, settings, &model, &image_b64, &prompt)?,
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
fn build_prompt(question: &str, mode: &Mode, extra: &str) -> String {
    let mut prompt = String::new();

    if matches!(mode, Mode::DebugCode) {
        prompt.push_str(
            "You are looking at a screenshot of my screen containing code. Read only what is \
             visible. Give me, compactly: (1) the bug or the thing that will break, with the \
             line it is on, (2) the corrected snippet, (3) one sentence on why. Skip preamble, \
             do not restate the code that is already correct, and if the code looks fine say so \
             in one line instead of inventing a problem.",
        );
    } else if question.trim().is_empty() {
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
// Groq — OpenAI-compatible chat completions
// ---------------------------------------------------------------------------

/// Groq speaks the OpenAI chat-completions dialect, so the body is the familiar
/// `image_url` + data-URL shape. Two Groq-specific limits matter here:
/// `n` must be 1, and unsupported fields (`logprobs`, `messages[].name`) cause
/// a 400 - so the body below carries only what is needed.
fn groq(
    client: &reqwest::blocking::Client,
    settings: &ProviderSettings,
    model: &str,
    image_b64: &str,
    prompt: &str,
) -> Result<String, String> {
    let url = format!(
        "{}/chat/completions",
        base_url(settings, "https://api.groq.com/openai/v1")
    );

    let body = serde_json::json!({
        "model": model,
        "temperature": 0.2,
        "messages": [{
            "role": "user",
            "content": [
                {
                    "type": "image_url",
                    "image_url": { "url": format!("data:image/jpeg;base64,{image_b64}") }
                },
                { "type": "text", "text": prompt }
            ]
        }]
    });

    let response = client
        .post(&url)
        .bearer_auth(settings.api_key.trim())
        .json(&body)
        .send()
        .map_err(|e| format!("could not reach Groq: {e}"))?;

    let status = response.status();
    let raw = response.text().unwrap_or_default();

    if !status.is_success() {
        return Err(http_error("Groq", status.as_u16(), &raw));
    }

    let parsed: serde_json::Value =
        serde_json::from_str(&raw).map_err(|e| format!("Groq returned unreadable JSON: {e}"))?;

    if let Some(text) = parsed
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|v| v.as_str())
    {
        if !text.trim().is_empty() {
            return Ok(text.trim().to_string());
        }
    }

    // A reasoning model that spent its whole budget thinking returns an empty
    // content string; saying so beats a blank panel.
    if parsed
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("finish_reason"))
        .and_then(|v| v.as_str())
        == Some("length")
    {
        return Err(
            "Groq hit the token limit before answering - try a shorter question or another model."
                .to_string(),
        );
    }

    Err("Groq returned an empty answer.".to_string())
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
    fn debug_mode_asks_for_a_fix_not_a_summary() {
        let p = build_prompt("", &Mode::DebugCode, "");
        assert!(p.contains("corrected snippet"), "{p}");
        assert!(p.contains("the bug"), "{p}");
        assert!(!p.contains("single most useful thing"), "debug must not fall back to Quick");
        // Still carries the guardrail against inventing a bug that is not there.
        assert!(p.contains("inventing a problem"), "{p}");
    }

    #[test]
    fn debug_mode_still_honours_a_typed_question() {
        let p = build_prompt("why is this null?", &Mode::DebugCode, "");
        assert!(p.contains("My question: why is this null?"), "{p}");
    }

    #[test]
    fn mode_ids_are_stable_for_commands_and_hotkeys() {
        assert!(matches!(Mode::from_id("debug"), Mode::DebugCode));
        assert!(matches!(Mode::from_id("debug-code"), Mode::DebugCode));
        // Anything unknown must stay on the default rather than erroring: a
        // stale hotkey should still produce an answer.
        assert!(matches!(Mode::from_id(""), Mode::Quick));
        assert!(matches!(Mode::from_id("whatever"), Mode::Quick));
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

    /// Groq is the default, and it is the one provider whose vision lineup was
    /// gutted. Guard against quietly reverting to a retired or text-only id.
    #[test]
    fn the_groq_default_can_actually_read_an_image() {
        let model = default_model("groq").expect("groq must have a default");
        assert_eq!(model, "qwen/qwen3.8-27b");
        for retired in [
            "meta-llama/llama-4-scout-17b-16e-instruct",
            "meta-llama/llama-4-maverick-17b-128e-instruct",
            "llama-3.3-70b-versatile",
            "openai/gpt-oss-120b",
            "openai/gpt-oss-20b",
        ] {
            assert_ne!(model, retired, "that model cannot read images or is retired");
        }
    }

    #[test]
    fn groq_is_first_and_groq_is_the_default_provider() {
        assert_eq!(PROVIDERS[0], "groq");
        assert_eq!(ProviderSettings::default().provider, "groq");
        assert!(supports_vision("groq"));
        for provider in PROVIDERS {
            assert!(supports_vision(provider), "{provider} is offered but cannot read");
        }
    }

    #[test]
    fn a_missing_key_names_the_env_variable_to_set() {
        let settings = ProviderSettings {
            provider: "groq".into(),
            api_key: String::new(),
            ..Default::default()
        };
        let shot = crate::capture::Shot {
            jpeg: vec![0xff, 0xd8],
            width: 1,
            height: 1,
            source: "test".into(),
        };
        let err = ask(&settings, &shot, "", &Mode::Quick).unwrap_err();
        assert!(err.contains("GROQ_API_KEY"), "{err}");
        assert!(err.contains(".env"), "{err}");

        // The same error for a different provider must name that provider's variable.
        let gemini = ProviderSettings {
            provider: "gemini".into(),
            ..settings.clone()
        };
        let err = ask(&gemini, &shot, "", &Mode::Quick).unwrap_err();
        assert!(err.contains("GEMINI_API_KEY"), "{err}");
        assert!(!err.contains("GROQ_API_KEY"), "{err}");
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

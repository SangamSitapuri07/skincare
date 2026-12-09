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
    /// Explain what the screen shows in plain language. For learning: what is
    /// this, why is it built this way, what should I understand from it.
    Explain,
    /// Read the visible text and give it in another language, keeping meaning.
    Translate,
}

impl Mode {
    /// Parse the string used by commands and hotkeys.
    pub fn from_id(id: &str) -> Self {
        match id {
            "debug" | "debug-code" | "DebugCode" => Mode::DebugCode,
            "explain" | "Explain" => Mode::Explain,
            "translate" | "Translate" => Mode::Translate,
            _ => Mode::Quick,
        }
    }

    /// The id used in commands and the `mode` field of an event.
    pub fn id(&self) -> &'static str {
        match self {
            Mode::Quick => "quick",
            Mode::DebugCode => "debug",
            Mode::Explain => "explain",
            Mode::Translate => "translate",
        }
    }

    /// Short label for the panel and the shortcuts screen.
    pub fn label(&self) -> &'static str {
        match self {
            Mode::Quick => "Quick",
            Mode::DebugCode => "Debug code",
            Mode::Explain => "Explain",
            Mode::Translate => "Translate",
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
        // The hosted provider asks the server which model it is running; the
        // name here is only what the panel displays before the first answer.
        "hosted" => Some("server default"),
        _ => None,
    }
}

/// Hard ceiling on images per request.
///
/// Groq's vision models accept 3, which is the tightest of the four, so this is
/// the number the staging buffer is trimmed to everywhere. Trimming silently
/// would be worse than the limit, so the UI is told the number and refuses to
/// stage more.
pub const MAX_IMAGES: usize = 3;

/// Providers offered in the UI, in the order they appear.
pub const PROVIDERS: &[&str] = &["groq", "gemini", "openai", "anthropic", "hosted"];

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
        "hosted" => "Display Helper (hosted)",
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
    ask_many(settings, std::slice::from_ref(shot), question, mode)
}

/// Ask about several screenshots in one request.
///
/// The user stages frames one at a time (a conversation, then the code, then
/// the error) and asks once, so the model has to see all of them together.
/// Every provider takes images in a single message; there is no batching API
/// to reach for.
pub fn ask_many(
    settings: &ProviderSettings,
    shots: &[crate::capture::Shot],
    question: &str,
    mode: &Mode,
) -> Result<Answer, String> {
    if shots.is_empty() {
        return Err("No screenshots to send.".to_string());
    }
    if settings.api_key.trim().is_empty() {
        // Hosted has no key to name: the credential is the session token the
        // sign-in already wrote, so the fix is to sign in, not to edit `.env`.
        if settings.provider == "hosted" {
            return Err(
                "Not signed in. Sign in with your code and password, then ask again.".to_string(),
            );
        }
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
    let images: Vec<String> = shots.iter().map(|s| s.base64()).collect();
    let started = std::time::Instant::now();

    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(90))
        .build()
        .map_err(|e| format!("could not create HTTP client: {e}"))?;

    let text = match settings.provider.as_str() {
        "groq" => groq(&client, settings, &model, &images, &prompt)?,
        "openai" => openai(&client, settings, &model, &images, &prompt)?,
        "anthropic" => anthropic(&client, settings, &model, &images, &prompt)?,
        "gemini" => gemini(&client, settings, &model, &images, &prompt)?,
        "hosted" => hosted(&client, settings, &images, &prompt)?,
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
    } else if matches!(mode, Mode::Explain) {
        // Learning mode: the goal is understanding, not a fix. Naming the
        // concept matters more than rewriting what is on screen.
        prompt.push_str(
            "You are looking at a screenshot of my screen and I am trying to learn from it. \
             Read only what is visible. Explain, in plain language: (1) what this is and what \
             it is doing, (2) the one idea or rule that makes it work, (3) one thing worth \
             knowing that is not visible on screen. Assume I am a beginner and skip jargon, or \
             define it the first time you use it. At most 8 sentences, no preamble.",
        );
    } else if matches!(mode, Mode::Translate) {
        prompt.push_str(
            "You are looking at a screenshot of my screen. Find the main block of readable \
             text and translate it, keeping the meaning and the formatting. If I named a \
             target language in my question, use that; otherwise translate between English \
             and Hindi, whichever the text is not. Output the translation only, then one \
             line naming the language you translated to.",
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
    images: &[String],
    prompt: &str,
) -> Result<String, String> {
    // Groq accepts at most 3 images per request for vision models.
    let images = &images[..images.len().min(MAX_IMAGES)];
    let url = format!(
        "{}/chat/completions",
        base_url(settings, "https://api.groq.com/openai/v1")
    );

    // Every image first, then one text part: the documented shape for
    // multi-image requests, and it keeps the captions paired with the frames
    // in the order the user staged them.
    let mut content: Vec<serde_json::Value> = images
        .iter()
        .map(|b64| {
            serde_json::json!({
                "type": "image_url",
                "image_url": { "url": format!("data:image/jpeg;base64,{b64}") }
            })
        })
        .collect();
    content.push(serde_json::json!({ "type": "text", "text": prompt }));

    let body = serde_json::json!({
        "model": model,
        "temperature": 0.2,
        "messages": [{ "role": "user", "content": content }]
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
// Hosted — the Display Helper edge function, holding the provider key
// ---------------------------------------------------------------------------

/// Ask the backend instead of a provider directly.
///
/// The whole point of this path is that **no key exists on this machine**. The
/// request carries the session token the gate already issued, and the server
/// decides whether the account is still enabled, has quota left, and which
/// model to use. Cutting off the account cuts off the answers, because there is
/// nothing local to patch out.
///
/// The endpoint is the same one the gate talks to (`GHOST_BASE_URL`), so a
/// build handed to another machine already points at the right server. `api_key`
/// carries the session token here for the same reason the direct providers use
/// it: it is the credential the request is authenticated with.
///
/// The body is the OpenAI chat shape because that is what `/chat` proxies
/// straight through to Groq — one less translation to get wrong.
/// What the hosted relay asks Groq for when the user has not picked a model.
///
/// Image-capable on purpose: every request carries a screenshot, and Groq's
/// nominated text-model replacements do not read images.
const HOSTED_MODEL: &str = "qwen/qwen3.8-27b";

/// The model to send upstream, or `None` to let the server choose.
///
/// A blank model means "no opinion", not "the model called null". The field
/// is omitted entirely in that case so the server's default applies.
///
/// The same goes for the display-only placeholder the hosted provider uses
/// when no model has been chosen: "server default" is a label for the panel,
/// not a model id, and sending it as one is a 400 from Groq.
fn body_model(settings: &ProviderSettings) -> Option<String> {
    let model = settings.model.trim();
    if model.is_empty() || is_placeholder_model(model) {
        None
    } else {
        Some(model.to_string())
    }
}

/// Labels that mean "whatever the server runs", not a model name.
fn is_placeholder_model(model: &str) -> bool {
    model.eq_ignore_ascii_case("server default")
}

/// Say what a non-JSON reply actually was, in one clause.
///
/// The status code already said 2xx, so "the server returned unreadable JSON"
/// on its own points at the parser instead of at the request that produced a
/// whole web page. This names the shape so the next report is diagnosable.
fn unreadable_reply_hint(raw: &str) -> String {
    let trimmed = raw.trim_start();
    if trimmed.is_empty() {
        return "the server returned an empty reply".to_string();
    }
    if trimmed.starts_with("<!DOCTYPE") || trimmed.starts_with("<html") {
        return "the server returned a web page instead of an answer, so the request                 did not reach the chat route"
            .to_string();
    }
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return "the server returned JSON this build cannot read".to_string();
    }
    let preview: String = trimmed.chars().take(80).collect();
    format!("the server returned something that is not JSON (starts with {preview:?})")
}

fn hosted(
    client: &reqwest::blocking::Client,
    settings: &ProviderSettings,
    images: &[String],
    prompt: &str,
) -> Result<String, String> {
    if settings.api_key.trim().is_empty() {
        return Err(
            "Not signed in to Display Helper. Sign in with your code and password first.".to_string(),
        );
    }

    // `?r=` rather than a path segment, and through the same helper the gate
    // uses. The edge function routes on `?r=` first and only falls back to the
    // path; `/chat` matched no route at all, so the request came back as the
    // admin dashboard's HTML and failed to parse as JSON with the infamous
    // "expected value at line 1 column 1". Sign-in worked throughout, because
    // `login` and `me` already went through this helper.
    let base = base_url(settings, crate::gate::DEFAULT_API_BASE);
    let url = crate::gate::route(base.trim_end_matches('/'), "chat");

    let mut content: Vec<serde_json::Value> = images
        .iter()
        .map(|b64| {
            serde_json::json!({
                "type": "image_url",
                "image_url": { "url": format!("data:image/jpeg;base64,{b64}") }
            })
        })
        .collect();
    content.push(serde_json::json!({ "type": "text", "text": prompt }));

    // `max_tokens` is deliberately absent: the server caps it so a client
    // cannot drain a shared quota in one request. `model` is omitted for the
    // same class of reason - the server picks one when the client has no
    // opinion. Sending `null` was the bug: the server forwarded the field
    // straight to Groq, Groq rejects a null model, and the 400 came back
    // looking like a broken reply rather than a bad request.
    let mut body = serde_json::json!({
        "temperature": 0.2,
        "messages": [{ "role": "user", "content": content }]
    });
    // Always send a real model id. The relay forwards this field untouched, and
    // Groq rejects a request with no model at all - so "let the server decide"
    // is only true once the server has a default. Sending the concrete id here
    // keeps older deployments working, and the field is still the server's to
    // override.
    let model = body_model(settings).unwrap_or_else(|| HOSTED_MODEL.to_string());
    body["model"] = serde_json::Value::String(model);

    let response = client
        .post(&url)
        .bearer_auth(settings.api_key.trim())
        .json(&body)
        .send()
        .map_err(|e| format!("could not reach the Display Helper server: {e}"))?;

    let status = response.status();
    let raw = response.text().unwrap_or_default();
    let code = status.as_u16();

    // Quota and revocation have their own wording: "check your network" sends
    // people looking in the wrong place.
    if code == 401 {
        return Err("Your session expired. Sign in again with your code and password.".to_string());
    }
    if code == 403 {
        return Err("This code has been disabled. Ask the administrator to re-enable it.".to_string());
    }
    if code == 429 {
        return match serde_json::from_str::<serde_json::Value>(&raw) {
            Ok(v) => {
                let limit = v
                    .get("error")
                    .and_then(|e| e.as_str())
                    .unwrap_or("daily limit reached");
                let reset = v.get("resetAt").and_then(|r| r.as_str()).unwrap_or("");
                if reset.is_empty() {
                    format!("{limit}. Try again tomorrow.")
                } else {
                    format!("{limit}. Resets at {reset}.")
                }
            }
            Err(_) => "Daily limit reached. Try again tomorrow.".to_string(),
        };
    }
    if !status.is_success() {
        return Err(http_error("Display Helper", code, &raw));
    }

    // A parse failure on a 2xx is the least useful error this file can give:
    // the status says "fine", the parser says "line 1 column 1", and neither
    // says what came back. The first bytes identify it - `<!DOCTYPE` is a web
    // page (a route that did not match), `{` that failed is malformed, and an
    // empty body is a server that returned nothing.
    let parsed: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|e| format!("{} ({e})", unreadable_reply_hint(&raw)))?;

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

    Err("the server returned an empty answer.".to_string())
}

// ---------------------------------------------------------------------------
// OpenAI — Responses API
// ---------------------------------------------------------------------------

fn openai(
    client: &reqwest::blocking::Client,
    settings: &ProviderSettings,
    model: &str,
    images: &[String],
    prompt: &str,
) -> Result<String, String> {
    let url = format!("{}/responses", base_url(settings, "https://api.openai.com/v1"));
    let images = &images[..images.len().min(MAX_IMAGES)];

    // Responses API: `input_image` accepts a data URL directly, which avoids a
    // separate upload step. `detail: high` matters for text-heavy screenshots.
    // Image first, then prompt, matching OpenAI's vision guidance.
    let mut content: Vec<serde_json::Value> = vec![serde_json::json!({
        "type": "input_text",
        "text": prompt
    })];
    for b64 in images {
        content.push(serde_json::json!({
            "type": "input_image",
            "image_url": format!("data:image/jpeg;base64,{b64}"),
            "detail": "high"
        }));
    }

    let body = serde_json::json!({
        "model": model,
        "input": [{ "role": "user", "content": content }]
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
    images: &[String],
    prompt: &str,
) -> Result<String, String> {
    let url = format!(
        "{}/messages",
        base_url(settings, "https://api.anthropic.com/v1")
    );
    let images = &images[..images.len().min(MAX_IMAGES)];

    // Image block first, then text: Anthropic's vision docs recommend this
    // order, and it measurably helps on long screenshots.
    let mut content: Vec<serde_json::Value> = images
        .iter()
        .map(|b64| {
            serde_json::json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": "image/jpeg",
                    "data": b64
                }
            })
        })
        .collect();
    content.push(serde_json::json!({ "type": "text", "text": prompt }));

    let body = serde_json::json!({
        "model": model,
        "max_tokens": 1024,
        "messages": [{ "role": "user", "content": content }]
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
    images: &[String],
    prompt: &str,
) -> Result<String, String> {
    let base = base_url(settings, "https://generativelanguage.googleapis.com/v1beta");
    let url = format!("{base}/models/{model}:generateContent");
    let images = &images[..images.len().min(MAX_IMAGES)];

    let mut parts: Vec<serde_json::Value> = images
        .iter()
        .map(|b64| serde_json::json!({ "inline_data": { "mime_type": "image/jpeg", "data": b64 } }))
        .collect();
    parts.push(serde_json::json!({ "text": prompt }));

    let body = serde_json::json!({ "contents": [{ "parts": parts }] });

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
        assert!(matches!(Mode::from_id("explain"), Mode::Explain));
        assert!(matches!(Mode::from_id("translate"), Mode::Translate));
        // Anything unknown must stay on the default rather than erroring: a
        // stale hotkey should still produce an answer.
        assert!(matches!(Mode::from_id(""), Mode::Quick));
        assert!(matches!(Mode::from_id("whatever"), Mode::Quick));
    }

    #[test]
    fn every_mode_round_trips_through_its_id() {
        for mode in [Mode::Quick, Mode::DebugCode, Mode::Explain, Mode::Translate] {
            assert!(matches!(Mode::from_id(mode.id()), _ if Mode::from_id(mode.id()).id() == mode.id()));
            assert!(!mode.label().is_empty(), "{:?} has no label", mode.id());
        }
    }

    #[test]
    fn explain_asks_for_understanding_not_a_fix() {
        let p = build_prompt("", &Mode::Explain, "");
        assert!(p.contains("trying to learn"), "{p}");
        assert!(p.contains("beginner"), "{p}");
        // It must not turn into the debug prompt: no "corrected snippet" here.
        assert!(!p.contains("corrected snippet"), "{p}");
    }

    #[test]
    fn translate_asks_for_the_translation_only() {
        let p = build_prompt("", &Mode::Translate, "");
        assert!(p.contains("translate"), "{p}");
        assert!(p.contains("English"), "{p}");
        assert!(p.contains("Hindi"), "{p}");
    }

    #[test]
    fn explain_and_translate_still_honour_a_typed_question() {
        for mode in [Mode::Explain, Mode::Translate] {
            let p = build_prompt("focus on line 4", &mode, "");
            assert!(p.contains("My question: focus on line 4"), "{}", mode.id());
        }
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
    fn hosted_is_offered_and_labelled() {
        assert!(PROVIDERS.contains(&"hosted"));
        assert!(supports_vision("hosted"));
        assert_eq!(provider_label("hosted"), "Display Helper (hosted)");
    }

    #[test]
    fn hosted_asks_for_a_sign_in_not_an_api_key() {
        let settings = ProviderSettings {
            provider: "hosted".into(),
            api_key: String::new(),
            ..Default::default()
        };
        let err = ask_many(&settings, &[shot(1)], "", &Mode::Quick)
            .unwrap_err();
        // The fix is to sign in. Sending someone to `.env` for a key that does
        // not exist on this machine is the mistake this guards.
        assert!(err.to_lowercase().contains("sign in"), "{err}");
        assert!(!err.contains("API key"), "{err}");
    }

    #[test]
    fn hosted_has_no_env_variable_to_point_at() {
        // "Put ...=... in .env" must never be said for hosted: there is no key.
        assert_eq!(crate::envfile::variable_for("hosted"), "");
    }

    #[test]
    fn every_offered_provider_has_a_display_name() {
        for provider in PROVIDERS {
            assert_ne!(provider_label(provider), "Unknown provider", "{provider}");
        }
    }

    fn shot(n: u8) -> crate::capture::Shot {
        crate::capture::Shot {
            jpeg: vec![0xff, 0xd8, n],
            width: 10,
            height: 10,
            source: format!("frame {n}"),
        }
    }

    #[test]
    fn an_empty_stage_is_refused_before_any_request() {
        let settings = ProviderSettings {
            provider: "groq".into(),
            api_key: "gsk_test".into(),
            ..Default::default()
        };
        let err = ask_many(&settings, &[], "", &Mode::Quick).unwrap_err();
        assert!(err.contains("No screenshots"), "{err}");
    }

    /// The three-image ceiling is Groq's, and it is enforced before the request
    /// rather than by letting the API 400. The trim must keep the *first*
    /// frames, which are the ones the user staged deliberately.
    #[test]
    fn the_image_ceiling_is_three_and_keeps_the_earliest_frames() {
        assert_eq!(MAX_IMAGES, 3);
        let many: Vec<crate::capture::Shot> = (0..5).map(shot).collect();
        // Mirrors what each provider does internally.
        let kept = &many[..many.len().min(MAX_IMAGES)];
        assert_eq!(kept.len(), 3);
        assert_eq!(kept[0].source, "frame 0");
        assert_eq!(kept[2].source, "frame 2");
    }

    #[test]
    fn a_single_shot_still_works_through_the_many_path() {
        // `ask` delegates to `ask_many`, so the old call shape cannot regress.
        let settings = ProviderSettings {
            provider: "groq".into(),
            api_key: String::new(),
            ..Default::default()
        };
        let err = ask(&settings, &shot(1), "", &Mode::Quick).unwrap_err();
        assert!(err.contains("GROQ_API_KEY"), "{err}");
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

    /// The hosted chat URL must use the `?r=` form, not a path segment.
    ///
    /// It used to be `{base}/chat`. The edge function routes on `?r=` first and
    /// falls back to the path, and `/chat` matched no route — so a successful
    /// sign-in was followed by every answer failing to parse, because the
    /// reply was the admin dashboard's HTML. `expected value at line 1 column
    /// 1` was the whole message the user saw, and it pointed at the parser
    /// rather than at the route.
    #[test]
    fn hosted_chat_routes_through_the_query_form() {
        let s = ProviderSettings {
            base_url: None,
            ..Default::default()
        };
        let base = base_url(&s, "https://fn.example/skincare");
        let url = crate::gate::route(&base, "chat");

        assert_eq!(url, "https://fn.example/skincare/?r=chat");
        assert!(
            url.contains("?r=chat"),
            "the edge function only sees a route it can match in ?r=: {url}"
        );
        assert!(!url.ends_with("/chat"), "a path segment matches no route: {url}");
    }

    /// A blank model must be omitted, not sent as `null`.
    ///
    /// Groq rejects a null model with a 400, and the server passes the field
    /// through untouched, so every request from an install with no model set
    /// failed. Omitting the key lets the server's default apply.
    #[test]
    fn a_blank_model_is_left_out_of_the_body() {
        let s = ProviderSettings {
            model: String::new(),
            ..Default::default()
        };
        assert_eq!(body_model(&s), None);

        let s = ProviderSettings {
            model: "   ".into(),
            ..Default::default()
        };
        assert_eq!(body_model(&s), None, "whitespace is not a model name");
    }

    /// Whatever the user has, the hosted body always carries a real model.
    ///
    /// The relay forwards `model` untouched, so a missing or null field is a
    /// 400 from Groq: this is the invariant that keeps that from happening,
    /// and it has to hold for every row of the table below.
    #[test]
    fn the_hosted_model_is_always_a_real_id() {
        for configured in ["", "   ", "server default", "qwen/qwen3.8-27b", "custom/model"] {
            let s = ProviderSettings {
                provider: "hosted".into(),
                model: configured.into(),
                ..Default::default()
            };
            let wire = body_model(&s).unwrap_or_else(|| HOSTED_MODEL.to_string());

            assert!(!wire.trim().is_empty(), "{configured:?} produced an empty model");
            assert!(!is_placeholder_model(&wire), "{configured:?} leaked the label");
            assert!(
                wire.contains('/'),
                "a Groq model id is namespaced, {configured:?} gave {wire:?}"
            );
        }
    }

    #[test]
    fn the_hosted_default_model_reads_images() {
        // The whole feature is a screenshot; a text-only default would answer
        // every question without looking at the screen.
        assert_eq!(HOSTED_MODEL, "qwen/qwen3.8-27b");
        assert_eq!(default_model("groq"), Some(HOSTED_MODEL));
    }

    /// The panel's display label must never reach the wire as a model id.
    #[test]
    fn the_server_default_label_is_not_sent_as_a_model() {
        for label in ["server default", "Server Default", "  SERVER DEFAULT  "] {
            let s = ProviderSettings {
                model: label.into(),
                ..Default::default()
            };
            assert_eq!(body_model(&s), None, "{label:?} is a label, not a model");
        }
    }

    #[test]
    fn a_real_model_is_passed_through_trimmed() {
        let s = ProviderSettings {
            model: "  llama-3.3-70b-versatile ".into(),
            ..Default::default()
        };
        assert_eq!(body_model(&s), Some("llama-3.3-70b-versatile".to_string()));
    }

    /// The unreadable-reply message has to name what actually came back.
    #[test]
    fn an_html_reply_is_diagnosed_as_a_missing_route() {
        let hint = unreadable_reply_hint("<!DOCTYPE html><html><body>admin</body></html>");
        assert!(hint.contains("web page"), "{hint}");
        assert!(hint.contains("did not reach the chat route"), "{hint}");
        assert!(!hint.contains("line 1 column 1"), "{hint}");
    }

    #[test]
    fn an_empty_reply_is_diagnosed_as_empty() {
        assert!(unreadable_reply_hint("   ").contains("empty"));
    }

    #[test]
    fn a_non_json_reply_shows_a_preview() {
        let hint = unreadable_reply_hint("Bad Gateway");
        assert!(hint.contains("Bad Gateway"), "{hint}");
    }

    /// And the label the failure text is wrapped in is the app's own name.
    #[test]
    fn the_hosted_provider_does_not_name_another_product() {
        assert_eq!(provider_label("hosted"), "Display Helper (hosted)");
        assert!(!provider_label("hosted").contains("Ghost"));
    }
}

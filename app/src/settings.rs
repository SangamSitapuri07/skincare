//! Where the app gets its provider, key, model and prompt.
//!
//! There is exactly one answer: `.env` (see [`crate::envfile`]), read fresh on
//! every request. `settings.json` still exists, but only for the handful of
//! values the app itself needs to remember — the last question typed, and the
//! hotkeys. It no longer stores a key, a model or a prompt, and it is not
//! editable from the panel.
//!
//! That is deliberate. A settings screen is a convenience for whoever is
//! sitting in front of the machine, not a security boundary: `.env` and
//! `settings.json` are both plain files the user can open. Moving every
//! meaningful value into the one documented, hand-edited file means there is a
//! single place to look when the app does the wrong thing, and nothing the
//! panel can quietly disagree with.
//!
//! The API key never goes to the webview, because the webview never asks: there
//! is no command that returns it and no screen that displays it. That keeps a
//! screenshot of the panel, a captured webview frame, or the devtools console
//! from leaking it, which matters precisely because this app is about not
//! showing things.
//!
//! On disk `settings.json` holds no credential, so there is nothing to protect
//! beyond the user's own hotkey preferences. `.env` is the file with the key in
//! it, and it is the one the README tells people to look after. See the security
//! note in the README.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Everything a request needs, resolved from `.env`.
///
/// This replaces the old `PublicSettings` view: there is no settings payload
/// for the webview any more, because there is no settings screen to fill. The
/// module still owns the precedence rule, so callers never re-implement it.
#[derive(Debug, Clone)]
pub struct EnvSettings {
    pub provider: String,
    pub api_key: String,
    pub model: String,
    pub base_url: Option<String>,
    pub system_prompt: String,
}

impl EnvSettings {
    /// The provider/key/model/prompt a request will use, given a parsed `.env`.
    ///
    /// `PANEL_PROVIDER` names the provider; an unknown name falls back to the
    /// default rather than failing, because a typo in a shell variable should
    /// not make the app unusable. The key is then looked up for whichever
    /// provider is in force, so switching provider needs no second edit.
    ///
    /// The default is `hosted`, not `groq`. A normal install has no `.env` at
    /// all — access is an 8-digit code and a password typed into the panel, and
    /// the server holds the provider key. Defaulting to `groq` meant that every
    /// such install resolved to a provider it had no key for: the session token
    /// was never substituted, so `/chat` and `/me` were called unauthenticated
    /// and the panel showed "Not signed in" while a valid `session.json` sat on
    /// disk. A source build that wants BYOK still sets `PANEL_PROVIDER=groq`
    /// in `.env`; that is the case where a key is present to use.
    pub fn from_env(env: &crate::envfile::EnvValues) -> Self {
        let provider = match env.provider.as_ref() {
            Some((id, _)) if crate::providers::PROVIDERS.contains(&id.as_str()) => id.clone(),
            _ => "hosted".to_string(),
        };

        let api_key = env
            .key_for(&provider)
            .map(|(k, _)| k)
            .unwrap_or_default();

        let model = env
            .model
            .as_ref()
            .map(|(m, _)| m.clone())
            .unwrap_or_default();

        let base_url = env
            .base_url
            .as_ref()
            .map(|(b, _)| b.clone())
            .filter(|b| !b.trim().is_empty());

        let system_prompt = env
            .prompt
            .as_ref()
            .map(|(p, _)| p.clone())
            .unwrap_or_default();

        Self {
            provider,
            api_key,
            model,
            base_url,
            system_prompt,
        }
    }

    /// The shape a provider call wants.
    pub fn provider_settings(&self) -> crate::providers::ProviderSettings {
        crate::providers::ProviderSettings {
            provider: self.provider.clone(),
            api_key: self.api_key.clone(),
            model: self.model.clone(),
            base_url: self.base_url.clone(),
            system_prompt: self.system_prompt.clone(),
        }
    }

    /// True when a key for the provider in force is present.
    ///
    /// The startup log and the request path both need this answer without
    /// touching the key itself.
    pub fn has_key(&self) -> bool {
        !self.api_key.trim().is_empty()
    }

    /// Keys present in `.env` that the provider in force will not use.
    ///
    /// The common mistake is a `.env` containing only `GROQ_API_KEY=...` with no
    /// `PANEL_PROVIDER`. The provider resolves to `hosted`, so that key is never
    /// read — and because hosted is the server path, no key is *needed*. The
    /// file then looks like it is doing something while having no effect at
    /// all, which is worth one line at startup rather than a silent surprise.
    ///
    /// Empty for a key that is actually in use, and empty when there are none.
    pub fn stray_keys(&self, env: &crate::envfile::EnvValues) -> Vec<&'static str> {
        let mut out = Vec::new();
        for id in crate::providers::PROVIDERS {
            // `hosted` has no key of its own; the session token fills that slot.
            if *id == "hosted" || *id == self.provider {
                continue;
            }
            if env.key_for(id).is_some() {
                out.push(crate::envfile::variable_for(id));
            }
        }
        out
    }
}

/// The only things the app remembers for itself.
///
/// No key, no model, no prompt: those live in `.env` and nowhere else, so the
/// panel cannot hold a stale copy of a value the user changed by hand.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StoredSettings {
    /// Capture immediately and ask the default screen-reading question.
    pub capture_hotkey: String,
    /// Open the panel with the question box focused, so the user can type
    /// before sending. Both are user-configurable.
    pub ask_hotkey: String,
    /// `display` (whole screen) or `window` (front-most window).
    pub capture_target: String,
    /// Last question the user typed, reused by the hotkeys.
    pub quick_question: String,
    /// Remove the panel from the taskbar and Alt-Tab.
    #[serde(default = "default_true")]
    pub hide_window: bool,
    /// Whether the panel was hidden since launch, so the tray can offer the
    /// opposite action.
    #[serde(default)]
    pub hidden_now: bool,
}

fn default_true() -> bool {
    true
}

impl Default for StoredSettings {
    fn default() -> Self {
        Self {
            capture_hotkey: "CommandOrControl+Shift+S".into(),
            ask_hotkey: "CommandOrControl+Shift+A".into(),
            capture_target: "display".into(),
            quick_question: String::new(),
            // Window hiding is not concealment from the user: it is the normal
            // tray-app behaviour, the same as `skipTaskbar`.
            hide_window: true,
            hidden_now: false,
        }
    }
}

/// `settings.json` plus the `.env` layer, kept together so every read path
/// (request, hotkeys, startup log) sees the same picture.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub stored: StoredSettings,
    pub env: crate::envfile::EnvValues,
    /// `.env` files that actually contributed a value.
    pub env_files: Vec<PathBuf>,
    /// Where `settings.json` lives, for the startup log.
    pub settings_path: PathBuf,
    pub warning: Option<String>,
}

impl Resolved {
    /// What an API request uses. `.env` is the only source of provider, key,
    /// model and prompt; `settings.json` contributes hotkeys only.
    pub fn provider_settings(&self) -> crate::providers::ProviderSettings {
        EnvSettings::from_env(&self.env).provider_settings()
    }

    /// The same settings, with the signed-in session token standing in for the
    /// provider key when the provider is `hosted`.
    ///
    /// Kept separate from `provider_settings` so the direct providers' message
    /// ("put GROQ_API_KEY in .env") never starts naming a token that is not a
    /// key, and so nothing here needs a token to exist until hosted is chosen.
    pub fn provider_settings_with(&self, session_token: Option<&str>) -> crate::providers::ProviderSettings {
        let mut settings = self.provider_settings();
        if settings.provider == "hosted" {
            if let Some(token) = session_token {
                settings.api_key = token.to_string();
            }
        }
        settings
    }
}

/// Where `settings.json` lives: `<config dir>/settings.json`.
pub fn settings_path(dir: PathBuf) -> PathBuf {
    dir.join("settings.json")
}

/// Read `settings.json`, or the defaults.
///
/// Returns the settings and an optional warning. A missing file is not a
/// warning — a fresh install has none, and that is the normal case. A file that
/// exists but does not parse *is*, because silently falling back to defaults
/// would look identical to the user's preferences being ignored, and the
/// warning is what the startup log prints.
///
/// Unknown fields are accepted rather than rejected: every existing install has
/// a `settings.json` written by an older version, some with fields that no
/// longer exist (`apiKey`, `model`), and refusing to load one would reset the
/// user's hotkeys for no reason. The stale fields are simply not read.
pub fn load(dir: PathBuf) -> (StoredSettings, Option<String>) {
    let path = settings_path(dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return (StoredSettings::default(), None);
        }
        Err(err) => {
            return (
                StoredSettings::default(),
                Some(format!("cannot read {}: {err}", path.display())),
            );
        }
    };

    match serde_json::from_str::<StoredSettings>(&text) {
        Ok(stored) => (stored, None),
        Err(err) => (
            StoredSettings::default(),
            Some(format!(
                "{} is not readable settings ({err}); using the defaults",
                path.display()
            )),
        ),
    }
}

/// Write `settings.json`, creating the directory if it does not exist.
///
/// Returns the path written, so the caller can show it. Written through a
/// temporary file in the same directory and then renamed: a crash mid-write
/// would otherwise leave a truncated file that fails to parse on the next
/// launch, which `load` would report as corrupt settings.
pub fn save(dir: PathBuf, settings: &StoredSettings) -> Result<PathBuf, String> {
    let path = settings_path(dir.clone());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }

    let json = serde_json::to_string_pretty(settings)
        .map_err(|e| format!("cannot encode the settings: {e}"))?;

    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, json)
        .map_err(|e| format!("cannot write {}: {e}", temporary.display()))?;
    std::fs::rename(&temporary, &path)
        .map_err(|e| format!("cannot replace {}: {e}", path.display()))?;

    Ok(path)
}

/// Parse a stored hotkey string like `"CommandOrControl+Shift+S"`.
///
/// Returns `None` for anything unparsable rather than a default: a key the user
/// typed wrong should leave the fixed binding in place, not silently replace it
/// with a combination they did not choose.
///
/// `CommandOrControl` is accepted as an alias for `Control` on Windows and
/// Linux and for `Meta` on macOS, which is how Tauri spelled it in the stored
/// settings of every existing install.
pub fn parse_hotkey(text: &str) -> Option<global_hotkey::hotkey::HotKey> {
    use global_hotkey::hotkey::{Code, HotKey, Modifiers};

    let mut modifiers = Modifiers::empty();
    let mut code: Option<Code> = None;

    for part in text.split('+').map(str::trim).filter(|part| !part.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "control" | "ctrl" => modifiers |= Modifiers::CONTROL,
            "commandorcontrol" | "cmdorctrl" => {
                #[cfg(target_os = "macos")]
                {
                    modifiers |= Modifiers::META;
                }
                #[cfg(not(target_os = "macos"))]
                {
                    modifiers |= Modifiers::CONTROL;
                }
            }
            "shift" => modifiers |= Modifiers::SHIFT,
            "alt" | "option" => modifiers |= Modifiers::ALT,
            "super" | "meta" | "command" | "cmd" => modifiers |= Modifiers::META,
            other => {
                code = Some(match other {
                    "a" => Code::KeyA, "b" => Code::KeyB, "c" => Code::KeyC,
                    "d" => Code::KeyD, "e" => Code::KeyE, "f" => Code::KeyF,
                    "g" => Code::KeyG, "h" => Code::KeyH, "i" => Code::KeyI,
                    "j" => Code::KeyJ, "k" => Code::KeyK, "l" => Code::KeyL,
                    "m" => Code::KeyM, "n" => Code::KeyN, "o" => Code::KeyO,
                    "p" => Code::KeyP, "q" => Code::KeyQ, "r" => Code::KeyR,
                    "s" => Code::KeyS, "t" => Code::KeyT, "u" => Code::KeyU,
                    "v" => Code::KeyV, "w" => Code::KeyW, "x" => Code::KeyX,
                    "y" => Code::KeyY, "z" => Code::KeyZ,
                    "0" => Code::Digit0, "1" => Code::Digit1, "2" => Code::Digit2,
                    "3" => Code::Digit3, "4" => Code::Digit4, "5" => Code::Digit5,
                    "6" => Code::Digit6, "7" => Code::Digit7, "8" => Code::Digit8,
                    "9" => Code::Digit9,
                    "space" => Code::Space,
                    "/" => Code::Slash,
                    "-" => Code::Minus,
                    "=" => Code::Equal,
                    _ => return None,
                });
            }
        }
    }

    let code = code?;
    Some(HotKey::new(Some(modifiers), code))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_with(key: Option<&str>, provider: Option<&str>) -> crate::envfile::EnvValues {
        let mut env = crate::envfile::EnvValues::default();
        if let Some(provider) = provider {
            env.provider = Some((
                provider.into(),
                crate::envfile::FromEnv {
                    variable: "PANEL_PROVIDER",
                    source: std::path::PathBuf::from("/app/.env"),
                },
            ));
        }
        if let Some(key) = key {
            env.groq_key = Some((
                key.into(),
                crate::envfile::FromEnv {
                    variable: "GROQ_API_KEY",
                    source: std::path::PathBuf::from("/app/.env"),
                },
            ));
        }
        env
    }

    #[test]
    fn the_key_comes_from_env_and_reaches_the_request() {
        let env = env_with(Some("gsk_envkey12345"), Some("groq"));
        let resolved = EnvSettings::from_env(&env);
        assert_eq!(resolved.provider, "groq");
        assert_eq!(resolved.api_key, "gsk_envkey12345");
        assert!(resolved.has_key());
        // And the same value the provider layer will actually send.
        assert_eq!(resolved.provider_settings().api_key, "gsk_envkey12345");
    }

    #[test]
    fn no_key_anywhere_is_reported_as_missing() {
        let resolved = EnvSettings::from_env(&env_with(None, None));
        assert!(!resolved.has_key());
        assert_eq!(resolved.provider, "groq", "groq is the fallback provider");
    }

    #[test]
    fn provider_switches_without_editing_anything_else() {
        let mut env = env_with(None, Some("gemini"));
        env.gemini_key = Some((
            "AIza-live".into(),
            crate::envfile::FromEnv {
                variable: "GEMINI_API_KEY",
                source: std::path::PathBuf::from("/app/.env"),
            },
        ));
        let resolved = EnvSettings::from_env(&env);
        assert_eq!(resolved.provider, "gemini");
        // The key must belong to the provider in force.
        assert_eq!(resolved.api_key, "AIza-live");
    }

    #[test]
    fn junk_provider_falls_back_instead_of_breaking() {
        let mut env = env_with(None, Some("not-a-provider"));
        env.groq_key = Some((
            "gsk_x".into(),
            crate::envfile::FromEnv {
                variable: "GROQ_API_KEY",
                source: std::path::PathBuf::from("/app/.env"),
            },
        ));
        let resolved = EnvSettings::from_env(&env);
        // The fallback is `hosted`, not `groq`: a normal install has no `.env`
        // and no key, so falling back to a direct provider produced a provider
        // it could not authenticate with and a "Not signed in" panel.
        assert_eq!(resolved.provider, "hosted");
        assert!(resolved.api_key.is_empty());
    }

    /// The regression that made a signed-in install look signed out.
    ///
    /// With no `.env` at all — the normal case — the provider used to resolve
    /// to `groq`, so `provider_settings_with` skipped the token substitution
    /// (it only fires for `hosted`) and every request went out with an empty
    /// key. `hosted` must be what an unconfigured install gets.
    #[test]
    fn an_install_with_no_env_resolves_to_hosted_and_uses_the_token() {
        let resolved = Resolved {
            stored: StoredSettings::default(),
            env: env_with(None, None),
            env_files: Vec::new(),
            settings_path: std::path::PathBuf::from("/app/settings.json"),
            warning: None,
        };

        let signed_out = resolved.provider_settings_with(None);
        assert_eq!(signed_out.provider, "hosted");
        assert!(signed_out.api_key.is_empty());

        let signed_in = resolved.provider_settings_with(Some("sk_session"));
        assert_eq!(signed_in.provider, "hosted");
        assert_eq!(signed_in.api_key, "sk_session");
    }

    /// The exact state a `.env` with only `GROQ_API_KEY=...` produces.
    ///
    /// The provider stays `hosted`, the key is never read, and the only thing
    /// that changed is that the app can now say why out loud instead of leaving
    /// it to be deduced from a failed request.
    #[test]
    fn a_key_with_no_provider_setting_is_reported_as_unused() {
        let env = env_with(Some("gsk_orphan"), None);
        let active = EnvSettings::from_env(&env);

        assert_eq!(active.provider, "hosted");
        assert!(active.api_key.is_empty(), "hosted must not adopt a Groq key");
        assert_eq!(active.stray_keys(&env), vec!["GROQ_API_KEY"]);
    }

    #[test]
    fn a_key_that_is_actually_in_use_is_not_reported_as_unused() {
        let env = env_with(Some("gsk_live"), Some("groq"));
        let active = EnvSettings::from_env(&env);

        assert_eq!(active.provider, "groq");
        assert_eq!(active.api_key, "gsk_live");
        assert!(active.stray_keys(&env).is_empty());
    }

    #[test]
    fn hosted_takes_the_session_token_as_its_credential() {
        let mut resolved = Resolved {
            stored: StoredSettings::default(),
            env: env_with(None, Some("hosted")),
            env_files: Vec::new(),
            settings_path: std::path::PathBuf::from("/app/settings.json"),
            warning: None,
        };

        // No session: the request must fail rather than pretend to be signed in.
        let signed_out = resolved.provider_settings_with(None);
        assert_eq!(signed_out.provider, "hosted");
        assert!(signed_out.api_key.is_empty());

        // Signed in: the token stands in for the key.
        let signed_in = resolved.provider_settings_with(Some("sk_live_token"));
        assert_eq!(signed_in.provider, "hosted");
        assert_eq!(signed_in.api_key, "sk_live_token");

        // A token must never leak into a direct provider's credentials.
        resolved.env = env_with(Some("gsk_direct"), Some("groq"));
        let direct = resolved.provider_settings_with(Some("sk_live_token"));
        assert_eq!(direct.provider, "groq");
        assert_eq!(direct.api_key, "gsk_direct");
    }

    #[test]
    fn env_model_base_url_and_prompt_reach_the_request() {
        let mut env = env_with(Some("gsk_x"), None);
        env.model = Some((
            "qwen/qwen3.8-27b".into(),
            crate::envfile::FromEnv {
                variable: "PANEL_MODEL",
                source: std::path::PathBuf::from("/app/.env"),
            },
        ));
        env.base_url = Some((
            "https://gateway.internal/openai/v1".into(),
            crate::envfile::FromEnv {
                variable: "PANEL_BASE_URL",
                source: std::path::PathBuf::from("/app/.env"),
            },
        ));
        env.prompt = Some((
            "answer in Hindi".into(),
            crate::envfile::FromEnv {
                variable: "PANEL_PROMPT",
                source: std::path::PathBuf::from("/app/.env"),
            },
        ));

        let resolved = EnvSettings::from_env(&env);
        assert_eq!(resolved.model, "qwen/qwen3.8-27b");
        assert_eq!(
            resolved.base_url.as_deref(),
            Some("https://gateway.internal/openai/v1")
        );
        assert_eq!(resolved.system_prompt, "answer in Hindi");
    }

    #[test]
    fn a_blank_base_url_is_treated_as_unset() {
        let mut env = env_with(Some("gsk_x"), None);
        env.base_url = Some((
            "   ".into(),
            crate::envfile::FromEnv {
                variable: "PANEL_BASE_URL",
                source: std::path::PathBuf::from("/app/.env"),
            },
        ));
        assert!(EnvSettings::from_env(&env).base_url.is_none());
    }

    #[test]
    fn the_app_no_longer_stores_a_credential() {
        // The strongest form of "the key never leaves .env": there is no field
        // for it. If someone adds one back, this fails and asks them to think.
        let json = serde_json::to_string(&StoredSettings::default()).unwrap();
        for forbidden in ["apiKey", "api_key", "key", "model", "systemPrompt", "provider"] {
            assert!(
                !json.contains(forbidden),
                "settings.json must not carry {forbidden}: {json}"
            );
        }
        assert!(json.contains("captureHotkey"));
    }

    #[test]
    fn the_default_hotkeys_are_the_documented_ones() {
        let stored = StoredSettings::default();
        assert_eq!(stored.capture_hotkey, "CommandOrControl+Shift+S");
        assert_eq!(stored.ask_hotkey, "CommandOrControl+Shift+A");
        assert_eq!(stored.capture_target, "display");
    }

    /// The parser is what turns the stored strings into a registered hotkey, so
    /// a silent failure here means the app launches with no shortcuts at all.
    #[test]
    fn the_stored_hotkeys_parse() {
        use global_hotkey::hotkey::{Code, HotKey, Modifiers};

        assert_eq!(
            parse_hotkey("CommandOrControl+Shift+S"),
            Some(HotKey::new(
                Some(Modifiers::CONTROL | Modifiers::SHIFT),
                Code::KeyS
            )),
            "the default capture key must parse, or nobody can capture"
        );
        assert_eq!(
            parse_hotkey("CommandOrControl+Shift+A"),
            Some(HotKey::new(
                Some(Modifiers::CONTROL | Modifiers::SHIFT),
                Code::KeyA
            ))
        );
        // Case and spacing are the user's, not a schema.
        assert_eq!(parse_hotkey("alt+k"), Some(HotKey::new(Some(Modifiers::ALT), Code::KeyK)));
        assert_eq!(
            parse_hotkey("  Alt + K  "),
            Some(HotKey::new(Some(Modifiers::ALT), Code::KeyK))
        );
    }

    /// An unparsable key is left unbound rather than replaced with a default:
    /// silently binding something the user did not ask for is worse than not
    /// binding it at all, because the wrong key then fires a capture.
    #[test]
    fn junk_hotkeys_do_not_fall_back_to_something_else() {
        assert_eq!(parse_hotkey(""), None);
        assert_eq!(parse_hotkey("NotAKey"), None);
        assert_eq!(parse_hotkey("Ctrl+Shift"), None, "modifiers alone are not a key");
        assert_eq!(parse_hotkey("Ctrl+Shift+Y"), Some(global_hotkey::hotkey::HotKey::new(
            Some(global_hotkey::hotkey::Modifiers::CONTROL | global_hotkey::hotkey::Modifiers::SHIFT),
            global_hotkey::hotkey::Code::KeyY
        )), "the parser is general; the *table* is what excludes Ctrl+Shift+Y");
    }

    #[test]
    fn round_trips_through_a_temp_directory() {
        let dir = std::env::temp_dir().join(format!("display-helper-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let stored = StoredSettings {
            capture_target: "window".into(),
            quick_question: "what is this error?".into(),
            ..Default::default()
        };
        save(dir.clone(), &stored).unwrap();

        let (loaded, warning) = load(dir.clone());
        assert!(warning.is_none());
        assert_eq!(loaded.capture_target, "window");
        assert_eq!(loaded.quick_question, "what is this error?");

        // A corrupt file must warn and fall back, not crash.
        std::fs::write(settings_path(dir.clone()), "{ not json").unwrap();
        let (_, warning) = load(dir.clone());
        assert!(warning.is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_old_settings_file_with_a_key_still_loads() {
        // Anyone upgrading has a settings.json containing a key. It must load
        // (unknown fields are ignored, not fatal) without that key being used
        // for anything: the request reads .env now.
        let dir = std::env::temp_dir().join(format!("display-helper-legacy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            settings_path(dir.clone()),
            r#"{"provider":"openai","apiKey":"sk-old-secret","model":"gpt-4.1-mini","captureTarget":"window"}"#,
        )
        .unwrap();

        let (loaded, warning) = load(dir.clone());
        assert!(warning.is_none(), "a legacy file must not be treated as corrupt");
        assert_eq!(loaded.capture_target, "window", "known fields still apply");
        let resolved = EnvSettings::from_env(&crate::envfile::EnvValues::default());
        assert!(!resolved.has_key(), "a stale key on disk must not be used");

        let _ = std::fs::remove_dir_all(&dir);
    }
}

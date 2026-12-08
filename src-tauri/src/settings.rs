//! Settings, stored in the OS app-config directory.
//!
//! There are two layers, and `.env` is the one on top:
//!
//! | Layer | Holds | Lifetime |
//! | --- | --- | --- |
//! | `.env` (see [`crate::envfile`]) | key, model, base URL, prompt, provider | edited by hand, re-read on demand |
//! | `settings.json` | everything above plus hotkeys and window prefs | written by the app |
//!
//! Env wins wherever both set the same thing, because `.env` is what the README
//! tells people to edit and what a launcher or container can supply without a
//! GUI. The UI shows both values rather than hiding the shadowed one.
//!
//! The API key never goes to the webview: the UI only ever learns *whether* a
//! key is set and its last four characters. That keeps a screenshot of the
//! panel, a captured webview frame, or the devtools console from leaking it,
//! which matters precisely because this app is about not showing things.
//!
//! On disk the file is plain JSON with the user's own permissions. That is a
//! deliberate, documented trade-off: the alternative (an OS keychain) adds a
//! native dependency and a permission prompt on every platform for a key that
//! already has to live in the process memory to be used. The file is created
//! `0600` on Unix. See the security note in the README.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// What the UI is allowed to know about the key.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyInfo {
    pub configured: bool,
    /// Last four characters (or `gsk…abcd` for env keys), for "is this the key
    /// I think it is" checks. Never the whole key.
    pub hint: String,
    /// `env`, `settings`, or empty when no key is configured.
    pub source: String,
    /// For env keys: the variable and file, so the user can find it.
    pub env_variable: String,
    pub env_file: String,
}

/// Values an `.env` file supplies, shown next to the stored ones so the user can
/// see both rather than guessing which one wins. No secrets: keys are excluded.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvView {
    pub model: String,
    pub base_url: String,
    pub prompt: String,
}

/// Settings as the webview sees them. No key.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicSettings {
    pub provider: String,
    pub provider_label: String,
    pub model: String,
    pub base_url: String,
    pub system_prompt: String,
    pub key: KeyInfo,
    pub default_model: String,
    /// Where the settings file lives, so a user can delete it.
    pub settings_path: String,
    /// Hotkeys as configured, so the UI can show the real ones instead of
    /// guessing defaults.
    pub capture_hotkey: String,
    pub ask_hotkey: String,
    pub capture_target: String,
    pub quick_question: String,
    /// Providers offered in the UI, in order. The first is the env default.
    pub providers: Vec<ProviderOption>,
    /// Field names (`model`, `baseUrl`, ...) that `.env` overrides right now.
    pub env_overrides: Vec<String>,
    /// The overriding values themselves, for display.
    pub env_values: EnvView,
    /// Every `.env` path the app checked, so "no key" is actionable.
    pub env_search_paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderOption {
    pub id: String,
    pub label: String,
    pub default_model: String,
    /// The `.env` variable that supplies this provider's key, e.g. `GROQ_API_KEY`.
    pub env_key: String,
    /// True when that variable is set in a `.env` the app can see right now.
    pub env_has_key: bool,
}

/// Settings on disk.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StoredSettings {
    pub provider: String,
    pub api_key: String,
    pub model: String,
    pub base_url: String,
    pub system_prompt: String,
    /// Capture immediately and ask the default screen-reading question.
    pub capture_hotkey: String,
    /// Open the panel with the question box focused, so the user can type
    /// before sending. Both are user-configurable.
    pub ask_hotkey: String,
    /// `display` (whole screen) or `window` (front-most window).
    pub capture_target: String,
    /// Last question the user typed, reused by the hotkeys.
    pub quick_question: String,
}

impl Default for StoredSettings {
    fn default() -> Self {
        Self {
            provider: "groq".into(),
            api_key: String::new(),
            model: String::new(),
            base_url: String::new(),
            system_prompt: String::new(),
            capture_hotkey: "CommandOrControl+Shift+S".into(),
            ask_hotkey: "CommandOrControl+Shift+A".into(),
            capture_target: "display".into(),
            quick_question: String::new(),
        }
    }
}

impl StoredSettings {
    /// Resolve into the values a request actually uses.
    ///
    /// `env` wins over `settings.json` for the key, model and base URL, because
    /// `.env` is the documented, auditable place for secrets and is what the
    /// README tells people to edit.
    pub fn with_env(&self, env: &crate::envfile::EnvValues) -> crate::providers::ProviderSettings {
        // `GHOST_PROVIDER` is the one switch that is expected to change between
        // providers without opening the app, so it is applied first and the key
        // is then looked up for whichever provider it names.
        let provider = provider_with_env(self, env);
        let api_key = env
            .key_for(&provider)
            .map(|(k, _)| k)
            .unwrap_or_else(|| self.api_key.clone());

        let model = env
            .model
            .as_ref()
            .map(|(m, _)| m.clone())
            .unwrap_or_else(|| self.model.clone());

        let base_url = env
            .base_url
            .as_ref()
            .map(|(b, _)| b.clone())
            .filter(|b| !b.trim().is_empty())
            .or_else(|| {
                if self.base_url.trim().is_empty() {
                    None
                } else {
                    Some(self.base_url.clone())
                }
            });

        let system_prompt = env
            .prompt
            .as_ref()
            .map(|(p, _)| p.clone())
            .unwrap_or_else(|| self.system_prompt.clone());

        crate::providers::ProviderSettings {
            provider,
            api_key,
            model,
            base_url,
            system_prompt,
        }
    }

    /// The view the webview is allowed to see.
    ///
    /// `env` is passed in so the key panel can say where a key came from
    /// without the webview ever holding the value. Precedence is env first,
    /// then `settings.json`.
    pub fn public(
        &self,
        path: &std::path::Path,
        env: &crate::envfile::EnvValues,
        env_paths: &[std::path::PathBuf],
    ) -> PublicSettings {
        let provider = provider_with_env(self, env);
        // The fields show what is *stored*, so saving cannot silently copy an
        // env value into settings.json. `env_overrides` says which of them the
        // next request will ignore, instead of hiding that fact.
        let mut env_overrides = Vec::new();
        if env.provider.is_some() {
            env_overrides.push("provider".to_string());
        }
        if env.model.is_some() {
            env_overrides.push("model".to_string());
        }
        if env.base_url.is_some() {
            env_overrides.push("baseUrl".to_string());
        }
        if env.prompt.is_some() {
            env_overrides.push("systemPrompt".to_string());
        }
        if env.key_for(&provider).is_some() {
            env_overrides.push("apiKey".to_string());
        }
        PublicSettings {
            provider_label: crate::providers::provider_label(&provider).to_string(),
            model: if self.model.trim().is_empty() {
                crate::providers::default_model(&provider)
                    .unwrap_or("")
                    .to_string()
            } else {
                self.model.clone()
            },
            base_url: self.base_url.clone(),
            system_prompt: self.system_prompt.clone(),
            key: key_info_for(self, env, &provider),
            env_values: EnvView {
                model: env.model.as_ref().map(|(v, _)| v.clone()).unwrap_or_default(),
                base_url: env.base_url.as_ref().map(|(v, _)| v.clone()).unwrap_or_default(),
                prompt: env.prompt.as_ref().map(|(v, _)| v.clone()).unwrap_or_default(),
            },
            env_overrides,
            default_model: crate::providers::default_model(&provider)
                .unwrap_or("")
                .to_string(),
            provider,
            settings_path: path.display().to_string(),
            capture_hotkey: self.capture_hotkey.clone(),
            ask_hotkey: self.ask_hotkey.clone(),
            capture_target: self.capture_target.clone(),
            quick_question: self.quick_question.clone(),
            providers: crate::providers::PROVIDERS
                .iter()
                .map(|id| ProviderOption {
                    id: id.to_string(),
                    label: crate::providers::provider_label(id).to_string(),
                    default_model: crate::providers::default_model(id)
                        .unwrap_or("")
                        .to_string(),
                    env_key: crate::envfile::variable_for(id).to_string(),
                    env_has_key: env.key_for(id).is_some(),
                })
                .collect(),
            env_search_paths: env_paths
                .iter()
                .map(|p| p.display().to_string())
                .collect(),
        }
    }
}

/// The provider in force: `GHOST_PROVIDER` if it names a known provider,
/// otherwise whatever settings.json says.
fn provider_with_env(
    settings: &StoredSettings,
    env: &crate::envfile::EnvValues,
) -> String {
    match env.provider.as_ref() {
        Some((id, _)) if crate::providers::PROVIDERS.contains(&id.as_str()) => id.clone(),
        _ if crate::providers::PROVIDERS.contains(&settings.provider.as_str()) => {
            settings.provider.clone()
        }
        _ => "groq".to_string(),
    }
}

/// Where a key came from, without exposing it.
///
/// Env beats settings, matching how the app resolves the key at request time.
/// `provider` is the one *in force* (after `GHOST_PROVIDER`), not just what is
/// stored, otherwise switching provider in `.env` reports the wrong key.
fn key_info_for(
    settings: &StoredSettings,
    env: &crate::envfile::EnvValues,
    provider: &str,
) -> KeyInfo {
    if let Some((key, from)) = env.key_for(provider) {
        return KeyInfo {
            configured: true,
            hint: crate::envfile::hint(&key),
            source: "env".into(),
            env_variable: from.variable.to_string(),
            env_file: from.source.display().to_string(),
        };
    }

    let key = settings.api_key.trim();
    KeyInfo {
        configured: !key.is_empty(),
        hint: if key.chars().count() >= 4 {
            key.chars()
                .rev()
                .take(4)
                .collect::<String>()
                .chars()
                .rev()
                .collect()
        } else {
            String::new()
        },
        source: if key.is_empty() {
            "missing".into()
        } else {
            "settings".into()
        },
        env_variable: String::new(),
        env_file: String::new(),
    }
}

/// `settings.json` plus the `.env` layer, kept together so every read path
/// (request, UI, hotkeys) sees the same picture.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub stored: StoredSettings,
    pub env: crate::envfile::EnvValues,
    /// `.env` files that actually contributed a value.
    pub env_files: Vec<PathBuf>,
    /// Every `.env` path searched, in order, shown in Settings.
    pub env_paths: Vec<PathBuf>,
    /// Where `settings.json` lives, so the UI can point at it.
    pub settings_path: PathBuf,
    pub warning: Option<String>,
}

impl Resolved {
    /// What an API request uses: env key/model/base-url override settings.
    pub fn provider_settings(&self) -> crate::providers::ProviderSettings {
        self.stored.with_env(&self.env)
    }

    /// The key-free view for the webview.
    pub fn public(&self) -> PublicSettings {
        self.public_with_path(&self.settings_path)
    }

    pub fn public_with_path(&self, path: &std::path::Path) -> PublicSettings {
        self.stored.public(path, &self.env, &self.env_paths)
    }
}

/// Edit from the UI. Every field is optional so a partial update cannot wipe
/// the key by omission.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SettingsPatch {
    pub provider: Option<String>,
    /// Empty string means "leave the key alone"; use `clear_key` to remove it.
    pub api_key: Option<String>,
    pub clear_key: Option<bool>,
    pub model: Option<String>,
    pub base_url: Option<String>,
    pub system_prompt: Option<String>,
    pub capture_hotkey: Option<String>,
    pub ask_hotkey: Option<String>,
    pub capture_target: Option<String>,
    /// Question text kept from the last ask, so a retry and a second hotkey
    /// press use the same intent.
    pub quick_question: Option<String>,
}

pub fn settings_path(config_dir: PathBuf) -> PathBuf {
    config_dir.join("settings.json")
}

/// Read settings, falling back to defaults for anything missing or corrupt.
/// A corrupt file is reported rather than silently overwritten, so a typo does
/// not cost the user their key.
pub fn load(config_dir: PathBuf) -> (StoredSettings, Option<String>) {
    let path = settings_path(config_dir);
    match std::fs::read_to_string(&path) {
        Ok(raw) => match serde_json::from_str::<StoredSettings>(&raw) {
            Ok(settings) => (settings, None),
            Err(err) => (
                StoredSettings::default(),
                Some(format!("{} is not valid JSON ({err}); using defaults.", path.display())),
            ),
        },
        Err(_) => (StoredSettings::default(), None),
    }
}

pub fn save(config_dir: PathBuf, settings: &StoredSettings) -> Result<PathBuf, String> {
    std::fs::create_dir_all(&config_dir)
        .map_err(|e| format!("cannot create {}: {e}", config_dir.display()))?;
    let path = settings_path(config_dir);
    let json = serde_json::to_string_pretty(settings)
        .map_err(|e| format!("cannot serialise settings: {e}"))?;
    std::fs::write(&path, json).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    restrict_permissions(&path);
    Ok(path)
}

/// Best-effort `chmod 600`. A failure is not fatal: the user can still use the
/// app, and the README documents where the file is.
#[cfg(unix)]
fn restrict_permissions(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &std::path::Path) {}

pub fn apply(mut current: StoredSettings, patch: SettingsPatch) -> StoredSettings {
    if let Some(provider) = patch.provider {
        if !provider.trim().is_empty() {
            if provider != current.provider {
                current.model = String::new();
            }
            current.provider = provider;
        }
    }
    if patch.clear_key.unwrap_or(false) {
        current.api_key = String::new();
    } else if let Some(key) = patch.api_key {
        let key = key.trim();
        if !key.is_empty() {
            current.api_key = key.to_string();
        }
    }
    if let Some(model) = patch.model {
        current.model = model.trim().to_string();
    }
    if let Some(base) = patch.base_url {
        current.base_url = base.trim().to_string();
    }
    if let Some(prompt) = patch.system_prompt {
        current.system_prompt = prompt;
    }
    if let Some(hotkey) = patch.capture_hotkey {
        if !hotkey.trim().is_empty() {
            current.capture_hotkey = hotkey.trim().to_string();
        }
    }
    if let Some(hotkey) = patch.ask_hotkey {
        if !hotkey.trim().is_empty() {
            current.ask_hotkey = hotkey.trim().to_string();
        }
    }
    if let Some(target) = patch.capture_target {
        if target == "display" || target == "window" {
            current.capture_target = target;
        }
    }
    if let Some(question) = patch.quick_question {
        // Bounded: this is a question, not a document store.
        current.quick_question = question.trim().chars().take(500).collect();
    }
    current
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> StoredSettings {
        StoredSettings {
            provider: "openai".into(),
            api_key: "sk-test-1234567890abcd".into(),
            ..Default::default()
        }
    }

    fn no_env() -> crate::envfile::EnvValues {
        crate::envfile::EnvValues::default()
    }

    #[test]
    fn public_view_never_contains_the_key() {
        let public = sample().public(std::path::Path::new("/tmp/settings.json"), &no_env(), &[]);
        let json = serde_json::to_string(&public).unwrap();
        assert!(!json.contains("1234567890"), "key leaked into the public view");
        assert!(json.contains("abcd"), "hint should be the last four characters");
        assert!(public.key.configured);
        assert_eq!(public.key.source, "settings");
    }

    #[test]
    fn an_env_key_wins_and_is_reported_as_env() {
        let mut env = no_env();
        env.groq_key = Some((
            "gsk_envkey12345".into(),
            crate::envfile::FromEnv {
                variable: "GROQ_API_KEY",
                source: std::path::PathBuf::from("/app/.env"),
            },
        ));
        let mut stored = sample();
        stored.provider = "groq".into();

        let public = stored.public(std::path::Path::new("/tmp/settings.json"), &env, &[]);
        assert_eq!(public.key.source, "env");
        assert_eq!(public.key.env_variable, "GROQ_API_KEY");
        assert!(public.key.env_file.ends_with(".env"));
        // The request must use the env key, not the stored one.
        assert_eq!(stored.with_env(&env).api_key, "gsk_envkey12345");
    }

    #[test]
    fn env_fills_in_when_settings_has_no_key() {
        let mut stored = sample();
        stored.provider = "gemini".into();
        stored.api_key = String::new();
        let mut env = no_env();
        env.gemini_key = Some((
            "AIza-from-env".into(),
            crate::envfile::FromEnv {
                variable: "GEMINI_API_KEY",
                source: std::path::PathBuf::from("/app/.env"),
            },
        ));
        assert_eq!(stored.with_env(&env).api_key, "AIza-from-env");
    }

    #[test]
    fn env_model_and_base_url_override_settings() {
        let mut env = no_env();
        env.model = Some((
            "qwen/qwen3.8-27b".into(),
            crate::envfile::FromEnv {
                variable: "GHOST_MODEL",
                source: std::path::PathBuf::from("/app/.env"),
            },
        ));
        env.base_url = Some((
            "https://gateway.internal/openai/v1".into(),
            crate::envfile::FromEnv {
                variable: "GHOST_BASE_URL",
                source: std::path::PathBuf::from("/app/.env"),
            },
        ));
        let mut stored = sample();
        stored.model = "old-model".into();
        stored.base_url = "https://api.groq.com/openai/v1".into();

        let resolved = stored.with_env(&env);
        assert_eq!(resolved.model, "qwen/qwen3.8-27b");
        assert_eq!(resolved.base_url.as_deref(), Some("https://gateway.internal/openai/v1"));
    }

    #[test]
    fn the_ui_is_told_every_path_searched() {
        let paths = vec![
            std::path::PathBuf::from("/app/.env"),
            std::path::PathBuf::from("/home/u/.config/app/.env"),
        ];
        let public = sample().public(std::path::Path::new("/tmp/settings.json"), &no_env(), &paths);
        assert_eq!(public.env_search_paths.len(), 2);
        assert!(public.env_search_paths[0].ends_with(".env"));
    }

    #[test]
    fn ghost_provider_switches_without_opening_settings() {
        let mut stored = sample();          // openai on disk
        stored.model = "gpt-4.1-mini".into();
        let mut env = no_env();
        env.provider = Some((
            "gemini".into(),
            crate::envfile::FromEnv {
                variable: "GHOST_PROVIDER",
                source: std::path::PathBuf::from("/app/.env"),
            },
        ));
        env.gemini_key = Some((
            "AIza-live".into(),
            crate::envfile::FromEnv {
                variable: "GEMINI_API_KEY",
                source: std::path::PathBuf::from("/app/.env"),
            },
        ));

        let resolved = stored.with_env(&env);
        assert_eq!(resolved.provider, "gemini");
        assert_eq!(resolved.api_key, "AIza-live");
        // GHOST_MODEL is unset, so the stored model is kept and the provider's
        // own default is used downstream by `effective_model`.
        assert_eq!(resolved.model, "gpt-4.1-mini");

        let public = stored.public(std::path::Path::new("/tmp/settings.json"), &env, &[]);
        assert_eq!(public.provider, "gemini", "the UI must show the provider in force");
        assert_eq!(public.default_model, "gemini-3.5-flash-lite");
        // The reported key must belong to the provider in force, not the one
        // sitting unused in settings.json.
        assert_eq!(public.key.env_variable, "GEMINI_API_KEY");
        assert_eq!(public.key.source, "env");
        assert!(public.env_overrides.iter().any(|f| f == "apiKey"));
    }

    #[test]
    fn no_key_anywhere_is_reported_as_missing() {
        let mut stored = sample();
        stored.api_key = String::new();
        let public = stored.public(std::path::Path::new("/tmp/x"), &no_env(), &[]);
        assert!(!public.key.configured);
        assert_eq!(public.key.source, "missing");
        assert!(public.key.hint.is_empty());
        assert!(public.env_overrides.is_empty());
    }

    #[test]
    fn junk_ghost_provider_falls_back_instead_of_breaking() {
        let mut env = no_env();
        env.provider = Some((
            "not-a-provider".into(),
            crate::envfile::FromEnv {
                variable: "GHOST_PROVIDER",
                source: std::path::PathBuf::from("/app/.env"),
            },
        ));
        assert_eq!(sample().with_env(&env).provider, "openai");
    }

    #[test]
    fn every_provider_names_its_env_variable() {
        let public = sample().public(std::path::Path::new("/tmp/x"), &no_env(), &[]);
        let groq = public.providers.iter().find(|p| p.id == "groq").unwrap();
        assert_eq!(groq.env_key, "GROQ_API_KEY");
        assert!(!groq.env_has_key);
        for provider in &public.providers {
            assert!(!provider.env_key.is_empty(), "{} has no env variable", provider.id);
        }
    }

    #[test]
    fn groq_leads_the_provider_list() {
        let public = sample().public(std::path::Path::new("/tmp/x"), &no_env(), &[]);
        assert_eq!(public.providers.first().unwrap().id, "groq");
        assert_eq!(public.providers.first().unwrap().default_model, "qwen/qwen3.8-27b");
    }

    #[test]
    fn short_keys_give_no_hint() {
        let s = StoredSettings {
            api_key: "abc".into(),
            ..sample()
        };
        let public = s.public(std::path::Path::new("/tmp/x"), &no_env(), &[]);
        assert!(public.key.hint.is_empty());
        assert!(public.key.configured);
    }

    #[test]
    fn an_empty_key_field_does_not_erase_the_stored_key() {
        let patched = apply(
            sample(),
            SettingsPatch {
                api_key: Some("   ".into()),
                ..Default::default()
            },
        );
        assert_eq!(patched.api_key, "sk-test-1234567890abcd");
    }

    #[test]
    fn clear_key_removes_it() {
        let patched = apply(
            sample(),
            SettingsPatch {
                clear_key: Some(true),
                ..Default::default()
            },
        );
        assert!(patched.api_key.is_empty());
    }

    #[test]
    fn new_key_replaces_the_old_one() {
        let patched = apply(
            sample(),
            SettingsPatch {
                api_key: Some("  sk-new  ".into()),
                ..Default::default()
            },
        );
        assert_eq!(patched.api_key, "sk-new");
    }

    #[test]
    fn switching_provider_drops_a_model_from_the_old_one() {
        let current = StoredSettings {
            model: "gpt-4.1-mini".into(),
            ..sample()
        };
        let patched = apply(
            current,
            SettingsPatch {
                provider: Some("anthropic".into()),
                ..Default::default()
            },
        );
        assert_eq!(patched.provider, "anthropic");
        assert!(patched.model.is_empty(), "stale model should be cleared");
    }

    #[test]
    fn resending_the_same_provider_keeps_the_model() {
        let current = StoredSettings {
            model: "gpt-4.1-mini".into(),
            ..sample()
        };
        let patched = apply(
            current,
            SettingsPatch {
                provider: Some("openai".into()),
                ..Default::default()
            },
        );
        assert_eq!(patched.model, "gpt-4.1-mini");
    }

    #[test]
    fn capture_target_only_accepts_known_values() {
        let patched = apply(
            sample(),
            SettingsPatch {
                capture_target: Some("../../etc".into()),
                ..Default::default()
            },
        );
        assert_eq!(patched.capture_target, "display");
    }

    #[test]
    fn remembered_questions_are_bounded() {
        let long = "x".repeat(2000);
        let patched = apply(
            sample(),
            SettingsPatch {
                quick_question: Some(long),
                ..Default::default()
            },
        );
        assert_eq!(patched.quick_question.chars().count(), 500);
    }

    #[test]
    fn hotkeys_survive_an_empty_patch() {
        let patched = apply(sample(), SettingsPatch::default());
        assert_eq!(patched.capture_hotkey, "CommandOrControl+Shift+S");
        assert_eq!(patched.ask_hotkey, "CommandOrControl+Shift+A");
    }

    #[test]
    fn round_trips_through_a_temp_directory() {
        let dir = std::env::temp_dir().join(format!("ghost-panel-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let stored = StoredSettings {
            provider: "gemini".into(),
            ..sample()
        };
        save(dir.clone(), &stored).unwrap();

        let (loaded, warning) = load(dir.clone());
        assert!(warning.is_none());
        assert_eq!(loaded.provider, "gemini");
        assert_eq!(loaded.api_key, stored.api_key);

        // A corrupt file must warn, not silently wipe the key.
        std::fs::write(settings_path(dir.clone()), "{ not json").unwrap();
        let (_, warning) = load(dir.clone());
        assert!(warning.is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }
}

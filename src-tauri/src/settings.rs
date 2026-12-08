//! Settings, stored in the OS app-config directory.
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
    /// Last four characters, for "is this the key I think it is" checks.
    pub hint: String,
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
            provider: "openai".into(),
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
    pub fn as_provider(&self) -> crate::providers::ProviderSettings {
        crate::providers::ProviderSettings {
            provider: self.provider.clone(),
            api_key: self.api_key.clone(),
            model: self.model.clone(),
            base_url: if self.base_url.trim().is_empty() {
                None
            } else {
                Some(self.base_url.clone())
            },
            system_prompt: self.system_prompt.clone(),
        }
    }

    pub fn public(&self, path: &std::path::Path) -> PublicSettings {
        let key = self.api_key.trim();
        PublicSettings {
            provider: self.provider.clone(),
            provider_label: crate::providers::provider_label(&self.provider).to_string(),
            model: if self.model.trim().is_empty() {
                crate::providers::default_model(&self.provider)
                    .unwrap_or("")
                    .to_string()
            } else {
                self.model.clone()
            },
            base_url: self.base_url.clone(),
            system_prompt: self.system_prompt.clone(),
            key: KeyInfo {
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
            },
            default_model: crate::providers::default_model(&self.provider)
                .unwrap_or("")
                .to_string(),
            settings_path: path.display().to_string(),
            capture_hotkey: self.capture_hotkey.clone(),
            ask_hotkey: self.ask_hotkey.clone(),
            capture_target: self.capture_target.clone(),
            quick_question: self.quick_question.clone(),
        }
    }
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

    #[test]
    fn public_view_never_contains_the_key() {
        let public = sample().public(std::path::Path::new("/tmp/settings.json"));
        let json = serde_json::to_string(&public).unwrap();
        assert!(!json.contains("1234567890"), "key leaked into the public view");
        assert!(json.contains("abcd"), "hint should be the last four characters");
        assert!(public.key.configured);
    }

    #[test]
    fn short_keys_give_no_hint() {
        let s = StoredSettings {
            api_key: "abc".into(),
            ..sample()
        };
        let public = s.public(std::path::Path::new("/tmp/x"));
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

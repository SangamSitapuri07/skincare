//! `.env` support.
//!
//! The API key can come from two places, and the rule is deliberately simple:
//!
//! 1. **`.env` file** — the recommended way. Put `GROQ_API_KEY=gsk_...` next to
//!    the executable (or in the app config dir) and stop thinking about it.
//! 2. **Settings in the app** — for people who would rather paste it once into
//!    the UI. This is stored in `settings.json`, not exported anywhere.
//!
//! A key from the environment always wins over the one in settings, because an
//! environment variable is the more deliberate, more auditable choice, and it
//! is what CI/launcher configs use.
//!
//! Lookup order for the file, first hit wins:
//!
//! ```text
//! ./contents/.env                 (bundle resource)
//! ./bin/.env                      (next to the executable)
//! ./.env                          (current working directory: `tauri dev`)
//! <app config dir>/.env           (so it works from any cwd, e.g. a .app bundle)
//! ```
//!
//! The parser is intentionally tiny and dependency-free: `KEY=value`, `#`
//! comments, optional `export ` prefix, optional single/double quotes. Anything
//! it does not understand is skipped rather than fatal, so a stray line cannot
//! stop the app from starting.

use std::path::{Path, PathBuf};

/// Environment variable that selects the provider: `hosted`, `groq`, `gemini`.
///
/// The `GHOST_` prefix is the app's old name. It is still accepted as an alias
/// so an existing `.env` keeps working after the rename, but it is no longer
/// what the app suggests anyone write: a file full of `GHOST_*` lines names
/// the app to anyone who reads it.
pub const VAR_PROVIDER: &str = "PANEL_PROVIDER";
/// The old spelling, still read. Never advertised.
pub const VAR_PROVIDER_OLD: &str = "GHOST_PROVIDER";
/// Keys, checked both by bare provider name and by the conventional prefix.
pub const VAR_GROQ_KEY: &str = "GROQ_API_KEY";
pub const VAR_GEMINI_KEY: &str = "GEMINI_API_KEY";
pub const VAR_OPENAI_KEY: &str = "OPENAI_API_KEY";
pub const VAR_ANTHROPIC_KEY: &str = "ANTHROPIC_API_KEY";
pub const VAR_MODEL: &str = "PANEL_MODEL";
pub const VAR_MODEL_OLD: &str = "GHOST_MODEL";
pub const VAR_BASE_URL: &str = "PANEL_BASE_URL";
pub const VAR_BASE_URL_OLD: &str = "GHOST_BASE_URL";
pub const VAR_PROMPT: &str = "PANEL_PROMPT";
pub const VAR_PROMPT_OLD: &str = "GHOST_PROMPT";

/// One parsed entry plus where it came from, so the UI can say
/// "GROQ_API_KEY from /home/you/.config/.../.env" instead of a bare green dot.
#[derive(Debug, Clone)]
pub struct FromEnv {
    pub variable: &'static str,
    pub source: PathBuf,
}

#[derive(Debug, Clone, Default)]
pub struct EnvValues {
    pub provider: Option<(String, FromEnv)>,
    pub groq_key: Option<(String, FromEnv)>,
    pub gemini_key: Option<(String, FromEnv)>,
    pub openai_key: Option<(String, FromEnv)>,
    pub anthropic_key: Option<(String, FromEnv)>,
    pub model: Option<(String, FromEnv)>,
    pub base_url: Option<(String, FromEnv)>,
    pub prompt: Option<(String, FromEnv)>,
}

/// The canonical `.env` variable name for a provider, for UI labels.
pub fn variable_for(provider: &str) -> &'static str {
    match provider {
        "groq" => VAR_GROQ_KEY,
        "gemini" => VAR_GEMINI_KEY,
        "openai" => VAR_OPENAI_KEY,
        "anthropic" => VAR_ANTHROPIC_KEY,
        // Hosted has no key: the session token from sign-in is the credential.
        // Returned as empty so a caller looking for advice says "sign in".
        "hosted" => "",
        _ => VAR_GROQ_KEY,
    }
}

impl EnvValues {
    pub fn key_for(&self, provider: &str) -> Option<(String, FromEnv)> {
        match provider {
            "groq" => self.groq_key.clone(),
            "gemini" => self.gemini_key.clone(),
            "openai" => self.openai_key.clone(),
            "anthropic" => self.anthropic_key.clone(),
            _ => None,
        }
    }
}

/// Every path checked, in priority order. Used for both loading and for the
/// "no key found" message, which lists exactly where the app looked.
pub fn search_paths(app_config_dir: Option<PathBuf>) -> Vec<PathBuf> {
    let mut paths = Vec::new();

    // Bundle resource directory: `contents/.env` is where Tauri puts a file
    // listed under bundle.resources as `../.env`.
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            paths.push(dir.join("contents").join(".env"));
            paths.push(dir.join(".env"));
            paths.push(dir.join("bin").join(".env"));
        }
    }

    // `tauri dev` and running `cargo run` from the project root.
    if let Ok(cwd) = std::env::current_dir() {
        paths.push(cwd.join(".env"));
    }

    // Config dir always works, regardless of how the app was launched.
    if let Some(config) = app_config_dir {
        paths.push(config.join(".env"));
    }

    paths
}

/// Load and merge every `.env` found. Later files do not overwrite earlier
/// ones: the first definition wins, matching the path priority above.
pub fn load(app_config_dir: Option<PathBuf>) -> (EnvValues, Vec<PathBuf>) {
    let paths = search_paths(app_config_dir);
    let mut values = EnvValues::default();
    let mut used = Vec::new();

    for path in &paths {
        let Ok(raw) = std::fs::read_to_string(path) else {
            continue;
        };
        let parsed = parse(&raw);
        let mut any = false;

        if values.provider.is_none() {
            if let Some(v) = first_any(&parsed, &[VAR_PROVIDER, VAR_PROVIDER_OLD, "PROVIDER"]) {
                values.provider = Some((v, source(VAR_PROVIDER, path)));
                any = true;
            }
        }
        if values.groq_key.is_none() {
            if let Some(v) = first_any(&parsed, &[VAR_GROQ_KEY, "GROQ_KEY"]) {
                values.groq_key = Some((v, source(VAR_GROQ_KEY, path)));
                any = true;
            }
        }
        if values.gemini_key.is_none() {
            if let Some(v) = first_any(&parsed, &[VAR_GEMINI_KEY, "GOOGLE_API_KEY", "GEMINI_KEY"]) {
                values.gemini_key = Some((v, source(VAR_GEMINI_KEY, path)));
                any = true;
            }
        }
        if values.openai_key.is_none() {
            if let Some(v) = first_any(&parsed, &[VAR_OPENAI_KEY, "OPENAI_KEY"]) {
                values.openai_key = Some((v, source(VAR_OPENAI_KEY, path)));
                any = true;
            }
        }
        if values.anthropic_key.is_none() {
            if let Some(v) = first_any(&parsed, &[VAR_ANTHROPIC_KEY, "ANTHROPIC_KEY"]) {
                values.anthropic_key = Some((v, source(VAR_ANTHROPIC_KEY, path)));
                any = true;
            }
        }
        if values.model.is_none() {
            if let Some(v) = first_any(&parsed, &[VAR_MODEL, VAR_MODEL_OLD, "MODEL"]) {
                values.model = Some((v, source(VAR_MODEL, path)));
                any = true;
            }
        }
        if values.base_url.is_none() {
            if let Some(v) = first_any(&parsed, &[VAR_BASE_URL, VAR_BASE_URL_OLD, "BASE_URL"]) {
                values.base_url = Some((v, source(VAR_BASE_URL, path)));
                any = true;
            }
        }
        if values.prompt.is_none() {
            if let Some(v) = first_any(&parsed, &[VAR_PROMPT, VAR_PROMPT_OLD, "SYSTEM_PROMPT"]) {
                values.prompt = Some((v, source(VAR_PROMPT, path)));
                any = true;
            }
        }

        if any {
            used.push(path.clone());
        }
    }

    (values, used)
}

/// Warn when a `.env` holding a key is readable by other users.
///
/// Best-effort and advisory only: on Windows this returns nothing, and a
/// failure to stat the file is not worth interrupting anyone over.
pub fn loose_permissions(files: &[PathBuf]) -> Vec<String> {
    loose_permissions_impl(files)
}

#[cfg(unix)]
fn loose_permissions_impl(files: &[PathBuf]) -> Vec<String> {
    use std::os::unix::fs::PermissionsExt;

    let mut warnings = Vec::new();
    for path in files {
        let Ok(meta) = std::fs::metadata(path) else {
            continue;
        };
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            warnings.push(format!(
                "{} is readable by other users (mode {:o}); run: chmod 600 {}",
                path.display(),
                mode,
                path.display()
            ));
        }
    }
    warnings
}

/// Windows ACLs are inherited from the parent directory, and telling a user to
/// "fix the permissions" there is not actionable in the same way.
#[cfg(not(unix))]
fn loose_permissions_impl(_files: &[PathBuf]) -> Vec<String> {
    Vec::new()
}

fn source(variable: &'static str, path: &Path) -> FromEnv {
    FromEnv {
        variable,
        source: path.to_path_buf(),
    }
}

/// The value for the first *name* in `names` that the file defines.
///
/// Name order, not line order. `names` is a priority list — the current
/// spelling, then the pre-rename aliases — so a file that defines both is read
/// the way the app documents, not the way somebody happened to sort their
/// lines. Searching line-first would make the winner depend on where the old
/// key sits in the file, which is the kind of thing that only shows up after a
/// rename and is miserable to debug.
fn first_any(map: &[(String, String)], names: &[&str]) -> Option<String> {
    for name in names {
        for (k, v) in map {
            if name.eq_ignore_ascii_case(k) && !v.trim().is_empty() {
                return Some(v.clone());
            }
        }
    }
    None
}

/// Parse `KEY=value` lines. Tolerant by design: unknown lines are skipped.
pub fn parse(raw: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();

    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        // Allow `export KEY=value`, which people paste from shell profiles.
        let line = line.strip_prefix("export ").unwrap_or(line);

        let Some((key, value)) = line.split_once('=') else {
            continue;
        };

        let key = key.trim();
        if key.is_empty() {
            continue;
        }

        out.push((key.to_string(), unquote(value.trim()).to_string()));
    }

    out
}

/// Strip one layer of matching quotes, and handle the common `\n` escape in
/// multi-line prompts.
fn unquote(value: &str) -> String {
    let value = if value.len() >= 2 {
        let bytes = value.as_bytes();
        let quoted = (bytes[0] == b'"' && bytes[value.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[value.len() - 1] == b'\'');
        if quoted {
            &value[1..value.len() - 1]
        } else {
            value
        }
    } else {
        value
    };

    value.replace("\\n", "\n")
}

/// A short, non-leaking description of a key: first 3 and last 4 characters.
/// Used only for the "where did this key come from" line in settings.
pub fn hint(key: &str) -> String {
    let key = key.trim();
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= 8 {
        return "…".to_string();
    }
    let head: String = chars.iter().take(3).collect();
    let tail: String = chars.iter().skip(chars.len() - 4).collect();
    format!("{head}…{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_shapes_people_actually_write() {
        let raw = r#"
# comment
GROQ_API_KEY=gsk_abc123

export GEMINI_API_KEY="AIza-quoted"
PANEL_MODEL='qwen/qwen3.8-27b'
EMPTY=
not a pair
PANEL_PROMPT="line one\nline two"
"#;
        let parsed = parse(raw);
        let get = |k: &str| {
            parsed
                .iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.clone())
        };

        assert_eq!(get("GROQ_API_KEY").as_deref(), Some("gsk_abc123"));
        assert_eq!(get("GEMINI_API_KEY").as_deref(), Some("AIza-quoted"));
        assert_eq!(get("PANEL_MODEL").as_deref(), Some("qwen/qwen3.8-27b"));
        assert_eq!(get("EMPTY").as_deref(), Some(""));
        assert!(get("not a pair").is_none());
        assert_eq!(get("PANEL_PROMPT").as_deref(), Some("line one\nline two"));
    }

    /// The rename must not break a `.env` somebody already wrote.
    ///
    /// `GHOST_*` is the old prefix. Every one of those names is still read; the
    /// point of the rename was that new files stop advertising the app's name,
    /// not that existing files stop working.
    #[test]
    fn the_old_prefix_is_still_read() {
        let dir = std::env::temp_dir().join(format!("panel-alias-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join(".env");
        std::fs::write(
            &file,
            "GHOST_PROVIDER=groq\nGHOST_MODEL=old/model\nGHOST_BASE_URL=https://old.test\nGHOST_PROMPT=be brief\n",
        )
        .unwrap();

        let (values, used) = load(Some(dir.clone()));
        let _ = std::fs::remove_dir_all(&dir);

        assert!(used.contains(&file), "the aliased file must count as used");
        assert_eq!(
            values.provider.as_ref().map(|(v, _)| v.as_str()),
            Some("groq")
        );
        assert_eq!(values.model.as_ref().map(|(v, _)| v.as_str()), Some("old/model"));
        assert_eq!(
            values.base_url.as_ref().map(|(v, _)| v.as_str()),
            Some("https://old.test")
        );
        assert_eq!(values.prompt.as_ref().map(|(v, _)| v.as_str()), Some("be brief"));
    }

    /// And the new name wins when both are present, so a half-migrated file
    /// does not quietly keep using the old value.
    #[test]
    fn the_new_prefix_beats_the_old_one() {
        let dir = std::env::temp_dir().join(format!("panel-alias-new-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(
            dir.join(".env"),
            "GHOST_PROVIDER=groq\nPANEL_PROVIDER=hosted\n",
        )
        .unwrap();

        let (values, _) = load(Some(dir.clone()));
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(
            values.provider.as_ref().map(|(v, _)| v.as_str()),
            Some("hosted"),
            "the new name must win"
        );
    }

    #[test]
    fn a_broken_file_cannot_stop_the_app() {
        let parsed = parse("=value\nkey\n\u{0}binary garbage\nREAL=1");
        assert_eq!(parsed, vec![("REAL".to_string(), "1".to_string())]);
    }

    #[test]
    fn keys_hint_without_leaking() {
        let h = hint("gsk_abcdefghijklmnop_9876");
        assert!(h.starts_with("gsk"), "{h}");
        assert!(h.ends_with("9876"), "{h}");
        assert!(!h.contains("abcdefg"), "middle must stay hidden: {h}");
        assert_eq!(hint("short"), "…");
    }

    #[test]
    fn first_file_wins_and_later_files_do_not_override() {
        let dir = std::env::temp_dir().join(format!("display-helper-env-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        std::fs::write(dir.join(".env"), "GROQ_API_KEY=from-config\n").unwrap();
        let (values, used) = load(Some(dir.clone()));
        assert_eq!(values.groq_key.as_ref().unwrap().0, "from-config");
        assert!(used.iter().any(|p| p.ends_with(".env")));

        // The hint points at the file it read, which is what settings shows.
        let from = &values.groq_key.as_ref().unwrap().1;
        assert!(from.source.ends_with(".env"));
        assert_eq!(from.variable, "GROQ_API_KEY");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quoting_is_only_stripped_when_matched() {
        assert_eq!(unquote("\"a\""), "a");
        assert_eq!(unquote("'a'"), "a");
        assert_eq!(unquote("\"a"), "\"a");
        assert_eq!(unquote("a\"b'"), "a\"b'");
    }

    #[test]
    fn each_provider_reads_its_own_key() {
        let mut values = EnvValues::default();
        values.groq_key = Some((
            "gsk_x".into(),
            FromEnv {
                variable: VAR_GROQ_KEY,
                source: PathBuf::from("/tmp/.env"),
            },
        ));
        assert!(values.key_for("groq").is_some());
        assert!(values.key_for("gemini").is_none());
    }
}

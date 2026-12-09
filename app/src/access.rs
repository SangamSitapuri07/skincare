//! Whether this install may ask a question, and how to sign in.
//!
//! The verdicts and the reasoning are unchanged from the webview version — this
//! is the same `gate` client called from a struct instead of a Tauri command.
//! The one difference is that the cached grant lives in the caller rather than
//! in Tauri's managed state, because there is no Tauri.
//!
//! ## The rule that matters
//!
//! A network failure is **not** a sign-out. If the server cannot be reached, the
//! token on disk is untouched and the last known grant is reused with a note
//! saying so. Only an explicit `Revoked` clears the session. Getting this wrong
//! is what produced the "signed out for no reason" popup that started this whole
//! piece of work.

use serde::Serialize;

use crate::gate;

/// What the panel knows about this install's access.
#[derive(Debug, Clone, Serialize)]
pub struct AccessView {
    pub signed_in: bool,
    pub allowed: bool,
    /// Machine-readable reason: `no-session`, `revoked`, `offline`, `exhausted`.
    ///
    /// Only the first two mean the sign-in card is the honest answer; `offline`
    /// means the session is probably still fine.
    pub reason: String,
    pub message: String,
    pub code: String,
    pub display_name: String,
    pub used_today: i64,
    pub token_limit: i64,
    pub remaining_tokens: i64,
    pub request_limit: i64,
    pub remaining_requests: i64,
    pub is_admin: bool,
}

impl AccessView {
    fn reason_of(reason: &gate::Denied) -> &'static str {
        match reason {
            gate::Denied::NoSession => "no-session",
            gate::Denied::Revoked => "revoked",
            gate::Denied::Offline(_) => "offline",
            gate::Denied::Exhausted => "exhausted",
        }
    }

    /// A verdict that comes from the last good answer rather than a fresh one.
    ///
    /// A brief network blip must not repaint the panel into the sign-in card:
    /// the token on disk is untouched, and nine times out of ten the next
    /// request works. The cached grant is reused and the message says the
    /// server could not be reached, which is a one-line hint rather than a
    /// demand to type a password again.
    fn stale(grant: &gate::Grant, why: &gate::Denied) -> Self {
        Self {
            signed_in: true,
            allowed: true,
            reason: "offline".into(),
            message: format!(
                "Cannot reach the server right now ({}). Using the last known limits.",
                why.message()
            ),
            code: grant.code.clone(),
            display_name: grant.display_name.clone(),
            used_today: grant.used_today,
            token_limit: grant.token_limit,
            remaining_tokens: grant.remaining_tokens,
            request_limit: grant.request_limit,
            remaining_requests: grant.remaining_requests,
            is_admin: grant.is_admin,
        }
    }

    fn denied(reason: &gate::Denied, signed_in: bool) -> Self {
        Self {
            signed_in,
            allowed: false,
            reason: Self::reason_of(reason).into(),
            message: reason.message(),
            code: String::new(),
            display_name: String::new(),
            used_today: 0,
            token_limit: 0,
            remaining_tokens: 0,
            request_limit: 0,
            remaining_requests: 0,
            is_admin: false,
        }
    }

    fn allowed(grant: &gate::Grant) -> Self {
        let can_ask = grant.can_ask();
        Self {
            signed_in: true,
            allowed: can_ask,
            reason: if can_ask {
                String::new()
            } else {
                "exhausted".into()
            },
            message: if can_ask {
                String::new()
            } else {
                gate::Denied::Exhausted.message()
            },
            code: grant.code.clone(),
            display_name: grant.display_name.clone(),
            used_today: grant.used_today,
            token_limit: grant.token_limit,
            remaining_tokens: grant.remaining_tokens,
            request_limit: grant.request_limit,
            remaining_requests: grant.remaining_requests,
            is_admin: grant.is_admin,
        }
    }

    /// True when the panel should show the sign-in card.
    ///
    /// Deliberately not `!allowed`: an offline read is not a reason to make
    /// somebody type their password again.
    pub fn wants_login(&self) -> bool {
        !self.allowed && self.reason != "offline"
    }

    /// The line under the sign-in fields, or empty when there is nothing to say.
    pub fn quota_line(&self) -> String {
        if self.signed_in && self.token_limit > 0 {
            format!(
                "Today: {} of {} tokens used.",
                self.used_today, self.token_limit
            )
        } else {
            String::new()
        }
    }
}

/// Where the last verdict is kept between calls.
///
/// A plain `Mutex<Option<..>>` rather than Tauri's managed state: the point of
/// this module is that it does not depend on a framework.
pub struct Cache(std::sync::Mutex<Option<gate::Grant>>);

impl Default for Cache {
    fn default() -> Self {
        Self(std::sync::Mutex::new(None))
    }
}

impl Cache {
    pub fn get(&self) -> Option<gate::Grant> {
        self.0.lock().ok().and_then(|slot| slot.clone())
    }

    fn set(&self, grant: Option<gate::Grant>) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = grant;
        }
    }
}

/// The endpoint this install talks to.
///
/// `.env` wins, then a baked-in value from the build, then the built-in default.
pub fn api_base(dir: &std::path::Path) -> String {
    let (env, _) = crate::envfile::load(Some(dir.to_path_buf()));
    if let Some((base, _)) = env.base_url.as_ref() {
        let base = base.trim();
        if !base.is_empty() {
            return base.to_string();
        }
    }
    gate::built_in_base().to_string()
}

/// Ask the server whether this install still has access.
///
/// A revoked install is signed out locally as well, so the next launch goes
/// straight to the sign-in card instead of retrying a token the server has
/// already dropped.
pub fn refresh(dir: &std::path::Path) -> AccessView {
    refresh_with(dir, &Cache::default())
}

/// The real implementation, with the cache supplied by the caller so the same
/// verdict is reused across calls within one run.
pub fn refresh_with(dir: &std::path::Path, cache: &Cache) -> AccessView {
    let Some(session) = gate::load(dir) else {
        cache.set(None);
        return AccessView::denied(&gate::Denied::NoSession, false);
    };

    if !gate::binding_ok(dir, &session.code) {
        gate::clear(dir);
        cache.set(None);
        return AccessView::denied(&gate::Denied::Revoked, false);
    }

    let base = api_base(dir);
    let token = session.token.clone();
    // `Denied` is `Send`, so the server's reason survives the thread hop without
    // being flattened into a string.
    let verdict = std::thread::scope(|scope| {
        scope
            .spawn(|| gate::check(&base, &token))
            .join()
            .unwrap_or_else(|_| Err(gate::Denied::Offline("the check crashed".into())))
    });

    match verdict {
        Ok(grant) => {
            cache.set(Some(grant.clone()));
            AccessView::allowed(&grant)
        }
        Err(gate::Denied::Revoked) => {
            gate::clear(dir);
            cache.set(None);
            AccessView::denied(&gate::Denied::Revoked, false)
        }
        Err(other) => match cache.get() {
            Some(grant) => AccessView::stale(&grant, &other),
            None => {
                // No previous verdict to fall back on. Someone who has never had
                // a successful check still learns why nothing works.
                cache.set(None);
                AccessView::denied(&other, true)
            }
        },
    }
}

/// The last verdict, without asking the server again.
pub fn cached_with(cache: &Cache) -> Option<AccessView> {
    cache.get().map(|grant| AccessView::allowed(&grant))
}

/// Sign in with a code and a password.
///
/// On success the token is written to `session.json` and the machine binding to
/// `gate.json`, then the new verdict is returned.
pub fn sign_in(
    dir: &std::path::Path,
    code: &str,
    password: &str,
    cache: &Cache,
) -> Result<AccessView, String> {
    let code = code.trim();
    if code.is_empty() || password.is_empty() {
        return Err("Enter both the code and the password.".into());
    }

    let device = format!("{} {}", std::env::consts::OS, gate::machine_id());
    let base = api_base(dir);
    let session = gate::sign_in(&base, code, password, &device)?;

    gate::bind(dir, &session.code)?;
    gate::save(dir, &session)?;

    Ok(refresh_with(dir, cache))
}

/// Forget this install locally. The server-side session stays until it expires
/// or the administrator drops it.
pub fn sign_out(dir: &std::path::Path, cache: &Cache) -> AccessView {
    gate::clear(dir);
    cache.set(None);
    AccessView::denied(&gate::Denied::NoSession, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant() -> gate::Grant {
        gate::Grant {
            code: "12345678".into(),
            display_name: "tester".into(),
            used_today: 10,
            token_limit: 100,
            remaining_tokens: 90,
            request_limit: 5,
            remaining_requests: 4,
            is_admin: false,
            expires_at: String::new(),
        }
    }

    /// The bug that started all of this: an offline read must not look like a
    /// sign-out, because the panel repaints itself into the login card.
    #[test]
    fn an_offline_verdict_does_not_ask_for_a_password() {
        let view = AccessView::stale(&grant(), &gate::Denied::Offline("timeout".into()));
        assert!(view.allowed, "the cached grant still stands");
        assert!(view.signed_in);
        assert!(!view.wants_login(), "offline is not a sign-out");
        assert_eq!(view.reason, "offline");
        assert!(view.message.contains("last known limits"), "{}", view.message);
    }

    #[test]
    fn a_revoke_does_ask_for_a_password() {
        let view = AccessView::denied(&gate::Denied::Revoked, false);
        assert!(!view.allowed);
        assert!(view.wants_login());
        assert_eq!(view.reason, "revoked");
    }

    #[test]
    fn a_missing_session_asks_for_a_password() {
        let view = AccessView::denied(&gate::Denied::NoSession, false);
        assert!(view.wants_login());
        assert_eq!(view.reason, "no-session");
    }

    /// An exhausted account is signed in and allowed to be told so; showing the
    /// login card would suggest a fresh password would help, and it would not.
    #[test]
    fn an_exhausted_account_is_signed_in_and_not_prompted() {
        let view = AccessView::denied(&gate::Denied::Exhausted, true);
        assert!(!view.allowed);
        assert!(view.signed_in);
        assert!(!view.wants_login(), "more quota is not more password");
        assert_eq!(view.reason, "exhausted");
    }

    #[test]
    fn the_quota_line_only_appears_with_a_limit() {
        let mut view = AccessView::allowed(&grant());
        assert!(view.quota_line().contains("10"), "{}", view.quota_line());
        view.token_limit = 0;
        assert!(view.quota_line().is_empty());
    }

    /// A cache that has never been written must not fabricate a grant.
    #[test]
    fn an_empty_cache_returns_nothing() {
        assert!(cached_with(&Cache::default()).is_none());
    }

    #[test]
    fn a_cache_round_trips_a_grant() {
        let cache = Cache::default();
        cache.set(Some(grant()));
        let view = cached_with(&cache).expect("the grant was just stored");
        assert_eq!(view.code, "12345678");
        assert!(view.allowed);
    }

    /// Signing in with an empty field is refused before any network call.
    #[test]
    fn signing_in_needs_both_fields() {
        let dir = std::path::Path::new("/nonexistent");
        let cache = Cache::default();
        assert!(sign_in(dir, "", "x", &cache).is_err());
        assert!(sign_in(dir, "12345678", "", &cache).is_err());
    }
}

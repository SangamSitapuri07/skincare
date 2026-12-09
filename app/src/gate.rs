//! Access control for a shared install.
//!
//! The app used to assume the person holding the `.exe` also held a provider
//! key. With one server-side key shared by everybody, that assumption flips:
//! use has to be *granted*, attributed, and revocable. This module is that
//! gate.
//!
//! Two files, both in the app config directory:
//!
//! * `session.json` — the 8-digit code, display name, and the bearer token the
//!   server handed out. The token is a session, not a credential the user
//!   invents: revoking it on the server ends the install on the next launch.
//! * `gate.json` — a hash of the code plus this machine's identity. Not a
//!   secret; it exists so a copied config directory cannot be pasted onto a
//!   second machine and used as if it were the first.
//!
//! Every entry point is checked before the panel is shown, and again before
//! each request, because a revocation that only takes effect on restart is a
//! revocation that arrives too late.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Duration;

/// Endpoint, in order of precedence:
///
/// 1. `PANEL_API_BASE` baked in at compile time (`src-tauri/build.rs`), so a
///    build handed to other people is already pointing at the right deployment
///    and cannot be redirected by editing a file on their machine,
/// 2. this constant.
///
/// A runtime override from `.env` still wins over both, because that is how
/// somebody developing the app points it at a scratch server.
pub const DEFAULT_API_BASE: &str = "https://auwcmcfsdacwallwmgfk.supabase.co/functions/v1/skincare";

/// What the app uses when nothing overrides it.
pub fn built_in_base() -> &'static str {
    // `option_env!` reads the build machine's environment at compile time, which
    // is exactly what the old `build.rs` did by re-exporting the value under a
    // second name. Without a `build.rs` there is no second name to use, so the
    // variable is read directly: `PANEL_API_BASE=... cargo build --release`.
    //
    // A runtime `.env` (see [`crate::access::api_base`]) still wins over this,
    // so a build is not stuck pointing at whatever was set when it was made.
    option_env!("PANEL_API_BASE").unwrap_or(DEFAULT_API_BASE)
}

/// A hung server must not hang the app: after this the launch proceeds as a
/// network failure, which the caller reports rather than ignores.
const TIMEOUT: Duration = Duration::from_secs(12);

/// What the panel needs to know about the current grant.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Grant {
    pub code: String,
    #[serde(default)]
    pub display_name: String,
    pub used_today: i64,
    pub token_limit: i64,
    pub remaining_tokens: i64,
    pub request_limit: i64,
    pub remaining_requests: i64,
    pub is_admin: bool,
}

impl Grant {
    /// True when the server says there is budget left for another question.
    ///
    /// Both counters matter: a request limit of zero is a valid setting and
    /// means "no requests", not "unlimited".
    pub fn can_ask(&self) -> bool {
        self.remaining_tokens > 0 && self.remaining_requests > 0
    }
}

/// Why a launch was refused, in terms the panel can print.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Denied {
    /// No session on this machine yet.
    NoSession,
    /// The server rejected the session: revoked, expired, or unknown.
    Revoked,
    /// The server is unreachable. Deliberately distinct from [`Denied::Revoked`]
    /// so a broken network does not look like the administrator cut them off.
    Offline(String),
    /// The grant has no budget left for today.
    Exhausted,
}

/// A timeout produced on another thread arrives as a `String`; it is a network
/// problem, not a revocation, so it lands in the same place as any other.
impl From<String> for Denied {
    fn from(why: String) -> Self {
        Denied::Offline(why)
    }
}

impl Denied {
    /// One line to put in front of a person.
    pub fn message(&self) -> String {
        match self {
            Denied::NoSession => "Sign in with the code and password you were given.".into(),
            Denied::Revoked => "Access revoked. This install no longer has permission.".into(),
            Denied::Offline(why) => format!("Cannot reach the server: {why}"),
            Denied::Exhausted => "Today's limit is used up. It resets at midnight UTC.".into(),
        }
    }
}

/// Stored between launches.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Session {
    pub code: String,
    #[serde(default)]
    pub display_name: String,
    pub token: String,
    #[serde(default)]
    pub expires_at: String,
}

/// The server's answer to `GET /me`, reduced to what the app uses.
#[derive(Debug, Deserialize)]
struct Me {
    code: String,
    #[serde(default, rename = "displayName")]
    display_name: Option<String>,
    #[serde(rename = "dailyTokenLimit")]
    daily_token_limit: i64,
    #[serde(rename = "dailyRequestLimit")]
    daily_request_limit: i64,
    #[serde(rename = "usedToday")]
    used_today: i64,
    #[serde(rename = "requestsToday")]
    requests_today: i64,
    #[serde(rename = "remainingTokens", default)]
    remaining_tokens: Option<i64>,
    #[serde(rename = "remainingRequests", default)]
    remaining_requests: Option<i64>,
    #[serde(rename = "isAdmin", default)]
    is_admin: bool,
}

#[derive(Debug, Deserialize)]
struct LoginReply {
    token: String,
    // The wire format is camelCase; without the rename this silently reads as
    // absent and the session looks like it never expires.
    #[serde(default, rename = "expiresAt")]
    expires_at: Option<String>,
    user: LoginUser,
}

#[derive(Debug, Deserialize)]
struct LoginUser {
    code: String,
    #[serde(default, rename = "displayName")]
    display_name: Option<String>,
}

/// The server may answer with either `{error: "..."}` or `{message: "..."}`;
/// both mean the same thing to the person reading it.
#[derive(Debug, Deserialize)]
struct Failure {
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    message: Option<String>,
}

fn failure(body: &str, status: u16) -> String {
    serde_json::from_str::<Failure>(body)
        .ok()
        .and_then(|f| f.error.or(f.message))
        .unwrap_or_else(|| format!("server said {status}"))
}

/// The endpoint, honouring `PANEL_API_BASE`, with no trailing slash.
pub fn api_base(override_url: Option<&str>) -> String {
    let raw = override_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(built_in_base);

    let mut out = raw.trim_end_matches('/').to_string();
    // A trailing slash on the value is the common hand-edit mistake; a stray
    // one in the path would turn `/login` into `//login` and some gateways
    // answer 404 to that.
    while out.ends_with('/') {
        out.pop();
    }
    out
}

/// The routes are reached by query string, so a gateway that does not forward
/// extra path segments cannot break the app.
pub fn route(base: &str, path: &str) -> String {
    format!("{base}/?r={path}")
}

fn client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .timeout(TIMEOUT)
        .build()
        .map_err(|e| format!("could not start http client: {e}"))
}

/// `POST /login`. The only call that turns what the user knows into a token.
pub fn sign_in(base: &str, code: &str, password: &str, device: &str) -> Result<Session, String> {
    let body = serde_json::json!({
        "code": code.trim(),
        "password": password,
        "device": device,
    });

    let reply = client()?
        .post(route(base, "login"))
        .json(&body)
        .send()
        .map_err(|e| format!("could not reach the server: {e}"))?;

    let status = reply.status();
    let text = reply.text().unwrap_or_default();
    if !status.is_success() {
        return Err(failure(&text, status.as_u16()));
    }

    let parsed: LoginReply =
        serde_json::from_str(&text).map_err(|_| "the server sent an unreadable reply".to_string())?;

    Ok(Session {
        code: parsed.user.code,
        display_name: parsed.user.display_name.unwrap_or_default(),
        token: parsed.token,
        expires_at: parsed.expires_at.unwrap_or_default(),
    })
}

/// `GET /me`. Called on every launch and before each question, so a revoke
/// lands within one use rather than one install.
pub fn check(base: &str, token: &str) -> Result<Grant, Denied> {
    let reply = client()
        .map_err(|e| Denied::Offline(e))?
        .get(route(base, "me"))
        .header("authorization", format!("Bearer {token}"))
        .send()
        .map_err(|e| Denied::Offline(e.to_string()))?;

    let status = reply.status();
    let text = reply.text().unwrap_or_default();

    if status.as_u16() == 401 || status.as_u16() == 403 {
        return Err(Denied::Revoked);
    }
    if !status.is_success() {
        return Err(Denied::Offline(failure(&text, status.as_u16())));
    }

    let me: Me = serde_json::from_str(&text).map_err(|_| Denied::Offline("unreadable reply".into()))?;

    let used_today = me.used_today.max(0);
    let tokens_left = me
        .remaining_tokens
        .unwrap_or_else(|| (me.daily_token_limit - used_today).max(0));
    let requests_left = me
        .remaining_requests
        .unwrap_or_else(|| (me.daily_request_limit - me.requests_today).max(0));

    let grant = Grant {
        code: me.code,
        display_name: me.display_name.unwrap_or_default(),
        used_today,
        token_limit: me.daily_token_limit,
        remaining_tokens: tokens_left.max(0),
        request_limit: me.daily_request_limit,
        remaining_requests: requests_left.max(0),
        is_admin: me.is_admin,
    };

    if !grant.can_ask() {
        return Err(Denied::Exhausted);
    }
    Ok(grant)
}

// ---------------------------------------------------------------------------
// on-disk state
// ---------------------------------------------------------------------------

fn read_json<T: for<'de> Deserialize<'de>>(path: &PathBuf) -> Option<T> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn write_json<T: Serialize>(path: &PathBuf, value: &T) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("could not make {}: {e}", parent.display()))?;
    }
    let body = serde_json::to_string_pretty(value).map_err(|e| format!("could not encode: {e}"))?;
    std::fs::write(path, body).map_err(|e| format!("could not write {}: {e}", path.display()))
}

fn session_path(dir: &PathBuf) -> PathBuf {
    dir.join("session.json")
}

fn gate_path(dir: &PathBuf) -> PathBuf {
    dir.join("gate.json")
}

pub fn load(dir: &PathBuf) -> Option<Session> {
    let session: Session = read_json(&session_path(dir))?;
    if session.token.trim().is_empty() {
        return None;
    }
    Some(session)
}

pub fn save(dir: &PathBuf, session: &Session) -> Result<(), String> {
    write_json(&session_path(dir), session)
}

pub fn clear(dir: &PathBuf) {
    let _ = std::fs::remove_file(session_path(dir));
}

/// Machine identity, so the stored grant can be tied to this machine only.
///
/// This is not a secret and it is not meant to stop a determined person with a
/// debugger: it stops the obvious case, which is copying the whole config
/// directory to a second laptop and handing it to somebody else. Anything that
/// claims more than this would be theatre.
pub fn machine_id() -> String {
    let mut parts: Vec<String> = Vec::new();

    if let Some(name) = hostname() {
        parts.push(name);
    }
    if let Some(name) = std::env::var_os("USERNAME").or_else(|| std::env::var_os("USER")) {
        parts.push(name.to_string_lossy().to_string());
    }
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        parts.push(home.to_string_lossy().to_string());
    }

    parts.push(std::env::consts::OS.to_string());

    // No hashing dependency here: this is a fingerprint, not a credential, and
    // the value only ever gets compared to itself.
    let joined = parts.join("|");
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in joined.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn hostname() -> Option<String> {
    std::env::var_os("COMPUTERNAME")
        .or_else(|| std::env::var_os("HOSTNAME"))
        .map(|v| v.to_string_lossy().to_string())
        .filter(|s| !s.trim().is_empty())
}

/// What `gate.json` remembers: which code was signed in here, and on which
/// machine. Written on a successful sign-in, checked on every launch.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Binding {
    pub code: String,
    pub machine: String,
}

pub fn bind(dir: &PathBuf, code: &str) -> Result<(), String> {
    write_json(
        &gate_path(dir),
        &Binding {
            code: code.to_string(),
            machine: machine_id(),
        },
    )
}

/// True when this machine is the one that signed in.
///
/// A missing file counts as bound: installs made before this check existed
/// should keep working rather than be told they are on the wrong machine.
pub fn binding_ok(dir: &PathBuf, code: &str) -> bool {
    match read_json::<Binding>(&gate_path(dir)) {
        None => true,
        Some(binding) => binding.machine == machine_id() && (binding.code == code || binding.code.is_empty()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Denied` crosses a thread boundary in `refresh_access`; this fails to
    /// compile the day somebody adds a `Rc` or a borrow to it.
    fn _denied_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<Denied>();
        assert_send::<Grant>();
        assert_send::<Session>();
    }

    #[test]
    fn the_default_base_has_no_trailing_slash() {
        let base = api_base(None);
        assert_eq!(base, built_in_base());
        assert!(!base.ends_with('/'));
    }

    /// A build with no baked endpoint still has one, and a baked one still gets
    /// its trailing slashes trimmed by the same code path.
    #[test]
    fn a_baked_endpoint_is_used_when_there_is_no_override() {
        assert!(!built_in_base().is_empty());
        assert_eq!(api_base(Some(built_in_base())), api_base(None));
    }

    #[test]
    fn an_override_with_slashes_is_cleaned_up() {
        assert_eq!(api_base(Some("https://example.test/v1///")), "https://example.test/v1");
        assert_eq!(api_base(Some("  https://example.test/v1/  ")), "https://example.test/v1");
    }

    /// An empty override is the same as no override: a blank `PANEL_API_BASE`
    /// in `.env` must not produce a request to `/?r=me`.
    #[test]
    fn a_blank_override_falls_back_to_the_default() {
        assert_eq!(api_base(Some("   ")), DEFAULT_API_BASE);
        assert_eq!(api_base(Some("")), DEFAULT_API_BASE);
    }

    #[test]
    fn routes_use_the_query_form() {
        assert_eq!(route("https://x.test/f", "me"), "https://x.test/f/?r=me");
        assert_eq!(route("https://x.test/f", "login"), "https://x.test/f/?r=login");
    }

    /// Zero budget in either dimension means "cannot ask", even though the
    /// other one may be large.
    #[test]
    fn budget_needs_both_counters() {
        let mut grant = Grant {
            remaining_tokens: 10,
            remaining_requests: 1,
            ..Grant::default()
        };
        assert!(grant.can_ask());

        grant.remaining_requests = 0;
        assert!(!grant.can_ask(), "an exhausted request budget is still exhausted");

        grant.remaining_requests = 5;
        grant.remaining_tokens = 0;
        assert!(!grant.can_ask(), "an exhausted token budget is still exhausted");
    }

    #[test]
    fn a_timeout_reads_as_a_network_problem() {
        let denied = Denied::from("the server did not answer in time".to_string());
        assert!(matches!(denied, Denied::Offline(_)));
        assert!(denied.message().contains("did not answer"));
    }

    #[test]
    fn a_revoke_is_not_reported_as_a_network_problem() {
        assert_ne!(Denied::Revoked.message(), Denied::Offline("timeout".into()).message());
        assert!(Denied::Revoked.message().contains("revoked"));
    }

    #[test]
    fn the_machine_id_is_stable_within_a_run_and_hex() {
        let first = machine_id();
        let second = machine_id();
        assert_eq!(first, second);
        assert_eq!(first.len(), 16);
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn a_missing_binding_is_treated_as_bound() {
        let dir = std::env::temp_dir().join("display-helper-gate-missing-binding");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(binding_ok(&dir, "12345678"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_binding_from_another_machine_is_refused() {
        let dir = std::env::temp_dir().join("display-helper-gate-other-machine");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        write_json(
            &gate_path(&dir),
            &Binding {
                code: "12345678".into(),
                machine: "0000000000000000".into(),
            },
        )
        .unwrap();

        assert!(!binding_ok(&dir, "12345678"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_session_round_trips_and_can_be_cleared() {
        let dir = std::env::temp_dir().join("display-helper-gate-session");
        let _ = std::fs::remove_dir_all(&dir);

        save(
            &dir,
            &Session {
                code: "12345678".into(),
                display_name: "tester".into(),
                token: "sk_test".into(),
                expires_at: "2030-01-01T00:00:00Z".into(),
            },
        )
        .unwrap();

        let loaded = load(&dir).expect("session must load");
        assert_eq!(loaded.code, "12345678");
        assert_eq!(loaded.token, "sk_test");

        clear(&dir);
        assert!(load(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A session file with an empty token is the same as no session: this is
    /// what a half-written file or a hand-edited one looks like.
    #[test]
    fn an_empty_token_does_not_count_as_signed_in() {
        let dir = std::env::temp_dir().join("display-helper-gate-empty-token");
        let _ = std::fs::remove_dir_all(&dir);
        save(
            &dir,
            &Session {
                code: "12345678".into(),
                display_name: String::new(),
                token: "   ".into(),
                expires_at: String::new(),
            },
        )
        .unwrap();
        assert!(load(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The server sends camelCase; a rename slip here would silently zero the
    /// limits and lock everyone out, so pin the mapping.
    #[test]
    fn the_me_payload_maps_to_a_grant() {
        let json = r#"{
            "code": "12345678",
            "displayName": "Sangam",
            "dailyTokenLimit": 20000,
            "dailyRequestLimit": 50,
            "usedToday": 1500,
            "requestsToday": 3,
            "remainingTokens": 18500,
            "remainingRequests": 47,
            "isAdmin": false
        }"#;
        let me: Me = serde_json::from_str(json).unwrap();
        assert_eq!(me.code, "12345678");
        assert_eq!(me.daily_token_limit, 20000);
        assert_eq!(me.remaining_tokens, Some(18500));
        assert_eq!(me.is_admin, false);
    }
}

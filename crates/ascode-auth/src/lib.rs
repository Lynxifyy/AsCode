//! GitHub sign-in for AsCode.
//!
//! Two flows, because a phone and a desktop fail in different places:
//!
//! * **Loopback** (desktop): the app listens on `127.0.0.1:53682`, opens the
//!   browser, and receives `?code=` on `/callback`. This is the URL an OAuth
//!   app or GitHub App has to list as its callback.
//! * **Device** (phone): GitHub shows a short code, the user types it into any
//!   browser, and the app polls for the token. No listener, no port, works
//!   behind carriers and without a browser handle.
//!
//! The token is written to `<config>/auth.json` with 0600 permissions. Nothing
//! here talks to git; `ascode-scm` reads the token to authenticate pushes.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// The AsCode GitHub app, so sign-in works without any setup.
///
/// A client id is public: it only identifies the app in the authorize request.
/// The matching secret is deliberately *not* in the repository (this binary is
/// public); the web/loopback flow reads it from `ASCODE_GITHUB_CLIENT_SECRET` or
/// from `github.clientSecret` in the user's settings. The device flow needs no
/// secret at all, which is why it is the default on both desktop and Android.
pub const DEFAULT_CLIENT_ID: &str = "Iv23liwSy0JaTW7im8Aw";

/// Port the loopback flow listens on. Fixed so the redirect URL can be
/// registered once in the GitHub app settings.
pub const REDIRECT_PORT: u16 = 53682;

/// The callback URL to paste into the GitHub OAuth app / GitHub App.
pub fn redirect_url() -> String {
    format!("http://127.0.0.1:{REDIRECT_PORT}/callback")
}

/// Scopes the workbench asks for: push, pull, and read the profile.
pub const SCOPES: &[&str] = &["repo", "read:user", "user:email", "workflow"];

#[derive(Debug)]
pub enum AuthError {
    /// The user closed the browser tab and the device code ran out.
    Expired,
    /// GitHub said no (`bad_verification_code`, `incorrect_client_credentials`…).
    Denied(String),
    /// No network, DNS failure, TLS failure.
    Network(String),
    /// The local listener could not start.
    Bind(String),
    /// A response that did not look like what GitHub documents.
    Protocol(String),
    Io(std::io::Error),
}

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AuthError::Expired => write!(f, "the sign-in code expired"),
            AuthError::Denied(reason) => write!(f, "GitHub refused the sign-in: {reason}"),
            AuthError::Network(reason) => write!(f, "network error: {reason}"),
            AuthError::Bind(reason) => write!(f, "could not listen on port: {reason}"),
            AuthError::Protocol(reason) => write!(f, "unexpected response: {reason}"),
            AuthError::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for AuthError {}

impl From<std::io::Error> for AuthError {
    fn from(error: std::io::Error) -> Self {
        AuthError::Io(error)
    }
}

/// A signed-in GitHub account, as the UI shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub login: String,
    pub name: Option<String>,
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    /// The profile blurb, shown on the account page.
    #[serde(default)]
    pub bio: Option<String>,
    /// Public repository count, as GitHub reports it.
    #[serde(default)]
    pub public_repos: Option<u32>,
    #[serde(default)]
    pub followers: Option<u32>,
    /// `https://github.com/<login>`, opened from the account page.
    #[serde(default)]
    pub html_url: Option<String>,
    /// Company / location line, when the profile has one.
    #[serde(default)]
    pub company: Option<String>,
}

/// What the device flow hands back before the user has typed the code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub interval: u64,
    pub expires_in: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credential {
    pub token: String,
    pub account: Account,
    /// `device` or `loopback` or `token`, for the Accounts menu.
    #[serde(default)]
    pub method: String,
}

/// Where credentials live. One file, owner-only, replaced atomically.
#[derive(Debug, Clone)]
pub struct TokenStore {
    path: PathBuf,
}

impl TokenStore {
    pub fn new(config_dir: impl AsRef<Path>) -> Self {
        TokenStore {
            path: config_dir.as_ref().join("auth.json"),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Option<Credential> {
        let text = std::fs::read_to_string(&self.path).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn save(&self, credential: &Credential) -> std::io::Result<()> {
        let text = serde_json::to_string_pretty(credential).map_err(std::io::Error::other)?;
        ascode_write_atomic(&self.path, text.as_bytes())?;
        restrict_permissions(&self.path)?;
        Ok(())
    }

    pub fn clear(&self) -> std::io::Result<()> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}

fn ascode_write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("tmp");
    std::fs::write(&temporary, bytes)?;
    std::fs::rename(&temporary, path)
}

#[cfg(unix)]
fn restrict_permissions(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// The authorize URL the browser is sent to in the loopback flow.
pub fn authorize_url(client_id: &str, state: &str) -> String {
    format!(
        "https://github.com/login/oauth/authorize?client_id={client_id}&redirect_uri={}&scope={}&state={state}",
        urlencode(&redirect_url()),
        urlencode(&SCOPES.join(" "))
    )
}

/// Extract `code` and `state` from a callback query string.
pub fn parse_callback(query: &str) -> (Option<String>, Option<String>, Option<String>) {
    let mut code = None;
    let mut state = None;
    let mut error = None;
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = urldecode(value);
        match key {
            "code" => code = Some(value),
            "state" => state = Some(value),
            "error" | "error_description" => error = Some(value),
            _ => {}
        }
    }
    (code, state, error)
}

fn urlencode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

fn urldecode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(20))
        .user_agent("AsCode/0.3 (+https://github.com/Lynxifyy/AsCode)")
        .build()
}

fn post_form(url: &str, fields: &[(&str, &str)]) -> Result<serde_json::Value, AuthError> {
    let body = fields
        .iter()
        .map(|(key, value)| format!("{}={}", urlencode(key), urlencode(value)))
        .collect::<Vec<_>>()
        .join("&");
    let response = agent()
        .post(url)
        .set("Accept", "application/json")
        .set("Content-Type", "application/x-www-form-urlencoded")
        .send_string(&body)
        .map_err(|error| AuthError::Network(error.to_string()))?;
    response
        .into_json::<serde_json::Value>()
        .map_err(|error| AuthError::Protocol(error.to_string()))
}

fn get_json(url: &str, token: &str) -> Result<serde_json::Value, AuthError> {
    let response = agent()
        .get(url)
        .set("Accept", "application/vnd.github+json")
        .set("Authorization", &format!("Bearer {token}"))
        .call()
        .map_err(|error| AuthError::Network(error.to_string()))?;
    response
        .into_json::<serde_json::Value>()
        .map_err(|error| AuthError::Protocol(error.to_string()))
}

/// Step one of the device flow: ask GitHub for a code to show the user.
pub fn device_code(client_id: &str) -> Result<DeviceCode, AuthError> {
    let json = post_form(
        "https://github.com/login/device/code",
        &[("client_id", client_id), ("scope", &SCOPES.join(" "))],
    )?;
    let device_code = json
        .get("device_code")
        .and_then(|value| value.as_str())
        .ok_or_else(|| AuthError::Protocol(json.to_string()))?;
    Ok(DeviceCode {
        device_code: device_code.to_string(),
        user_code: json
            .get("user_code")
            .and_then(|value| value.as_str())
            .unwrap_or("----")
            .to_string(),
        verification_uri: json
            .get("verification_uri")
            .and_then(|value| value.as_str())
            .unwrap_or("https://github.com/login/device")
            .to_string(),
        interval: json
            .get("interval")
            .and_then(|value| value.as_u64())
            .unwrap_or(5),
        expires_in: json
            .get("expires_in")
            .and_then(|value| value.as_u64())
            .unwrap_or(900),
    })
}

/// Step two: poll until the user finishes in the browser.
pub fn poll_device_token(client_id: &str, code: &DeviceCode) -> Result<String, AuthError> {
    let deadline = std::time::Instant::now() + Duration::from_secs(code.expires_in.max(30));
    loop {
        if std::time::Instant::now() > deadline {
            return Err(AuthError::Expired);
        }
        std::thread::sleep(Duration::from_secs(code.interval.max(5)));
        let json = post_form(
            "https://github.com/login/oauth/access_token",
            &[
                ("client_id", client_id),
                ("device_code", &code.device_code),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ],
        )?;
        if let Some(token) = json.get("access_token").and_then(|value| value.as_str()) {
            return Ok(token.to_string());
        }
        match json.get("error").and_then(|value| value.as_str()) {
            Some("authorization_pending") => continue,
            Some("slow_down") => {
                std::thread::sleep(Duration::from_secs(5));
                continue;
            }
            Some("expired_token") => return Err(AuthError::Expired),
            Some(other) => return Err(AuthError::Denied(other.to_string())),
            None => return Err(AuthError::Protocol(json.to_string())),
        }
    }
}

/// One blocking run of the loopback flow.
///
/// Returns as soon as the browser hits `/callback`. `on_url` gets the authorize
/// URL so the caller can open a browser (or print it on Android).
pub fn loopback_flow(
    client_id: &str,
    client_secret: Option<&str>,
    on_url: impl FnOnce(&str),
) -> Result<String, AuthError> {
    let listener = TcpListener::bind(("127.0.0.1", REDIRECT_PORT))
        .map_err(|error| AuthError::Bind(error.to_string()))?;
    let state = format!(
        "{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let url = authorize_url(client_id, &state);
    on_url(&url);

    listener.set_nonblocking(false).ok();
    let (mut stream, _) = listener
        .accept()
        .map_err(|error| AuthError::Network(error.to_string()))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    // Drain the headers so the browser gets a clean response.
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header == "\r\n" {
            break;
        }
    }
    let query = request_line
        .split_whitespace()
        .nth(1)
        .and_then(|target| target.split_once('?'))
        .map(|(_, query)| query.to_string())
        .unwrap_or_default();
    let (code, returned_state, error) = parse_callback(&query);

    let (title, body) = if let Some(error) = &error {
        ("Sign-in cancelled", format!("GitHub said: {error}"))
    } else if code.is_some() && returned_state.as_deref() == Some(state.as_str()) {
        (
            "AsCode is signed in",
            "You can close this tab and return to the editor.".to_string(),
        )
    } else {
        (
            "Sign-in failed",
            "The callback did not carry a valid code.".to_string(),
        )
    };
    let page = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>{title}</title>\
         <body style=\"font-family:system-ui;background:#1e1e1e;color:#ddd;display:grid;\
         place-items:center;height:100vh;margin:0\"><div style=\"text-align:center\">\
         <h1 style=\"font-weight:600\">{title}</h1><p>{body}</p></div>"
    );
    let _ = stream.write_all(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
            page.len()
        )
        .as_bytes(),
    );
    let _ = stream.flush();

    let code = code.ok_or_else(|| AuthError::Denied(error.unwrap_or_else(|| "no code".into())))?;
    exchange_code(client_id, client_secret, &code)
}

fn exchange_code(
    client_id: &str,
    client_secret: Option<&str>,
    code: &str,
) -> Result<String, AuthError> {
    let mut fields = vec![("client_id", client_id), ("code", code)];
    if let Some(secret) = client_secret {
        fields.push(("client_secret", secret));
    }
    let json = post_form("https://github.com/login/oauth/access_token", &fields)?;
    if let Some(token) = json.get("access_token").and_then(|value| value.as_str()) {
        return Ok(token.to_string());
    }
    Err(AuthError::Denied(
        json.get("error")
            .and_then(|value| value.as_str())
            .unwrap_or("no access_token")
            .to_string(),
    ))
}

/// Read the profile behind a token. Also proves the token still works.
pub fn fetch_account(token: &str) -> Result<Account, AuthError> {
    let json = get_json("https://api.github.com/user", token)?;
    let login = json
        .get("login")
        .and_then(|value| value.as_str())
        .ok_or_else(|| AuthError::Protocol("no login in /user".into()))?;
    let scopes = header_scopes(token);
    Ok(Account {
        login: login.to_string(),
        name: json
            .get("name")
            .and_then(|value| value.as_str())
            .map(str::to_string),
        avatar_url: json
            .get("avatar_url")
            .and_then(|value| value.as_str())
            .map(str::to_string),
        scopes,
        bio: json
            .get("bio")
            .and_then(|value| value.as_str())
            .map(str::to_string),
        public_repos: json
            .get("public_repos")
            .and_then(|value| value.as_u64())
            .map(|value| value as u32),
        followers: json
            .get("followers")
            .and_then(|value| value.as_u64())
            .map(|value| value as u32),
        html_url: json
            .get("html_url")
            .and_then(|value| value.as_str())
            .map(str::to_string),
        company: json
            .get("company")
            .and_then(|value| value.as_str())
            .map(str::to_string),
    })
}

/// Re-read the profile for a stored credential, keeping its token and method.
///
/// The token store may predate a field, and GitHub changes a profile whenever
/// the user does, so the account page refreshes it on demand.
pub fn refresh_account(
    store: &TokenStore,
    credential: &Credential,
) -> Result<Credential, AuthError> {
    let account = fetch_account(&credential.token)?;
    let refreshed = Credential {
        token: credential.token.clone(),
        account,
        method: credential.method.clone(),
    };
    store.save(&refreshed).map_err(AuthError::Io)?;
    Ok(refreshed)
}

/// Download a URL (the avatar) into memory. Unauthenticated on purpose: the
/// avatar CDN does not accept tokens, and the image is public.
pub fn fetch_bytes(url: &str) -> Result<Vec<u8>, AuthError> {
    let response = agent()
        .get(url)
        .call()
        .map_err(|error| AuthError::Network(error.to_string()))?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .read_to_end(&mut bytes)
        .map_err(AuthError::Io)?;
    Ok(bytes)
}

/// GitHub reports granted scopes in a response header; the JSON body does not
/// carry them, so a cheap authenticated HEAD is the documented way to read it.
fn header_scopes(token: &str) -> Vec<String> {
    let Ok(response) = agent()
        .head("https://api.github.com/user")
        .set("Authorization", &format!("Bearer {token}"))
        .call()
    else {
        return Vec::new();
    };
    response
        .header("x-oauth-scopes")
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|scope| !scope.is_empty())
        .map(str::to_string)
        .collect()
}

/// Finish a sign-in: turn a token into a stored credential.
pub fn sign_in_with_token(
    store: &TokenStore,
    token: &str,
    method: &str,
) -> Result<Credential, AuthError> {
    let account = fetch_account(token)?;
    let credential = Credential {
        token: token.to_string(),
        account,
        method: method.to_string(),
    };
    store.save(&credential).map_err(AuthError::Io)?;
    Ok(credential)
}

/// Open `url` in the system browser.
///
/// Android is handled by the workbench (`android_intent::open_url`): `am start`
/// needs the shell user, so an app uid cannot use it.
pub fn open_browser(url: &str) -> bool {
    if cfg!(target_os = "android") {
        return false;
    }
    let (program, args): (&str, Vec<&str>) = if cfg!(target_os = "macos") {
        ("open", vec![url])
    } else {
        ("xdg-open", vec![url])
    };
    std::process::Command::new(program)
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .is_ok()
}

/// Environment variable that can supply a client id without shipping one in
/// the binary; the setup dialog tells the user to create their own app.
pub const CLIENT_ID_ENV: &str = "ASCODE_GITHUB_CLIENT_ID";

/// Environment variable for the client secret, for the loopback flow.
pub const CLIENT_SECRET_ENV: &str = "ASCODE_GITHUB_CLIENT_SECRET";

/// Secret baked in at build time, when CI has one.
///
/// Release builds read `ASCODE_GITHUB_CLIENT_SECRET` from the repository
/// secrets, so a shipped binary can run the browser flow while the repository
/// itself holds no secret. A local build has `None` here and falls back to the
/// environment or to settings.
pub const BUILD_CLIENT_SECRET: Option<&str> = option_env!("ASCODE_GITHUB_CLIENT_SECRET");

/// The client id to use: environment first, then settings, then the built-in app.
pub fn client_id(settings_value: Option<&str>) -> Option<String> {
    std::env::var(CLIENT_ID_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            settings_value
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        })
        .or_else(|| Some(DEFAULT_CLIENT_ID.to_string()))
}

/// The client secret for the loopback flow, or `None` when it is not configured.
///
/// Order: the value baked in at build time, then the environment, then settings.
pub fn client_secret(settings_value: Option<&str>) -> Option<String> {
    if let Some(secret) = BUILD_CLIENT_SECRET.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(secret.to_string());
    }
    std::env::var(CLIENT_SECRET_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            settings_value
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        })
}

/// The git remote URL with a token in it, for push/pull over HTTPS.
pub fn authenticated_remote(url: &str, token: &str) -> String {
    let Some(rest) = url.strip_prefix("https://") else {
        return url.to_string();
    };
    let host_start = rest.find('/').unwrap_or(rest.len());
    let (host, path) = rest.split_at(host_start);
    if host.contains('@') {
        return url.to_string();
    }
    format!("https://x-access-token:{token}@{host}{path}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirect_url_is_stable() {
        assert_eq!(redirect_url(), "http://127.0.0.1:53682/callback");
    }

    #[test]
    fn authorize_url_encodes_scopes_and_state() {
        let url = authorize_url("abc123", "xyz");
        assert!(url.starts_with("https://github.com/login/oauth/authorize?client_id=abc123"));
        assert!(url.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A53682%2Fcallback"));
        assert!(url.contains("scope=repo+read%3Auser"));
        assert!(url.ends_with("state=xyz"));
    }

    #[test]
    fn callback_query_is_parsed() {
        let (code, state, error) = parse_callback("code=deadbeef&state=abc");
        assert_eq!(code.as_deref(), Some("deadbeef"));
        assert_eq!(state.as_deref(), Some("abc"));
        assert!(error.is_none());

        let (code, _, error) = parse_callback("error=access_denied&error_description=no");
        assert!(code.is_none());
        assert_eq!(error.as_deref(), Some("no"));
    }

    #[test]
    fn token_store_round_trips_and_clears() {
        let dir = std::env::temp_dir().join(format!("ascode-auth-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = TokenStore::new(&dir);
        assert!(store.load().is_none());

        let credential = Credential {
            token: "gho_test".into(),
            account: Account {
                login: "octocat".into(),
                name: Some("The Octocat".into()),
                avatar_url: None,
                scopes: vec!["repo".into()],
                bio: None,
                public_repos: None,
                followers: None,
                html_url: None,
                company: None,
            },
            method: "device".into(),
        };
        store.save(&credential).unwrap();
        assert_eq!(store.load().as_ref(), Some(&credential));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(store.path())
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        store.clear().unwrap();
        assert!(store.load().is_none());
        store.clear().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profile_fields_survive_the_token_store() {
        let dir = std::env::temp_dir().join(format!("ascode-auth-profile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = TokenStore::new(&dir);
        let credential = Credential {
            token: "gho_test".into(),
            account: Account {
                login: "octocat".into(),
                name: Some("The Octocat".into()),
                avatar_url: Some("https://avatars.githubusercontent.com/u/583231".into()),
                scopes: vec!["repo".into(), "read:user".into()],
                bio: Some("Mascot".into()),
                public_repos: Some(8),
                followers: Some(14000),
                html_url: Some("https://github.com/octocat".into()),
                company: Some("GitHub".into()),
            },
            method: "device".into(),
        };
        store.save(&credential).unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(loaded.account.public_repos, Some(8));
        assert_eq!(loaded.account.bio.as_deref(), Some("Mascot"));
        assert_eq!(loaded.method, "device");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_credentials_without_a_profile_still_load() {
        let json = r#"{"token":"t","account":{"login":"a","name":null,"avatar_url":null,"scopes":[]},"method":"device"}"#;
        let credential: Credential = serde_json::from_str(json).unwrap();
        assert_eq!(credential.account.login, "a");
        assert_eq!(credential.account.public_repos, None);
    }

    #[test]
    fn remote_urls_get_a_token() {
        assert_eq!(
            authenticated_remote("https://github.com/o/r.git", "t0k"),
            "https://x-access-token:t0k@github.com/o/r.git"
        );
        assert_eq!(
            authenticated_remote("git@github.com:o/r.git", "t0k"),
            "git@github.com:o/r.git"
        );
        assert_eq!(
            authenticated_remote("https://user@github.com/o/r", "t0k"),
            "https://user@github.com/o/r"
        );
    }

    #[test]
    fn client_id_prefers_the_environment() {
        std::env::set_var(CLIENT_ID_ENV, "from-env");
        assert_eq!(
            client_id(Some("from-settings")).as_deref(),
            Some("from-env")
        );
        std::env::remove_var(CLIENT_ID_ENV);
        assert_eq!(
            client_id(Some(" from-settings ")).as_deref(),
            Some("from-settings")
        );
        // No settings value falls back to the app AsCode ships with.
        assert_eq!(client_id(Some("  ")).as_deref(), Some(DEFAULT_CLIENT_ID));
    }

    /// Talks to GitHub, so it is opt-in: `cargo test -p ascode-auth -- --ignored`.
    #[test]
    #[ignore = "needs network access"]
    fn the_device_flow_starts_against_github() {
        let code = device_code(DEFAULT_CLIENT_ID).expect("GitHub should hand out a device code");
        assert_eq!(code.user_code.len(), 9, "codes look like 1234-ABCD");
        assert!(code
            .verification_uri
            .starts_with("https://github.com/login/device"));
        assert!(code.interval >= 5);
        assert!(code.expires_in > 60);
    }

    /// Proves the pasted-token path: `GITHUB_TOKEN=… cargo test -p ascode-auth -- --ignored`.
    #[test]
    #[ignore = "needs a token in GITHUB_TOKEN"]
    fn a_personal_access_token_resolves_to_an_account() {
        let Ok(token) = std::env::var("GITHUB_TOKEN") else {
            panic!("set GITHUB_TOKEN to run this");
        };
        let account = fetch_account(&token).expect("the token should resolve");
        assert!(!account.login.is_empty());
    }

    #[test]
    fn client_secret_is_optional_and_prefers_the_environment() {
        if BUILD_CLIENT_SECRET.is_some() {
            // Release builds bake one in; the precedence is covered by CI.
            return;
        }
        assert_eq!(client_secret(None), None);
        assert_eq!(client_secret(Some(" ")), None);
        assert_eq!(client_secret(Some(" s3cret ")).as_deref(), Some("s3cret"));
        std::env::set_var(CLIENT_SECRET_ENV, "from-env");
        assert_eq!(client_secret(Some("s3cret")).as_deref(), Some("from-env"));
        std::env::remove_var(CLIENT_SECRET_ENV);
    }
}

//! Browser access for the local edition: token sign-in, cookie sessions with CSRF
//! protection, and the built web app served with its content security policy.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use rand::RngCore;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use tower_http::services::{ServeDir, ServeFile};
use uggla_core::Edition;

use crate::api::{AuthPrincipal, AuthVerifier};
use crate::credentials::{CredentialError, CredentialStore};

const COOKIE: &str = "uggla_session";
const SESSION_HOURS: i64 = 12;
/// Wrong passwords, tokens or setup attempts one client may make before it has to wait.
const CLIENT_FAILURES: u32 = 5;
const CLIENT_LOCKOUT: std::time::Duration = std::time::Duration::from_secs(60);
/// Clients remembered at once; the oldest unlocked ones are forgotten first.
const CLIENTS_TRACKED: usize = 4096;
const TOO_MANY: &str = "Too many attempts. Wait a minute and try again.";

struct Session {
    token: String,
    csrf: String,
    expires: DateTime<Utc>,
    /// Signed in with the owner's name and password rather than the install token.
    via_password: bool,
}

/// Username and password sign-in: the saved credentials, and the token a session of this
/// kind uses with the API.
pub struct PasswordSignIn {
    pub store: Arc<CredentialStore>,
    pub bearer: String,
    /// Made at start when there is no account and no install token, and printed in the
    /// terminal, so the first account can still only be made by whoever runs the server.
    pub setup_token: Option<String>,
}

/// Failed sign-in attempts per client address.
#[derive(Default)]
struct Attempts {
    clients: HashMap<IpAddr, (u32, Option<Instant>)>,
}

impl Attempts {
    fn blocked(&mut self, ip: IpAddr) -> bool {
        match self.clients.get(&ip) {
            Some((_, Some(until))) if Instant::now() < *until => true,
            Some((_, Some(_))) => {
                self.clients.remove(&ip);
                false
            }
            _ => false,
        }
    }

    fn failed(&mut self, ip: IpAddr) {
        if self.clients.len() >= CLIENTS_TRACKED && !self.clients.contains_key(&ip) {
            let now = Instant::now();
            self.clients
                .retain(|_, (_, until)| until.is_some_and(|until| now < until));
        }
        let entry = self.clients.entry(ip).or_insert((0, None));
        entry.0 += 1;
        if entry.0 >= CLIENT_FAILURES {
            entry.1 = Some(Instant::now() + CLIENT_LOCKOUT);
        }
    }

    fn succeeded(&mut self, ip: IpAddr) {
        self.clients.remove(&ip);
    }
}

/// Where the server listens, as the sign-in page shows it.
#[derive(Clone)]
struct Listening {
    addr: String,
    /// Reachable from other devices, not only this computer.
    exposed: bool,
}

/// What stands between the browser and this server.
#[derive(Clone, Default)]
struct Proxy {
    /// Sessions only travel over TLS. The server itself speaks plain HTTP, so it cannot tell.
    secure_cookie: bool,
    /// Proxies whose `X-Forwarded-For` is believed. Anyone else could write what they like there
    /// to get around the limit on wrong passwords.
    trusted: Vec<IpAddr>,
}

impl Proxy {
    fn from_env() -> Self {
        let var = |name| std::env::var(name).unwrap_or_default();
        Self::from_settings(&var("UGGLA_SECURE_COOKIE"), &var("UGGLA_TRUSTED_PROXY"))
    }

    fn from_settings(secure: &str, trusted: &str) -> Self {
        let trusted = trusted
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .filter_map(|s| match s.parse::<IpAddr>() {
                Ok(ip) => Some(ip.to_canonical()),
                Err(_) => {
                    tracing::warn!(value = %s, "UGGLA_TRUSTED_PROXY takes IP addresses; ignored");
                    None
                }
            })
            .collect();
        Self {
            secure_cookie: matches!(
                secure.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            ),
            trusted,
        }
    }

    /// Who sent the request: the peer, or, when that is a trusted proxy, the last address in
    /// `X-Forwarded-For` that is not one. Earlier ones are whatever the client wrote.
    fn client(&self, peer: IpAddr, headers: &HeaderMap) -> IpAddr {
        let peer = peer.to_canonical();
        if !self.trusted.contains(&peer) {
            return peer;
        }
        headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .map(|v| v.trim().parse::<IpAddr>().map(|ip| ip.to_canonical()))
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .find(|ip| !ip.as_ref().is_ok_and(|ip| self.trusted.contains(ip)))
            .and_then(Result::ok)
            .unwrap_or(peer)
    }

    fn cookie(&self, value: &str, max_age: i64) -> String {
        let secure = if self.secure_cookie { "; Secure" } else { "" };
        format!("{COOKIE}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}{secure}")
    }
}

#[derive(Clone)]
struct WebState {
    proxy: Arc<Proxy>,
    auth: Arc<dyn AuthVerifier>,
    edition: Edition,
    sessions: Arc<Mutex<HashMap<[u8; 32], Session>>>,
    password: Option<Arc<PasswordSignIn>>,
    attempts: Arc<Mutex<Attempts>>,
    listening: Listening,
}

fn random_hex() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn session_key(headers: &HeaderMap) -> Option<[u8; 32]> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    let value = raw.split(';').find_map(|part| {
        let (name, value) = part.trim().split_once('=')?;
        (name == COOKIE).then_some(value)
    })?;
    Some(Sha256::digest(value.as_bytes()).into())
}

async fn display_name(state: &WebState, session: Option<&Session>) -> String {
    match (&state.password, session) {
        (Some(pw), Some(s)) if s.via_password => pw.store.username().await,
        _ => "Owner".into(),
    }
}

async fn session_json(
    state: &WebState,
    found: Option<(&AuthPrincipal, &Session)>,
) -> serde_json::Value {
    let name = display_name(state, found.map(|(_, s)| s)).await;
    let account_exists = match &state.password {
        Some(pw) => Some(pw.store.account_exists().await),
        None => None,
    };
    json!({
        "authenticated": found.is_some(),
        "edition": state.edition,
        "subject_id": found.map(|(p, _)| p.subject_id.as_uuid()),
        "org_id": found.map(|(p, _)| p.org_id.as_uuid()),
        "display_name": found.map(|_| name),
        "password_sign_in": state.password.is_some(),
        "account_exists": account_exists,
        "listen_addr": state.listening.addr,
        "listen_exposed": state.listening.exposed,
        "server_version": env!("CARGO_PKG_VERSION"),
        "roles": if found.is_some() { vec!["owner"] } else { vec![] },
        "device_id": found.map(|_| "local"),
        "device_bound": false,
        "csrf_token": found.map(|(_, s)| s.csrf.clone()),
        "expires_at": found.map(|(_, s)| s.expires),
    })
}

/// Starts a browser session that uses `token` with the API, and sets its cookie.
async fn open_session(state: &WebState, token: String, via_password: bool) -> Response {
    let Some(principal) = state.auth.verify_bearer(&token) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let cookie = random_hex();
    let session = Session {
        token,
        csrf: random_hex(),
        expires: Utc::now() + Duration::hours(SESSION_HOURS),
        via_password,
    };
    let body = session_json(state, Some((&principal, &session))).await;
    let mut sessions = state.sessions.lock().await;
    let now = Utc::now();
    sessions.retain(|_, s| s.expires > now);
    sessions.insert(Sha256::digest(cookie.as_bytes()).into(), session);
    drop(sessions);
    let set = state.proxy.cookie(&cookie, SESSION_HOURS * 3600);
    ([(header::SET_COOKIE, set)], Json(body)).into_response()
}

fn error_body(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

/// The client's address and its JSON body. Without a known address (in-process tests) every
/// request counts as the same client.
async fn client_and_body<T: DeserializeOwned>(
    state: &WebState,
    req: Request,
) -> Result<(IpAddr, T), Response> {
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |c| c.0.ip());
    let ip = state.proxy.client(peer, req.headers());
    let bytes = axum::body::to_bytes(req.into_body(), 8 * 1024)
        .await
        .map_err(|_| StatusCode::BAD_REQUEST.into_response())?;
    let body =
        serde_json::from_slice(&bytes).map_err(|_| StatusCode::BAD_REQUEST.into_response())?;
    Ok((ip, body))
}

#[derive(Deserialize)]
struct LoginReq {
    token: String,
}

/// Sign in with the install token.
async fn login(State(state): State<WebState>, req: Request) -> Response {
    let (ip, body) = match client_and_body::<LoginReq>(&state, req).await {
        Ok(found) => found,
        Err(res) => return res,
    };
    if state.attempts.lock().await.blocked(ip) {
        return error_body(StatusCode::TOO_MANY_REQUESTS, TOO_MANY);
    }
    let token = body.token.trim().to_string();
    if state.auth.verify_bearer(&token).is_none() {
        state.attempts.lock().await.failed(ip);
        return error_body(StatusCode::UNAUTHORIZED, "That install token is not right.");
    }
    state.attempts.lock().await.succeeded(ip);
    open_session(&state, token, false).await
}

#[derive(Deserialize)]
struct PasswordLoginReq {
    username: String,
    password: String,
}

/// Sign in with the owner's name and password.
async fn password_login(State(state): State<WebState>, req: Request) -> Response {
    let Some(pw) = state.password.clone() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (ip, body) = match client_and_body::<PasswordLoginReq>(&state, req).await {
        Ok(found) => found,
        Err(res) => return res,
    };
    if state.attempts.lock().await.blocked(ip) {
        return error_body(StatusCode::TOO_MANY_REQUESTS, TOO_MANY);
    }
    match pw.store.verify(&body.username, &body.password).await {
        Ok(()) => {}
        Err(CredentialError::Locked) => {
            return error_body(StatusCode::TOO_MANY_REQUESTS, TOO_MANY);
        }
        Err(_) => {
            state.attempts.lock().await.failed(ip);
            return error_body(StatusCode::UNAUTHORIZED, "Wrong username or password.");
        }
    }
    state.attempts.lock().await.succeeded(ip);
    open_session(&state, pw.bearer.clone(), true).await
}

#[derive(Deserialize)]
struct SetupReq {
    token: String,
    username: String,
    password: String,
}

/// Creates the owner's account on a fresh install. Needs the install token (or the setup token
/// printed at start), and is refused once an account exists.
async fn setup(State(state): State<WebState>, req: Request) -> Response {
    let Some(pw) = state.password.clone() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (ip, body) = match client_and_body::<SetupReq>(&state, req).await {
        Ok(found) => found,
        Err(res) => return res,
    };
    if state.attempts.lock().await.blocked(ip) {
        return error_body(StatusCode::TOO_MANY_REQUESTS, TOO_MANY);
    }
    if pw.store.account_exists().await {
        return error_body(
            StatusCode::CONFLICT,
            "An account already exists. Sign in instead.",
        );
    }
    let token = body.token.trim();
    let token_ok = !token.is_empty()
        && (state.auth.verify_bearer(token).is_some()
            || pw.setup_token.as_deref().is_some_and(|setup| {
                subtle::ConstantTimeEq::ct_eq(token.as_bytes(), setup.as_bytes()).into()
            }));
    if !token_ok {
        state.attempts.lock().await.failed(ip);
        return error_body(StatusCode::UNAUTHORIZED, "That install token is not right.");
    }
    match pw.store.create_owner(&body.username, &body.password).await {
        Ok(()) => {}
        Err(CredentialError::Weak(why)) => {
            return error_body(StatusCode::UNPROCESSABLE_ENTITY, why);
        }
        Err(CredentialError::AlreadySetUp) => {
            return error_body(
                StatusCode::CONFLICT,
                "An account already exists. Sign in instead.",
            );
        }
        Err(_) => {
            return error_body(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not save the account.",
            );
        }
    }
    state.attempts.lock().await.succeeded(ip);
    tracing::info!("owner account created");
    open_session(&state, pw.bearer.clone(), true).await
}

#[derive(Deserialize)]
struct PasswordChangeReq {
    current_password: String,
    new_password: String,
    #[serde(default)]
    new_username: Option<String>,
}

/// Chooses a new password, for a session signed in with the current one.
async fn password_change(
    State(state): State<WebState>,
    headers: HeaderMap,
    Json(req): Json<PasswordChangeReq>,
) -> Response {
    let Some(pw) = state.password.clone() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(key) = session_key(&headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    {
        let sessions = state.sessions.lock().await;
        let allowed = sessions.get(&key).is_some_and(|s| {
            s.via_password
                && s.expires > Utc::now()
                && headers.get("x-csrf-token").and_then(|v| v.to_str().ok())
                    == Some(s.csrf.as_str())
        });
        if !allowed {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    match pw
        .store
        .change(
            &req.current_password,
            req.new_username.as_deref(),
            &req.new_password,
        )
        .await
    {
        Ok(()) => {}
        Err(CredentialError::Weak(why)) => {
            return error_body(StatusCode::UNPROCESSABLE_ENTITY, why);
        }
        Err(CredentialError::Locked) => {
            return error_body(StatusCode::TOO_MANY_REQUESTS, "Try again in a minute.");
        }
        Err(CredentialError::Invalid) => {
            return error_body(
                StatusCode::BAD_REQUEST,
                "The current password is not right.",
            );
        }
        Err(CredentialError::Storage | CredentialError::AlreadySetUp) => {
            return error_body(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not save the new password.",
            );
        }
    }
    // Every other browser that signed in with the old password is signed out.
    let mut sessions = state.sessions.lock().await;
    sessions.retain(|k, s| !s.via_password || *k == key);
    let found = sessions
        .get(&key)
        .and_then(|s| state.auth.verify_bearer(&s.token).map(|p| (p, s)));
    Json(session_json(&state, found.as_ref().map(|(p, s)| (p, *s))).await).into_response()
}

async fn current_session(State(state): State<WebState>, headers: HeaderMap) -> Response {
    let sessions = state.sessions.lock().await;
    let found = session_key(&headers)
        .and_then(|key| sessions.get(&key))
        .filter(|s| s.expires > Utc::now())
        .and_then(|s| state.auth.verify_bearer(&s.token).map(|p| (p, s)));
    Json(session_json(&state, found.as_ref().map(|(p, s)| (p, *s))).await).into_response()
}

async fn logout(State(state): State<WebState>, headers: HeaderMap) -> Response {
    let Some(key) = session_key(&headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let mut sessions = state.sessions.lock().await;
    let csrf_ok = sessions.get(&key).is_some_and(|s| {
        headers.get("x-csrf-token").and_then(|v| v.to_str().ok()) == Some(s.csrf.as_str())
    });
    if !csrf_ok {
        return StatusCode::FORBIDDEN.into_response();
    }
    sessions.remove(&key);
    let clear = state.proxy.cookie("", 0);
    (
        [(header::SET_COOKIE, clear)],
        Json(json!({ "revoked": true })),
    )
        .into_response()
}

/// Turns a valid session cookie into the bearer header the API handlers already check.
/// Anything that changes state also needs the matching CSRF header.
async fn cookie_auth(State(state): State<WebState>, mut req: Request, next: Next) -> Response {
    if !req.headers().contains_key(header::AUTHORIZATION)
        && let Some(key) = session_key(req.headers())
    {
        let sessions = state.sessions.lock().await;
        if let Some(session) = sessions.get(&key).filter(|s| s.expires > Utc::now()) {
            let safe = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
            let csrf = req
                .headers()
                .get("x-csrf-token")
                .and_then(|v| v.to_str().ok());
            if !safe && csrf != Some(session.csrf.as_str()) {
                return StatusCode::FORBIDDEN.into_response();
            }
            if let Ok(value) = HeaderValue::from_str(&format!("Bearer {}", session.token)) {
                req.headers_mut().insert(header::AUTHORIZATION, value);
            }
        }
    }
    next.run(req).await
}

/// A missing API route must not answer with the web app's HTML.
async fn unknown_api_is_404(req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if path.starts_with("/v1/") || path.starts_with("/auth/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    next.run(req).await
}

/// Vite names built assets by their content, so they can be kept for good. Everything else, above
/// all `index.html`, is checked again on each load, so an upgrade shows the new app at once.
async fn cache_policy(req: Request, next: Next) -> Response {
    let hashed_asset = req.uri().path().starts_with("/assets/");
    let mut res = next.run(req).await;
    if !(res.status().is_success() || res.status() == StatusCode::NOT_MODIFIED) {
        return res;
    }
    // A missing asset falls back to index.html, which must never be cached as immutable.
    let is_html = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/html"));
    let value = if hashed_asset && !is_html {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(value));
    res
}

/// The web profile and headers from `apps/web/csp.json`, so the server and tests agree.
fn security_headers() -> Vec<(HeaderName, HeaderValue)> {
    let policy: serde_json::Value =
        serde_json::from_str(include_str!("../../../apps/web/csp.json")).unwrap_or_default();
    let csp = policy["profiles"]["web"]
        .as_object()
        .map(|directives| {
            directives
                .iter()
                .map(|(name, values)| {
                    let values: Vec<&str> = values
                        .as_array()
                        .map(|v| v.iter().filter_map(|s| s.as_str()).collect())
                        .unwrap_or_default();
                    format!("{name} {}", values.join(" "))
                })
                .collect::<Vec<_>>()
                .join("; ")
        })
        .unwrap_or_else(|| "default-src 'self'".to_string());
    let mut out = Vec::new();
    if let Ok(value) = HeaderValue::from_str(&csp) {
        out.push((header::CONTENT_SECURITY_POLICY, value));
    }
    if let Some(extra) = policy["headers"].as_object() {
        for (name, value) in extra {
            if let (Ok(name), Some(Ok(value))) = (
                HeaderName::from_bytes(name.as_bytes()),
                value.as_str().map(HeaderValue::from_str),
            ) {
                out.push((name, value));
            }
        }
    }
    out
}

fn listening(edition: Edition) -> Listening {
    let addr = crate::api::bind_addr(edition);
    let exposed = addr
        .parse::<SocketAddr>()
        .map_or(true, |a| !a.ip().is_loopback());
    Listening { addr, exposed }
}

/// Adds sign-in to the local edition and serves the web app from `web_dir` when given.
pub fn with_web(
    api: Router,
    auth: Arc<dyn AuthVerifier>,
    edition: Edition,
    web_dir: Option<PathBuf>,
    password: Option<PasswordSignIn>,
) -> Router {
    with_web_behind(Proxy::from_env(), api, auth, edition, web_dir, password)
}

fn with_web_behind(
    proxy: Proxy,
    api: Router,
    auth: Arc<dyn AuthVerifier>,
    edition: Edition,
    web_dir: Option<PathBuf>,
    password: Option<PasswordSignIn>,
) -> Router {
    let state = WebState {
        proxy: Arc::new(proxy),
        auth,
        edition,
        sessions: Arc::new(Mutex::new(HashMap::new())),
        password: password.map(Arc::new),
        attempts: Arc::new(Mutex::new(Attempts::default())),
        listening: listening(edition),
    };
    let mut app = api;
    // Hosted sign-in needs organisation SSO, which does not exist yet: bearer tokens only.
    if edition == Edition::Local {
        let session_routes = Router::new()
            .route("/auth/session", get(current_session))
            .route("/auth/local/login", post(login))
            .route("/auth/password/login", post(password_login))
            .route("/auth/setup", post(setup))
            .route("/auth/password/change", post(password_change))
            .route("/auth/logout", post(logout))
            .with_state(state.clone());
        app = app
            .layer(middleware::from_fn_with_state(state, cookie_auth))
            .merge(session_routes);
    }
    if let Some(dir) = web_dir {
        let index = ServeFile::new(dir.join("index.html"));
        let files = Router::new()
            .fallback_service(ServeDir::new(dir).fallback(index))
            .layer(middleware::from_fn(cache_policy))
            .layer(middleware::from_fn(unknown_api_is_404));
        app = app.fallback_service(files);
    }
    let headers = security_headers();
    app.layer(middleware::map_response(move |mut res: Response| {
        let headers = headers.clone();
        async move {
            for (name, value) in headers {
                res.headers_mut().insert(name, value);
            }
            res
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::StaticTokenVerifier;
    use serde_json::Value;

    const INSTALL: &str = "install-token-for-tests";
    const SETUP: &str = "setup-token-for-tests";
    const GOOD: &str = "a-long-new-password";

    struct Server {
        base: String,
        http: reqwest::Client,
    }

    impl Server {
        async fn post(&self, path: &str, body: Value) -> reqwest::Response {
            self.http
                .post(format!("{}{path}", self.base))
                .json(&body)
                .send()
                .await
                .unwrap()
        }

        async fn session(&self) -> Value {
            self.http
                .get(format!("{}/auth/session", self.base))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap()
        }
    }

    async fn start(setup_token: Option<&str>) -> Server {
        start_behind(Proxy::default(), setup_token).await
    }

    async fn start_behind(proxy: Proxy, setup_token: Option<&str>) -> Server {
        crate::runtime::install_crypto_provider();
        let principal = AuthPrincipal {
            org_id: uggla_core::LOCAL_ORG_ID,
            subject_id: crate::api::owner_subject(uggla_core::LOCAL_ORG_ID),
            residency: uggla_core::OrgResidency::Other,
        };
        let mut verifier = StaticTokenVerifier::new();
        verifier.insert(INSTALL, principal.clone());
        verifier.insert("internal-bearer", principal);
        let password = PasswordSignIn {
            store: CredentialStore::open(None).unwrap(),
            bearer: "internal-bearer".into(),
            setup_token: setup_token.map(str::to_string),
        };
        let app = with_web_behind(
            proxy,
            Router::new(),
            Arc::new(verifier),
            Edition::Local,
            None,
            Some(password),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        Server {
            base: format!("http://{addr}"),
            http: reqwest::Client::new(),
        }
    }

    fn setup_body(token: &str, username: &str, password: &str) -> Value {
        json!({ "token": token, "username": username, "password": password })
    }

    #[tokio::test]
    async fn a_fresh_install_asks_for_setup_and_has_no_default_sign_in() {
        let s = start(None).await;
        let session = s.session().await;
        assert_eq!(session["account_exists"], false);
        assert_eq!(session["listen_exposed"], false);
        assert!(
            session["listen_addr"]
                .as_str()
                .unwrap()
                .starts_with("127.0.0.1:")
        );
        let res = s
            .post(
                "/auth/password/login",
                json!({ "username": "admin", "password": "admin" }),
            )
            .await;
        assert_eq!(res.status(), 401);
    }

    #[tokio::test]
    async fn setup_needs_the_install_token_and_works_only_once() {
        let s = start(None).await;
        let wrong = s
            .post("/auth/setup", setup_body("guess", "chirag", GOOD))
            .await;
        assert_eq!(wrong.status(), 401);
        let empty = s.post("/auth/setup", setup_body("", "chirag", GOOD)).await;
        assert_eq!(empty.status(), 401);
        assert_eq!(s.session().await["account_exists"], false);

        let weak = s
            .post("/auth/setup", setup_body(INSTALL, "chirag", "short"))
            .await;
        assert_eq!(weak.status(), 422);

        let made = s
            .post("/auth/setup", setup_body(INSTALL, "chirag", GOOD))
            .await;
        assert_eq!(made.status(), 200);
        assert!(made.headers().get("set-cookie").is_some());
        let body: Value = made.json().await.unwrap();
        assert_eq!(body["authenticated"], true);
        assert_eq!(body["display_name"], "chirag");
        assert_eq!(body["account_exists"], true);

        let again = s
            .post(
                "/auth/setup",
                setup_body(INSTALL, "intruder", "another-long-password"),
            )
            .await;
        assert_eq!(again.status(), 409);
        let signed_in = s
            .post(
                "/auth/password/login",
                json!({ "username": "chirag", "password": GOOD }),
            )
            .await;
        assert_eq!(signed_in.status(), 200);
    }

    #[tokio::test]
    async fn the_printed_setup_token_also_creates_the_account() {
        let s = start(Some(SETUP)).await;
        let made = s
            .post("/auth/setup", setup_body(SETUP, "chirag", GOOD))
            .await;
        assert_eq!(made.status(), 200);
    }

    #[tokio::test]
    async fn wrong_name_and_wrong_password_get_the_same_answer() {
        let s = start(None).await;
        s.post("/auth/setup", setup_body(INSTALL, "chirag", GOOD))
            .await;
        let mut answers = Vec::new();
        for (name, pass) in [("chirag", "not-the-password"), ("nobody", GOOD)] {
            let res = s
                .post(
                    "/auth/password/login",
                    json!({ "username": name, "password": pass }),
                )
                .await;
            answers.push((res.status(), res.text().await.unwrap()));
        }
        assert_eq!(answers[0], answers[1]);
        assert_eq!(answers[0].0, 401);
    }

    #[tokio::test]
    async fn a_client_that_keeps_failing_has_to_wait() {
        let s = start(None).await;
        s.post("/auth/setup", setup_body(INSTALL, "chirag", GOOD))
            .await;
        for _ in 0..CLIENT_FAILURES {
            let res = s
                .post(
                    "/auth/password/login",
                    json!({ "username": "chirag", "password": "wrong-password" }),
                )
                .await;
            assert_eq!(res.status(), 401);
        }
        // Even the right password waits, and so do the token and setup routes.
        let right = s
            .post(
                "/auth/password/login",
                json!({ "username": "chirag", "password": GOOD }),
            )
            .await;
        assert_eq!(right.status(), 429);
        let token = s
            .post("/auth/local/login", json!({ "token": INSTALL }))
            .await;
        assert_eq!(token.status(), 429);
    }

    #[tokio::test]
    async fn guessing_the_install_token_is_limited_too() {
        let s = start(None).await;
        for _ in 0..CLIENT_FAILURES {
            let res = s
                .post("/auth/local/login", json!({ "token": "guess" }))
                .await;
            assert_eq!(res.status(), 401);
        }
        let res = s
            .post("/auth/setup", setup_body(INSTALL, "chirag", GOOD))
            .await;
        assert_eq!(res.status(), 429);
    }

    #[tokio::test]
    async fn the_cookie_is_secure_when_the_setting_says_tls_is_in_front() {
        for (setting, secure) in [("1", true), ("", false)] {
            let s = start_behind(Proxy::from_settings(setting, ""), None).await;
            let res = s
                .post("/auth/local/login", json!({ "token": INSTALL }))
                .await;
            let cookie = res.headers()["set-cookie"].to_str().unwrap().to_string();
            assert_eq!(cookie.contains("; Secure"), secure, "{cookie}");
            assert!(cookie.contains("; HttpOnly; SameSite=Strict"), "{cookie}");
        }
    }

    #[tokio::test]
    async fn clients_behind_a_trusted_proxy_are_counted_apart() {
        let s = start_behind(Proxy::from_settings("", "127.0.0.1"), None).await;
        let guess = |from: &'static str| {
            s.http
                .post(format!("{}/auth/local/login", s.base))
                .header("x-forwarded-for", from)
                .json(&json!({ "token": "guess" }))
                .send()
        };
        for _ in 0..CLIENT_FAILURES {
            // What the client wrote itself comes first and changes nothing.
            assert_eq!(guess("1.1.1.1, 203.0.113.7").await.unwrap().status(), 401);
        }
        assert_eq!(guess("2.2.2.2, 203.0.113.7").await.unwrap().status(), 429);
        assert_eq!(guess("203.0.113.8").await.unwrap().status(), 401);
    }

    #[test]
    fn a_forwarded_address_from_anyone_else_is_ignored() {
        let proxy = Proxy::from_settings("", "10.0.0.1, nonsense, 10.0.0.2");
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", "203.0.113.7, 10.0.0.2".parse().unwrap());
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        assert_eq!(
            proxy.client(ip("198.51.100.4"), &headers),
            ip("198.51.100.4")
        );
        assert_eq!(proxy.client(ip("10.0.0.1"), &headers), ip("203.0.113.7"));
        assert_eq!(
            proxy.client(ip("::ffff:10.0.0.1"), &headers),
            ip("203.0.113.7")
        );
        assert_eq!(
            proxy.client(ip("10.0.0.1"), &HeaderMap::new()),
            ip("10.0.0.1")
        );
    }

    #[tokio::test]
    async fn expired_sessions_are_dropped_when_someone_signs_in() {
        let mut verifier = StaticTokenVerifier::new();
        verifier.insert(
            INSTALL,
            AuthPrincipal {
                org_id: uggla_core::LOCAL_ORG_ID,
                subject_id: crate::api::owner_subject(uggla_core::LOCAL_ORG_ID),
                residency: uggla_core::OrgResidency::Other,
            },
        );
        let state = WebState {
            proxy: Arc::default(),
            auth: Arc::new(verifier),
            edition: Edition::Local,
            sessions: Arc::default(),
            password: None,
            attempts: Arc::default(),
            listening: listening(Edition::Local),
        };
        open_session(&state, INSTALL.into(), false).await;
        for s in state.sessions.lock().await.values_mut() {
            s.expires = Utc::now() - Duration::seconds(1);
        }
        open_session(&state, INSTALL.into(), false).await;
        assert_eq!(state.sessions.lock().await.len(), 1);
    }

    #[test]
    fn attempts_lock_one_client_without_touching_another() {
        let mut attempts = Attempts::default();
        let a: IpAddr = "10.0.0.1".parse().unwrap();
        let b: IpAddr = "10.0.0.2".parse().unwrap();
        for _ in 0..CLIENT_FAILURES {
            attempts.failed(a);
        }
        assert!(attempts.blocked(a));
        assert!(!attempts.blocked(b));
        attempts.failed(b);
        attempts.succeeded(b);
        assert!(!attempts.blocked(b));
    }

    #[tokio::test]
    async fn hashed_assets_are_kept_and_the_app_page_is_checked_again() {
        crate::runtime::install_crypto_provider();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.html"), "<html>app</html>").unwrap();
        std::fs::create_dir_all(dir.path().join("assets")).unwrap();
        std::fs::write(dir.path().join("assets/app-3f2a.js"), "console.log(1)").unwrap();
        let app = with_web(
            Router::new(),
            Arc::new(StaticTokenVerifier::new()),
            Edition::Hosted,
            Some(dir.path().to_path_buf()),
            None,
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let cache = |path: &'static str| {
            let url = format!("{base}{path}");
            async move {
                let res = reqwest::get(url).await.unwrap();
                assert_eq!(res.status(), 200, "{path}");
                res.headers()
                    .get(header::CACHE_CONTROL)
                    .map(|v| v.to_str().unwrap().to_string())
            }
        };
        assert_eq!(
            cache("/assets/app-3f2a.js").await.as_deref(),
            Some("public, max-age=31536000, immutable")
        );
        assert_eq!(cache("/").await.as_deref(), Some("no-cache"));
        // A route of the app, served as index.html.
        assert_eq!(cache("/settings").await.as_deref(), Some("no-cache"));
        // A missing asset falls back to index.html, which must not be kept for good.
        assert_eq!(
            cache("/assets/gone-1.js").await.as_deref(),
            Some("no-cache")
        );
    }
}

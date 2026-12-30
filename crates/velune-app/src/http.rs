//! Local HTTP: the UI and its API (human token), MCP and the stdio bridge (agent token).
//! Loopback only. The two tokens are what keeps an agent from acting as the person.
use crate::app::{App, home};
use crate::{mcp, tools};
use anyhow::Result;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router, middleware};
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager};
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::Duration;

#[derive(rust_embed::RustEmbed)]
#[folder = "../../ui"]
struct Ui;

#[derive(rust_embed::RustEmbed)]
#[folder = "../../examples"]
struct Examples;

const RELEASES: &str = "https://github.com/TeZy-Creator/Velune/releases";

pub struct Started {
    pub port: u16,
    /// UI address including the human token.
    pub url: String,
    pub agent_token: String,
}

#[derive(Clone)]
struct Token(Arc<str>);

fn random_token() -> Result<String> {
    let mut b = [0u8; 24];
    getrandom::fill(&mut b).map_err(|e| anyhow::anyhow!("no randomness: {e}"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

pub async fn start(app: Arc<App>, port: Option<u16>) -> Result<Started> {
    let note = home()?.join("instance.json");
    // The agent token and port stay the same between runs so that HTTP clients can be configured once.
    let old: Option<Value> = std::fs::read(&note).ok().and_then(|b| serde_json::from_slice(&b).ok());
    let agent_token = match old.as_ref().and_then(|v| v["token"].as_str()) {
        Some(t) if t.len() == 48 => t.to_string(),
        _ => random_token()?,
    };
    let human_token = random_token()?;
    let listener = match port {
        Some(p) => tokio::net::TcpListener::bind(("127.0.0.1", p)).await?,
        None => match tokio::net::TcpListener::bind(("127.0.0.1", 7341)).await {
            Ok(l) => l,
            Err(_) => tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?,
        },
    };
    let port = listener.local_addr()?.port();

    let server = mcp::Server { app: app.clone(), join: false };
    let service = StreamableHttpService::new(move || Ok(server.clone()), Arc::new(LocalSessionManager::default()), StreamableHttpServerConfig::default());
    let guard = |t: &str| middleware::from_fn_with_state(Token(t.into()), check_token);
    let agents = Router::new().route_service("/mcp", service).route("/agent", post(agent)).layer(guard(&agent_token));
    let people = Router::new()
        .route("/api/{method}", post(api))
        .route("/meshes", post(meshes))
        .route("/image/{id}", get(picture))
        .route("/texture/{name}", get(texture))
        .route("/clip", get(clip))
        .route("/events", get(events))
        .route("/render", post(render))
        .route("/pick", post(pick))
        .route("/info", get(info))
        .route("/example/{name}", post(example))
        .route("/releases", post(releases))
        .layer(guard(&human_token));
    let router = agents
        .merge(people)
        .route("/ping", get(|| async { "velune" }))
        .fallback(get(asset))
        .layer(middleware::from_fn(check_host))
        .layer(DefaultBodyLimit::max(256 << 20))
        .with_state(app);
    tokio::spawn(async move { axum::serve(listener, router).await });
    std::fs::write(&note, json!({"port": port, "token": agent_token, "pid": std::process::id()}).to_string())?;
    #[cfg(unix)]
    std::fs::set_permissions(&note, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    Ok(Started { port, url: format!("http://127.0.0.1:{port}/#{human_token}"), agent_token })
}

/// A web page elsewhere can point its own domain at 127.0.0.1; the Host header gives it away.
async fn check_host(r: Request, next: Next) -> Response {
    let host = r.headers().get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    match host.rsplit_once(':').map_or(host, |(h, _)| h) {
        "127.0.0.1" | "localhost" => next.run(r).await,
        _ => StatusCode::FORBIDDEN.into_response(),
    }
}

async fn check_token(State(Token(want)): State<Token>, headers: HeaderMap, r: Request, next: Next) -> Response {
    let got = headers.get(header::AUTHORIZATION).and_then(|h| h.to_str().ok()).and_then(|h| h.strip_prefix("Bearer ")).unwrap_or("");
    let same = got.len() == want.len() && got.bytes().zip(want.bytes()).fold(0, |d, (a, b)| d | (a ^ b)) == 0;
    if same { next.run(r).await } else { (StatusCode::UNAUTHORIZED, Json(json!({"error": "wrong or missing token"}))).into_response() }
}

fn answer(r: Result<Value>) -> Response {
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"error": format!("{e:#}")}))).into_response(),
    }
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f).await?
}

async fn api(State(app): State<Arc<App>>, Path(method): Path<String>, body: Bytes) -> Response {
    let run = move || {
        let params = if body.is_empty() { Value::Null } else { serde_json::from_slice(&body)? };
        app.human(&method, params)
    };
    answer(blocking(run).await)
}

#[derive(Deserialize)]
struct AgentCall {
    agent: String,
    tool: String,
    #[serde(default)]
    args: Value,
}

async fn agent(State(app): State<Arc<App>>, Json(c): Json<AgentCall>) -> Response {
    answer(tools::call(app, &c.agent, &c.tool, c.args).await.map(|v| json!({"content": v})))
}

/// Several meshes in one answer: for each its length (u32) and its bytes. Hundreds of requests would take longer than the work.
async fn meshes(State(app): State<Arc<App>>, Json(keys): Json<Vec<String>>) -> Response {
    let found: Option<Vec<_>> = {
        let s = app.session();
        keys.iter().map(|k| s.mesh(k)).collect()
    };
    let Some(found) = found else { return StatusCode::NOT_FOUND.into_response() };
    let make = move || {
        let all: Vec<Vec<u8>> = found.par_iter().map(|m| m.bytes()).collect();
        let mut out = Vec::with_capacity(all.iter().map(|b| b.len() + 4).sum());
        for b in all {
            out.extend((b.len() as u32).to_le_bytes());
            out.extend(b);
        }
        Ok(out)
    };
    match blocking(make).await {
        Ok(b) => ([(header::CONTENT_TYPE, "application/octet-stream")], b).into_response(),
        Err(e) => answer(Err(e)),
    }
}

async fn clip(State(app): State<Arc<App>>) -> Response {
    match blocking(move || app.clip()).await {
        Ok(b) => ([(header::CONTENT_TYPE, "application/octet-stream")], b).into_response(),
        Err(e) => answer(Err(e)),
    }
}

/// Built-in textures are made here, on all cores; the browser would need many times longer.
async fn texture(Path(name): Path<String>) -> Response {
    let made = blocking(move || Ok(velune_texture::shared(&name).map(Bytes::from_static))).await.ok().flatten();
    match made {
        Some(t) => ([(header::CONTENT_TYPE, "application/octet-stream")], t).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Raw RGBA of a picture used by a material.
async fn picture(State(app): State<Arc<App>>, Path(id): Path<String>) -> Response {
    let found = app.session().evaluator().images.lock().unwrap().get(&id).cloned();
    match found {
        Some(i) => ([(header::CONTENT_TYPE, "application/octet-stream")], i.to_vec()).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Deserialize)]
struct Since {
    rev: u64,
    activity: u64,
}

/// Long poll: answers as soon as the document or agent activity moves past what the UI knows.
async fn events(State(app): State<Arc<App>>, Query(s): Query<Since>) -> Response {
    let mut rx = app.changed.subscribe();
    let news = rx.wait_for(|c| c.0 != s.rev || c.1 > s.activity);
    let _ = tokio::time::timeout(Duration::from_secs(25), news).await;
    let rev = app.session().rev;
    Json(json!({"rev": rev, "activity": app.activity_since(s.activity)})).into_response()
}

/// Same picture tool agents have, for people who want a file.
async fn render(State(app): State<Arc<App>>, Json(args): Json<Value>) -> Response {
    answer(blocking(move || tools::render(&app, args)).await)
}

async fn pick(State(app): State<Arc<App>>, Json(a): Json<Value>) -> Response {
    #[cfg(feature = "desktop")]
    return answer(crate::desktop::pick(&app, &a).await);
    #[cfg(not(feature = "desktop"))]
    {
        let _ = (app, a);
        answer(Err(anyhow::anyhow!("no file dialogs here; type a path")))
    }
}

async fn example(State(app): State<Arc<App>>, Path(name): Path<String>) -> Response {
    let run = move || {
        let f = Examples::get(&format!("{name}.velune")).ok_or_else(|| anyhow::anyhow!("no example '{name}'"))?;
        app.open_example(&f.data).map(|_| json!({"status": "opened"}))
    };
    answer(blocking(run).await)
}

/// Shows the download page in the person's browser; the app window itself stays on the project.
async fn releases() -> Response {
    let open = if cfg!(windows) { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    answer(std::process::Command::new(open).arg(RELEASES).spawn().map(|_| json!({"url": RELEASES})).map_err(Into::into))
}

#[derive(Deserialize)]
struct Language {
    lang: Option<String>,
}

/// What a person needs to connect an agent. The UI tells its language here.
async fn info(State(app): State<Arc<App>>, Query(ui): Query<Language>) -> Response {
    if let Some(l) = ui.lang {
        app.spanish.store(l == "es", std::sync::atomic::Ordering::Relaxed);
    }
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "velune".into());
    Json(json!({"exe": exe, "version": env!("CARGO_PKG_VERSION")})).into_response()
}

/// The page asks for its scripts below a name that changes with their content. So the window may keep them, together with what it
/// compiled them to, and starts faster from the second time on.
static BUILD: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    let mut h = std::hash::DefaultHasher::new();
    Ui::iter().for_each(|f| (&f, Ui::get(&f).map(|f| f.metadata.sha256_hash())).hash(&mut h));
    format!("{:016x}", h.finish())
});

async fn asset(r: Request) -> Response {
    let path = match r.uri().path().trim_start_matches('/') {
        "" => "index.html",
        p => p,
    };
    let (path, keep) = match path.strip_prefix("v/").and_then(|p| p.split_once('/')) {
        Some((v, p)) if v == *BUILD => (p, "max-age=31536000, immutable"),
        Some(_) => return StatusCode::NOT_FOUND.into_response(),
        None => (path, "no-cache"),
    };
    let Some(f) = Ui::get(path) else { return StatusCode::NOT_FOUND.into_response() };
    let kind = match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "wasm" => "application/wasm",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    };
    let csp = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self' https://api.github.com; frame-ancestors 'none'";
    let data = if path == "index.html" { String::from_utf8_lossy(&f.data).replace("{v}", &format!("v/{}", *BUILD)).into_bytes().into() } else { f.data };
    ([(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, keep), (header::CONTENT_SECURITY_POLICY, csp)], data).into_response()
}

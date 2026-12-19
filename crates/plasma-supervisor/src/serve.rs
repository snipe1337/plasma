use axum::body::Body;
use axum::extract::State;
use axum::http::{header, Request, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::Router;
use base64::Engine;
use plasma_core::StaticServeConfig;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use tokio::task::JoinHandle;

struct ServeState {
    root: PathBuf,
    cfg: StaticServeConfig,
    expected_auth: Option<String>,
}

/// spawn a native rust static file server (replacement for pm2 `lib/API/Serve.js`).
/// supports `--spa`, `--ftp` directory listing, basic auth, and blocks path traversal.
pub async fn spawn_static_server(cfg: StaticServeConfig) -> std::io::Result<JoinHandle<()>> {
    let root = PathBuf::from(&cfg.path)
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(&cfg.path));

    let expected_auth = match (&cfg.basic_auth_username, &cfg.basic_auth_password) {
        (Some(u), Some(p)) if !u.is_empty() => {
            let token = base64::engine::general_purpose::STANDARD.encode(format!("{u}:{p}"));
            Some(format!("Basic {token}"))
        }
        _ => None,
    };

    let addr = format!("{}:{}", cfg.host, cfg.port);
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    let state = Arc::new(ServeState {
        root,
        cfg,
        expected_auth,
    });

    let app = Router::new().fallback(handle_static).with_state(state);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(handle)
}

async fn handle_static(State(state): State<Arc<ServeState>>, req: Request<Body>) -> Response {
    // optional basic auth check
    if let Some(ref expected) = state.expected_auth {
        let got = req
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok());
        if got != Some(expected.as_str()) {
            return (
                StatusCode::UNAUTHORIZED,
                [(header::WWW_AUTHENTICATE, "Basic realm=\"plasma\"")],
                "unauthorized",
            )
                .into_response();
        }
    }

    let raw_path = req.uri().path();
    if raw_path.contains('\0') {
        return (StatusCode::BAD_REQUEST, "bad request").into_response();
    }

    // reject path traversal components
    let rel = raw_path.trim_start_matches('/');
    let mut safe_path = state.root.clone();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(c) => safe_path.push(c),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return (StatusCode::FORBIDDEN, "forbidden").into_response();
            }
        }
    }

    if safe_path.is_dir() {
        let index = safe_path.join(&state.cfg.homepage);
        if index.is_file() {
            return serve_file(&index).await;
        }
        if state.cfg.ftp {
            return render_dir_listing(&safe_path, raw_path);
        }
    }

    if safe_path.is_file() {
        return serve_file(&safe_path).await;
    }

    if state.cfg.spa {
        let spa_index = state.root.join(&state.cfg.homepage);
        if spa_index.is_file() {
            return serve_file(&spa_index).await;
        }
    }

    (StatusCode::NOT_FOUND, "not found").into_response()
}

async fn serve_file(path: &Path) -> Response {
    match tokio::fs::read(path).await {
        Ok(bytes) => {
            let mime = guess_mime(path);
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, mime)
                .body(Body::from(bytes))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
        Err(_) => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

fn render_dir_listing(dir: &Path, url_path: &str) -> Response {
    let mut items = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue; // skip dotfiles like pm2 Serve.js
            }
            let suffix = if entry.path().is_dir() { "/" } else { "" };
            let prefix = url_path.trim_end_matches('/');
            items.push(format!(
                "<li><a href=\"{prefix}/{name}{suffix}\">{name}{suffix}</a></li>"
            ));
        }
    }
    items.sort();
    let html = format!(
        "<!doctype html><html><head><meta charset='utf-8'><title>plasma · {url_path}</title>\
         <style>body{{background:#0d0f14;color:#e5e7eb;font-family:monospace;padding:2rem}}a{{color:#7dd3fc}}</style>\
         </head><body><h3>index of {url_path}</h3><ul>{}</ul></body></html>",
        items.join("")
    );
    Html(html).into_response()
}

fn guess_mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("html") | Some("htm") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("txt") | Some("log") => "text/plain; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("pdf") => "application/pdf",
        _ => "application/octet-stream",
    }
}

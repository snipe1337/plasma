#![forbid(unsafe_code)]

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use plasma_core::{DaemonReport, ProcessInfo};
use plasma_supervisor::Supervisor;
use serde::Deserialize;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

#[derive(Debug, Clone)]
pub struct WebConfig {
    pub bind: String,
    pub port: u16,
    pub auth_token: Option<String>,
    pub strip_env_vars: bool,
}

impl Default for WebConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1".to_string(),
            port: 9615,
            auth_token: None,
            strip_env_vars: true,
        }
    }
}

pub struct WebServerHandle {
    pub addr: SocketAddr,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl WebServerHandle {
    pub fn stop(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        self.task.abort();
    }
}

struct WebState {
    sup: Supervisor,
    cfg: WebConfig,
    version: String,
    started_at: std::time::Instant,
}

pub async fn start_web_dashboard(
    sup: Supervisor,
    cfg: WebConfig,
    version: String,
) -> std::io::Result<WebServerHandle> {
    let addr: SocketAddr = format!("{}:{}", cfg.bind, cfg.port)
        .parse()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let bound_addr = listener.local_addr()?;

    let state = Arc::new(WebState {
        sup,
        cfg,
        version,
        started_at: std::time::Instant::now(),
    });

    let app = Router::new()
        .route("/", get(index_html))
        .route("/api/processes", get(api_processes))
        .route("/api/metrics", get(api_metrics))
        .route("/api/history", get(api_history))
        .route("/api/report", get(api_report))
        .route("/api/processes/:target/stop", post(api_stop))
        .route("/api/processes/:target/restart", post(api_restart))
        .route("/api/processes/:target/reload", post(api_reload))
        .route("/api/processes/:target/delete", post(api_delete))
        .route("/api/ws", get(api_ws))
        .with_state(state);

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = shutdown_rx.await;
            })
            .await;
    });

    Ok(WebServerHandle {
        addr: bound_addr,
        shutdown_tx: Some(shutdown_tx),
        task,
    })
}

fn check_auth(headers: &HeaderMap, query_token: Option<&str>, expected: Option<&str>) -> bool {
    let Some(token) = expected.filter(|t| !t.is_empty()) else {
        return true;
    };
    if let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if auth.strip_prefix("Bearer ").map(str::trim) == Some(token) {
            return true;
        }
    }
    query_token == Some(token)
}

#[derive(Deserialize)]
struct TokenQuery {
    token: Option<String>,
}

async fn api_processes(
    State(st): State<Arc<WebState>>,
    headers: HeaderMap,
    Query(q): Query<TokenQuery>,
) -> Response {
    if !check_auth(&headers, q.token.as_deref(), st.cfg.auth_token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let mut list: Vec<ProcessInfo> = st.sup.list().await;
    if st.cfg.strip_env_vars {
        for p in &mut list {
            p.spec.env.clear();
        }
    }
    Json(list).into_response()
}

async fn api_metrics(
    State(st): State<Arc<WebState>>,
    headers: HeaderMap,
    Query(q): Query<TokenQuery>,
) -> Response {
    if !check_auth(&headers, q.token.as_deref(), st.cfg.auth_token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    Json(st.sup.get_host_metrics().await).into_response()
}

async fn api_history(
    State(st): State<Arc<WebState>>,
    headers: HeaderMap,
    Query(q): Query<TokenQuery>,
) -> Response {
    if !check_auth(&headers, q.token.as_deref(), st.cfg.auth_token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    Json(st.sup.get_crash_history(None, 100).await).into_response()
}

async fn api_report(
    State(st): State<Arc<WebState>>,
    headers: HeaderMap,
    Query(q): Query<TokenQuery>,
) -> Response {
    if !check_auth(&headers, q.token.as_deref(), st.cfg.auth_token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let list = st.sup.list().await;
    let online = list.iter().filter(|p| p.status.is_running()).count();
    let report = DaemonReport {
        version: st.version.clone(),
        pid: std::process::id(),
        uptime_secs: st.started_at.elapsed().as_secs(),
        plasma_home: st.sup.paths.home.to_string_lossy().to_string(),
        process_count: list.len(),
        online_count: online,
        daemon_rss_bytes: 0,
        daemon_cpu_percent: 0.0,
        invocation_id: std::env::var("INVOCATION_ID").ok(),
        web_enabled: true,
        web_addr: Some(format!("{}:{}", st.cfg.bind, st.cfg.port)),
        platform: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
    };
    Json(report).into_response()
}

async fn api_stop(
    State(st): State<Arc<WebState>>,
    Path(target): Path<String>,
    headers: HeaderMap,
    Query(q): Query<TokenQuery>,
) -> Response {
    if !check_auth(&headers, q.token.as_deref(), st.cfg.auth_token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    match st.sup.stop_target(&target).await {
        Ok(p) => Json(serde_json::json!({ "ok": true, "count": p.len() })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

async fn api_restart(
    State(st): State<Arc<WebState>>,
    Path(target): Path<String>,
    headers: HeaderMap,
    Query(q): Query<TokenQuery>,
) -> Response {
    if !check_auth(&headers, q.token.as_deref(), st.cfg.auth_token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    match st.sup.restart_target(&target, None).await {
        Ok(p) => Json(serde_json::json!({ "ok": true, "count": p.len() })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

async fn api_reload(
    State(st): State<Arc<WebState>>,
    Path(target): Path<String>,
    headers: HeaderMap,
    Query(q): Query<TokenQuery>,
) -> Response {
    if !check_auth(&headers, q.token.as_deref(), st.cfg.auth_token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    match st.sup.reload_target(&target, true, false, None).await {
        Ok(p) => Json(serde_json::json!({ "ok": true, "count": p.len() })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

async fn api_delete(
    State(st): State<Arc<WebState>>,
    Path(target): Path<String>,
    headers: HeaderMap,
    Query(q): Query<TokenQuery>,
) -> Response {
    if !check_auth(&headers, q.token.as_deref(), st.cfg.auth_token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    match st.sup.delete_target(&target).await {
        Ok(count) => Json(serde_json::json!({ "ok": true, "count": count })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

async fn api_ws(
    State(st): State<Arc<WebState>>,
    headers: HeaderMap,
    Query(q): Query<TokenQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    if !check_auth(&headers, q.token.as_deref(), st.cfg.auth_token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    ws.on_upgrade(move |socket| handle_ws(st, socket))
}

async fn handle_ws(st: Arc<WebState>, mut socket: WebSocket) {
    let mut rx = st.sup.subscribe();
    while let Ok(event) = rx.recv().await {
        if let Ok(json) = serde_json::to_string(&event) {
            if socket.send(Message::Text(json)).await.is_err() {
                break;
            }
        }
    }
}

async fn index_html() -> Html<&'static str> {
    Html(DASHBOARD_HTML)
}

const DASHBOARD_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>plasma · dashboard</title>
<style>
:root{--bg:#0b0d11;--panel:#12151c;--border:#232836;--text:#e6e8ee;--muted:#7d8597;--green:#34d399;--red:#f87171;--yellow:#fbbf24;--cyan:#38bdf8}
*{box-sizing:border-box;margin:0;padding:0}
body{background:var(--bg);color:var(--text);font:13px/1.5 ui-monospace,SFMono-Regular,Menlo,Consolas,monospace;padding:20px;max-width:1280px;margin:0 auto}
header{display:flex;justify-content:space-between;align-items:center;border-bottom:1px solid var(--border);padding-bottom:12px;margin-bottom:16px}
.brand{font-weight:700;letter-spacing:.08em;color:var(--cyan)}
.meta{color:var(--muted);font-size:12px}
.cards{display:grid;grid-template-columns:repeat(auto-fit,minmax(180px,1fr));gap:12px;margin-bottom:16px}
.card{background:var(--panel);border:1px solid var(--border);border-radius:8px;padding:12px}
.card .label{color:var(--muted);font-size:11px;text-transform:lowercase}
.card .val{font-size:20px;margin-top:4px;font-weight:600}
table{width:100%;border-collapse:collapse;background:var(--panel);border:1px solid var(--border);border-radius:8px;overflow:hidden;margin-bottom:16px}
th,td{text-align:left;padding:9px 10px;border-bottom:1px solid var(--border)}
th{color:var(--muted);font-weight:500;font-size:11px}
tr:last-child td{border-bottom:none}
.st-online{color:var(--green)}.st-stopped,.st-errored{color:var(--red)}.st-launching,.st-waiting{color:var(--yellow)}
button{background:#1c212e;color:var(--text);border:1px solid var(--border);border-radius:4px;padding:3px 8px;font:inherit;font-size:11px;cursor:pointer;margin-right:4px}
button:hover{border-color:var(--cyan);color:var(--cyan)}
#logs{background:#090b0f;border:1px solid var(--border);border-radius:8px;padding:10px;height:260px;overflow:auto;white-space:pre-wrap;font-size:12px}
.log-err{color:var(--red)}.log-out{color:var(--green)}
footer{margin-top:16px;color:var(--muted);font-size:11px;text-align:center}
a{color:var(--cyan);text-decoration:none}
</style>
</head>
<body>
<header>
  <div><span class="brand">plasma</span> <span class="meta">self-hosted dashboard</span></div>
  <div class="meta" id="host-meta">loading…</div>
</header>
<div class="cards">
  <div class="card"><div class="label">processes</div><div class="val" id="c-procs">0</div></div>
  <div class="card"><div class="label">online</div><div class="val st-online" id="c-online">0</div></div>
  <div class="card"><div class="label">cpu</div><div class="val" id="c-cpu">0%</div></div>
  <div class="card"><div class="label">memory</div><div class="val" id="c-mem">0%</div></div>
</div>
<table>
  <thead><tr><th>id</th><th>name</th><th>ns</th><th>mode</th><th>pid</th><th>status</th><th>↺</th><th>cpu</th><th>mem</th><th>actions</th></tr></thead>
  <tbody id="tbody"><tr><td colspan="10" style="color:var(--muted)">loading…</td></tr></tbody>
</table>
<div id="logs"></div>
<footer>made by ryze (<a href="https://github.com/snipe1337">github.com/snipe1337</a>) · <a href="https://discord.gg/cse">discord.gg/cse</a> · <a href="https://grave.lat">grave.lat</a></footer>
<script>
const tok = new URLSearchParams(location.search).get('token');
const q = tok ? `?token=${encodeURIComponent(tok)}` : '';
const fmt = b => b < 1024 ? b+'b' : b < 1048576 ? (b/1024).toFixed(1)+'kb' : (b/1048576).toFixed(1)+'mb';
async function act(id, op){ await fetch(`/api/processes/${encodeURIComponent(id)}/${op}${q}`,{method:'POST'}); refresh(); }
async function refresh(){
  try {
    const [pr, mr] = await Promise.all([fetch('/api/processes'+q), fetch('/api/metrics'+q)]);
    if(!pr.ok) return;
    const procs = await pr.json();
    const m = await mr.json();
    document.getElementById('c-procs').textContent = procs.length;
    document.getElementById('c-online').textContent = procs.filter(p=>p.status==='online').length;
    document.getElementById('c-cpu').textContent = m.cpu_percent.toFixed(1)+'%';
    document.getElementById('c-mem').textContent = m.ram_percent.toFixed(1)+'%';
    document.getElementById('host-meta').textContent = `${m.cpu_count} cores · ${fmt(m.ram_used_bytes)}/${fmt(m.ram_total_bytes)}`;
    const tb = document.getElementById('tbody');
    if(!procs.length){ tb.innerHTML = '<tr><td colspan="10" style="color:var(--muted)">no managed processes</td></tr>'; return; }
    tb.innerHTML = procs.map(p=>`<tr>
      <td>${p.pm_id}</td><td>${p.name}</td><td>${p.namespace}</td><td>${p.exec_mode==='cluster_mode'?'cluster':'fork'}</td>
      <td>${p.pid??'-'}</td><td class="st-${p.status.split(' ')[0]}">${p.status}</td><td>${p.restart_time}</td>
      <td>${p.monit.cpu_percent.toFixed(1)}%</td><td>${fmt(p.monit.memory_bytes)}</td>
      <td>
        <button onclick="act(${p.pm_id},'restart')">restart</button>
        <button onclick="act(${p.pm_id},'reload')">reload</button>
        <button onclick="act(${p.pm_id},'stop')">stop</button>
        <button onclick="act(${p.pm_id},'delete')">del</button>
      </td></tr>`).join('');
  } catch(e){}
}
const logs = document.getElementById('logs');
const proto = location.protocol === 'https:' ? 'wss' : 'ws';
const ws = new WebSocket(`${proto}://${location.host}/api/ws${q}`);
ws.onmessage = ev => {
  try {
    const e = JSON.parse(ev.data);
    if(e.type === 'log_line'){
      const d = document.createElement('div');
      d.className = e.stream === 'err' ? 'log-err' : 'log-out';
      d.textContent = `[${e.name}:${e.pm_id}] ${e.line}`;
      logs.appendChild(d);
      while(logs.children.length > 300) logs.removeChild(logs.firstChild);
      logs.scrollTop = logs.scrollHeight;
    } else { refresh(); }
  } catch(_){}
};
refresh(); setInterval(refresh, 2000);
</script>
</body>
</html>"#;

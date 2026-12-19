use plasma_core::{DaemonReport, PlasmaEvent, ProcessId, Result};
use plasma_ipc::{
    read_frame, write_frame, IpcListener, IpcRequest, IpcResponse, IpcStream, LogTailResult,
    RequestEnvelope, ResponseEnvelope, IPC_VERSION,
};
use plasma_logs::tail_file_lines_filtered;
use plasma_platform::{current_process_stats, DaemonLock, PlasmaPaths};
use plasma_supervisor::{Supervisor, SupervisorConfig};
use plasma_web::{start_web_dashboard, WebConfig, WebServerHandle};
use regex::Regex;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{broadcast, Mutex};

struct DaemonCtx {
    sup: Supervisor,
    version: String,
    started_at: Instant,
    web: Mutex<Option<WebServerHandle>>,
    shutdown_tx: broadcast::Sender<()>,
}

/// run the plasma background daemon until shutdown signal or `kill` RPC.
pub async fn run_daemon(paths: PlasmaPaths, version: String) -> Result<()> {
    paths.ensure_dirs()?;

    // exclusive advisory lock — strictly eliminates pm2's duplicate daemon race!
    let _lock = DaemonLock::try_acquire(&paths.daemon_lock)?;
    let _ = std::fs::write(&paths.pid_file, format!("{}\n", std::process::id()));

    let mut listener = IpcListener::bind(&paths.ipc_endpoint)?;
    let sup = Supervisor::new(paths.clone(), SupervisorConfig::default());
    let (shutdown_tx, mut shutdown_rx) = broadcast::channel::<()>(4);

    let ctx = Arc::new(DaemonCtx {
        sup,
        version,
        started_at: Instant::now(),
        web: Mutex::new(None),
        shutdown_tx,
    });

    // spawn OS signal handler (SIGTERM/SIGINT/SIGQUIT -> graceful exit, SIGUSR2 -> reload logs)
    spawn_signal_handler(ctx.clone());

    tracing::info!("plasma daemon listening on {}", listener.endpoint());

    loop {
        tokio::select! {
            accept_res = listener.accept() => {
                match accept_res {
                    Ok(stream) => {
                        let ctx_clone = ctx.clone();
                        tokio::spawn(async move {
                            let _ = handle_connection(ctx_clone, stream).await;
                        });
                    }
                    Err(e) => {
                        tracing::warn!("ipc accept error: {e}");
                    }
                }
            }
            _ = shutdown_rx.recv() => {
                break;
            }
        }
    }

    // clean up optional web server & pid file
    if let Some(web) = ctx.web.lock().await.take() {
        web.stop();
    }
    let _ = std::fs::remove_file(&paths.pid_file);
    tracing::info!("plasma daemon stopped");
    Ok(())
}

fn spawn_signal_handler(ctx: Arc<DaemonCtx>) {
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            let mut sigterm = signal(SignalKind::terminate()).ok();
            let mut sigint = signal(SignalKind::interrupt()).ok();
            let mut sigquit = signal(SignalKind::quit()).ok();
            let mut sigusr2 = signal(SignalKind::user_defined2()).ok();
            let mut sighup = signal(SignalKind::hangup()).ok();
            loop {
                tokio::select! {
                    Some(_) = async { match sigterm.as_mut() { Some(s) => s.recv().await, None => std::future::pending().await } } => {
                        ctx.sup.shutdown_all(true).await;
                        let _ = ctx.shutdown_tx.send(());
                        break;
                    }
                    Some(_) = async { match sigint.as_mut() { Some(s) => s.recv().await, None => std::future::pending().await } } => {
                        ctx.sup.shutdown_all(true).await;
                        let _ = ctx.shutdown_tx.send(());
                        break;
                    }
                    Some(_) = async { match sigquit.as_mut() { Some(s) => s.recv().await, None => std::future::pending().await } } => {
                        ctx.sup.shutdown_all(true).await;
                        let _ = ctx.shutdown_tx.send(());
                        break;
                    }
                    Some(_) = async { match sigusr2.as_mut() { Some(s) => s.recv().await, None => std::future::pending().await } } => {
                        ctx.sup.reload_logs().await;
                    }
                    Some(_) = async { match sighup.as_mut() { Some(s) => s.recv().await, None => std::future::pending().await } } => {
                        // ignore SIGHUP like pm2
                    }
                }
            }
        }
        #[cfg(windows)]
        {
            let _ = tokio::signal::ctrl_c().await;
            ctx.sup.shutdown_all(true).await;
            let _ = ctx.shutdown_tx.send(());
        }
    });
}

async fn handle_connection(ctx: Arc<DaemonCtx>, mut stream: IpcStream) -> Result<()> {
    let Some(env) = read_frame::<_, RequestEnvelope>(&mut stream).await? else {
        return Ok(());
    };
    let req_id = env.id;

    // streaming event subscription mode
    if let IpcRequest::Subscribe {
        target,
        include_logs,
    } = env.request
    {
        let ack = ResponseEnvelope {
            version: IPC_VERSION,
            id: req_id,
            response: IpcResponse::Subscribed,
        };
        write_frame(&mut stream, &ack).await?;
        let mut rx = ctx.sup.subscribe();
        let target_ids: Option<Vec<ProcessId>> = match target.as_deref() {
            None | Some("all") => None,
            Some(t) => Some(ctx.sup.resolve_targets(t).await),
        };
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    if !include_logs && matches!(ev, PlasmaEvent::LogLine { .. }) {
                        continue;
                    }
                    if let Some(ref filter) = target {
                        if filter != "all" {
                            let matched = match &ev {
                                PlasmaEvent::LogLine {
                                    pm_id,
                                    name,
                                    namespace,
                                    ..
                                }
                                | PlasmaEvent::ProcessStatusChanged {
                                    pm_id,
                                    name,
                                    namespace,
                                    ..
                                } => {
                                    name == filter
                                        || namespace == filter
                                        || pm_id.to_string() == *filter
                                        || target_ids.as_ref().is_some_and(|v| v.contains(pm_id))
                                }
                                PlasmaEvent::HealthChanged { pm_id, name, .. }
                                | PlasmaEvent::ResourceAlert { pm_id, name, .. } => {
                                    name == filter || pm_id.to_string() == *filter
                                }
                                PlasmaEvent::Crash { record } => {
                                    record.process_name == *filter
                                        || record.process_id.to_string() == *filter
                                }
                                PlasmaEvent::DaemonShutdown { .. } => true,
                            };
                            if !matched {
                                continue;
                            }
                        }
                    }
                    let frame = ResponseEnvelope {
                        version: IPC_VERSION,
                        id: req_id,
                        response: IpcResponse::Event { event: ev },
                    };
                    if write_frame(&mut stream, &frame).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
        return Ok(());
    }

    let response = dispatch_request(&ctx, env.request).await;
    let reply = ResponseEnvelope {
        version: IPC_VERSION,
        id: req_id,
        response,
    };
    let _ = write_frame(&mut stream, &reply).await;
    Ok(())
}

async fn dispatch_request(ctx: &Arc<DaemonCtx>, req: IpcRequest) -> IpcResponse {
    match req {
        IpcRequest::Ping => IpcResponse::Pong {
            version: ctx.version.clone(),
            pid: std::process::id(),
            uptime_secs: ctx.started_at.elapsed().as_secs(),
        },
        IpcRequest::Version => IpcResponse::Version {
            version: ctx.version.clone(),
        },
        IpcRequest::Report => {
            let list = ctx.sup.list().await;
            let online = list.iter().filter(|p| p.status.is_running()).count();
            let (rss, cpu) = current_process_stats();
            let web_addr = ctx.web.lock().await.as_ref().map(|w| w.addr.to_string());
            IpcResponse::Report {
                report: DaemonReport {
                    version: ctx.version.clone(),
                    pid: std::process::id(),
                    uptime_secs: ctx.started_at.elapsed().as_secs(),
                    plasma_home: ctx.sup.paths.home.to_string_lossy().to_string(),
                    process_count: list.len(),
                    online_count: online,
                    daemon_rss_bytes: rss,
                    daemon_cpu_percent: cpu,
                    invocation_id: std::env::var("INVOCATION_ID").ok(),
                    web_enabled: web_addr.is_some(),
                    web_addr,
                    platform: std::env::consts::OS.to_string(),
                    arch: std::env::consts::ARCH.to_string(),
                },
            }
        }
        IpcRequest::List => IpcResponse::Processes {
            processes: ctx.sup.list().await,
        },
        IpcRequest::SystemMetrics => IpcResponse::SystemMetrics {
            metrics: ctx.sup.get_host_metrics().await,
        },
        IpcRequest::Start { spec } => match ctx.sup.start_spec(spec).await {
            Ok(processes) => IpcResponse::Processes { processes },
            Err(e) => IpcResponse::Error {
                message: e.to_string(),
            },
        },
        IpcRequest::Stop { target } => match ctx.sup.stop_target(&target).await {
            Ok(processes) => IpcResponse::Processes { processes },
            Err(e) => IpcResponse::Error {
                message: e.to_string(),
            },
        },
        IpcRequest::Restart { target, update_env } => {
            match ctx.sup.restart_target(&target, update_env).await {
                Ok(processes) => IpcResponse::Processes { processes },
                Err(e) => IpcResponse::Error {
                    message: e.to_string(),
                },
            }
        }
        IpcRequest::Reload {
            target,
            soft,
            force,
            update_env,
        } => match ctx
            .sup
            .reload_target(&target, soft, force, update_env)
            .await
        {
            Ok(processes) => IpcResponse::Processes { processes },
            Err(e) => IpcResponse::Error {
                message: e.to_string(),
            },
        },
        IpcRequest::Delete { target } => match ctx.sup.delete_target(&target).await {
            Ok(n) => IpcResponse::Ok {
                message: format!("deleted {n} process(es)"),
            },
            Err(e) => IpcResponse::Error {
                message: e.to_string(),
            },
        },
        IpcRequest::Scale { name, count } => match ctx.sup.scale_app(&name, &count).await {
            Ok(processes) => IpcResponse::Processes { processes },
            Err(e) => IpcResponse::Error {
                message: e.to_string(),
            },
        },
        IpcRequest::Describe { target } => match ctx.sup.list_by_target(&target).await {
            Ok(processes) if !processes.is_empty() => IpcResponse::Processes { processes },
            Ok(_) => IpcResponse::Error {
                message: format!("process not found: {target}"),
            },
            Err(e) => IpcResponse::Error {
                message: e.to_string(),
            },
        },
        IpcRequest::Env { pm_id } => match ctx.sup.get_process_env(pm_id).await {
            Ok((name, env)) => IpcResponse::Env { pm_id, name, env },
            Err(e) => IpcResponse::Error {
                message: e.to_string(),
            },
        },
        IpcRequest::Reset { target } => match ctx.sup.reset_target(&target).await {
            Ok(n) => IpcResponse::Ok {
                message: format!("reset metadata for {n} process(es)"),
            },
            Err(e) => IpcResponse::Error {
                message: e.to_string(),
            },
        },
        IpcRequest::SendSignal { signal, target } => {
            match ctx.sup.send_signal_target(&signal, &target).await {
                Ok(n) => IpcResponse::Ok {
                    message: format!("sent {signal} to {n} process(es)"),
                },
                Err(e) => IpcResponse::Error {
                    message: e.to_string(),
                },
            }
        }
        IpcRequest::SendStdin { pm_id, line } => match ctx.sup.send_stdin(pm_id, &line).await {
            Ok(()) => IpcResponse::Ok {
                message: "sent".into(),
            },
            Err(e) => IpcResponse::Error {
                message: e.to_string(),
            },
        },
        IpcRequest::ToggleWatch { target, enabled } => {
            match ctx.sup.toggle_watch(&target, enabled).await {
                Ok(processes) => IpcResponse::Processes { processes },
                Err(e) => IpcResponse::Error {
                    message: e.to_string(),
                },
            }
        }
        IpcRequest::Dump { force } => match ctx.sup.dump(force).await {
            Ok(n) => IpcResponse::Ok {
                message: format!(
                    "saved {n} process(es) to {}",
                    ctx.sup.paths.dump_file.display()
                ),
            },
            Err(e) => IpcResponse::Error {
                message: e.to_string(),
            },
        },
        IpcRequest::ClearDump => match ctx.sup.clear_dump().await {
            Ok(()) => IpcResponse::Ok {
                message: "cleared dump file".into(),
            },
            Err(e) => IpcResponse::Error {
                message: e.to_string(),
            },
        },
        IpcRequest::Resurrect => match ctx.sup.resurrect().await {
            Ok(processes) => IpcResponse::Processes { processes },
            Err(e) => IpcResponse::Error {
                message: e.to_string(),
            },
        },
        IpcRequest::ReloadLogs => {
            ctx.sup.reload_logs().await;
            IpcResponse::Ok {
                message: "reloaded log files".into(),
            }
        }
        IpcRequest::Flush { target } => match ctx.sup.flush_logs(target.as_deref()).await {
            Ok(()) => IpcResponse::Ok {
                message: "flushed logs".into(),
            },
            Err(e) => IpcResponse::Error {
                message: e.to_string(),
            },
        },
        IpcRequest::LogsTail {
            target,
            lines,
            out_only,
            err_only,
            filter_regex,
        } => {
            let re = filter_regex.and_then(|s| Regex::new(&s).ok());
            let procs = if target == "all" {
                ctx.sup.list().await
            } else {
                ctx.sup.list_by_target(&target).await.unwrap_or_default()
            };
            let mut entries = Vec::new();
            for p in procs {
                if !err_only {
                    let ls = tail_file_lines_filtered(
                        Path::new(&p.resolved_out_log),
                        lines,
                        re.as_ref(),
                    );
                    entries.push(LogTailResult {
                        pm_id: p.pm_id,
                        name: p.name.clone(),
                        path: p.resolved_out_log.clone(),
                        stream: "out".into(),
                        lines: ls,
                    });
                }
                if !out_only {
                    let ls = tail_file_lines_filtered(
                        Path::new(&p.resolved_err_log),
                        lines,
                        re.as_ref(),
                    );
                    entries.push(LogTailResult {
                        pm_id: p.pm_id,
                        name: p.name.clone(),
                        path: p.resolved_err_log.clone(),
                        stream: "err".into(),
                        lines: ls,
                    });
                }
            }
            IpcResponse::LogsTail { entries }
        }
        IpcRequest::History { target, limit } => IpcResponse::History {
            records: ctx.sup.get_crash_history(target.as_deref(), limit).await,
        },
        IpcRequest::HealthStatus { target } => IpcResponse::Health {
            statuses: ctx.sup.get_health_statuses(target.as_deref()).await,
        },
        IpcRequest::ConfigGet { key } => IpcResponse::Config {
            data: ctx.sup.config_get(key.as_deref()).await,
        },
        IpcRequest::ConfigSet { key, value } => match ctx.sup.config_set(&key, &value).await {
            Ok(()) => IpcResponse::Ok {
                message: format!("set {key}"),
            },
            Err(e) => IpcResponse::Error {
                message: e.to_string(),
            },
        },
        IpcRequest::ConfigUnset { key } => match ctx.sup.config_unset(&key).await {
            Ok(()) => IpcResponse::Ok {
                message: format!("unset {key}"),
            },
            Err(e) => IpcResponse::Error {
                message: e.to_string(),
            },
        },
        IpcRequest::NotifyKill => {
            ctx.sup.notify_kill().await;
            IpcResponse::Ok {
                message: "shutdown notified".into(),
            }
        }
        IpcRequest::KillDaemon { save_dump } => {
            let ctx_clone = ctx.clone();
            tokio::spawn(async move {
                ctx_clone.sup.shutdown_all(save_dump).await;
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                let _ = ctx_clone.shutdown_tx.send(());
            });
            IpcResponse::Ok {
                message: "daemon shutting down".into(),
            }
        }
        IpcRequest::WebControl {
            enable,
            bind,
            port,
            auth_token,
        } => {
            let mut slot = ctx.web.lock().await;
            if !enable {
                if let Some(h) = slot.take() {
                    h.stop();
                }
                IpcResponse::Ok {
                    message: "web dashboard stopped".into(),
                }
            } else {
                if let Some(h) = slot.take() {
                    h.stop();
                }
                let cfg = WebConfig {
                    bind: bind.unwrap_or_else(|| "127.0.0.1".into()),
                    port: port.unwrap_or(9615),
                    auth_token,
                    strip_env_vars: true,
                };
                match start_web_dashboard(ctx.sup.clone(), cfg, ctx.version.clone()).await {
                    Ok(h) => {
                        let msg = format!("web dashboard listening on http://{}", h.addr);
                        *slot = Some(h);
                        IpcResponse::Ok { message: msg }
                    }
                    Err(e) => IpcResponse::Error {
                        message: format!("failed to start web dashboard: {e}"),
                    },
                }
            }
        }
        IpcRequest::Subscribe { .. } => IpcResponse::Error {
            message: "internal subscribe routing error".into(),
        },
    }
}

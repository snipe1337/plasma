use crate::ui;
use plasma_config::{
    default_pm2_dump_path, export_specs, import_from_pm2_path, load_ecosystem, ExportFormat,
};
use plasma_core::{format_bytes, DaemonReport, ProcessSpec};
use plasma_daemon::PlasmaClient;
use plasma_ipc::{IpcRequest, IpcResponse};
use plasma_platform::which;
use std::path::Path;
use std::process::Command;
use std::time::Instant;

/// redact secret-looking values from diagnostic reports.
pub fn redact_if_secret(key: &str, value: &str) -> String {
    let u = key.to_ascii_uppercase();
    if u.contains("SECRET")
        || u.contains("TOKEN")
        || u.contains("PASSWORD")
        || u.contains("API_KEY")
        || u.contains("PRIVATE")
    {
        "[redacted]".to_string()
    } else {
        value.to_string()
    }
}

/// run `plasma doctor` health & environment diagnostics.
pub async fn run_doctor(client: &PlasmaClient, json_out: bool, color: bool) -> i32 {
    let mut checks: Vec<serde_json::Value> = Vec::new();
    let mut add = |name: &str, ok: bool, detail: String| {
        checks.push(serde_json::json!({
            "check": name,
            "ok": ok,
            "detail": detail,
        }));
        if !json_out {
            let tag = if ok {
                ui::c("ok  ", "32", color)
            } else {
                ui::c("warn", "33", color)
            };
            println!("  [{tag}] {name:<26} {detail}");
        }
    };

    if !json_out {
        println!("{} running diagnostics…", ui::prefix_info(color));
    }

    add(
        "plasma home",
        client.paths.home.exists(),
        client.paths.home.display().to_string(),
    );
    add("ipc endpoint", true, client.paths.ipc_endpoint.clone());

    let daemon_ok = match client.request(IpcRequest::Report).await {
        Ok(IpcResponse::Report { report }) => {
            add(
                "daemon status",
                true,
                format!(
                    "online (pid {}, up {}s, rss {}, procs {})",
                    report.pid,
                    report.uptime_secs,
                    format_bytes(report.daemon_rss_bytes),
                    report.process_count
                ),
            );
            true
        }
        _ => {
            add(
                "daemon status",
                false,
                "not running (will auto-start on demand)".into(),
            );
            false
        }
    };

    add(
        "dump file",
        client.paths.dump_file.exists(),
        if client.paths.dump_file.exists() {
            client.paths.dump_file.display().to_string()
        } else {
            "none yet (run `plasma save`)".into()
        },
    );

    for bin in ["node", "python3", "python", "bun", "git", "ssh"] {
        if let Some(p) = which(bin) {
            add(&format!("runtime:{bin}"), true, p.display().to_string());
        }
    }

    let pm2_dump = default_pm2_dump_path();
    if pm2_dump.exists() {
        add(
            "pm2 migration",
            true,
            format!(
                "found {} (`plasma import pm2 --dry-run`)",
                pm2_dump.display()
            ),
        );
    }

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "daemon_running": daemon_ok,
                "checks": checks,
            }))
            .unwrap_or_default()
        );
    }
    0
}

/// run `plasma benchmark` measuring actual warm CLI/IPC latency and daemon RSS.
pub async fn run_benchmark(
    client: &PlasmaClient,
    iterations: usize,
    json_out: bool,
    color: bool,
) -> i32 {
    if let Err(e) = client.ensure_daemon().await {
        eprintln!("{} {e}", ui::prefix_err(color));
        return 1;
    }

    let iters = iterations.max(5);
    let mut ping_ms = Vec::with_capacity(iters);
    let mut list_ms = Vec::with_capacity(iters);

    for _ in 0..iters {
        let t0 = Instant::now();
        let _ = client.request(IpcRequest::Ping).await;
        ping_ms.push(t0.elapsed().as_secs_f64() * 1000.0);

        let t1 = Instant::now();
        let _ = client.request(IpcRequest::List).await;
        list_ms.push(t1.elapsed().as_secs_f64() * 1000.0);
    }

    ping_ms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    list_ms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    let avg = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
    let p95 = |v: &[f64]| v[((v.len() * 95) / 100).min(v.len() - 1)];

    let report: Option<DaemonReport> = match client.request(IpcRequest::Report).await {
        Ok(IpcResponse::Report { report }) => Some(report),
        _ => None,
    };

    let exe_bytes = std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .unwrap_or(0);

    let result = serde_json::json!({
        "iterations": iters,
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "binary_size_bytes": exe_bytes,
        "daemon_rss_bytes": report.as_ref().map(|r| r.daemon_rss_bytes).unwrap_or(0),
        "daemon_cpu_percent": report.as_ref().map(|r| r.daemon_cpu_percent).unwrap_or(0.0),
        "ping_avg_ms": avg(&ping_ms),
        "ping_p95_ms": p95(&ping_ms),
        "list_avg_ms": avg(&list_ms),
        "list_p95_ms": p95(&list_ms),
    });

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&result).unwrap_or_default()
        );
    } else {
        println!(
            "{} plasma benchmark ({iters} warm iterations)",
            ui::prefix_ok(color)
        );
        println!(
            "  platform / arch : {} / {}",
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        println!("  binary size     : {}", format_bytes(exe_bytes));
        if let Some(r) = report {
            println!("  daemon rss      : {}", format_bytes(r.daemon_rss_bytes));
            println!("  daemon cpu      : {:.2}%", r.daemon_cpu_percent);
        }
        println!(
            "  ipc ping        : avg {:.2} ms  (p95 {:.2} ms)",
            avg(&ping_ms),
            p95(&ping_ms)
        );
        println!(
            "  ipc list        : avg {:.2} ms  (p95 {:.2} ms)",
            avg(&list_ms),
            p95(&list_ms)
        );
    }
    0
}

/// clean up stale pid files, temp files, and orphaned logs in `PLASMA_HOME`.
pub fn run_cleanup(client: &PlasmaClient, dry_run: bool, color: bool) -> i32 {
    let mut removed = 0usize;
    if let Ok(rd) = std::fs::read_dir(&client.paths.pids_dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) == Some("pid") {
                if let Ok(txt) = std::fs::read_to_string(&p) {
                    if let Ok(pid) = txt.trim().parse::<u32>() {
                        if !plasma_platform::process_ops::is_pid_alive(pid) {
                            if dry_run {
                                println!("would remove stale pid file: {}", p.display());
                            } else if std::fs::remove_file(&p).is_ok() {
                                removed += 1;
                            }
                        }
                    }
                }
            }
        }
    }
    // remove leftover .tmp files in PLASMA_HOME
    if let Ok(rd) = std::fs::read_dir(&client.paths.home) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) == Some("tmp") {
                if dry_run {
                    println!("would remove temp file: {}", p.display());
                } else if std::fs::remove_file(&p).is_ok() {
                    removed += 1;
                }
            }
        }
    }
    if dry_run {
        println!("{} dry-run complete", ui::prefix_info(color));
    } else {
        println!("{} cleaned {removed} stale file(s)", ui::prefix_ok(color));
    }
    0
}

/// import pm2 dump or ecosystem file (non-destructive, never kills pm2).
pub async fn run_import_pm2(
    client: &PlasmaClient,
    source: Option<&str>,
    env_name: Option<&str>,
    dry_run: bool,
    write_toml: Option<&str>,
    json_out: bool,
    color: bool,
) -> i32 {
    let path = match source {
        Some(s) => std::path::PathBuf::from(s),
        None => default_pm2_dump_path(),
    };
    let report = match import_from_pm2_path(&path, env_name, dry_run) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{} {e}", ui::prefix_err(color));
            return 1;
        }
    };

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_default()
        );
        return 0;
    }

    println!(
        "{} parsed {} app(s) from {}",
        ui::prefix_ok(color),
        report.specs.len(),
        report.source_path
    );
    for w in &report.warnings {
        println!("{} {w}", ui::prefix_warn(color));
    }
    for s in &report.specs {
        println!(
            "  - {} ({}, mode={}, instances={})",
            s.name,
            s.script,
            s.exec_mode.short(),
            s.instances
        );
    }

    if let Some(out_path) = write_toml {
        match export_specs(&report.specs, ExportFormat::Toml) {
            Ok(toml_str) => {
                if let Err(e) = std::fs::write(out_path, toml_str) {
                    eprintln!("{} failed to write {out_path}: {e}", ui::prefix_err(color));
                    return 1;
                }
                println!("{} wrote {out_path}", ui::prefix_ok(color));
                return 0;
            }
            Err(e) => {
                eprintln!("{} {e}", ui::prefix_err(color));
                return 1;
            }
        }
    }

    if dry_run {
        println!(
            "{} dry-run only — no pm2 processes touched and nothing started",
            ui::prefix_info(color)
        );
        return 0;
    }

    if let Err(e) = client.ensure_daemon().await {
        eprintln!("{} {e}", ui::prefix_err(color));
        return 1;
    }
    for spec in report.specs {
        match client
            .request(IpcRequest::Start { spec: spec.clone() })
            .await
        {
            Ok(IpcResponse::Processes { .. }) => {
                println!(
                    "{} imported and started {}",
                    ui::prefix_ok(color),
                    spec.name
                );
            }
            Ok(IpcResponse::Error { message }) => {
                eprintln!("{} failed {}: {message}", ui::prefix_err(color), spec.name);
            }
            Err(e) => {
                eprintln!("{} failed {}: {e}", ui::prefix_err(color), spec.name);
            }
            _ => {}
        }
    }
    0
}

pub async fn run_export(
    client: &PlasmaClient,
    format_name: &str,
    out_file: Option<&str>,
    color: bool,
) -> i32 {
    let fmt = match ExportFormat::from_name(format_name) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("{} {e}", ui::prefix_err(color));
            return 1;
        }
    };
    let specs: Vec<ProcessSpec> = match client.request(IpcRequest::List).await {
        Ok(IpcResponse::Processes { processes }) => processes.into_iter().map(|p| p.spec).collect(),
        Ok(IpcResponse::Error { message }) => {
            eprintln!("{} {message}", ui::prefix_err(color));
            return 1;
        }
        Err(e) => {
            eprintln!("{} {e}", ui::prefix_err(color));
            return 1;
        }
        _ => Vec::new(),
    };
    match export_specs(&specs, fmt) {
        Ok(data) => {
            if let Some(p) = out_file {
                if let Err(e) = std::fs::write(p, &data) {
                    eprintln!("{} write failed: {e}", ui::prefix_err(color));
                    return 1;
                }
                println!(
                    "{} exported {} app(s) to {p}",
                    ui::prefix_ok(color),
                    specs.len()
                );
            } else {
                println!("{data}");
            }
            0
        }
        Err(e) => {
            eprintln!("{} {e}", ui::prefix_err(color));
            1
        }
    }
}

/// ssh/git deploy runner compatible with pm2 `deploy.<env>`.
pub fn run_deploy(config_path: &str, env_name: &str, action: Option<&str>, color: bool) -> i32 {
    let eco = match load_ecosystem(Path::new(config_path), Some(env_name), None) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("{} {e}", ui::prefix_err(color));
            return 1;
        }
    };
    let Some(dep) = eco.deploy.get(env_name) else {
        eprintln!(
            "{} deploy env '{env_name}' not found in {config_path}",
            ui::prefix_err(color)
        );
        return 1;
    };
    let Some(deploy_path) = dep.path.as_deref() else {
        eprintln!(
            "{} deploy.{env_name}.path is required",
            ui::prefix_err(color)
        );
        return 1;
    };
    let act = action.unwrap_or("update");

    if act == "setup" {
        if let Some(ref pre) = dep.pre_setup {
            let _ = run_ssh_all(dep, pre, color);
        }
        let repo = dep.repo.as_deref().unwrap_or("");
        let r = dep.r#ref.as_deref().unwrap_or("origin/main");
        let cmd = format!(
            "mkdir -p {deploy_path}/shared {deploy_path}/source && \
             (test -d {deploy_path}/source/.git || git clone {repo} {deploy_path}/source) && \
             cd {deploy_path}/source && git fetch --all && git checkout {r}"
        );
        let rc = run_ssh_all(dep, &cmd, color);
        if rc == 0 {
            if let Some(ref post) = dep.post_setup {
                return run_ssh_all(dep, post, color);
            }
        }
        return rc;
    }

    if act == "exec" || act == "run" {
        eprintln!(
            "{} pass command after `deploy <file> <env> exec`",
            ui::prefix_err(color)
        );
        return 1;
    }

    // pre-deploy-local hook
    if let Some(ref local) = dep.pre_deploy_local {
        let shell = if cfg!(windows) {
            ("cmd", "/C")
        } else {
            ("sh", "-c")
        };
        let st = Command::new(shell.0).args([shell.1, local]).status();
        if !matches!(st, Ok(s) if s.success()) {
            eprintln!("{} pre-deploy-local failed", ui::prefix_err(color));
            return 1;
        }
    }

    let r = dep.r#ref.as_deref().unwrap_or("origin/main");
    let mut remote = format!("cd {deploy_path}/source && git fetch --all && git reset --hard {r}");
    if act == "revert" {
        remote = format!("cd {deploy_path}/source && git reset --hard HEAD~1");
    } else if act == "curr" || act == "current" {
        remote = format!("cd {deploy_path}/source && git rev-parse HEAD");
    } else if act == "prev" || act == "previous" {
        remote = format!("cd {deploy_path}/source && git rev-parse HEAD~1");
    }
    if let Some(ref pre) = dep.pre_deploy {
        remote = format!("{pre} && {remote}");
    }
    if act == "update" {
        if let Some(ref post) = dep.post_deploy {
            remote = format!("{remote} && {post}");
        }
    }
    run_ssh_all(dep, &remote, color)
}

fn run_ssh_all(dep: &plasma_core::DeployEnvConfig, remote_cmd: &str, color: bool) -> i32 {
    if dep.host.is_empty() {
        eprintln!("{} deploy host list is empty", ui::prefix_err(color));
        return 1;
    }
    for host in &dep.host {
        let target = match dep.user.as_deref() {
            Some(u) if !u.is_empty() => format!("{u}@{host}"),
            _ => host.clone(),
        };
        let mut cmd = Command::new("ssh");
        if let Some(port) = dep.port {
            cmd.args(["-p", &port.to_string()]);
        }
        if let Some(ref key) = dep.key {
            cmd.args(["-i", key]);
        }
        for opt in &dep.ssh_options {
            cmd.args(["-o", opt]);
        }
        cmd.arg(&target).arg(remote_cmd);
        println!("{} deploying to {target}…", ui::prefix_info(color));
        match cmd.status() {
            Ok(s) if s.success() => {}
            Ok(s) => {
                eprintln!("{} ssh to {target} exited {s}", ui::prefix_err(color));
                return 1;
            }
            Err(e) => {
                eprintln!("{} failed to invoke ssh: {e}", ui::prefix_err(color));
                return 1;
            }
        }
    }
    println!("{} deploy succeeded", ui::prefix_ok(color));
    0
}

use plasma_core::{
    format_bytes, format_uptime, HostMetrics, ProcessInfo, ProcessStatus, SortField, SortOrder,
};

pub fn color_enabled(no_color: bool) -> bool {
    !no_color && std::env::var_os("NO_COLOR").is_none()
}

pub fn c(text: &str, code: &str, color: bool) -> String {
    if color {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_string()
    }
}

pub fn prefix_ok(color: bool) -> String {
    c("[plasma]", "32", color)
}

pub fn prefix_info(color: bool) -> String {
    c("[plasma][info]", "36", color)
}

pub fn prefix_warn(color: bool) -> String {
    c("[plasma][warn]", "33", color)
}

pub fn prefix_err(color: bool) -> String {
    c("[plasma][err]", "31", color)
}

pub fn print_process_table(
    procs: &mut [ProcessInfo],
    host: Option<&HostMetrics>,
    sort: &str,
    mini: bool,
    color: bool,
) {
    let (field, order) = SortField::parse(sort);
    procs.sort_by(|a, b| {
        let ord = match field {
            SortField::Id => a.pm_id.cmp(&b.pm_id),
            SortField::Name => a.name.cmp(&b.name),
            SortField::Namespace => a.namespace.cmp(&b.namespace),
            SortField::Pid => a.pid.cmp(&b.pid),
            SortField::Cpu => a
                .monit
                .cpu_percent
                .partial_cmp(&b.monit.cpu_percent)
                .unwrap_or(std::cmp::Ordering::Equal),
            SortField::Memory => a.monit.memory_bytes.cmp(&b.monit.memory_bytes),
            SortField::Uptime => a.uptime_started_ms.cmp(&b.uptime_started_ms),
            SortField::Status => a.status.as_str().cmp(b.status.as_str()),
            SortField::Restarts => a.restart_time.cmp(&b.restart_time),
        };
        if order == SortOrder::Desc {
            ord.reverse()
        } else {
            ord
        }
    });

    let now_ms = chrono::Utc::now().timestamp_millis();

    if mini {
        for p in procs.iter() {
            let uptime = p
                .uptime_started_ms
                .map(|s| format_uptime((now_ms - s).max(0) as u64))
                .unwrap_or_else(|| "0".into());
            println!("+--- {}", p.name);
            println!("  namespace  : {}", p.namespace);
            println!(
                "  pid        : {}",
                p.pid.map(|x| x.to_string()).unwrap_or_else(|| "-".into())
            );
            println!("  plasma id  : {}", p.pm_id);
            println!("  status     : {}", p.status.as_str());
            println!("  mode       : {}", p.exec_mode.short());
            println!("  restarted  : {}", p.restart_time);
            println!("  uptime     : {uptime}");
            println!("  memory     : {}", format_bytes(p.monit.memory_bytes));
            println!("  error log  : {}", p.resolved_err_log);
            println!("  watching   : {}", if p.watching { "yes" } else { "no" });
        }
        return;
    }

    let name_w = procs
        .iter()
        .map(|p| p.name.len())
        .max()
        .unwrap_or(6)
        .clamp(6, 32);
    let ns_w = procs
        .iter()
        .map(|p| p.namespace.len())
        .max()
        .unwrap_or(7)
        .clamp(7, 16);

    let border_line = format!(
        "┌────┬{:─<nw$}┬{:─<nsw$}┬─────────┬─────────┬───────┬──────┬──────────┬────────┬──────────┬──────────┐",
        "",
        "",
        nw = name_w + 2,
        nsw = ns_w + 2,
    );
    let mid_line = format!(
        "├────┼{:─<nw$}┼{:─<nsw$}┼─────────┼─────────┼───────┼──────┼──────────┼────────┼──────────┼──────────┤",
        "",
        "",
        nw = name_w + 2,
        nsw = ns_w + 2,
    );
    let bot_line = format!(
        "└────┴{:─<nw$}┴{:─<nsw$}┴─────────┴─────────┴───────┴──────┴──────────┴────────┴──────────┴──────────┘",
        "",
        "",
        nw = name_w + 2,
        nsw = ns_w + 2,
    );

    println!("{border_line}");
    println!(
        "│ {} │ {:<nw$} │ {:<nsw$} │ {:<7} │ {:<7} │ {:<5} │ {:<4} │ {:<8} │ {:<6} │ {:<8} │ {:<8} │",
        c("id", "36;1", color),
        "name",
        "ns",
        "mode",
        "pid",
        "up",
        "↺",
        "status",
        "cpu",
        "mem",
        "watch",
        nw = name_w,
        nsw = ns_w,
    );
    println!("{mid_line}");

    if procs.is_empty() {
        let total_w = 4 + (name_w + 2) + (ns_w + 2) + 9 + 9 + 7 + 6 + 10 + 8 + 10 + 10 + 10;
        println!("│ {:<tw$} │", "no managed processes", tw = total_w - 2);
    } else {
        for p in procs.iter() {
            let uptime = p
                .uptime_started_ms
                .map(|s| format_uptime((now_ms - s).max(0) as u64))
                .unwrap_or_else(|| "0".into());
            let pid_s = p.pid.map(|x| x.to_string()).unwrap_or_else(|| "-".into());
            let st_raw = truncate(p.status.as_str(), 8);
            let st_colored = match p.status {
                ProcessStatus::Online => c(&format!("{st_raw:<8}"), "32;1", color),
                ProcessStatus::Launching | ProcessStatus::WaitingRestart => {
                    c(&format!("{st_raw:<8}"), "33;1", color)
                }
                _ => c(&format!("{st_raw:<8}"), "31;1", color),
            };
            let watch_s = if p.watching {
                c("enabled ", "32", color)
            } else {
                c("disabled", "90", color)
            };
            println!(
                "│ {:<2} │ {:<nw$} │ {:<nsw$} │ {:<7} │ {:<7} │ {:<5} │ {:<4} │ {st_colored} │ {:<6} │ {:<8} │ {watch_s} │",
                p.pm_id,
                truncate(&p.name, name_w),
                truncate(&p.namespace, ns_w),
                p.exec_mode.short(),
                truncate(&pid_s, 7),
                truncate(&uptime, 5),
                p.restart_time,
                format!("{:.1}%", p.monit.cpu_percent),
                format_bytes(p.monit.memory_bytes),
                nw = name_w,
                nsw = ns_w,
            );
        }
    }
    println!("{bot_line}");

    if let Some(h) = host {
        if h.ram_total_bytes > 0 {
            let line = format!(
                "host metrics | cpu: {:.1}% ({} cores) | ram: {:.1}% ({}/{}) | disk: ↓{} ↑{} | net: ↓{} ↑{}",
                h.cpu_percent,
                h.cpu_count,
                h.ram_percent,
                format_bytes(h.ram_used_bytes),
                format_bytes(h.ram_total_bytes),
                format_bytes(h.disk_read_bytes_per_sec as u64),
                format_bytes(h.disk_write_bytes_per_sec as u64),
                format_bytes(h.net_rx_bytes_per_sec as u64),
                format_bytes(h.net_tx_bytes_per_sec as u64),
            );
            println!("{}", c(&line, "90", color));
        }
    }
}

pub fn print_describe(p: &ProcessInfo, color: bool) {
    let now_ms = chrono::Utc::now().timestamp_millis();
    let uptime = p
        .uptime_started_ms
        .map(|s| format_uptime((now_ms - s).max(0) as u64))
        .unwrap_or_else(|| "0".into());

    println!(
        "{}",
        c(
            &format!("describing process id {} - name {}", p.pm_id, p.name),
            "36;1",
            color
        )
    );
    let rows: Vec<(&str, String)> = vec![
        ("status", p.status.as_str().to_string()),
        ("name", p.name.clone()),
        ("namespace", p.namespace.clone()),
        ("version", p.version.clone()),
        (
            "pid",
            p.pid.map(|x| x.to_string()).unwrap_or_else(|| "-".into()),
        ),
        ("restarts", p.restart_time.to_string()),
        ("unstable restarts", p.unstable_restarts.to_string()),
        ("crash loop", p.crash_loop.to_string()),
        ("uptime", uptime),
        ("script path", p.script.clone()),
        ("script args", p.args.join(" ")),
        ("interpreter", p.interpreter.clone()),
        ("interpreter args", p.interpreter_args.join(" ")),
        ("exec cwd", p.cwd.clone()),
        ("exec mode", p.exec_mode.as_pm2_str().to_string()),
        ("error log path", p.resolved_err_log.clone()),
        ("out log path", p.resolved_out_log.clone()),
        ("pid path", p.resolved_pid_file.clone()),
        (
            "watch & reload",
            if p.watching { "yes" } else { "no" }.into(),
        ),
        ("health status", p.health_status.to_string()),
        (
            "last health msg",
            p.last_health_message.clone().unwrap_or_else(|| "-".into()),
        ),
        (
            "last restart reason",
            p.last_restart_reason.clone().unwrap_or_else(|| "-".into()),
        ),
        (
            "max memory restart",
            p.spec
                .restart
                .max_memory_restart_bytes
                .map(format_bytes)
                .unwrap_or_else(|| "-".into()),
        ),
        (
            "cron restart",
            p.spec
                .restart
                .cron_restart
                .clone()
                .unwrap_or_else(|| "-".into()),
        ),
        (
            "cpu / mem",
            format!(
                "{:.1}% / {}",
                p.monit.cpu_percent,
                format_bytes(p.monit.memory_bytes)
            ),
        ),
        ("kill signal", p.spec.restart.kill_signal.clone()),
        (
            "kill timeout",
            format!("{}ms", p.spec.restart.kill_timeout_ms),
        ),
        ("treekill", p.spec.restart.treekill.to_string()),
    ];

    for (k, v) in rows {
        let label = format!("{k:<22}");
        println!("  {} : {v}", c(&label, "90", color));
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else if max <= 1 {
        "…".to_string()
    } else {
        let mut out: String = s.chars().take(max - 1).collect();
        out.push('…');
        out
    }
}

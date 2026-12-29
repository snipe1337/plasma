mod commands;
mod ui;

use clap::{CommandFactory, Parser, Subcommand};
use clap_complete::{generate, Shell};
use plasma_config::{generate_ecosystem_sample, load_ecosystem, SampleMode};
use plasma_core::{
    format_bytes, parse_bytes, parse_duration_ms, ExecMode, FilterEnv, LogType, PlasmaEvent,
    ProcessSpec, StaticServeConfig,
};
use plasma_daemon::{run_daemon, PlasmaClient};
use plasma_ipc::{IpcClient, IpcRequest, IpcResponse};
use plasma_logs::format_log_line;
use plasma_platform::{
    current_username, detect_init_system, install_startup, is_systemd_execstop_self_kill,
    uninstall_startup, InitSystem, PlasmaPaths, StartupOptions,
};
use regex::Regex;
use std::collections::BTreeMap;
use std::path::Path;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Parser)]
#[command(
    name = "plasma",
    version = VERSION,
    about = "lightweight, high-performance process manager written in rust (made by ryze / snipe1337)",
    after_help = "made by ryze (github.com/snipe1337) · discord.gg/cse · https://grave.lat"
)]
struct Cli {
    /// output machine-readable json
    #[arg(long, global = true)]
    json: bool,

    /// hide informational messages
    #[arg(short = 's', long, global = true)]
    silent: bool,

    /// disable ansi colors
    #[arg(long = "no-color", global = true)]
    no_color: bool,

    /// sort process list (field:asc|desc)
    #[arg(long, global = true, default_value = "id:asc")]
    sort: String,

    /// compacted minimal list
    #[arg(short = 'm', long = "mini-list", global = true)]
    mini_list: bool,

    /// force action (allow duplicates, empty save, override reload lock)
    #[arg(short = 'f', long, global = true)]
    force: bool,

    /// environment overlay name (env_<name>)
    #[arg(long, global = true)]
    env: Option<String>,

    /// update environment on restart/reload
    #[arg(short = 'a', long = "update-env", global = true)]
    update_env: bool,

    /// custom process name
    #[arg(short = 'n', long, global = true)]
    name: Option<String>,

    /// process namespace
    #[arg(long, global = true)]
    namespace: Option<String>,

    /// instance count (number, 'max', or -N)
    #[arg(short = 'i', long, global = true)]
    instances: Option<String>,

    /// interpreter override
    #[arg(long, global = true)]
    interpreter: Option<String>,

    /// interpreter / node args
    #[arg(long = "interpreter-args", alias = "node-args", global = true)]
    interpreter_args: Option<String>,

    /// working directory
    #[arg(long, global = true)]
    cwd: Option<String>,

    /// stdout log file
    #[arg(short = 'o', long, global = true)]
    output: Option<String>,

    /// stderr log file
    #[arg(short = 'e', long, global = true)]
    error: Option<String>,

    /// combined log file
    #[arg(short = 'l', long, global = true)]
    log: Option<String>,

    /// log format (raw or json)
    #[arg(long = "log-type", global = true)]
    log_type: Option<String>,

    /// timestamp format prefix
    #[arg(long = "log-date-format", global = true)]
    log_date_format: Option<String>,

    /// enable timestamp prefixing
    #[arg(long, global = true)]
    time: bool,

    /// disable all log storage
    #[arg(long = "disable-logs", global = true)]
    disable_logs: bool,

    /// merge logs across instances
    #[arg(long = "merge-logs", global = true)]
    merge_logs: bool,

    /// max memory before restart (e.g. 512M, 1G)
    #[arg(long = "max-memory-restart", global = true)]
    max_memory_restart: Option<String>,

    /// cron restart expression
    #[arg(short = 'c', long = "cron", alias = "cron-restart", global = true)]
    cron: Option<String>,

    /// watch files for changes
    #[arg(long, global = true)]
    watch: bool,

    /// ignore watch pattern
    #[arg(long = "ignore-watch", global = true)]
    ignore_watch: Vec<String>,

    /// watch debounce delay (ms)
    #[arg(long = "watch-delay", global = true)]
    watch_delay: Option<u64>,

    /// restart delay (ms)
    #[arg(long = "restart-delay", global = true)]
    restart_delay: Option<u64>,

    /// exponential backoff initial delay (ms)
    #[arg(long = "exp-backoff-restart-delay", global = true)]
    exp_backoff_restart_delay: Option<u64>,

    /// max unstable restarts before errored
    #[arg(long = "max-restarts", global = true)]
    max_restarts: Option<u32>,

    /// min uptime to consider start stable (e.g. 1000, 5s)
    #[arg(long = "min-uptime", global = true)]
    min_uptime: Option<String>,

    /// kill timeout before force kill (ms)
    #[arg(short = 'k', long = "kill-timeout", global = true)]
    kill_timeout: Option<u64>,

    /// listen timeout (ms)
    #[arg(long = "listen-timeout", global = true)]
    listen_timeout: Option<u64>,

    /// stop exit codes (comma separated)
    #[arg(long = "stop-exit-codes", global = true)]
    stop_exit_codes: Option<String>,

    /// disable autorestart
    #[arg(long = "no-autorestart", global = true)]
    no_autorestart: bool,

    /// disable autostart
    #[arg(long = "no-autostart", global = true)]
    no_autostart: bool,

    /// disable treekill
    #[arg(long = "no-treekill", global = true)]
    no_treekill: bool,

    /// wait for ready signal
    #[arg(long = "wait-ready", global = true)]
    wait_ready: bool,

    /// filter ambient env (true, false, key, or substring)
    #[arg(long = "filter-env", global = true)]
    filter_env: Vec<String>,

    /// only start named apps from ecosystem file
    #[arg(long, global = true)]
    only: Option<String>,

    /// attach to logs after command
    #[arg(long, global = true)]
    attach: bool,

    /// custom pid file
    #[arg(short = 'p', long, global = true)]
    pid: Option<String>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// internal background daemon entrypoint
    #[command(name = "__daemon", hide = true)]
    InternalDaemon,

    /// start a script, binary, command string, or ecosystem config
    Start {
        /// script/command/config path (defaults to plasma.toml or ecosystem.config.js)
        target: Option<String>,
        /// arguments passed to app after `--`
        #[arg(last = true)]
        app_args: Vec<String>,
    },

    /// stop process(es) by name, id, namespace, regex, or all
    Stop { target: String },

    /// restart process(es)
    Restart { target: String },

    /// reload process(es)
    Reload {
        target: String,
        #[arg(long)]
        soft: bool,
    },

    /// delete process(es)
    #[command(alias = "del")]
    Delete { target: String },

    /// list managed processes
    #[command(alias = "ls", alias = "l", alias = "ps", alias = "status")]
    List,

    /// raw json process list (pm2 compatible)
    Jlist,

    /// formatted json process list
    Prettylist,

    /// host system metrics
    #[command(alias = "sysinfos")]
    Slist,

    /// describe a process
    #[command(alias = "desc", alias = "info", alias = "show")]
    Describe { target: String },

    /// print process environment variables
    Env { pm_id: u64 },

    /// print pid(s) of a process or all
    Pid { target: Option<String> },

    /// print pm id(s) of a process name
    Id { name: String },

    /// scale an app (`+N`, `-N`, or absolute `N`)
    Scale { name: String, count: String },

    /// tail and stream logs (also supports `plasma logs flush [target]`)
    #[command(alias = "log")]
    Logs {
        #[arg(default_value = "all")]
        target: String,
        /// optional second argument (used by `plasma logs flush <target>`)
        flush_target: Option<String>,
        #[arg(long, default_value_t = 15)]
        lines: usize,
        #[arg(long)]
        err: bool,
        #[arg(long)]
        out: bool,
        #[arg(long)]
        raw: bool,
        #[arg(long)]
        nostream: bool,
        #[arg(long)]
        highlight: Option<String>,
        #[arg(long)]
        filter: Option<String>,
    },

    /// interactive ratatui monitoring dashboard
    #[command(alias = "dashboard", alias = "dash", alias = "top")]
    Monit {
        #[arg(long, default_value_t = 1000)]
        refresh: u64,
        #[arg(long, default_value_t = 50)]
        lines: usize,
    },

    /// save current process list atomically
    #[command(alias = "dump")]
    Save,

    /// clear saved process dump
    Cleardump,

    /// resurrect previously saved processes
    Resurrect,

    /// generate/install init startup script
    Startup {
        platform: Option<String>,
        #[arg(short = 'u', long)]
        user: Option<String>,
        #[arg(long)]
        hp: Option<String>,
        #[arg(long = "service-name")]
        service_name: Option<String>,
        #[arg(long = "wait-ip")]
        wait_ip: bool,
        #[arg(long)]
        print: bool,
    },

    /// remove init startup script
    Unstartup {
        platform: Option<String>,
        #[arg(short = 'u', long)]
        user: Option<String>,
        #[arg(long = "service-name")]
        service_name: Option<String>,
    },

    /// truncate log files
    Flush { target: Option<String> },

    /// reopen log file descriptors
    #[command(name = "reloadLogs")]
    ReloadLogs,

    /// reset restart counters & crash-loop state
    Reset { target: String },

    /// kill the plasma daemon and stop managed processes
    Kill,

    /// ping the plasma daemon
    Ping,

    /// print diagnostic system & daemon report
    Report,

    /// restart daemon while preserving managed process list
    #[command(alias = "updatePM2")]
    Update,

    /// start or restart from ecosystem file
    #[command(name = "startOrRestart")]
    StartOrRestart { file: String },

    /// start or reload from ecosystem file
    #[command(name = "startOrReload", alias = "startOrGracefulReload")]
    StartOrReload { file: String },

    /// send os signal to process(es)
    #[command(name = "sendSignal")]
    SendSignal { signal: String, target: String },

    /// send a line to process stdin
    Send { pm_id: u64, line: String },

    /// generate sample ecosystem config
    #[command(alias = "init")]
    Ecosystem {
        #[arg(default_value = "toml")]
        mode: String,
    },

    /// deploy using ssh/git config
    Deploy {
        file: String,
        env_name: String,
        action: Option<String>,
    },

    /// serve a static directory natively in rust
    #[command(alias = "expose")]
    Serve {
        #[arg(default_value = ".")]
        path: String,
        #[arg(default_value_t = 8080)]
        port: u16,
        #[arg(long)]
        spa: bool,
        #[arg(long)]
        ftp: bool,
        #[arg(long = "basic-auth-username")]
        basic_auth_username: Option<String>,
        #[arg(long = "basic-auth-password")]
        basic_auth_password: Option<String>,
    },

    /// read module config key
    Get { key: Option<String> },

    /// set module config key
    Set { key: String, value: String },

    /// unset module config key
    Unset { key: String },

    /// view/set config key
    #[command(alias = "conf")]
    Config {
        key: Option<String>,
        value: Option<String>,
    },

    /// import existing pm2 configuration without stopping pm2
    Import {
        /// source type (`pm2`)
        kind: String,
        /// optional dump/ecosystem file path
        path: Option<String>,
        /// validate only, do not start anything
        #[arg(long = "dry-run")]
        dry_run: bool,
        /// write converted plasma.toml to this path
        #[arg(long = "write-toml")]
        write_toml: Option<String>,
    },

    /// export managed processes to toml/json/yaml/pm2
    Export {
        #[arg(default_value = "toml")]
        format: String,
        #[arg(short = 'o', long)]
        out: Option<String>,
    },

    /// inspect plasma environment & daemon health
    Doctor,

    /// benchmark warm ipc latency, binary size, and daemon rss
    Benchmark {
        #[arg(long, default_value_t = 25)]
        iterations: usize,
    },

    /// show crash & restart history
    History {
        target: Option<String>,
        #[arg(long, default_value_t = 30)]
        limit: usize,
    },

    /// show health check status for managed processes
    Health { target: Option<String> },

    /// clean stale pid and temp files
    Cleanup {
        #[arg(long = "dry-run")]
        dry_run: bool,
    },

    /// enable/disable optional localhost web dashboard
    Web {
        /// action: start | stop
        #[arg(default_value = "start")]
        action: String,
        #[arg(long, default_value = "127.0.0.1")]
        bind: String,
        #[arg(long, default_value_t = 9615)]
        port: u16,
        #[arg(long)]
        token: Option<String>,
    },

    /// print shell completion script
    Completion {
        #[arg(default_value = "bash")]
        shell: Shell,
    },

    /// show quick examples
    Examples,
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let color = ui::color_enabled(cli.no_color);
    let paths = PlasmaPaths::from_env();

    // hidden daemon entrypoint
    if matches!(cli.command, Some(Commands::InternalDaemon)) {
        tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| "info".into()),
            )
            .with_ansi(false)
            .init();
        if let Err(e) = run_daemon(paths, VERSION.to_string()).await {
            eprintln!("daemon error: {e}");
            std::process::exit(1);
        }
        return;
    }

    let client = PlasmaClient::new(paths);
    let code = dispatch(cli, &client, color).await;
    std::process::exit(code);
}

async fn dispatch(mut cli: Cli, client: &PlasmaClient, color: bool) -> i32 {
    let Some(cmd) = cli.command.take() else {
        let mut c = Cli::command();
        let _ = c.print_help();
        println!();
        return 1;
    };

    match cmd {
        Commands::InternalDaemon => 0,

        Commands::Start { target, app_args } => {
            if let Err(e) = client.ensure_daemon().await {
                eprintln!("{} {e}", ui::prefix_err(color));
                return 1;
            }
            let tgt = target.unwrap_or_else(|| {
                if Path::new("plasma.toml").exists() {
                    "plasma.toml".into()
                } else {
                    "ecosystem.config.js".into()
                }
            });

            if is_ecosystem_file(&tgt) {
                let only: Option<Vec<String>> = cli.only.as_deref().map(|s| {
                    s.split([',', ' '])
                        .filter(|p| !p.is_empty())
                        .map(|p| p.to_string())
                        .collect()
                });
                let eco = match load_ecosystem(Path::new(&tgt), cli.env.as_deref(), only.as_deref())
                {
                    Ok(e) => e,
                    Err(e) => {
                        eprintln!("{} {e}", ui::prefix_err(color));
                        return 1;
                    }
                };
                let eco_dir = Path::new(&tgt)
                    .canonicalize()
                    .ok()
                    .and_then(|p| p.parent().map(|d| d.to_string_lossy().to_string()));
                let mut all_procs = Vec::new();
                for mut spec in eco.apps {
                    if spec.cwd.is_none() {
                        spec.cwd = eco_dir.clone();
                    }
                    apply_cli_overrides(&mut spec, &cli, &app_args);
                    match client.request(IpcRequest::Start { spec }).await {
                        Ok(IpcResponse::Processes { mut processes }) => {
                            all_procs.append(&mut processes);
                        }
                        Ok(IpcResponse::Error { message }) => {
                            eprintln!("{} {message}", ui::prefix_err(color));
                            return 1;
                        }
                        Err(e) => {
                            eprintln!("{} {e}", ui::prefix_err(color));
                            return 1;
                        }
                        _ => {}
                    }
                }
                if cli.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&all_procs).unwrap_or_default()
                    );
                } else if !cli.silent {
                    show_table(client, &cli.sort, cli.mini_list, color).await;
                }
                return 0;
            }

            // pm2 parity: `plasma start <id|name|namespace|all>` starts/restarts an existing
            // managed process when the target isn't a local file or command string with spaces.
            if !tgt.contains(' ') && !Path::new(&tgt).exists() && !cli.force {
                if let Ok(IpcResponse::Processes { processes }) =
                    client.request(IpcRequest::List).await
                {
                    let matches_existing = tgt.eq_ignore_ascii_case("all")
                        || processes.iter().any(|p| {
                            p.pm_id.to_string() == tgt || p.name == tgt || p.namespace == tgt
                        });
                    if matches_existing {
                        let update_env = cli.update_env.then(|| std::env::vars().collect());
                        return simple_proc_action(
                            client,
                            IpcRequest::Restart {
                                target: tgt,
                                update_env,
                            },
                            &cli,
                            color,
                        )
                        .await;
                    }
                }
            }

            let raw_name = cli.name.clone().unwrap_or_else(|| {
                if tgt.contains(' ') {
                    tgt.clone()
                } else {
                    let base = Path::new(&tgt)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(&tgt);
                    match base.rfind('.') {
                        Some(dot) if dot > 0 => base[..dot].to_string(),
                        _ => base.to_string(),
                    }
                }
            });
            let mut spec = ProcessSpec::new(raw_name, tgt);
            apply_cli_overrides(&mut spec, &cli, &app_args);

            match client.request(IpcRequest::Start { spec }).await {
                Ok(IpcResponse::Processes { processes }) => {
                    if cli.json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&processes).unwrap_or_default()
                        );
                    } else if !cli.silent {
                        println!(
                            "{} started {} process(es)",
                            ui::prefix_ok(color),
                            processes.len()
                        );
                        show_table(client, &cli.sort, cli.mini_list, color).await;
                    }
                    if cli.attach {
                        return stream_logs(
                            client, "all", 15, false, false, false, None, None, color,
                        )
                        .await;
                    }
                    0
                }
                Ok(IpcResponse::Error { message }) => {
                    eprintln!("{} {message}", ui::prefix_err(color));
                    1
                }
                Err(e) => {
                    eprintln!("{} {e}", ui::prefix_err(color));
                    1
                }
                _ => 1,
            }
        }

        Commands::Stop { target } => {
            simple_proc_action(client, IpcRequest::Stop { target }, &cli, color).await
        }
        Commands::Restart { target } => {
            let update_env = cli.update_env.then(|| std::env::vars().collect());
            simple_proc_action(
                client,
                IpcRequest::Restart { target, update_env },
                &cli,
                color,
            )
            .await
        }
        Commands::Reload { target, soft } => {
            let update_env = cli.update_env.then(|| std::env::vars().collect());
            simple_proc_action(
                client,
                IpcRequest::Reload {
                    target,
                    soft,
                    force: cli.force,
                    update_env,
                },
                &cli,
                color,
            )
            .await
        }
        Commands::Delete { target } => {
            match client
                .ensure_and_request(IpcRequest::Delete { target })
                .await
            {
                Ok(IpcResponse::Ok { message }) => {
                    if cli.json {
                        println!("{}", serde_json::json!({ "ok": true, "message": message }));
                    } else if !cli.silent {
                        println!("{} {message}", ui::prefix_ok(color));
                        show_table(client, &cli.sort, cli.mini_list, color).await;
                    }
                    0
                }
                Ok(IpcResponse::Error { message }) => {
                    eprintln!("{} {message}", ui::prefix_err(color));
                    1
                }
                Err(e) => {
                    eprintln!("{} {e}", ui::prefix_err(color));
                    1
                }
                _ => 1,
            }
        }
        Commands::List => {
            if let Err(e) = client.ensure_daemon().await {
                eprintln!("{} {e}", ui::prefix_err(color));
                return 1;
            }
            if cli.json {
                return print_jlist(client, true).await;
            }
            show_table(client, &cli.sort, cli.mini_list, color).await;
            0
        }
        Commands::Jlist => {
            if client.ensure_daemon().await.is_err() {
                println!("[]");
                return 0;
            }
            print_jlist(client, false).await
        }
        Commands::Prettylist => {
            if let Err(e) = client.ensure_daemon().await {
                eprintln!("{} {e}", ui::prefix_err(color));
                return 1;
            }
            print_jlist(client, true).await
        }
        Commands::Slist => match client.ensure_and_request(IpcRequest::SystemMetrics).await {
            Ok(IpcResponse::SystemMetrics { metrics }) => {
                if cli.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&metrics).unwrap_or_default()
                    );
                } else {
                    println!(
                        "cpu   : {:.1}% ({} cores, {})",
                        metrics.cpu_percent, metrics.cpu_count, metrics.cpu_brand
                    );
                    println!(
                        "ram   : {:.1}% ({} / {})",
                        metrics.ram_percent,
                        format_bytes(metrics.ram_used_bytes),
                        format_bytes(metrics.ram_total_bytes)
                    );
                    println!(
                        "disk  : ↓{} ↑{}",
                        format_bytes(metrics.disk_read_bytes_per_sec as u64),
                        format_bytes(metrics.disk_write_bytes_per_sec as u64)
                    );
                    println!(
                        "net   : ↓{} ↑{}",
                        format_bytes(metrics.net_rx_bytes_per_sec as u64),
                        format_bytes(metrics.net_tx_bytes_per_sec as u64)
                    );
                }
                0
            }
            Ok(IpcResponse::Error { message }) => {
                eprintln!("{} {message}", ui::prefix_err(color));
                1
            }
            Err(e) => {
                eprintln!("{} {e}", ui::prefix_err(color));
                1
            }
            _ => 1,
        },
        Commands::Describe { target } => {
            match client
                .ensure_and_request(IpcRequest::Describe { target })
                .await
            {
                Ok(IpcResponse::Processes { processes }) => {
                    if cli.json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&processes).unwrap_or_default()
                        );
                    } else {
                        for p in &processes {
                            ui::print_describe(p, color);
                        }
                    }
                    0
                }
                Ok(IpcResponse::Error { message }) => {
                    eprintln!("{} {message}", ui::prefix_err(color));
                    1
                }
                Err(e) => {
                    eprintln!("{} {e}", ui::prefix_err(color));
                    1
                }
                _ => 1,
            }
        }
        Commands::Env { pm_id } => match client.ensure_and_request(IpcRequest::Env { pm_id }).await
        {
            Ok(IpcResponse::Env { env, .. }) => {
                if cli.json {
                    let redacted: BTreeMap<String, String> = env
                        .into_iter()
                        .map(|(k, v)| {
                            let rv = commands::redact_if_secret(&k, &v);
                            (k, rv)
                        })
                        .collect();
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&redacted).unwrap_or_default()
                    );
                } else {
                    for (k, v) in env {
                        let rv = commands::redact_if_secret(&k, &v);
                        println!("{k}: {}", ui::c(&rv, "32", color));
                    }
                }
                0
            }
            Ok(IpcResponse::Error { message }) => {
                eprintln!("{} {message}", ui::prefix_err(color));
                1
            }
            Err(e) => {
                eprintln!("{} {e}", ui::prefix_err(color));
                1
            }
            _ => 1,
        },
        Commands::Pid { target } => match client.ensure_and_request(IpcRequest::List).await {
            Ok(IpcResponse::Processes { processes }) => {
                let t = target.unwrap_or_else(|| "all".into());
                for p in processes {
                    if t == "all" || p.name == t || p.pm_id.to_string() == t {
                        if let Some(pid) = p.pid {
                            println!("{pid}");
                        }
                    }
                }
                0
            }
            Err(e) => {
                eprintln!("{} {e}", ui::prefix_err(color));
                1
            }
            _ => 1,
        },
        Commands::Id { name } => match client.ensure_and_request(IpcRequest::List).await {
            Ok(IpcResponse::Processes { processes }) => {
                let ids: Vec<u64> = processes
                    .into_iter()
                    .filter(|p| p.name == name)
                    .map(|p| p.pm_id)
                    .collect();
                println!("{}", serde_json::to_string(&ids).unwrap_or_default());
                0
            }
            Err(e) => {
                eprintln!("{} {e}", ui::prefix_err(color));
                1
            }
            _ => 1,
        },
        Commands::Scale { name, count } => {
            simple_proc_action(client, IpcRequest::Scale { name, count }, &cli, color).await
        }
        Commands::Logs {
            target,
            flush_target,
            lines,
            err,
            out,
            raw,
            nostream,
            highlight,
            filter,
        } => {
            if target.eq_ignore_ascii_case("flush") {
                return simple_ok_action(
                    client,
                    IpcRequest::Flush {
                        target: flush_target,
                    },
                    cli.json,
                    color,
                )
                .await;
            }
            if let Some(extra) = flush_target {
                eprintln!(
                    "{} unexpected argument '{extra}' (did you mean `plasma logs {target}` or `plasma flush {extra}`?)",
                    ui::prefix_err(color)
                );
                return 2;
            }
            stream_logs(
                client,
                &target,
                lines,
                out,
                err,
                raw,
                nostream.then_some(()),
                filter.or(highlight),
                color,
            )
            .await
        }
        Commands::Monit { refresh, lines } => {
            match plasma_tui::run_dashboard(client, refresh, lines).await {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("{} {e}", ui::prefix_err(color));
                    1
                }
            }
        }
        Commands::Save => {
            simple_ok_action(
                client,
                IpcRequest::Dump { force: cli.force },
                cli.json,
                color,
            )
            .await
        }
        Commands::Cleardump => {
            simple_ok_action(client, IpcRequest::ClearDump, cli.json, color).await
        }
        Commands::Resurrect => simple_proc_action(client, IpcRequest::Resurrect, &cli, color).await,
        Commands::Startup {
            platform,
            user,
            hp,
            service_name,
            wait_ip,
            print,
        } => {
            let init = match platform.as_deref() {
                Some(p) => match InitSystem::from_name(p) {
                    Some(i) => i,
                    None => {
                        eprintln!("{} unknown init platform: {p}", ui::prefix_err(color));
                        return 1;
                    }
                },
                None => match detect_init_system() {
                    Some(i) => i,
                    None => {
                        eprintln!("{} could not detect init system", ui::prefix_err(color));
                        return 1;
                    }
                },
            };
            let u = user.unwrap_or_else(current_username);
            let opts = StartupOptions {
                plasma_bin: std::env::current_exe()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|_| "plasma".into()),
                plasma_home: hp.unwrap_or_else(|| client.paths.home.to_string_lossy().to_string()),
                service_name: service_name.unwrap_or_else(|| format!("plasma-{u}")),
                user: u,
                wait_ip,
            };
            if print {
                println!("{}", plasma_platform::generate_startup_script(init, &opts));
                return 0;
            }
            match install_startup(init, &opts) {
                Ok(msg) => {
                    println!("{} {msg}", ui::prefix_ok(color));
                    0
                }
                Err(e) => {
                    eprintln!("{} {e}", ui::prefix_err(color));
                    1
                }
            }
        }
        Commands::Unstartup {
            platform,
            user,
            service_name,
        } => {
            let init = match platform.as_deref() {
                Some(p) => InitSystem::from_name(p),
                None => detect_init_system(),
            };
            let Some(init) = init else {
                eprintln!("{} could not detect init system", ui::prefix_err(color));
                return 1;
            };
            let u = user.unwrap_or_else(current_username);
            let opts = StartupOptions {
                plasma_bin: "plasma".into(),
                plasma_home: client.paths.home.to_string_lossy().to_string(),
                service_name: service_name.unwrap_or_else(|| format!("plasma-{u}")),
                user: u,
                wait_ip: false,
            };
            match uninstall_startup(init, &opts) {
                Ok(msg) => {
                    println!("{} {msg}", ui::prefix_ok(color));
                    0
                }
                Err(e) => {
                    eprintln!("{} {e}", ui::prefix_err(color));
                    1
                }
            }
        }
        Commands::Flush { target } => {
            simple_ok_action(client, IpcRequest::Flush { target }, cli.json, color).await
        }
        Commands::ReloadLogs => {
            simple_ok_action(client, IpcRequest::ReloadLogs, cli.json, color).await
        }
        Commands::Reset { target } => {
            simple_ok_action(client, IpcRequest::Reset { target }, cli.json, color).await
        }
        Commands::Kill => {
            // systemd ExecStop=plasma kill self-kill guard (#5000)
            let inv_id = match client.request(IpcRequest::Report).await {
                Ok(IpcResponse::Report { report }) => report.invocation_id,
                Err(_) => {
                    if !cli.silent {
                        println!("{} daemon not running", ui::prefix_info(color));
                    }
                    return 0;
                }
                _ => None,
            };
            if is_systemd_execstop_self_kill(inv_id.as_deref()) {
                return 0;
            }
            let _ = client.request(IpcRequest::NotifyKill).await;
            match client
                .request(IpcRequest::KillDaemon { save_dump: false })
                .await
            {
                Ok(IpcResponse::Ok { message }) => {
                    if cli.json {
                        println!("{}", serde_json::json!({ "ok": true, "message": message }));
                    } else if !cli.silent {
                        println!("{} {message}", ui::prefix_ok(color));
                    }
                    0
                }
                Ok(IpcResponse::Error { message }) => {
                    eprintln!("{} {message}", ui::prefix_err(color));
                    1
                }
                Err(e) => {
                    eprintln!("{} {e}", ui::prefix_err(color));
                    1
                }
                _ => 1,
            }
        }
        Commands::Ping => match client.ping().await {
            Ok((ver, pid, up)) => {
                if cli.json {
                    println!(
                        "{}",
                        serde_json::json!({ "ok": true, "version": ver, "pid": pid, "uptime_secs": up })
                    );
                } else {
                    println!(
                        "{} pong (v{ver}, pid {pid}, up {up}s)",
                        ui::prefix_ok(color)
                    );
                }
                0
            }
            Err(_) => {
                if cli.json {
                    println!(
                        "{}",
                        serde_json::json!({ "ok": false, "error": "daemon not running" })
                    );
                } else {
                    eprintln!("{} daemon not running", ui::prefix_err(color));
                }
                1
            }
        },
        Commands::Report => {
            match client.request(IpcRequest::Report).await {
                Ok(IpcResponse::Report { report }) => {
                    if cli.json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&report).unwrap_or_default()
                        );
                    } else {
                        println!("```");
                        println!("plasma report ({})", chrono::Utc::now().to_rfc3339());
                        println!("version     : {}", report.version);
                        println!("platform    : {} / {}", report.platform, report.arch);
                        println!("daemon pid  : {}", report.pid);
                        println!("uptime      : {}s", report.uptime_secs);
                        println!("daemon rss  : {}", format_bytes(report.daemon_rss_bytes));
                        println!("daemon cpu  : {:.2}%", report.daemon_cpu_percent);
                        println!(
                            "processes   : {} ({} online)",
                            report.process_count, report.online_count
                        );
                        println!("home        : {}", report.plasma_home);
                        if let Some(w) = report.web_addr {
                            println!("web         : http://{w}");
                        }
                        println!("made by ryze (github.com/snipe1337) · discord.gg/cse · https://grave.lat");
                        println!("```");
                    }
                    0
                }
                Err(e) => {
                    eprintln!("{} {e}", ui::prefix_err(color));
                    1
                }
                _ => 1,
            }
        }
        Commands::Update => {
            if client.is_running().await {
                let _ = client.request(IpcRequest::Dump { force: false }).await;
                let _ = client
                    .request(IpcRequest::KillDaemon { save_dump: false })
                    .await;
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
            if let Err(e) = client.ensure_daemon().await {
                eprintln!("{} {e}", ui::prefix_err(color));
                return 1;
            }
            simple_proc_action(client, IpcRequest::Resurrect, &cli, color).await
        }
        Commands::StartOrRestart { file } | Commands::StartOrReload { file } => {
            if let Err(e) = client.ensure_daemon().await {
                eprintln!("{} {e}", ui::prefix_err(color));
                return 1;
            }
            let eco = match load_ecosystem(Path::new(&file), cli.env.as_deref(), None) {
                Ok(e) => e,
                Err(e) => {
                    eprintln!("{} {e}", ui::prefix_err(color));
                    return 1;
                }
            };
            let existing = match client.request(IpcRequest::List).await {
                Ok(IpcResponse::Processes { processes }) => processes,
                _ => Vec::new(),
            };
            for mut spec in eco.apps {
                if existing.iter().any(|p| p.name == spec.name) {
                    let _ = client
                        .request(IpcRequest::Reload {
                            target: spec.name,
                            soft: true,
                            force: cli.force,
                            update_env: cli.update_env.then(|| spec.env.clone()),
                        })
                        .await;
                } else {
                    apply_cli_overrides(&mut spec, &cli, &[]);
                    let _ = client.request(IpcRequest::Start { spec }).await;
                }
            }
            show_table(client, &cli.sort, cli.mini_list, color).await;
            0
        }
        Commands::SendSignal { signal, target } => {
            simple_ok_action(
                client,
                IpcRequest::SendSignal { signal, target },
                cli.json,
                color,
            )
            .await
        }
        Commands::Send { pm_id, line } => {
            simple_ok_action(
                client,
                IpcRequest::SendStdin { pm_id, line },
                cli.json,
                color,
            )
            .await
        }
        Commands::Ecosystem { mode } => {
            let m = SampleMode::from_opt(Some(&mode));
            let content = generate_ecosystem_sample(m);
            let out = m.filename();
            if Path::new(out).exists() && !cli.force {
                eprintln!(
                    "{} {out} already exists (use --force to overwrite)",
                    ui::prefix_err(color)
                );
                return 1;
            }
            match std::fs::write(out, content) {
                Ok(()) => {
                    println!("{} generated {out}", ui::prefix_ok(color));
                    0
                }
                Err(e) => {
                    eprintln!("{} {e}", ui::prefix_err(color));
                    1
                }
            }
        }
        Commands::Deploy {
            file,
            env_name,
            action,
        } => commands::run_deploy(&file, &env_name, action.as_deref(), color),
        Commands::Serve {
            path,
            port,
            spa,
            ftp,
            basic_auth_username,
            basic_auth_password,
        } => {
            let name = cli
                .name
                .clone()
                .unwrap_or_else(|| format!("static-page-server-{port}"));
            let mut spec = ProcessSpec::new(name, "plasma-serve");
            spec.static_serve = Some(StaticServeConfig {
                path,
                port,
                host: "0.0.0.0".into(),
                spa,
                ftp,
                homepage: "index.html".into(),
                basic_auth_username,
                basic_auth_password,
            });
            spec.force = cli.force;
            simple_proc_action(client, IpcRequest::Start { spec }, &cli, color).await
        }
        Commands::Get { key } => {
            match client
                .ensure_and_request(IpcRequest::ConfigGet { key })
                .await
            {
                Ok(IpcResponse::Config { data }) => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&data).unwrap_or_default()
                    );
                    0
                }
                Ok(IpcResponse::Error { message }) => {
                    eprintln!("{} {message}", ui::prefix_err(color));
                    1
                }
                Err(e) => {
                    eprintln!("{} {e}", ui::prefix_err(color));
                    1
                }
                _ => 1,
            }
        }
        Commands::Set { key, value } => {
            simple_ok_action(
                client,
                IpcRequest::ConfigSet { key, value },
                cli.json,
                color,
            )
            .await
        }
        Commands::Unset { key } => {
            simple_ok_action(client, IpcRequest::ConfigUnset { key }, cli.json, color).await
        }
        Commands::Config { key, value } => match (key, value) {
            (Some(k), Some(v)) => {
                simple_ok_action(
                    client,
                    IpcRequest::ConfigSet { key: k, value: v },
                    cli.json,
                    color,
                )
                .await
            }
            (k, None) => match client
                .ensure_and_request(IpcRequest::ConfigGet { key: k })
                .await
            {
                Ok(IpcResponse::Config { data }) => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&data).unwrap_or_default()
                    );
                    0
                }
                Err(e) => {
                    eprintln!("{} {e}", ui::prefix_err(color));
                    1
                }
                _ => 1,
            },
            _ => 1,
        },
        Commands::Import {
            kind,
            path,
            dry_run,
            write_toml,
        } => {
            if !kind.eq_ignore_ascii_case("pm2") {
                eprintln!(
                    "{} unsupported import source '{kind}' (expected 'pm2')",
                    ui::prefix_err(color)
                );
                return 1;
            }
            commands::run_import_pm2(
                client,
                path.as_deref(),
                cli.env.as_deref(),
                dry_run,
                write_toml.as_deref(),
                cli.json,
                color,
            )
            .await
        }
        Commands::Export { format, out } => {
            commands::run_export(client, &format, out.as_deref(), color).await
        }
        Commands::Doctor => commands::run_doctor(client, cli.json, color).await,
        Commands::Benchmark { iterations } => {
            commands::run_benchmark(client, iterations, cli.json, color).await
        }
        Commands::History { target, limit } => {
            match client
                .ensure_and_request(IpcRequest::History { target, limit })
                .await
            {
                Ok(IpcResponse::History { records }) => {
                    if cli.json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&records).unwrap_or_default()
                        );
                    } else if records.is_empty() {
                        println!("{} no crash history recorded", ui::prefix_info(color));
                    } else {
                        for r in records {
                            println!(
                                "{}  {} (id {})  exit={:?}  up={}ms  loop={}  {}",
                                r.timestamp.format("%Y-%m-%d %H:%M:%S"),
                                r.process_name,
                                r.process_id,
                                r.exit_code,
                                r.uptime_ms,
                                r.crash_loop,
                                r.reason
                            );
                        }
                    }
                    0
                }
                Err(e) => {
                    eprintln!("{} {e}", ui::prefix_err(color));
                    1
                }
                _ => 1,
            }
        }
        Commands::Health { target } => {
            match client
                .ensure_and_request(IpcRequest::HealthStatus { target })
                .await
            {
                Ok(IpcResponse::Health { statuses }) => {
                    if cli.json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&statuses).unwrap_or_default()
                        );
                    } else {
                        for (id, name, st, msg) in statuses {
                            println!(
                                "  [{id}] {name:<20} {:<10} {}",
                                st.to_string(),
                                msg.unwrap_or_else(|| "-".into())
                            );
                        }
                    }
                    0
                }
                Err(e) => {
                    eprintln!("{} {e}", ui::prefix_err(color));
                    1
                }
                _ => 1,
            }
        }
        Commands::Cleanup { dry_run } => commands::run_cleanup(client, dry_run, color),
        Commands::Web {
            action,
            bind,
            port,
            token,
        } => {
            let enable = !matches!(
                action.to_ascii_lowercase().as_str(),
                "stop" | "off" | "disable"
            );
            simple_ok_action(
                client,
                IpcRequest::WebControl {
                    enable,
                    bind: Some(bind),
                    port: Some(port),
                    auth_token: token,
                },
                cli.json,
                color,
            )
            .await
        }
        Commands::Completion { shell } => {
            let mut cmd = Cli::command();
            generate(shell, &mut cmd, "plasma", &mut std::io::stdout());
            0
        }
        Commands::Examples => {
            println!("plasma quick examples:");
            println!("  plasma start app.js");
            println!("  plasma start main.py --name worker");
            println!("  plasma start ./server --instances 4");
            println!("  plasma start \"npm run start\"");
            println!("  plasma start plasma.toml");
            println!("  plasma start ecosystem.config.js --env production");
            println!("  plasma list --sort memory:desc");
            println!("  plasma monit");
            println!("  plasma logs api --lines 50 --filter ERROR");
            println!("  plasma scale api +2");
            println!("  plasma save && plasma startup");
            println!("  plasma import pm2 --dry-run");
            println!("  plasma export toml -o plasma.toml");
            println!("  plasma doctor");
            println!("  plasma benchmark");
            println!("  plasma web start --port 9615 --token secret");
            0
        }
    }
}

fn is_ecosystem_file(target: &str) -> bool {
    let lower = target.to_ascii_lowercase();
    (lower.ends_with(".toml")
        || lower.ends_with(".json")
        || lower.ends_with(".json5")
        || lower.ends_with(".yaml")
        || lower.ends_with(".yml")
        || lower.ends_with(".config.js")
        || lower.ends_with(".config.cjs")
        || lower.ends_with(".config.mjs"))
        && Path::new(target).exists()
}

fn apply_cli_overrides(spec: &mut ProcessSpec, cli: &Cli, app_args: &[String]) {
    if let Some(ref ns) = cli.namespace {
        spec.namespace = ns.clone();
    }
    if !app_args.is_empty() {
        spec.args = app_args.to_vec();
    }
    if let Some(ref itp) = cli.interpreter {
        spec.interpreter = Some(itp.clone());
    }
    if let Some(ref ia) = cli.interpreter_args {
        spec.interpreter_args = plasma_core::split_args_safe(ia);
    }
    if let Some(ref cwd) = cli.cwd {
        let p = Path::new(cwd);
        let abs = if p.is_absolute() {
            p.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cur| cur.join(p))
                .unwrap_or_else(|_| p.to_path_buf())
        };
        spec.cwd = Some(abs.to_string_lossy().to_string());
    } else if spec.cwd.is_none() {
        // default to caller's shell cwd (matching pm2), never the daemon's cwd
        spec.cwd = std::env::current_dir()
            .ok()
            .map(|p| p.to_string_lossy().to_string());
    }
    if let Some(ref inst) = cli.instances {
        spec.instances = if inst.eq_ignore_ascii_case("max") {
            spec.exec_mode = ExecMode::Cluster;
            0
        } else {
            let n = inst.parse::<i32>().unwrap_or(1);
            if n != 1 {
                spec.exec_mode = ExecMode::Cluster;
            }
            n
        };
    }
    if let Some(ref o) = cli.output {
        spec.logs.out_file = Some(o.clone());
    }
    if let Some(ref e) = cli.error {
        spec.logs.error_file = Some(e.clone());
    }
    if let Some(ref l) = cli.log {
        spec.logs.log_file = Some(l.clone());
    }
    if let Some(ref lt) = cli.log_type {
        spec.logs.log_type = if lt.eq_ignore_ascii_case("json") {
            LogType::Json
        } else {
            LogType::Raw
        };
    }
    if let Some(ref df) = cli.log_date_format {
        spec.logs.log_date_format = Some(df.clone());
    } else if cli.time {
        spec.logs.log_date_format = Some("%Y-%m-%dT%H:%M:%S".into());
    }
    if cli.disable_logs {
        spec.logs.disable_logs = true;
    }
    if cli.merge_logs {
        spec.logs.merge_logs = true;
    }
    if let Some(ref mm) = cli.max_memory_restart {
        if let Ok(b) = parse_bytes(mm) {
            spec.restart.max_memory_restart_bytes = Some(b);
        }
    }
    if let Some(ref cr) = cli.cron {
        spec.restart.cron_restart = Some(cr.clone());
    }
    if cli.watch {
        spec.watch.enabled = true;
    }
    if !cli.ignore_watch.is_empty() {
        spec.watch.ignore = cli.ignore_watch.clone();
    }
    if let Some(wd) = cli.watch_delay {
        spec.watch.delay_ms = wd;
    }
    if let Some(rd) = cli.restart_delay {
        spec.restart.restart_delay_ms = rd;
    }
    if let Some(eb) = cli.exp_backoff_restart_delay {
        spec.restart.exp_backoff_restart_delay_ms = Some(eb);
    }
    if let Some(mr) = cli.max_restarts {
        spec.restart.max_restarts = mr;
    }
    if let Some(ref mu) = cli.min_uptime {
        if let Ok(ms) = parse_duration_ms(mu) {
            spec.restart.min_uptime_ms = ms;
        }
    }
    if let Some(kt) = cli.kill_timeout {
        spec.restart.kill_timeout_ms = kt;
    }
    if let Some(lt) = cli.listen_timeout {
        spec.restart.listen_timeout_ms = lt;
    }
    if let Some(ref sc) = cli.stop_exit_codes {
        spec.restart.stop_exit_codes = sc
            .split([',', ' '])
            .filter_map(|p| p.trim().parse::<i32>().ok())
            .collect();
    }
    if cli.no_autorestart {
        spec.restart.autorestart = false;
    }
    if cli.no_autostart {
        spec.restart.autostart = false;
    }
    if cli.no_treekill {
        spec.restart.treekill = false;
    }
    if cli.wait_ready {
        spec.restart.wait_ready = true;
    }
    if !cli.filter_env.is_empty() {
        spec.filter_env = if cli.filter_env.len() == 1 {
            match cli.filter_env[0].to_ascii_lowercase().as_str() {
                "true" => FilterEnv::AllowBaseOnly(true),
                "false" => FilterEnv::AllowBaseOnly(false),
                _ => FilterEnv::Exact(cli.filter_env[0].clone()),
            }
        } else {
            FilterEnv::Substrings(cli.filter_env.clone())
        };
    }
    if let Some(ref p) = cli.pid {
        spec.pid_file = Some(p.clone());
    }
    if cli.force {
        spec.force = true;
    }
    // preserve explicit env vars only when empty
    let _ = BTreeMap::<String, String>::new();
}

async fn show_table(client: &PlasmaClient, sort: &str, mini: bool, color: bool) {
    let mut procs = match client.request(IpcRequest::List).await {
        Ok(IpcResponse::Processes { processes }) => processes,
        _ => Vec::new(),
    };
    let host = match client.request(IpcRequest::SystemMetrics).await {
        Ok(IpcResponse::SystemMetrics { metrics }) => Some(metrics),
        _ => None,
    };
    ui::print_process_table(&mut procs, host.as_ref(), sort, mini, color);
}

async fn print_jlist(client: &PlasmaClient, pretty: bool) -> i32 {
    match client.request(IpcRequest::List).await {
        Ok(IpcResponse::Processes { processes }) => {
            let s = if pretty {
                serde_json::to_string_pretty(&processes)
            } else {
                serde_json::to_string(&processes)
            };
            println!("{}", s.unwrap_or_else(|_| "[]".into()));
            0
        }
        Err(_) => {
            println!("[]");
            1
        }
        _ => 1,
    }
}

async fn simple_proc_action(client: &PlasmaClient, req: IpcRequest, cli: &Cli, color: bool) -> i32 {
    match client.ensure_and_request(req).await {
        Ok(IpcResponse::Processes { processes }) => {
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&processes).unwrap_or_default()
                );
            } else if !cli.silent {
                show_table(client, &cli.sort, cli.mini_list, color).await;
            }
            0
        }
        Ok(IpcResponse::Error { message }) => {
            eprintln!("{} {message}", ui::prefix_err(color));
            1
        }
        Err(e) => {
            eprintln!("{} {e}", ui::prefix_err(color));
            1
        }
        _ => 1,
    }
}

async fn simple_ok_action(
    client: &PlasmaClient,
    req: IpcRequest,
    json_out: bool,
    color: bool,
) -> i32 {
    match client.ensure_and_request(req).await {
        Ok(IpcResponse::Ok { message }) => {
            if json_out {
                println!("{}", serde_json::json!({ "ok": true, "message": message }));
            } else {
                println!("{} {message}", ui::prefix_ok(color));
            }
            0
        }
        Ok(IpcResponse::Error { message }) => {
            if json_out {
                println!("{}", serde_json::json!({ "ok": false, "error": message }));
            } else {
                eprintln!("{} {message}", ui::prefix_err(color));
            }
            1
        }
        Err(e) => {
            eprintln!("{} {e}", ui::prefix_err(color));
            1
        }
        _ => 1,
    }
}

#[allow(clippy::too_many_arguments)]
async fn stream_logs(
    client: &PlasmaClient,
    target: &str,
    lines: usize,
    out_only: bool,
    err_only: bool,
    raw: bool,
    nostream: Option<()>,
    filter: Option<String>,
    color: bool,
) -> i32 {
    if let Err(e) = client.ensure_daemon().await {
        eprintln!("{} {e}", ui::prefix_err(color));
        return 1;
    }

    let mut printed_any = false;
    if let Ok(IpcResponse::LogsTail { entries }) = client
        .request(IpcRequest::LogsTail {
            target: target.to_string(),
            lines,
            out_only,
            err_only,
            filter_regex: filter.clone(),
        })
        .await
    {
        for e in entries {
            if !raw && !e.lines.is_empty() {
                println!(
                    "{}",
                    ui::c(&format!("==> {} ({}) <==", e.path, e.stream), "90", color)
                );
            }
            for l in e.lines {
                printed_any = true;
                if raw {
                    println!("{l}");
                } else {
                    let tag = if e.stream == "err" {
                        ui::c(&format!("{:<10}", e.name), "31", color)
                    } else {
                        ui::c(&format!("{:<10}", e.name), "32", color)
                    };
                    println!("{tag} | {}", format_log_line(&l, color));
                }
            }
        }
    }

    if !raw && !printed_any {
        println!(
            "{} no existing log lines for [{target}]",
            ui::prefix_info(color)
        );
    }

    if nostream.is_some() {
        return 0;
    }

    if !raw {
        println!(
            "{} tailing logs for [{target}] (last {lines} lines, ctrl+c to exit)…",
            ui::prefix_info(color)
        );
    }

    let filter_re = filter.and_then(|s| Regex::new(&s).ok());
    let mut sub = match client.subscribe(Some(target.to_string()), true).await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{} {e}", ui::prefix_err(color));
            return 1;
        }
    };

    while let Ok(Some(ev)) = IpcClient::next_event(&mut sub).await {
        if let PlasmaEvent::LogLine {
            name, stream, line, ..
        } = ev
        {
            if out_only && stream == plasma_core::LogStream::Err {
                continue;
            }
            if err_only && stream == plasma_core::LogStream::Out {
                continue;
            }
            if let Some(ref re) = filter_re {
                if !re.is_match(&line) {
                    continue;
                }
            }
            if raw {
                println!("{line}");
            } else {
                let tag = match stream {
                    plasma_core::LogStream::Err => ui::c(&format!("{name:<10}"), "31", color),
                    _ => ui::c(&format!("{name:<10}"), "32", color),
                };
                println!("{tag} | {}", format_log_line(&line, color));
            }
        }
    }
    0
}

use crate::serve::spawn_static_server;
use chrono::Utc;
use cron::Schedule;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use plasma_config::build_child_env;
use plasma_core::{
    evaluate_exit, is_valid_transition, CrashLoopTracker, CrashRecord, ExecMode, HealthStatus,
    HostMetrics, LogStream, PlasmaError, PlasmaEvent, ProcessId, ProcessInfo, ProcessMetrics,
    ProcessSpec, ProcessStatus, RestartDecision, Result,
};
use plasma_logs::ProcessLogHandle;
use plasma_monitor::{run_health_probe, MetricsHistory, NotificationEvent, Notifier};
use plasma_platform::{
    apply_resource_limits, atomic_write_with_backup, current_username, kill_process_tree,
    pid_start_time, resolve_interpreter, send_signal, MetricsCollector, PlasmaPaths,
};
use regex::Regex;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::process::Stdio;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
#[cfg(unix)]
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{ChildStdin, Command};
use tokio::sync::{broadcast, mpsc, Mutex};
use tokio::task::JoinHandle;

const MAX_CRASH_HISTORY: usize = 500;
const METRICS_HISTORY_CAPACITY: usize = 120;

#[derive(Debug, Clone)]
pub struct SupervisorConfig {
    pub monitor_interval_ms: u64,
    pub event_bus_capacity: usize,
}

impl Default for SupervisorConfig {
    fn default() -> Self {
        Self {
            monitor_interval_ms: 2_000,
            event_bus_capacity: 1024,
        }
    }
}

struct ManagedProcess {
    info: ProcessInfo,
    log_handle: ProcessLogHandle,
    stdin: Option<ChildStdin>,
    restart_task: Option<JoinHandle<()>>,
    cron_task: Option<JoinHandle<()>>,
    health_task: Option<JoinHandle<()>>,
    serve_task: Option<JoinHandle<()>>,
    watcher: Option<RecommendedWatcher>,
    watcher_debounce_task: Option<JoinHandle<()>>,
    crash_tracker: CrashLoopTracker,
    last_healthy: bool,
    stop_requested: bool,
}

struct SupervisorState {
    next_id: ProcessId,
    processes: BTreeMap<ProcessId, ManagedProcess>,
    reloading: HashSet<ProcessId>,
    crash_history: VecDeque<CrashRecord>,
    last_host_metrics: HostMetrics,
    metrics_history: MetricsHistory,
    being_killed: bool,
    module_conf: serde_json::Value,
}

/// core async supervisor managing all child processes, logs, metrics, health checks,
/// watchers, cron schedules, crash recovery, and atomic persistence.
#[derive(Clone)]
pub struct Supervisor {
    pub paths: PlasmaPaths,
    state: Arc<Mutex<SupervisorState>>,
    events: broadcast::Sender<PlasmaEvent>,
    notifier: Arc<Notifier>,
    metrics: Arc<Mutex<MetricsCollector>>,
}

impl Supervisor {
    pub fn new(paths: PlasmaPaths, cfg: SupervisorConfig) -> Self {
        let (events, _) = broadcast::channel(cfg.event_bus_capacity.max(64));
        let module_conf = std::fs::read_to_string(&paths.module_conf)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| serde_json::json!({}));

        let state = Arc::new(Mutex::new(SupervisorState {
            next_id: 0,
            processes: BTreeMap::new(),
            reloading: HashSet::new(),
            crash_history: VecDeque::with_capacity(MAX_CRASH_HISTORY),
            last_host_metrics: HostMetrics::default(),
            metrics_history: MetricsHistory::new(METRICS_HISTORY_CAPACITY),
            being_killed: false,
            module_conf,
        }));

        let sup = Self {
            paths,
            state,
            events,
            notifier: Arc::new(Notifier::new()),
            metrics: Arc::new(Mutex::new(MetricsCollector::new())),
        };

        sup.spawn_monitor_loop(Duration::from_millis(cfg.monitor_interval_ms.max(500)));
        sup
    }

    pub fn subscribe(&self) -> broadcast::Receiver<PlasmaEvent> {
        self.events.subscribe()
    }

    pub fn events_sender(&self) -> broadcast::Sender<PlasmaEvent> {
        self.events.clone()
    }

    fn spawn_monitor_loop(&self, interval: Duration) {
        let sup = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.tick().await; // skip immediate tick
            loop {
                ticker.tick().await;
                let being_killed = sup.state.lock().await.being_killed;
                if being_killed {
                    break;
                }
                sup.sample_metrics_once().await;
            }
        });
    }

    async fn sample_metrics_once(&self) {
        let pids: Vec<(
            ProcessId,
            u32,
            String,
            Option<u64>,
            Option<f64>,
            Option<u64>,
            Option<plasma_core::NotificationConfig>,
        )> = {
            let st = self.state.lock().await;
            st.processes
                .iter()
                .filter_map(|(&id, mp)| {
                    if !mp.info.status.is_running() {
                        return None;
                    }
                    let pid = mp.info.pid?;
                    Some((
                        id,
                        pid,
                        mp.info.name.clone(),
                        mp.info.spec.restart.max_memory_restart_bytes,
                        mp.info.spec.limits.alert_cpu_percent,
                        mp.info.spec.limits.alert_memory_bytes,
                        mp.info.spec.notifications.clone(),
                    ))
                })
                .collect()
        };

        let pid_list: Vec<u32> = pids.iter().map(|x| x.1).collect();
        let (host, proc_metrics) = {
            let mut mc = self.metrics.lock().await;
            let h = mc.collect_host();
            let pm = mc.collect_pids(&pid_list);
            (h, pm)
        };

        let mut mem_restarts = Vec::new();
        let now_ms = Utc::now().timestamp_millis();

        {
            let mut st = self.state.lock().await;
            st.metrics_history.push_host(&host);
            st.last_host_metrics = host;

            let pm_map: HashMap<u32, ProcessMetrics> = proc_metrics.into_iter().collect();
            for (pm_id, pid, name, max_mem, alert_cpu, alert_mem, notif_cfg) in pids {
                if let Some(m) = pm_map.get(&pid) {
                    st.metrics_history.push_process(pm_id, m);
                    if let Some(mp) = st.processes.get_mut(&pm_id) {
                        mp.info.monit = m.clone();
                        // reset exponential backoff after healthy uptime window (matches pm2 Worker.js)
                        if mp.info.prev_restart_delay_ms > 0 {
                            if let Some(started) = mp.info.uptime_started_ms {
                                let uptime = (now_ms - started).max(0) as u64;
                                if uptime >= mp.info.spec.restart.exp_backoff_reset_ms {
                                    mp.info.prev_restart_delay_ms = 0;
                                    mp.info.crash_loop = false;
                                }
                            }
                        }
                    }

                    if let Some(limit) = max_mem {
                        if m.memory_bytes > limit {
                            mem_restarts.push((pm_id, name.clone(), m.memory_bytes, limit));
                        }
                    }
                    if let Some(thr) = alert_cpu {
                        if (m.cpu_percent as f64) > thr {
                            let _ = self.events.send(PlasmaEvent::ResourceAlert {
                                pm_id,
                                name: name.clone(),
                                metric: "cpu_percent".into(),
                                value: m.cpu_percent as f64,
                                threshold: thr,
                                timestamp_ms: now_ms,
                            });
                            self.notifier.dispatch(
                                notif_cfg.as_ref(),
                                NotificationEvent::ResourceAlert {
                                    process_name: name.clone(),
                                    pm_id,
                                    metric: "cpu_percent".into(),
                                    value: m.cpu_percent as f64,
                                    threshold: thr,
                                },
                            );
                        }
                    }
                    if let Some(thr) = alert_mem {
                        if m.memory_bytes > thr {
                            let _ = self.events.send(PlasmaEvent::ResourceAlert {
                                pm_id,
                                name: name.clone(),
                                metric: "memory_bytes".into(),
                                value: m.memory_bytes as f64,
                                threshold: thr as f64,
                                timestamp_ms: now_ms,
                            });
                            self.notifier.dispatch(
                                notif_cfg.as_ref(),
                                NotificationEvent::ResourceAlert {
                                    process_name: name,
                                    pm_id,
                                    metric: "memory_bytes".into(),
                                    value: m.memory_bytes as f64,
                                    threshold: thr as f64,
                                },
                            );
                        }
                    }
                }
            }
        }

        for (pm_id, name, used, limit) in mem_restarts {
            tracing::info!("memory restart triggered for {name} (id {pm_id}): {used} > {limit}");
            let sup = self.clone();
            tokio::spawn(async move {
                let _ = sup
                    .restart_id(pm_id, Some("max_memory_restart".into()), None)
                    .await;
            });
        }
    }

    /// start a process spec (resolves `instances` = 0 -> num_cpus, negative -> num_cpus + n).
    pub async fn start_spec(&self, spec: ProcessSpec) -> Result<Vec<ProcessInfo>> {
        let num_cpus = std::thread::available_parallelism()
            .map(|n| n.get() as i32)
            .unwrap_or(1);
        let count = if spec.instances == 0 {
            num_cpus.max(1)
        } else if spec.instances < 0 {
            (num_cpus + spec.instances).max(1)
        } else {
            spec.instances
        };

        // reject duplicate unless --force or scaling multiple instances
        if !spec.force {
            let st = self.state.lock().await;
            if st
                .processes
                .values()
                .any(|mp| mp.info.name == spec.name && mp.info.status.is_active())
            {
                return Err(PlasmaError::ProcessAlreadyExists(spec.name));
            }
        }

        let mut launched = Vec::new();
        for _ in 0..count {
            let info = self.start_single_instance(spec.clone()).await?;
            launched.push(info);
        }
        Ok(launched)
    }

    async fn start_single_instance(&self, spec: ProcessSpec) -> Result<ProcessInfo> {
        let (pm_id, instance_index, inc_value) = {
            let mut st = self.state.lock().await;
            let pm_id = st.next_id;
            st.next_id += 1;

            // assign lowest free instance_index for this app name (matches pm2 God.js)
            let used: HashSet<u32> = st
                .processes
                .values()
                .filter(|mp| mp.info.name == spec.name)
                .map(|mp| mp.info.instance_index)
                .collect();
            let mut idx = 0u32;
            while used.contains(&idx) {
                idx += 1;
            }

            let inc_val = spec.increment_var.as_ref().map(|var_name| {
                let max_existing = st
                    .processes
                    .values()
                    .filter(|mp| mp.info.name == spec.name)
                    .filter_map(|mp| mp.info.spec.env.get(var_name)?.parse::<i64>().ok())
                    .max();
                match max_existing {
                    Some(v) => v + 1,
                    None => spec
                        .env
                        .get(var_name)
                        .and_then(|s| s.parse::<i64>().ok())
                        .unwrap_or(0),
                }
            });
            (pm_id, idx, inc_val)
        };

        let mut effective_spec = spec;
        effective_spec.env.insert(
            effective_spec.instance_var.clone(),
            instance_index.to_string(),
        );
        if let (Some(var_name), Some(val)) = (effective_spec.increment_var.clone(), inc_value) {
            effective_spec.env.insert(var_name, val.to_string());
        }

        let merge_logs = effective_spec.logs.merge_logs;
        let out_log = self.paths.resolve_log_path(
            &effective_spec.name,
            "out",
            effective_spec.logs.out_file.as_deref(),
            merge_logs,
            pm_id,
        )?;
        let err_log = self.paths.resolve_log_path(
            &effective_spec.name,
            "error",
            effective_spec.logs.error_file.as_deref(),
            merge_logs,
            pm_id,
        )?;
        let combined_log = match effective_spec.logs.log_file.as_deref() {
            Some(c) if c.is_empty() => Some(self.paths.resolve_log_path(
                &effective_spec.name,
                "combined",
                None,
                merge_logs,
                pm_id,
            )?),
            Some(c) => Some(self.paths.resolve_log_path(
                &effective_spec.name,
                "combined",
                Some(c),
                merge_logs,
                pm_id,
            )?),
            None => None,
        };
        let pid_file = self.paths.resolve_pid_path(
            &effective_spec.name,
            effective_spec.pid_file.as_deref(),
            pm_id,
        );

        let now_ms = Utc::now().timestamp_millis();
        let (
            interpreter,
            interpreter_args,
            script_resolved,
            args_resolved,
            cwd_resolved,
            exec_mode,
        ) = if let Some(ref sc) = effective_spec.static_serve {
            (
                "plasma-serve".to_string(),
                Vec::new(),
                sc.path.clone(),
                vec![sc.port.to_string()],
                sc.path.clone(),
                ExecMode::Fork,
            )
        } else {
            let resolved = resolve_interpreter(
                &effective_spec.script,
                effective_spec.cwd.as_deref(),
                &effective_spec.args,
                effective_spec.interpreter.as_deref(),
                &effective_spec.interpreter_args,
                effective_spec.exec_mode,
            )?;
            (
                resolved.interpreter,
                resolved.interpreter_args,
                resolved.script_path,
                resolved.args,
                resolved.cwd,
                resolved.exec_mode,
            )
        };

        let log_handle = ProcessLogHandle::new(
            pm_id,
            effective_spec.name.clone(),
            effective_spec.namespace.clone(),
            effective_spec.logs.clone(),
            &out_log,
            &err_log,
            combined_log.as_deref(),
            self.events.clone(),
        );

        let info = ProcessInfo {
            pm_id,
            name: effective_spec.name.clone(),
            namespace: effective_spec.namespace.clone(),
            pid: None,
            status: ProcessStatus::Stopped,
            exec_mode,
            version: effective_spec
                .version
                .clone()
                .unwrap_or_else(|| "N/A".to_string()),
            user: current_username(),
            uptime_started_ms: None,
            created_at_ms: now_ms,
            restart_time: 0,
            unstable_restarts: 0,
            exit_code: None,
            watching: effective_spec.watch.enabled,
            crash_loop: false,
            health_status: if effective_spec.health.is_some() {
                HealthStatus::Starting
            } else {
                HealthStatus::Unknown
            },
            last_health_message: None,
            last_restart_reason: None,
            prev_restart_delay_ms: 0,
            instance_index,
            resolved_out_log: out_log,
            resolved_err_log: err_log,
            resolved_log: combined_log,
            resolved_pid_file: pid_file,
            interpreter,
            interpreter_args,
            script: script_resolved,
            args: args_resolved,
            cwd: cwd_resolved,
            monit: ProcessMetrics::default(),
            spec: effective_spec.clone(),
            pid_start_time: None,
            generation: 0,
        };

        {
            let mut st = self.state.lock().await;
            st.processes.insert(
                pm_id,
                ManagedProcess {
                    info: info.clone(),
                    log_handle,
                    stdin: None,
                    restart_task: None,
                    cron_task: None,
                    health_task: None,
                    serve_task: None,
                    watcher: None,
                    watcher_debounce_task: None,
                    crash_tracker: CrashLoopTracker::new(),
                    last_healthy: false,
                    stop_requested: false,
                },
            );
        }

        if effective_spec.restart.autostart {
            self.spawn_generation(pm_id).await?;
        }

        // attach optional watcher / cron / health tasks
        if effective_spec.watch.enabled {
            let _ = self.setup_watcher(pm_id).await;
        }
        if effective_spec.restart.cron_restart.is_some() {
            let _ = self.setup_cron(pm_id).await;
        }
        if effective_spec.health.is_some() {
            let _ = self.setup_health(pm_id).await;
        }

        self.get_process_info(pm_id).await
    }

    fn spawn_generation<'a>(
        &'a self,
        pm_id: ProcessId,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(self.spawn_generation_inner(pm_id))
    }

    async fn spawn_generation_inner(&self, pm_id: ProcessId) -> Result<()> {
        let (spec, log_handle, pid_file, gen, static_cfg) = {
            let mut st = self.state.lock().await;
            let mp = st
                .processes
                .get_mut(&pm_id)
                .ok_or_else(|| PlasmaError::ProcessNotFound(pm_id.to_string()))?;
            if let Some(h) = mp.restart_task.take() {
                h.abort();
            }
            mp.stop_requested = false;
            mp.info.generation = mp.info.generation.saturating_add(1);
            mp.info.status = ProcessStatus::Launching;
            (
                mp.info.spec.clone(),
                mp.log_handle.clone(),
                mp.info.resolved_pid_file.clone(),
                mp.info.generation,
                mp.info.spec.static_serve.clone(),
            )
        };

        // native static file server (zero external process)
        if let Some(sc) = static_cfg {
            let handle = spawn_static_server(sc).await.map_err(PlasmaError::Io)?;
            let now_ms = Utc::now().timestamp_millis();
            let mut st = self.state.lock().await;
            if let Some(mp) = st.processes.get_mut(&pm_id) {
                if mp.info.generation == gen && !mp.stop_requested {
                    mp.serve_task = Some(handle);
                    mp.info.pid = Some(std::process::id());
                    mp.info.uptime_started_ms = Some(now_ms);
                    mp.info.status = ProcessStatus::Online;
                    let _ = self.events.send(PlasmaEvent::ProcessStatusChanged {
                        pm_id,
                        name: mp.info.name.clone(),
                        namespace: mp.info.namespace.clone(),
                        status: ProcessStatus::Online,
                        reason: Some("static server online".into()),
                        timestamp_ms: now_ms,
                    });
                } else {
                    handle.abort();
                }
            }
            return Ok(());
        }

        let resolved = resolve_interpreter(
            &spec.script,
            spec.cwd.as_deref(),
            &spec.args,
            spec.interpreter.as_deref(),
            &spec.interpreter_args,
            spec.exec_mode,
        )?;

        let ambient: BTreeMap<String, String> = std::env::vars().collect();
        let mut child_env = build_child_env(&ambient, &spec.env, &spec.filter_env);
        for (k, v) in resolved.extra_env {
            child_env.entry(k).or_insert(v);
        }
        child_env.insert("PLASMA_ID".into(), pm_id.to_string());
        child_env.insert("pm_id".into(), pm_id.to_string());
        child_env.insert(
            "PLASMA_HOME".into(),
            self.paths.home.to_string_lossy().to_string(),
        );

        let mut cmd = Command::new(&resolved.program);
        cmd.args(&resolved.args)
            .current_dir(&resolved.cwd)
            .env_clear()
            .envs(&child_env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(false);

        #[cfg(windows)]
        if spec.windows_hide {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|e| {
            PlasmaError::Other(format!(
                "failed to spawn '{}' ({}): {e}",
                spec.name, resolved.program
            ))
        })?;

        let pid = child.id();
        let start_time = pid.and_then(pid_start_time);

        if let Some(p) = pid {
            let _ = std::fs::write(&pid_file, format!("{p}\n"));
            let warnings = apply_resource_limits(p, &spec.limits);
            for w in warnings {
                tracing::warn!("{w}");
            }
        }

        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        // pump stdout/stderr asynchronously using lossy byte reading:
        // - never dies on invalid utf-8 bytes (unlike `lines()`)
        // - handles \r\n and trailing partial lines on eof
        // - on unix: non-blocking epoll/kqueue (zero extra threads even for 1,000+ processes)
        // - on windows: dedicated tiny-stack reader threads so tokio's blocking pool and
        //   runtime shutdown never stall on anonymous pipe ReadFile calls
        #[cfg(unix)]
        {
            async fn pump_async<R: tokio::io::AsyncRead + Unpin>(
                pipe: R,
                stream: LogStream,
                lh: ProcessLogHandle,
            ) {
                let mut reader = BufReader::new(pipe);
                let mut buf = Vec::with_capacity(256);
                loop {
                    buf.clear();
                    match reader.read_until(b'\n', &mut buf).await {
                        Ok(0) => break,
                        Ok(_) => {
                            while matches!(buf.last(), Some(b'\n' | b'\r')) {
                                buf.pop();
                            }
                            let line = String::from_utf8_lossy(&buf);
                            lh.write_line(stream, &line).await;
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
            }
            if let Some(out) = stdout {
                tokio::spawn(pump_async(out, LogStream::Out, log_handle.clone()));
            }
            if let Some(err) = stderr {
                tokio::spawn(pump_async(err, LogStream::Err, log_handle.clone()));
            }
        }
        #[cfg(windows)]
        {
            fn pump_blocking(
                file: std::fs::File,
                stream: LogStream,
                lh: ProcessLogHandle,
                rt: tokio::runtime::Handle,
            ) {
                use std::io::BufRead;
                let mut reader = std::io::BufReader::new(file);
                let mut buf = Vec::with_capacity(256);
                loop {
                    buf.clear();
                    match reader.read_until(b'\n', &mut buf) {
                        Ok(0) => break,
                        Ok(_) => {
                            while matches!(buf.last(), Some(b'\n' | b'\r')) {
                                buf.pop();
                            }
                            let line = String::from_utf8_lossy(&buf).into_owned();
                            let lh2 = lh.clone();
                            rt.spawn(async move {
                                lh2.write_line(stream, &line).await;
                            });
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
            }
            let rt = tokio::runtime::Handle::current();
            if let Some(out) = stdout {
                let lh = log_handle.clone();
                let rt_c = rt.clone();
                if let Ok(std_out) = out.into_owned_handle() {
                    let file = std::fs::File::from(std_out);
                    let _ = std::thread::Builder::new()
                        .name(format!("plasma-out-{pm_id}"))
                        .stack_size(128 * 1024)
                        .spawn(move || pump_blocking(file, LogStream::Out, lh, rt_c));
                }
            }
            if let Some(err) = stderr {
                let lh = log_handle.clone();
                if let Ok(std_err) = err.into_owned_handle() {
                    let file = std::fs::File::from(std_err);
                    let _ = std::thread::Builder::new()
                        .name(format!("plasma-err-{pm_id}"))
                        .stack_size(128 * 1024)
                        .spawn(move || pump_blocking(file, LogStream::Err, lh, rt));
                }
            }
        }

        let now_ms = Utc::now().timestamp_millis();
        {
            let mut st = self.state.lock().await;
            if let Some(mp) = st.processes.get_mut(&pm_id) {
                if mp.info.generation == gen
                    && is_valid_transition(mp.info.status, ProcessStatus::Online)
                {
                    mp.info.pid = pid;
                    mp.info.pid_start_time = start_time;
                    mp.info.uptime_started_ms = Some(now_ms);
                    mp.info.status = ProcessStatus::Online;
                    mp.stdin = stdin;
                    let _ = self.events.send(PlasmaEvent::ProcessStatusChanged {
                        pm_id,
                        name: mp.info.name.clone(),
                        namespace: mp.info.namespace.clone(),
                        status: ProcessStatus::Online,
                        reason: mp.info.last_restart_reason.clone(),
                        timestamp_ms: now_ms,
                    });
                }
            }
        }

        // spawn exit watcher bound to exact `gen` (prevents pm2 issue #6142 stale exit events!)
        let sup = self.clone();
        tokio::spawn(async move {
            let status = child.wait().await;
            let (exit_code, signal_name) = match status {
                Ok(s) => {
                    let code = s.code();
                    #[cfg(unix)]
                    let sig = {
                        use std::os::unix::process::ExitStatusExt;
                        s.signal().map(|n| format!("SIG{n}"))
                    };
                    #[cfg(not(unix))]
                    let sig: Option<String> = None;
                    (code, sig)
                }
                Err(_) => (None, None),
            };
            sup.handle_exit(pm_id, gen, exit_code, signal_name).await;
        });

        Ok(())
    }

    async fn handle_exit(
        &self,
        pm_id: ProcessId,
        gen: u64,
        exit_code: Option<i32>,
        signal: Option<String>,
    ) {
        let now_ms = Utc::now().timestamp_millis();
        let (log_handle, decision, name, ns, pid, uptime_ms, notif_cfg, crash_loop) = {
            let mut st = self.state.lock().await;
            let being_killed = st.being_killed;
            let Some(mp) = st.processes.get_mut(&pm_id) else {
                return;
            };
            // STRICT generation check — ignore stale exits from superseded workers (#6142)
            if mp.info.generation != gen {
                return;
            }
            mp.stdin = None;
            mp.info.exit_code = exit_code;
            let pid = mp.info.pid.take();
            let uptime_ms = mp
                .info
                .uptime_started_ms
                .map(|s| (now_ms - s).max(0) as u64)
                .unwrap_or(0);
            mp.info.uptime_started_ms = None;
            mp.info.monit.cpu_percent = 0.0;
            mp.info.monit.memory_bytes = 0;
            let _ = std::fs::remove_file(&mp.info.resolved_pid_file);

            let was_stopping =
                being_killed || mp.stop_requested || mp.info.status == ProcessStatus::Stopping;
            let crash_loop = if !was_stopping {
                mp.crash_tracker.record(
                    now_ms,
                    mp.info.spec.restart.crash_loop_threshold,
                    mp.info.spec.restart.crash_loop_window_secs,
                )
            } else {
                false
            };

            let seed = (now_ms as u64) ^ pm_id.wrapping_mul(31) ^ gen;
            let decision = evaluate_exit(
                &mp.info.spec.restart,
                was_stopping,
                exit_code,
                signal.as_deref(),
                uptime_ms,
                mp.info.unstable_restarts,
                mp.info.prev_restart_delay_ms,
                crash_loop,
                seed,
            );

            match &decision {
                RestartDecision::Stop { reason } => {
                    mp.info.status = ProcessStatus::Stopped;
                    mp.info.last_restart_reason = Some(reason.clone());
                    mp.info.crash_loop = false;
                }
                RestartDecision::Overlimit { reason, crash_loop } => {
                    mp.info.status = ProcessStatus::Errored;
                    mp.info.last_restart_reason = Some(reason.clone());
                    mp.info.crash_loop = *crash_loop;
                    mp.info.unstable_restarts = 0;
                }
                RestartDecision::Restart {
                    delay_ms,
                    next_prev_delay_ms,
                    unstable_restarts,
                    crash_loop,
                    reason,
                } => {
                    mp.info.unstable_restarts = *unstable_restarts;
                    mp.info.prev_restart_delay_ms = *next_prev_delay_ms;
                    mp.info.crash_loop = *crash_loop;
                    mp.info.last_restart_reason = Some(reason.clone());
                    mp.info.status = if *delay_ms > 0 {
                        ProcessStatus::WaitingRestart
                    } else {
                        ProcessStatus::Launching
                    };
                }
            }

            let _ = self.events.send(PlasmaEvent::ProcessStatusChanged {
                pm_id,
                name: mp.info.name.clone(),
                namespace: mp.info.namespace.clone(),
                status: mp.info.status,
                reason: mp.info.last_restart_reason.clone(),
                timestamp_ms: now_ms,
            });

            (
                mp.log_handle.clone(),
                decision,
                mp.info.name.clone(),
                mp.info.namespace.clone(),
                pid,
                uptime_ms,
                mp.info.spec.notifications.clone(),
                crash_loop,
            )
        };

        let last_lines = log_handle.last_crash_lines(20).await;
        let _ = ns;

        match decision {
            RestartDecision::Stop { .. } => {}
            RestartDecision::Overlimit { reason, .. } => {
                let record = CrashRecord {
                    timestamp: Utc::now(),
                    process_id: pm_id,
                    process_name: name.clone(),
                    pid,
                    exit_code,
                    signal,
                    uptime_ms,
                    reason: reason.clone(),
                    restart_delay_ms: None,
                    will_restart: false,
                    crash_loop: true,
                    last_log_lines: last_lines,
                };
                self.record_crash(record).await;
                self.notifier.dispatch(
                    notif_cfg.as_ref(),
                    NotificationEvent::CrashLoop {
                        process_name: name,
                        pm_id,
                        reason,
                    },
                );
            }
            RestartDecision::Restart {
                delay_ms, reason, ..
            } => {
                let record = CrashRecord {
                    timestamp: Utc::now(),
                    process_id: pm_id,
                    process_name: name.clone(),
                    pid,
                    exit_code,
                    signal,
                    uptime_ms,
                    reason: reason.clone(),
                    restart_delay_ms: Some(delay_ms),
                    will_restart: true,
                    crash_loop,
                    last_log_lines: last_lines,
                };
                self.record_crash(record).await;
                if crash_loop {
                    self.notifier.dispatch(
                        notif_cfg.as_ref(),
                        NotificationEvent::CrashLoop {
                            process_name: name.clone(),
                            pm_id,
                            reason: reason.clone(),
                        },
                    );
                } else {
                    self.notifier.dispatch(
                        notif_cfg.as_ref(),
                        NotificationEvent::Crash {
                            process_name: name.clone(),
                            pm_id,
                            reason: reason.clone(),
                        },
                    );
                }

                // schedule restart handle so `stop`/`restart` can cancel it cleanly!
                let sup = self.clone();
                let handle = tokio::spawn(async move {
                    if delay_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    }
                    let should_run = {
                        let mut st = sup.state.lock().await;
                        if st.being_killed {
                            return;
                        }
                        if let Some(mp) = st.processes.get_mut(&pm_id) {
                            if mp.stop_requested || mp.info.generation != gen {
                                false
                            } else {
                                mp.info.restart_time = mp.info.restart_time.saturating_add(1);
                                true
                            }
                        } else {
                            false
                        }
                    };
                    if should_run {
                        let fut: std::pin::Pin<
                            Box<dyn std::future::Future<Output = Result<()>> + Send>,
                        > = Box::pin(sup.spawn_generation(pm_id));
                        if let Err(e) = fut.await {
                            tracing::error!("restart spawn failed for {pm_id}: {e}");
                        }
                    }
                });

                let mut st = self.state.lock().await;
                if let Some(mp) = st.processes.get_mut(&pm_id) {
                    if mp.info.generation == gen && !mp.stop_requested {
                        mp.restart_task = Some(handle);
                    } else {
                        handle.abort();
                    }
                } else {
                    handle.abort();
                }
            }
        }
    }

    async fn record_crash(&self, record: CrashRecord) {
        let _ = self.events.send(PlasmaEvent::Crash {
            record: record.clone(),
        });
        let mut st = self.state.lock().await;
        if st.crash_history.len() >= MAX_CRASH_HISTORY {
            st.crash_history.pop_front();
        }
        st.crash_history.push_back(record);
    }

    /// resolve target string (`"all"`, `"/regex/"`, numeric id, name, or namespace).
    pub async fn resolve_targets(&self, target: &str) -> Vec<ProcessId> {
        let st = self.state.lock().await;
        let t = target.trim();
        if t.eq_ignore_ascii_case("all") {
            return st.processes.keys().copied().collect();
        }
        if t.starts_with('/') && t.ends_with('/') && t.len() >= 2 {
            if let Ok(re) = Regex::new(&t[1..t.len() - 1]) {
                return st
                    .processes
                    .iter()
                    .filter(|(_, mp)| re.is_match(&mp.info.name) || re.is_match(&mp.info.namespace))
                    .map(|(&id, _)| id)
                    .collect();
            }
        }
        if let Ok(id) = t.parse::<ProcessId>() {
            if st.processes.contains_key(&id) {
                return vec![id];
            }
        }
        let by_name: Vec<ProcessId> = st
            .processes
            .iter()
            .filter(|(_, mp)| mp.info.name == t)
            .map(|(&id, _)| id)
            .collect();
        if !by_name.is_empty() {
            return by_name;
        }
        st.processes
            .iter()
            .filter(|(_, mp)| mp.info.namespace == t)
            .map(|(&id, _)| id)
            .collect()
    }

    pub async fn stop_target(&self, target: &str) -> Result<Vec<ProcessInfo>> {
        let ids = self.resolve_targets(target).await;
        if ids.is_empty() {
            return Err(PlasmaError::ProcessNotFound(target.to_string()));
        }
        let mut out = Vec::new();
        for id in ids {
            self.stop_id(id).await?;
            if let Ok(info) = self.get_process_info(id).await {
                out.push(info);
            }
        }
        Ok(out)
    }

    pub async fn stop_id(&self, pm_id: ProcessId) -> Result<()> {
        let (pid, is_static, kill_sig, treekill, kill_timeout, kill_retry, pid_file) = {
            let mut st = self.state.lock().await;
            let mp = st
                .processes
                .get_mut(&pm_id)
                .ok_or_else(|| PlasmaError::ProcessNotFound(pm_id.to_string()))?;
            mp.stop_requested = true;
            mp.info.status = ProcessStatus::Stopping;
            if let Some(h) = mp.restart_task.take() {
                h.abort();
            }
            if let Some(h) = mp.serve_task.take() {
                h.abort();
            }
            mp.stdin = None;
            (
                mp.info.pid,
                mp.info.spec.static_serve.is_some(),
                mp.info.spec.restart.kill_signal.clone(),
                mp.info.spec.restart.treekill,
                mp.info.spec.restart.kill_timeout_ms,
                mp.info.spec.restart.kill_retry_time_ms,
                mp.info.resolved_pid_file.clone(),
            )
        };

        if let Some(p) = pid {
            if !is_static {
                let _ = kill_process_tree(p, &kill_sig, treekill, kill_timeout, kill_retry).await;
            }
        }
        let _ = std::fs::remove_file(&pid_file);

        let now_ms = Utc::now().timestamp_millis();
        let mut st = self.state.lock().await;
        if let Some(mp) = st.processes.get_mut(&pm_id) {
            mp.info.pid = None;
            mp.info.uptime_started_ms = None;
            mp.info.status = ProcessStatus::Stopped;
            mp.info.monit.cpu_percent = 0.0;
            mp.info.monit.memory_bytes = 0;
            let _ = self.events.send(PlasmaEvent::ProcessStatusChanged {
                pm_id,
                name: mp.info.name.clone(),
                namespace: mp.info.namespace.clone(),
                status: ProcessStatus::Stopped,
                reason: Some("stopped".into()),
                timestamp_ms: now_ms,
            });
        }
        Ok(())
    }

    pub async fn restart_target(
        &self,
        target: &str,
        update_env: Option<BTreeMap<String, String>>,
    ) -> Result<Vec<ProcessInfo>> {
        let ids = self.resolve_targets(target).await;
        if ids.is_empty() {
            return Err(PlasmaError::ProcessNotFound(target.to_string()));
        }
        let mut out = Vec::new();
        for id in ids {
            self.restart_id(id, Some("manual restart".into()), update_env.clone())
                .await?;
            if let Ok(info) = self.get_process_info(id).await {
                out.push(info);
            }
        }
        Ok(out)
    }

    pub async fn restart_id(
        &self,
        pm_id: ProcessId,
        reason: Option<String>,
        update_env: Option<BTreeMap<String, String>>,
    ) -> Result<()> {
        // fixes pm2 bug: always cancel any pending restart_task timer even when `waiting restart`
        let _ = self.stop_id(pm_id).await;
        {
            let mut st = self.state.lock().await;
            if let Some(mp) = st.processes.get_mut(&pm_id) {
                if let Some(env_patch) = update_env {
                    for (k, v) in env_patch {
                        mp.info.spec.env.insert(k, v);
                    }
                }
                mp.info.restart_time = mp.info.restart_time.saturating_add(1);
                mp.info.last_restart_reason = reason;
            } else {
                return Err(PlasmaError::ProcessNotFound(pm_id.to_string()));
            }
        }
        self.spawn_generation(pm_id).await
    }

    /// reload with atomic per-app lock (fixes pm2 issue #6129 reload collision).
    pub async fn reload_target(
        &self,
        target: &str,
        _soft: bool,
        force: bool,
        update_env: Option<BTreeMap<String, String>>,
    ) -> Result<Vec<ProcessInfo>> {
        let ids = self.resolve_targets(target).await;
        if ids.is_empty() {
            return Err(PlasmaError::ProcessNotFound(target.to_string()));
        }
        let mut out = Vec::new();
        for id in ids {
            {
                let mut st = self.state.lock().await;
                if !force && st.reloading.contains(&id) {
                    return Err(PlasmaError::ReloadLocked(id.to_string()));
                }
                st.reloading.insert(id);
            }
            let res = self
                .restart_id(id, Some("graceful reload".into()), update_env.clone())
                .await;
            {
                let mut st = self.state.lock().await;
                st.reloading.remove(&id);
            }
            res?;
            if let Ok(info) = self.get_process_info(id).await {
                out.push(info);
            }
        }
        Ok(out)
    }

    pub async fn delete_target(&self, target: &str) -> Result<usize> {
        let ids = self.resolve_targets(target).await;
        if ids.is_empty() {
            return Err(PlasmaError::ProcessNotFound(target.to_string()));
        }
        let count = ids.len();
        for id in ids {
            let _ = self.stop_id(id).await;
            let mut st = self.state.lock().await;
            if let Some(mut mp) = st.processes.remove(&id) {
                if let Some(h) = mp.restart_task.take() {
                    h.abort();
                }
                if let Some(h) = mp.cron_task.take() {
                    h.abort();
                }
                if let Some(h) = mp.health_task.take() {
                    h.abort();
                }
                if let Some(h) = mp.serve_task.take() {
                    h.abort();
                }
                if let Some(h) = mp.watcher_debounce_task.take() {
                    h.abort();
                }
                drop(mp.watcher.take());
                st.metrics_history.remove_process(id);
            }
            if st.processes.is_empty() {
                st.next_id = 0; // matches pm2 resetting next_id when table becomes empty
            }
        }
        Ok(count)
    }

    /// scale app instances (`+N`, `-N`, or absolute `N`) — fixes pm2 `scale -N` bug!
    pub async fn scale_app(&self, name: &str, count_expr: &str) -> Result<Vec<ProcessInfo>> {
        let (existing_ids, sample_spec): (Vec<ProcessId>, Option<ProcessSpec>) = {
            let st = self.state.lock().await;
            let ids: Vec<ProcessId> = st
                .processes
                .iter()
                .filter(|(_, mp)| mp.info.name == name)
                .map(|(&id, _)| id)
                .collect();
            let spec = ids
                .first()
                .and_then(|id| st.processes.get(id))
                .map(|mp| mp.info.spec.clone());
            (ids, spec)
        };

        let Some(mut spec) = sample_spec else {
            return Err(PlasmaError::ProcessNotFound(name.to_string()));
        };
        let current = existing_ids.len() as i32;
        let expr = count_expr.trim();
        let target_count = if let Some(rest) = expr.strip_prefix('+') {
            current
                + rest
                    .parse::<i32>()
                    .map_err(|_| PlasmaError::InvalidConfig(expr.into()))?
        } else if let Some(rest) = expr.strip_prefix('-') {
            (current
                - rest
                    .parse::<i32>()
                    .map_err(|_| PlasmaError::InvalidConfig(expr.into()))?)
            .max(0)
        } else {
            expr.parse::<i32>()
                .map_err(|_| PlasmaError::InvalidConfig(expr.into()))?
                .max(0)
        };

        if target_count > current {
            let to_add = target_count - current;
            spec.force = true;
            for _ in 0..to_add {
                let _ = self.start_single_instance(spec.clone()).await?;
            }
        } else if target_count < current {
            let to_remove = (current - target_count) as usize;
            for id in existing_ids.into_iter().rev().take(to_remove) {
                let _ = self.delete_target(&id.to_string()).await;
            }
        }

        self.list_by_target(name).await
    }

    pub async fn send_signal_target(&self, signal: &str, target: &str) -> Result<usize> {
        let ids = self.resolve_targets(target).await;
        if ids.is_empty() {
            return Err(PlasmaError::ProcessNotFound(target.to_string()));
        }
        let mut sent = 0;
        let st = self.state.lock().await;
        for id in ids {
            if let Some(mp) = st.processes.get(&id) {
                if let Some(pid) = mp.info.pid {
                    send_signal(pid, signal)?;
                    sent += 1;
                }
            }
        }
        Ok(sent)
    }

    pub async fn send_stdin(&self, pm_id: ProcessId, line: &str) -> Result<()> {
        let mut stdin = {
            let mut st = self.state.lock().await;
            let mp = st
                .processes
                .get_mut(&pm_id)
                .ok_or_else(|| PlasmaError::ProcessNotFound(pm_id.to_string()))?;
            mp.stdin
                .take()
                .ok_or_else(|| PlasmaError::Other(format!("process {pm_id} has no open stdin")))?
        };
        let mut payload = line.to_string();
        if !payload.ends_with('\n') {
            payload.push('\n');
        }
        let res = stdin.write_all(payload.as_bytes()).await;
        let _ = stdin.flush().await;
        {
            let mut st = self.state.lock().await;
            if let Some(mp) = st.processes.get_mut(&pm_id) {
                mp.stdin = Some(stdin);
            }
        }
        res.map_err(PlasmaError::Io)
    }

    pub async fn reset_target(&self, target: &str) -> Result<usize> {
        let ids = self.resolve_targets(target).await;
        if ids.is_empty() {
            return Err(PlasmaError::ProcessNotFound(target.to_string()));
        }
        let mut st = self.state.lock().await;
        for &id in &ids {
            if let Some(mp) = st.processes.get_mut(&id) {
                mp.info.restart_time = 0;
                mp.info.unstable_restarts = 0;
                mp.info.prev_restart_delay_ms = 0;
                mp.info.crash_loop = false;
                mp.crash_tracker.clear();
            }
        }
        Ok(ids.len())
    }

    pub async fn toggle_watch(
        &self,
        target: &str,
        enabled: Option<bool>,
    ) -> Result<Vec<ProcessInfo>> {
        let ids = self.resolve_targets(target).await;
        if ids.is_empty() {
            return Err(PlasmaError::ProcessNotFound(target.to_string()));
        }
        for id in &ids {
            let next_enabled = {
                let mut st = self.state.lock().await;
                let Some(mp) = st.processes.get_mut(id) else {
                    continue;
                };
                let next = enabled.unwrap_or(!mp.info.watching);
                mp.info.watching = next;
                mp.info.spec.watch.enabled = next;
                if !next {
                    drop(mp.watcher.take());
                    if let Some(h) = mp.watcher_debounce_task.take() {
                        h.abort();
                    }
                }
                next
            };
            if next_enabled {
                let _ = self.setup_watcher(*id).await;
            }
        }
        self.list_by_target(target).await
    }

    async fn setup_watcher(&self, pm_id: ProcessId) -> Result<()> {
        let (cwd, watch_cfg) = {
            let st = self.state.lock().await;
            let mp = st
                .processes
                .get(&pm_id)
                .ok_or_else(|| PlasmaError::ProcessNotFound(pm_id.to_string()))?;
            (mp.info.cwd.clone(), mp.info.spec.watch.clone())
        };

        let mut ignore_res = vec![
            Regex::new(r"(^|[/\\])\.").unwrap(),
            Regex::new(r"node_modules").unwrap(),
            Regex::new(r"\.plasma").unwrap(),
        ];
        for pat in &watch_cfg.ignore {
            if let Ok(re) = Regex::new(pat) {
                ignore_res.push(re);
            }
        }

        let (tx, mut rx) = mpsc::channel::<()>(16);
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(ev) = res {
                if matches!(
                    ev.kind,
                    EventKind::Modify(_) | EventKind::Create(_) | EventKind::Remove(_)
                ) {
                    let ignored = ev.paths.iter().all(|p| {
                        let s = p.to_string_lossy();
                        ignore_res.iter().any(|re| re.is_match(&s))
                    });
                    if !ignored {
                        let _ = tx.try_send(());
                    }
                }
            }
        })
        .map_err(|e| PlasmaError::Other(format!("watcher init failed: {e}")))?;

        let paths: Vec<PathBuf> = if watch_cfg.paths.is_empty() {
            vec![PathBuf::from(&cwd)]
        } else {
            watch_cfg
                .paths
                .iter()
                .map(|p| {
                    let pb = PathBuf::from(p);
                    if pb.is_absolute() {
                        pb
                    } else {
                        PathBuf::from(&cwd).join(pb)
                    }
                })
                .collect()
        };
        for p in paths {
            if p.exists() {
                let _ = watcher.watch(&p, RecursiveMode::Recursive);
            }
        }

        let sup = self.clone();
        let delay = Duration::from_millis(watch_cfg.delay_ms.max(150));
        let debounce_task = tokio::spawn(async move {
            while rx.recv().await.is_some() {
                // trailing debounce drains bursts before restarting
                tokio::time::sleep(delay).await;
                while rx.try_recv().is_ok() {}
                let _ = sup
                    .restart_id(pm_id, Some("file change detected".into()), None)
                    .await;
            }
        });

        let mut st = self.state.lock().await;
        if let Some(mp) = st.processes.get_mut(&pm_id) {
            drop(mp.watcher.replace(watcher));
            if let Some(old) = mp.watcher_debounce_task.replace(debounce_task) {
                old.abort();
            }
        }
        Ok(())
    }

    async fn setup_cron(&self, pm_id: ProcessId) -> Result<()> {
        let expr = {
            let st = self.state.lock().await;
            st.processes
                .get(&pm_id)
                .and_then(|mp| mp.info.spec.restart.cron_restart.clone())
        };
        let Some(expr) = expr else {
            return Ok(());
        };
        // accept standard 5-field cron by prepending seconds "0 "
        let normalized = if expr.split_whitespace().count() == 5 {
            format!("0 {expr}")
        } else {
            expr.clone()
        };
        let schedule = Schedule::from_str(&normalized)
            .map_err(|e| PlasmaError::InvalidConfig(format!("invalid cron '{expr}': {e}")))?;

        let sup = self.clone();
        let task = tokio::spawn(async move {
            for next in schedule.upcoming(Utc) {
                let wait = (next - Utc::now())
                    .to_std()
                    .unwrap_or(Duration::from_secs(1));
                tokio::time::sleep(wait).await;
                let alive = sup.state.lock().await.processes.contains_key(&pm_id);
                if !alive {
                    break;
                }
                let _ = sup
                    .restart_id(pm_id, Some("cron_restart".into()), None)
                    .await;
            }
        });

        let mut st = self.state.lock().await;
        if let Some(mp) = st.processes.get_mut(&pm_id) {
            if let Some(old) = mp.cron_task.replace(task) {
                old.abort();
            }
        }
        Ok(())
    }

    async fn setup_health(&self, pm_id: ProcessId) -> Result<()> {
        let cfg = {
            let st = self.state.lock().await;
            st.processes
                .get(&pm_id)
                .and_then(|mp| mp.info.spec.health.clone())
        };
        let Some(cfg) = cfg else {
            return Ok(());
        };

        let sup = self.clone();
        let task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(cfg.grace_period_secs)).await;
            let mut consecutive_failures = 0u32;
            let interval = Duration::from_secs(cfg.interval_secs.max(1));
            loop {
                let (running, name, notif_cfg) = {
                    let st = sup.state.lock().await;
                    let Some(mp) = st.processes.get(&pm_id) else {
                        break;
                    };
                    (
                        mp.info.status == ProcessStatus::Online,
                        mp.info.name.clone(),
                        mp.info.spec.notifications.clone(),
                    )
                };
                if !running {
                    tokio::time::sleep(interval).await;
                    continue;
                }

                let res = run_health_probe(&cfg).await;
                let now_ms = Utc::now().timestamp_millis();
                if res.healthy {
                    consecutive_failures = 0;
                    let recovered = {
                        let mut st = sup.state.lock().await;
                        if let Some(mp) = st.processes.get_mut(&pm_id) {
                            let was_unhealthy = mp.info.health_status == HealthStatus::Unhealthy;
                            mp.info.health_status = HealthStatus::Healthy;
                            mp.info.last_health_message =
                                Some(format!("{} ({}ms)", res.message, res.latency_ms));
                            mp.last_healthy = true;
                            was_unhealthy
                        } else {
                            false
                        }
                    };
                    if recovered {
                        let _ = sup.events.send(PlasmaEvent::HealthChanged {
                            pm_id,
                            name: name.clone(),
                            status: HealthStatus::Healthy,
                            message: res.message.clone(),
                            timestamp_ms: now_ms,
                        });
                        sup.notifier.dispatch(
                            notif_cfg.as_ref(),
                            NotificationEvent::Recovery {
                                process_name: name,
                                pm_id,
                            },
                        );
                    }
                } else {
                    consecutive_failures = consecutive_failures.saturating_add(1);
                    let mut should_restart = false;
                    {
                        let mut st = sup.state.lock().await;
                        if let Some(mp) = st.processes.get_mut(&pm_id) {
                            mp.info.last_health_message = Some(format!(
                                "{} (fail {}/{})",
                                res.message, consecutive_failures, cfg.retries
                            ));
                            if consecutive_failures >= cfg.retries.max(1) {
                                mp.info.health_status = HealthStatus::Unhealthy;
                                mp.last_healthy = false;
                                should_restart = cfg.restart_on_failure && !cfg.readiness;
                            }
                        }
                    }
                    if consecutive_failures >= cfg.retries.max(1) {
                        let _ = sup.events.send(PlasmaEvent::HealthChanged {
                            pm_id,
                            name: name.clone(),
                            status: HealthStatus::Unhealthy,
                            message: res.message.clone(),
                            timestamp_ms: now_ms,
                        });
                        sup.notifier.dispatch(
                            notif_cfg.as_ref(),
                            NotificationEvent::Unhealthy {
                                process_name: name,
                                pm_id,
                                message: res.message,
                            },
                        );
                        if should_restart {
                            consecutive_failures = 0;
                            let _ = sup
                                .restart_id(pm_id, Some("health check failed".into()), None)
                                .await;
                        }
                    }
                }
                tokio::time::sleep(interval).await;
            }
        });

        let mut st = self.state.lock().await;
        if let Some(mp) = st.processes.get_mut(&pm_id) {
            if let Some(old) = mp.health_task.replace(task) {
                old.abort();
            }
        }
        Ok(())
    }

    pub async fn reload_logs(&self) {
        let handles: Vec<ProcessLogHandle> = self
            .state
            .lock()
            .await
            .processes
            .values()
            .map(|mp| mp.log_handle.clone())
            .collect();
        for h in handles {
            h.reload().await;
        }
    }

    pub async fn flush_logs(&self, target: Option<&str>) -> Result<()> {
        match target {
            Some(t) => {
                let ids = self.resolve_targets(t).await;
                if ids.is_empty() {
                    return Err(PlasmaError::ProcessNotFound(t.to_string()));
                }
                let handles: Vec<ProcessLogHandle> = {
                    let st = self.state.lock().await;
                    ids.iter()
                        .filter_map(|id| st.processes.get(id).map(|mp| mp.log_handle.clone()))
                        .collect()
                };
                for h in handles {
                    h.flush().await?;
                }
            }
            None => {
                let handles: Vec<ProcessLogHandle> = self
                    .state
                    .lock()
                    .await
                    .processes
                    .values()
                    .map(|mp| mp.log_handle.clone())
                    .collect();
                for h in handles {
                    h.flush().await?;
                }
                let mgr = plasma_logs::LogManager::new(self.paths.log_file.clone());
                let _ = mgr.flush_daemon_log();
            }
        }
        Ok(())
    }

    pub async fn list(&self) -> Vec<ProcessInfo> {
        self.state
            .lock()
            .await
            .processes
            .values()
            .map(|mp| mp.info.clone())
            .collect()
    }

    pub async fn list_by_target(&self, target: &str) -> Result<Vec<ProcessInfo>> {
        let ids = self.resolve_targets(target).await;
        let st = self.state.lock().await;
        Ok(ids
            .iter()
            .filter_map(|id| st.processes.get(id).map(|mp| mp.info.clone()))
            .collect())
    }

    pub async fn get_process_info(&self, pm_id: ProcessId) -> Result<ProcessInfo> {
        self.state
            .lock()
            .await
            .processes
            .get(&pm_id)
            .map(|mp| mp.info.clone())
            .ok_or_else(|| PlasmaError::ProcessNotFound(pm_id.to_string()))
    }

    pub async fn get_host_metrics(&self) -> HostMetrics {
        let current = self.state.lock().await.last_host_metrics.clone();
        if current.timestamp_ms == 0 {
            let mut mc = self.metrics.lock().await;
            let h = mc.collect_host();
            self.state.lock().await.last_host_metrics = h.clone();
            h
        } else {
            current
        }
    }

    pub async fn get_crash_history(&self, target: Option<&str>, limit: usize) -> Vec<CrashRecord> {
        let st = self.state.lock().await;
        let iter = st.crash_history.iter().rev().filter(|r| match target {
            None => true,
            Some(t) => r.process_name == t || r.process_id.to_string() == t,
        });
        iter.take(limit).cloned().collect()
    }

    pub async fn get_health_statuses(
        &self,
        target: Option<&str>,
    ) -> Vec<(ProcessId, String, HealthStatus, Option<String>)> {
        let st = self.state.lock().await;
        st.processes
            .values()
            .filter(|mp| match target {
                None => true,
                Some(t) => {
                    mp.info.name == t || mp.info.pm_id.to_string() == t || mp.info.namespace == t
                }
            })
            .map(|mp| {
                (
                    mp.info.pm_id,
                    mp.info.name.clone(),
                    mp.info.health_status,
                    mp.info.last_health_message.clone(),
                )
            })
            .collect()
    }

    pub async fn get_process_env(
        &self,
        pm_id: ProcessId,
    ) -> Result<(String, BTreeMap<String, String>)> {
        let st = self.state.lock().await;
        let mp = st
            .processes
            .get(&pm_id)
            .ok_or_else(|| PlasmaError::ProcessNotFound(pm_id.to_string()))?;
        Ok((mp.info.name.clone(), mp.info.spec.env.clone()))
    }

    /// atomic dump/save with `.bak` fallback (refuses empty save without `force`).
    pub async fn dump(&self, force: bool) -> Result<usize> {
        let specs: Vec<ProcessSpec> = {
            let st = self.state.lock().await;
            st.processes
                .values()
                .map(|mp| {
                    let mut s = mp.info.spec.clone();
                    s.instances = 1; // persist each instance explicitly
                    s
                })
                .collect()
        };
        if specs.is_empty() && !force {
            return Err(PlasmaError::InvalidConfig(
                "process list is empty, refusing to overwrite dump (use --force to override)"
                    .into(),
            ));
        }
        let json = serde_json::to_vec_pretty(&specs)?;
        atomic_write_with_backup(&self.paths.dump_file, &self.paths.dump_backup, &json)?;
        Ok(specs.len())
    }

    pub async fn clear_dump(&self) -> Result<()> {
        atomic_write_with_backup(&self.paths.dump_file, &self.paths.dump_backup, b"[]\n")
    }

    /// resurrect saved processes from `dump.plasma`, falling back to `dump.plasma.bak`.
    pub async fn resurrect(&self) -> Result<Vec<ProcessInfo>> {
        let specs = self.load_dump_specs()?;
        let existing_names: HashSet<String> = {
            let st = self.state.lock().await;
            st.processes
                .values()
                .map(|mp| mp.info.name.clone())
                .collect()
        };

        let mut started = Vec::new();
        for mut spec in specs {
            if existing_names.contains(&spec.name) {
                continue;
            }
            spec.force = true;
            if let Ok(mut list) = self.start_spec(spec).await {
                started.append(&mut list);
            }
        }
        Ok(started)
    }

    fn load_dump_specs(&self) -> Result<Vec<ProcessSpec>> {
        for path in [&self.paths.dump_file, &self.paths.dump_backup] {
            if !path.exists() {
                continue;
            }
            if let Ok(content) = std::fs::read_to_string(path) {
                if let Ok(specs) = serde_json::from_str::<Vec<ProcessSpec>>(&content) {
                    return Ok(specs);
                }
            }
        }
        Ok(Vec::new())
    }

    pub async fn config_get(&self, key: Option<&str>) -> serde_json::Value {
        let st = self.state.lock().await;
        match key {
            None | Some("all") => st.module_conf.clone(),
            Some(k) => {
                let mut cur = &st.module_conf;
                for seg in k.split(['.', ':']) {
                    match cur.get(seg) {
                        Some(next) => cur = next,
                        None => return serde_json::Value::Null,
                    }
                }
                cur.clone()
            }
        }
    }

    pub async fn config_set(&self, key: &str, value: &str) -> Result<()> {
        if plasma_config::is_forbidden_config_key(key) {
            return Err(PlasmaError::InvalidConfig(format!(
                "forbidden config key: {key}"
            )));
        }
        let mut st = self.state.lock().await;
        let parts: Vec<&str> = key.split(['.', ':']).collect();
        let mut cur = &mut st.module_conf;
        for (i, seg) in parts.iter().enumerate() {
            if i + 1 == parts.len() {
                cur[*seg] = serde_json::Value::String(value.to_string());
            } else {
                if !cur[*seg].is_object() {
                    cur[*seg] = serde_json::json!({});
                }
                cur = &mut cur[*seg];
            }
        }
        let bytes = serde_json::to_vec_pretty(&st.module_conf)?;
        atomic_write_with_backup(
            &self.paths.module_conf,
            &self.paths.module_conf.with_extension("json.bak"),
            &bytes,
        )
    }

    pub async fn config_unset(&self, key: &str) -> Result<()> {
        if plasma_config::is_forbidden_config_key(key) {
            return Err(PlasmaError::InvalidConfig(format!(
                "forbidden config key: {key}"
            )));
        }
        let mut st = self.state.lock().await;
        let parts: Vec<&str> = key.split(['.', ':']).collect();
        if let Some((last, parents)) = parts.split_last() {
            let mut cur = &mut st.module_conf;
            for seg in parents {
                if let Some(next) = cur.get_mut(*seg) {
                    cur = next;
                } else {
                    return Ok(());
                }
            }
            if let Some(map) = cur.as_object_mut() {
                map.remove(*last);
            }
        }
        let bytes = serde_json::to_vec_pretty(&st.module_conf)?;
        atomic_write_with_backup(
            &self.paths.module_conf,
            &self.paths.module_conf.with_extension("json.bak"),
            &bytes,
        )
    }

    pub async fn notify_kill(&self) {
        self.state.lock().await.being_killed = true;
    }

    pub async fn shutdown_all(&self, save_dump: bool) {
        self.notify_kill().await;
        if save_dump {
            let _ = self.dump(false).await;
        }
        let ids: Vec<ProcessId> = self.state.lock().await.processes.keys().copied().collect();
        for id in ids {
            let _ = self.stop_id(id).await;
        }
        let _ = self.events.send(PlasmaEvent::DaemonShutdown {
            timestamp_ms: Utc::now().timestamp_millis(),
        });
    }
}

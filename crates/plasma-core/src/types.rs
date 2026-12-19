use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// process identifier assigned monotonically by the daemon.
pub type ProcessId = u64;

/// plasma process lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProcessStatus {
    Launching,
    Online,
    Stopping,
    #[default]
    Stopped,
    #[serde(rename = "waiting restart", alias = "waiting_restart")]
    WaitingRestart,
    Errored,
}

impl ProcessStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Launching => "launching",
            Self::Online => "online",
            Self::Stopping => "stopping",
            Self::Stopped => "stopped",
            Self::WaitingRestart => "waiting restart",
            Self::Errored => "errored",
        }
    }

    pub fn is_active(&self) -> bool {
        matches!(self, Self::Launching | Self::Online | Self::WaitingRestart)
    }

    pub fn is_running(&self) -> bool {
        matches!(self, Self::Launching | Self::Online)
    }
}

impl fmt::Display for ProcessStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// process execution mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ExecMode {
    #[default]
    #[serde(rename = "fork_mode", alias = "fork")]
    Fork,
    #[serde(rename = "cluster_mode", alias = "cluster")]
    Cluster,
}

impl ExecMode {
    pub fn short(&self) -> &'static str {
        match self {
            Self::Fork => "fork",
            Self::Cluster => "cluster",
        }
    }

    pub fn as_pm2_str(&self) -> &'static str {
        match self {
            Self::Fork => "fork_mode",
            Self::Cluster => "cluster_mode",
        }
    }
}

impl fmt::Display for ExecMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.short())
    }
}

/// log formatting mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum LogType {
    #[default]
    Raw,
    Json,
}

/// log configuration for a managed process.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogConfig {
    #[serde(default)]
    pub out_file: Option<String>,
    #[serde(default)]
    pub error_file: Option<String>,
    #[serde(default)]
    pub log_file: Option<String>,
    #[serde(default)]
    pub merge_logs: bool,
    #[serde(default)]
    pub disable_logs: bool,
    #[serde(default)]
    pub log_type: LogType,
    #[serde(default)]
    pub log_date_format: Option<String>,
    /// rotate when a single file reaches this size in bytes (0 = disabled).
    #[serde(default)]
    pub max_size_bytes: u64,
    /// maximum number of rotated files to retain per stream.
    #[serde(default = "default_max_rotated_files")]
    pub max_files: usize,
    /// retention window in days (0 = unlimited).
    #[serde(default)]
    pub retention_days: u32,
    /// compress rotated files with gzip.
    #[serde(default)]
    pub compress: bool,
    /// max total disk usage in bytes across this app's logs (0 = unlimited).
    #[serde(default)]
    pub max_total_bytes: u64,
    /// max log lines per second per stream (0 = unlimited).
    #[serde(default)]
    pub rate_limit_lines_per_sec: u64,
    /// max in-memory lines retained before crash for diagnostics.
    #[serde(default = "default_crash_log_lines")]
    pub crash_context_lines: usize,
}

fn default_max_rotated_files() -> usize {
    10
}

fn default_crash_log_lines() -> usize {
    50
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            out_file: None,
            error_file: None,
            log_file: None,
            merge_logs: true,
            disable_logs: false,
            log_type: LogType::Raw,
            log_date_format: None,
            max_size_bytes: 0,
            max_files: default_max_rotated_files(),
            retention_days: 0,
            compress: false,
            max_total_bytes: 0,
            rate_limit_lines_per_sec: 0,
            crash_context_lines: default_crash_log_lines(),
        }
    }
}

/// restart policy configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestartPolicy {
    #[serde(default = "default_true")]
    pub autostart: bool,
    #[serde(default = "default_true")]
    pub autorestart: bool,
    #[serde(default = "default_min_uptime_ms")]
    pub min_uptime_ms: u64,
    #[serde(default = "default_max_restarts")]
    pub max_restarts: u32,
    #[serde(default)]
    pub restart_delay_ms: u64,
    #[serde(default)]
    pub exp_backoff_restart_delay_ms: Option<u64>,
    #[serde(default = "default_exp_backoff_cap_ms")]
    pub exp_backoff_cap_ms: u64,
    #[serde(default = "default_exp_backoff_reset_ms")]
    pub exp_backoff_reset_ms: u64,
    /// jitter ratio in [0.0, 0.5] applied to backoff delays.
    #[serde(default)]
    pub backoff_jitter: f64,
    #[serde(default)]
    pub stop_exit_codes: Vec<i32>,
    #[serde(default)]
    pub max_memory_restart_bytes: Option<u64>,
    #[serde(default)]
    pub cron_restart: Option<String>,
    #[serde(default)]
    pub wait_ready: bool,
    #[serde(default = "default_listen_timeout_ms")]
    pub listen_timeout_ms: u64,
    #[serde(default = "default_kill_timeout_ms")]
    pub kill_timeout_ms: u64,
    #[serde(default = "default_kill_retry_time_ms")]
    pub kill_retry_time_ms: u64,
    #[serde(default = "default_kill_signal")]
    pub kill_signal: String,
    #[serde(default)]
    pub shutdown_with_message: bool,
    #[serde(default = "default_true")]
    pub treekill: bool,
    /// crash-loop detection: N crashes inside window_secs flags crash-loop.
    #[serde(default = "default_crash_loop_threshold")]
    pub crash_loop_threshold: u32,
    #[serde(default = "default_crash_loop_window_secs")]
    pub crash_loop_window_secs: u64,
}

fn default_true() -> bool {
    true
}
fn default_min_uptime_ms() -> u64 {
    1000
}
fn default_max_restarts() -> u32 {
    16
}
fn default_exp_backoff_cap_ms() -> u64 {
    15_000
}
fn default_exp_backoff_reset_ms() -> u64 {
    30_000
}
fn default_listen_timeout_ms() -> u64 {
    3_000
}
fn default_kill_timeout_ms() -> u64 {
    1_600
}
fn default_kill_retry_time_ms() -> u64 {
    100
}
fn default_kill_signal() -> String {
    "SIGINT".to_string()
}
fn default_crash_loop_threshold() -> u32 {
    5
}
fn default_crash_loop_window_secs() -> u64 {
    60
}

impl Default for RestartPolicy {
    fn default() -> Self {
        Self {
            autostart: true,
            autorestart: true,
            min_uptime_ms: default_min_uptime_ms(),
            max_restarts: default_max_restarts(),
            restart_delay_ms: 0,
            exp_backoff_restart_delay_ms: None,
            exp_backoff_cap_ms: default_exp_backoff_cap_ms(),
            exp_backoff_reset_ms: default_exp_backoff_reset_ms(),
            backoff_jitter: 0.0,
            stop_exit_codes: Vec::new(),
            max_memory_restart_bytes: None,
            cron_restart: None,
            wait_ready: false,
            listen_timeout_ms: default_listen_timeout_ms(),
            kill_timeout_ms: default_kill_timeout_ms(),
            kill_retry_time_ms: default_kill_retry_time_ms(),
            kill_signal: default_kill_signal(),
            shutdown_with_message: false,
            treekill: true,
            crash_loop_threshold: default_crash_loop_threshold(),
            crash_loop_window_secs: default_crash_loop_window_secs(),
        }
    }
}

/// file watch configuration.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WatchConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub ignore: Vec<String>,
    #[serde(default)]
    pub delay_ms: u64,
}

/// health check probe type.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum HealthProbe {
    Http {
        url: String,
        #[serde(default = "default_expected_status")]
        expected_status: u16,
    },
    Tcp {
        host: String,
        port: u16,
    },
    Command {
        cmd: String,
        #[serde(default)]
        args: Vec<String>,
    },
}

fn default_expected_status() -> u16 {
    200
}

/// health check configuration (liveness & readiness).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthCheckConfig {
    pub probe: HealthProbe,
    #[serde(default = "default_health_interval_secs")]
    pub interval_secs: u64,
    #[serde(default = "default_health_timeout_secs")]
    pub timeout_secs: u64,
    #[serde(default = "default_health_retries")]
    pub retries: u32,
    #[serde(default = "default_health_grace_secs")]
    pub grace_period_secs: u64,
    /// restart process automatically when liveness check fails `retries` times.
    #[serde(default = "default_true")]
    pub restart_on_failure: bool,
    /// readiness probe is informational/gate; liveness triggers restart.
    #[serde(default)]
    pub readiness: bool,
}

fn default_health_interval_secs() -> u64 {
    15
}
fn default_health_timeout_secs() -> u64 {
    5
}
fn default_health_retries() -> u32 {
    3
}
fn default_health_grace_secs() -> u64 {
    10
}

/// platform-level resource limits and alerts.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ResourceLimits {
    /// cpu core indices for pinning (e.g. `[0, 1]`).
    #[serde(default)]
    pub cpu_affinity: Option<Vec<usize>>,
    /// max cpu usage percentage (e.g. `50.0` = half of one core for cgroups v2 cpu.max).
    #[serde(default)]
    pub cpu_quota_percent: Option<f64>,
    /// soft/hard memory limit in bytes (enforced via cgroups v2 on linux when available).
    #[serde(default)]
    pub memory_limit_bytes: Option<u64>,
    /// os scheduling priority (unix nice -20..19; windows priority class mapped).
    #[serde(default)]
    pub priority: Option<i32>,
    /// optional linux cgroup v2 relative path.
    #[serde(default)]
    pub cgroup: Option<String>,
    /// alert threshold for cpu percent (does not kill, emits notification).
    #[serde(default)]
    pub alert_cpu_percent: Option<f64>,
    /// alert threshold for rss bytes (does not kill, emits notification).
    #[serde(default)]
    pub alert_memory_bytes: Option<u64>,
}

/// notification channel definition.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum NotificationChannel {
    Discord {
        webhook_url: String,
    },
    Slack {
        webhook_url: String,
    },
    Telegram {
        bot_token: String,
        chat_id: String,
    },
    Webhook {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
    },
}

/// notification policy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationConfig {
    #[serde(default)]
    pub channels: Vec<NotificationChannel>,
    #[serde(default = "default_cooldown_secs")]
    pub cooldown_secs: u64,
    #[serde(default = "default_true")]
    pub on_crash: bool,
    #[serde(default = "default_true")]
    pub on_crash_loop: bool,
    #[serde(default = "default_true")]
    pub on_restart: bool,
    #[serde(default = "default_true")]
    pub on_recovery: bool,
    #[serde(default = "default_true")]
    pub on_unhealthy: bool,
    #[serde(default = "default_true")]
    pub on_resource_alert: bool,
}

fn default_cooldown_secs() -> u64 {
    60
}

impl Default for NotificationConfig {
    fn default() -> Self {
        Self {
            channels: Vec::new(),
            cooldown_secs: default_cooldown_secs(),
            on_crash: true,
            on_crash_loop: true,
            on_restart: true,
            on_recovery: true,
            on_unhealthy: true,
            on_resource_alert: true,
        }
    }
}

/// complete specification used to launch a process (persisted in dumps).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessSpec {
    pub name: String,
    #[serde(default = "default_namespace")]
    pub namespace: String,
    pub script: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub interpreter: Option<String>,
    #[serde(default)]
    pub interpreter_args: Vec<String>,
    #[serde(default)]
    pub exec_mode: ExecMode,
    #[serde(default = "default_instances")]
    pub instances: i32,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "FilterEnv::is_none")]
    pub filter_env: FilterEnv,
    #[serde(default)]
    pub increment_var: Option<String>,
    #[serde(default = "default_instance_var")]
    pub instance_var: String,
    #[serde(default)]
    pub pid_file: Option<String>,
    #[serde(default)]
    pub uid: Option<String>,
    #[serde(default)]
    pub gid: Option<String>,
    #[serde(default = "default_true")]
    pub windows_hide: bool,
    #[serde(default = "default_true")]
    pub source_map_support: bool,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub logs: LogConfig,
    #[serde(default)]
    pub restart: RestartPolicy,
    #[serde(default)]
    pub watch: WatchConfig,
    #[serde(default)]
    pub health: Option<HealthCheckConfig>,
    #[serde(default)]
    pub limits: ResourceLimits,
    #[serde(default)]
    pub notifications: Option<NotificationConfig>,
    /// marker for built-in static serve apps.
    #[serde(default)]
    pub static_serve: Option<StaticServeConfig>,
    /// arbitrary extra metadata preserved on pm2 import/export.
    #[serde(default)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

fn default_namespace() -> String {
    "default".to_string()
}
fn default_instances() -> i32 {
    1
}
fn default_instance_var() -> String {
    "NODE_APP_INSTANCE".to_string()
}

impl ProcessSpec {
    pub fn new(name: impl Into<String>, script: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            namespace: default_namespace(),
            script: script.into(),
            args: Vec::new(),
            cwd: None,
            interpreter: None,
            interpreter_args: Vec::new(),
            exec_mode: ExecMode::Fork,
            instances: 1,
            env: BTreeMap::new(),
            filter_env: FilterEnv::None,
            increment_var: None,
            instance_var: default_instance_var(),
            pid_file: None,
            uid: None,
            gid: None,
            windows_hide: true,
            source_map_support: true,
            version: None,
            force: false,
            logs: LogConfig::default(),
            restart: RestartPolicy::default(),
            watch: WatchConfig::default(),
            health: None,
            limits: ResourceLimits::default(),
            notifications: None,
            static_serve: None,
            extra: BTreeMap::new(),
        }
    }
}

/// ambient environment filtering semantics matching pm2's `filter_env`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum FilterEnv {
    #[default]
    None,
    AllowBaseOnly(bool),
    Exact(String),
    Substrings(Vec<String>),
}

impl FilterEnv {
    pub fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }
}

/// built-in static file server config (`plasma serve`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaticServeConfig {
    pub path: String,
    pub port: u16,
    #[serde(default = "default_serve_host")]
    pub host: String,
    #[serde(default)]
    pub spa: bool,
    #[serde(default)]
    pub ftp: bool,
    #[serde(default = "default_homepage")]
    pub homepage: String,
    #[serde(default)]
    pub basic_auth_username: Option<String>,
    #[serde(default)]
    pub basic_auth_password: Option<String>,
}

fn default_serve_host() -> String {
    "0.0.0.0".to_string()
}
fn default_homepage() -> String {
    "index.html".to_string()
}

/// per-process resource metrics snapshot.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProcessMetrics {
    pub cpu_percent: f32,
    pub memory_bytes: u64,
    pub disk_read_bytes_per_sec: f64,
    pub disk_write_bytes_per_sec: f64,
    pub net_rx_bytes_per_sec: f64,
    pub net_tx_bytes_per_sec: f64,
    pub open_fds: Option<u64>,
    pub threads: Option<u64>,
    pub timestamp_ms: i64,
}

/// host-level system metrics snapshot.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HostMetrics {
    pub cpu_percent: f32,
    pub cpu_count: usize,
    pub cpu_brand: String,
    pub ram_total_bytes: u64,
    pub ram_used_bytes: u64,
    pub ram_available_bytes: u64,
    pub ram_percent: f32,
    pub disk_read_bytes_per_sec: f64,
    pub disk_write_bytes_per_sec: f64,
    pub net_rx_bytes_per_sec: f64,
    pub net_tx_bytes_per_sec: f64,
    pub load_avg_1m: Option<f64>,
    pub fs_mounts: Vec<FsMountInfo>,
    pub timestamp_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FsMountInfo {
    pub mount_point: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub used_percent: f32,
}

/// crash history entry kept per process.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrashRecord {
    pub timestamp: DateTime<Utc>,
    pub process_id: ProcessId,
    pub process_name: String,
    pub pid: Option<u32>,
    pub exit_code: Option<i32>,
    pub signal: Option<String>,
    pub uptime_ms: u64,
    pub reason: String,
    pub restart_delay_ms: Option<u64>,
    pub will_restart: bool,
    pub crash_loop: bool,
    pub last_log_lines: Vec<String>,
}

/// health check status for a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    #[default]
    Unknown,
    Starting,
    Healthy,
    Unhealthy,
}

impl fmt::Display for HealthStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown => f.write_str("unknown"),
            Self::Starting => f.write_str("starting"),
            Self::Healthy => f.write_str("healthy"),
            Self::Unhealthy => f.write_str("unhealthy"),
        }
    }
}

/// live process info returned by `list`, `describe`, `jlist`, etc.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessInfo {
    pub pm_id: ProcessId,
    pub name: String,
    pub namespace: String,
    pub pid: Option<u32>,
    pub status: ProcessStatus,
    pub exec_mode: ExecMode,
    pub version: String,
    pub user: String,
    pub uptime_started_ms: Option<i64>,
    pub created_at_ms: i64,
    pub restart_time: u64,
    pub unstable_restarts: u32,
    pub exit_code: Option<i32>,
    pub watching: bool,
    pub crash_loop: bool,
    pub health_status: HealthStatus,
    pub last_health_message: Option<String>,
    pub last_restart_reason: Option<String>,
    pub prev_restart_delay_ms: u64,
    pub instance_index: u32,
    pub resolved_out_log: String,
    pub resolved_err_log: String,
    pub resolved_log: Option<String>,
    pub resolved_pid_file: String,
    pub interpreter: String,
    pub interpreter_args: Vec<String>,
    pub script: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub monit: ProcessMetrics,
    pub spec: ProcessSpec,
    /// start time fingerprint of OS process (prevents PID reuse).
    #[serde(default)]
    pub pid_start_time: Option<u64>,
    #[serde(default)]
    pub generation: u64,
}

/// event broadcast from the daemon to subscribed cli/tui/web clients.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PlasmaEvent {
    ProcessStatusChanged {
        pm_id: ProcessId,
        name: String,
        namespace: String,
        status: ProcessStatus,
        reason: Option<String>,
        timestamp_ms: i64,
    },
    LogLine {
        pm_id: ProcessId,
        name: String,
        namespace: String,
        stream: LogStream,
        line: String,
        timestamp_ms: i64,
    },
    Crash {
        record: CrashRecord,
    },
    HealthChanged {
        pm_id: ProcessId,
        name: String,
        status: HealthStatus,
        message: String,
        timestamp_ms: i64,
    },
    ResourceAlert {
        pm_id: ProcessId,
        name: String,
        metric: String,
        value: f64,
        threshold: f64,
        timestamp_ms: i64,
    },
    DaemonShutdown {
        timestamp_ms: i64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogStream {
    Out,
    Err,
    Plasma,
}

/// sort fields matching pm2 `--sort <field>:<asc|desc>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortField {
    Id,
    #[default]
    Name,
    Namespace,
    Pid,
    Cpu,
    Memory,
    Uptime,
    Status,
    Restarts,
}

impl SortField {
    pub fn parse(s: &str) -> (Self, SortOrder) {
        let mut parts = s.split(':');
        let field = match parts.next().unwrap_or("name").to_ascii_lowercase().as_str() {
            "id" | "pm_id" => Self::Id,
            "namespace" | "ns" => Self::Namespace,
            "pid" => Self::Pid,
            "cpu" => Self::Cpu,
            "memory" | "mem" => Self::Memory,
            "uptime" => Self::Uptime,
            "status" => Self::Status,
            "restarts" | "restart" => Self::Restarts,
            _ => Self::Name,
        };
        let order = match parts.next().unwrap_or("asc").to_ascii_lowercase().as_str() {
            "desc" | "d" => SortOrder::Desc,
            _ => SortOrder::Asc,
        };
        (field, order)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortOrder {
    #[default]
    Asc,
    Desc,
}

/// deployment environment specification (pm2 `deploy.<env>` parity).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeployEnvConfig {
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub host: Vec<String>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub r#ref: Option<String>,
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default, alias = "pre-setup")]
    pub pre_setup: Option<String>,
    #[serde(default, alias = "post-setup")]
    pub post_setup: Option<String>,
    #[serde(default, alias = "pre-deploy")]
    pub pre_deploy: Option<String>,
    #[serde(default, alias = "pre-deploy-local")]
    pub pre_deploy_local: Option<String>,
    #[serde(default, alias = "post-deploy")]
    pub post_deploy: Option<String>,
    #[serde(default)]
    pub ssh_options: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

/// daemon report returned by `ping` / `report` / `doctor`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonReport {
    pub version: String,
    pub pid: u32,
    pub uptime_secs: u64,
    pub plasma_home: String,
    pub process_count: usize,
    pub online_count: usize,
    pub daemon_rss_bytes: u64,
    pub daemon_cpu_percent: f32,
    pub invocation_id: Option<String>,
    pub web_enabled: bool,
    pub web_addr: Option<String>,
    pub platform: String,
    pub arch: String,
}

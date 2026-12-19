use plasma_core::{
    CrashRecord, DaemonReport, HealthStatus, HostMetrics, PlasmaEvent, ProcessId, ProcessInfo,
    ProcessSpec,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const IPC_VERSION: u32 = 1;
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024; // 16 MiB safety cap

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestEnvelope {
    pub version: u32,
    pub id: u64,
    pub request: IpcRequest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResponseEnvelope {
    pub version: u32,
    pub id: u64,
    pub response: IpcResponse,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum IpcRequest {
    Ping,
    Version,
    Report,
    List,
    SystemMetrics,
    Start {
        spec: ProcessSpec,
    },
    Stop {
        target: String,
    },
    Restart {
        target: String,
        #[serde(default)]
        update_env: Option<BTreeMap<String, String>>,
    },
    Reload {
        target: String,
        #[serde(default)]
        soft: bool,
        #[serde(default)]
        force: bool,
        #[serde(default)]
        update_env: Option<BTreeMap<String, String>>,
    },
    Delete {
        target: String,
    },
    Scale {
        name: String,
        count: String,
    },
    Describe {
        target: String,
    },
    Env {
        pm_id: ProcessId,
    },
    Reset {
        target: String,
    },
    SendSignal {
        signal: String,
        target: String,
    },
    SendStdin {
        pm_id: ProcessId,
        line: String,
    },
    ToggleWatch {
        target: String,
        enabled: Option<bool>,
    },
    Dump {
        #[serde(default)]
        force: bool,
    },
    ClearDump,
    Resurrect,
    ReloadLogs,
    Flush {
        target: Option<String>,
    },
    LogsTail {
        target: String,
        lines: usize,
        #[serde(default)]
        out_only: bool,
        #[serde(default)]
        err_only: bool,
        #[serde(default)]
        filter_regex: Option<String>,
    },
    History {
        target: Option<String>,
        #[serde(default = "default_history_limit")]
        limit: usize,
    },
    HealthStatus {
        target: Option<String>,
    },
    ConfigGet {
        key: Option<String>,
    },
    ConfigSet {
        key: String,
        value: String,
    },
    ConfigUnset {
        key: String,
    },
    NotifyKill,
    KillDaemon {
        #[serde(default)]
        save_dump: bool,
    },
    WebControl {
        enable: bool,
        #[serde(default)]
        bind: Option<String>,
        #[serde(default)]
        port: Option<u16>,
        #[serde(default)]
        auth_token: Option<String>,
    },
    Subscribe {
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        include_logs: bool,
    },
}

fn default_history_limit() -> usize {
    50
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogTailResult {
    pub pm_id: ProcessId,
    pub name: String,
    pub path: String,
    pub stream: String,
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessHistoryEntry {
    pub pm_id: ProcessId,
    pub name: String,
    pub record: CrashRecord,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcResponse {
    Ok {
        message: String,
    },
    Pong {
        version: String,
        pid: u32,
        uptime_secs: u64,
    },
    Version {
        version: String,
    },
    Report {
        report: DaemonReport,
    },
    Processes {
        processes: Vec<ProcessInfo>,
    },
    SystemMetrics {
        metrics: HostMetrics,
    },
    Env {
        pm_id: ProcessId,
        name: String,
        env: BTreeMap<String, String>,
    },
    LogsTail {
        entries: Vec<LogTailResult>,
    },
    History {
        records: Vec<CrashRecord>,
    },
    Health {
        statuses: Vec<(ProcessId, String, HealthStatus, Option<String>)>,
    },
    Config {
        data: serde_json::Value,
    },
    Subscribed,
    Event {
        event: PlasmaEvent,
    },
    Error {
        message: String,
    },
}

use thiserror::Error;

pub type Result<T> = std::result::Result<T, PlasmaError>;

#[derive(Debug, Error)]
pub enum PlasmaError {
    #[error("process not found: {0}")]
    ProcessNotFound(String),

    #[error("process already exists: {0}")]
    ProcessAlreadyExists(String),

    #[error("invalid state transition from {from} to {to}")]
    InvalidTransition { from: String, to: String },

    #[error("reload already in progress for process {0}")]
    ReloadLocked(String),

    #[error("daemon not running")]
    DaemonNotRunning,

    #[error("daemon already running (pid {0})")]
    DaemonAlreadyRunning(u32),

    #[error("invalid configuration: {0}")]
    InvalidConfig(String),

    #[error("script not found: {0}")]
    ScriptNotFound(String),

    #[error("interpreter not available in path: {0}")]
    InterpreterNotFound(String),

    #[error("invalid target: {0}")]
    InvalidTarget(String),

    #[error("ipc error: {0}")]
    Ipc(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("serialization error: {0}")]
    Serde(String),

    #[error("permission denied: {0}")]
    PermissionDenied(String),

    #[error("timeout: {0}")]
    Timeout(String),

    #[error("unsupported on this platform: {0}")]
    Unsupported(String),

    #[error("{0}")]
    Other(String),
}

impl From<serde_json::Error> for PlasmaError {
    fn from(e: serde_json::Error) -> Self {
        Self::Serde(e.to_string())
    }
}

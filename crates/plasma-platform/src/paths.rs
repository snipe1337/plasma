use plasma_core::{sanitize_name, PlasmaError, Result};
use std::path::{Path, PathBuf};

/// canonical file layout under `PLASMA_HOME` (default `~/.plasma`).
#[derive(Debug, Clone)]
pub struct PlasmaPaths {
    pub home: PathBuf,
    pub pid_file: PathBuf,
    pub log_file: PathBuf,
    pub daemon_lock: PathBuf,
    pub reload_lock: PathBuf,
    pub dump_file: PathBuf,
    pub dump_backup: PathBuf,
    pub module_conf: PathBuf,
    pub logs_dir: PathBuf,
    pub pids_dir: PathBuf,
    pub ipc_endpoint: String,
}

impl PlasmaPaths {
    pub fn from_env() -> Self {
        let home = resolve_default_home();
        Self::new(home)
    }

    pub fn new(home: impl Into<PathBuf>) -> Self {
        let home = home.into();
        let pid_file = env_path_override("PLASMA_PID_FILE_PATH", home.join("plasma.pid"));
        let log_file = env_path_override("PLASMA_LOG_FILE_PATH", home.join("plasma.log"));
        let daemon_lock = home.join("daemon.lock");
        let reload_lock = home.join("reload.lock");
        let dump_file = env_path_override("PLASMA_DUMP_FILE_PATH", home.join("dump.plasma"));
        let dump_backup =
            env_path_override("PLASMA_DUMP_BACKUP_FILE_PATH", home.join("dump.plasma.bak"));
        let module_conf = home.join("module_conf.json");
        let logs_dir = env_path_override("PLASMA_DEFAULT_LOG_PATH", home.join("logs"));
        let pids_dir = env_path_override("PLASMA_DEFAULT_PID_PATH", home.join("pids"));

        let ipc_endpoint = if let Ok(v) = std::env::var("PLASMA_IPC_ENDPOINT") {
            if !v.trim().is_empty() {
                v
            } else {
                default_ipc_endpoint(&home)
            }
        } else {
            default_ipc_endpoint(&home)
        };

        Self {
            home,
            pid_file,
            log_file,
            daemon_lock,
            reload_lock,
            dump_file,
            dump_backup,
            module_conf,
            logs_dir,
            pids_dir,
            ipc_endpoint,
        }
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        std::fs::create_dir_all(&self.home)?;
        std::fs::create_dir_all(&self.logs_dir)?;
        std::fs::create_dir_all(&self.pids_dir)?;
        if !self.module_conf.exists() {
            let _ = std::fs::write(&self.module_conf, "{}\n");
        }
        Ok(())
    }

    /// resolve a process log file path, honoring `merge_logs` and null devices.
    pub fn resolve_log_path(
        &self,
        app_name: &str,
        suffix: &str,
        custom: Option<&str>,
        merge_logs: bool,
        pm_id: u64,
    ) -> Result<String> {
        let base = if let Some(c) = custom {
            if is_null_log_path(c) {
                return Ok(null_device().to_string());
            }
            expand_tilde(c)
        } else {
            let sanitized = sanitize_name(app_name);
            let filename = if merge_logs {
                format!("{sanitized}-{suffix}.log")
            } else {
                format!("{sanitized}-{suffix}-{pm_id}.log")
            };
            self.logs_dir.join(filename)
        };

        let mut path = base;
        // if custom path supplied and merge_logs is false, insert -<id> before extension
        if custom.is_some() && !merge_logs {
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("app")
                .to_string();
            let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("log");
            path.set_file_name(format!("{stem}-{pm_id}.{ext}"));
        }

        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                PlasmaError::Io(std::io::Error::new(
                    e.kind(),
                    format!("create log dir {}: {e}", parent.display()),
                ))
            })?;
        }
        Ok(path.to_string_lossy().to_string())
    }

    pub fn resolve_pid_path(&self, app_name: &str, custom: Option<&str>, pm_id: u64) -> String {
        let path = if let Some(c) = custom {
            expand_tilde(c)
        } else {
            let sanitized = sanitize_name(app_name);
            self.pids_dir.join(format!("{sanitized}-{pm_id}.pid"))
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        path.to_string_lossy().to_string()
    }
}

fn env_path_override(key: &str, default: PathBuf) -> PathBuf {
    match std::env::var(key) {
        Ok(v) if !v.trim().is_empty() => expand_tilde(&v),
        _ => default,
    }
}

/// resolve default `PLASMA_HOME`: `PLASMA_HOME` env -> `~/.plasma` -> fallback.
pub fn resolve_default_home() -> PathBuf {
    if let Ok(v) = std::env::var("PLASMA_HOME") {
        if !v.trim().is_empty() {
            return expand_tilde(&v);
        }
    }
    if let Some(home) = dirs::home_dir() {
        return home.join(".plasma");
    }
    #[cfg(unix)]
    {
        PathBuf::from("/etc/.plasma")
    }
    #[cfg(windows)]
    {
        std::env::temp_dir().join(".plasma")
    }
}

/// expand leading `~` or `~/` using user's home directory.
pub fn expand_tilde(path: &str) -> PathBuf {
    if path == "~" {
        if let Some(h) = dirs::home_dir() {
            return h;
        }
    } else if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        if let Some(h) = dirs::home_dir() {
            return h.join(rest);
        }
    }
    PathBuf::from(path)
}

/// exact null log device matching — fixes pm2's buggy `file.indexOf('NULL') > -1` check.
pub fn is_null_log_path(path: &str) -> bool {
    let p = path.trim();
    p == "/dev/null"
        || p.eq_ignore_ascii_case("NULL")
        || p.eq_ignore_ascii_case("NUL")
        || p.eq_ignore_ascii_case(r"\\.\NUL")
}

pub fn null_device() -> &'static str {
    if cfg!(windows) {
        r"\\.\NUL"
    } else {
        "/dev/null"
    }
}

/// fnv-1a 64-bit hash for scoping windows named pipes by `PLASMA_HOME`.
fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn default_ipc_endpoint(home: &Path) -> String {
    #[cfg(unix)]
    {
        home.join("rpc.sock").to_string_lossy().to_string()
    }
    #[cfg(windows)]
    {
        // scope named pipe per normalized PLASMA_HOME to prevent multi-user/multi-home collisions
        let norm = home.to_string_lossy().to_ascii_lowercase();
        let hash = fnv1a_64(norm.as_bytes());
        format!(r"\\.\pipe\plasma-{hash:016x}-rpc")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_null_log_path_exact() {
        assert!(is_null_log_path("/dev/null"));
        assert!(is_null_log_path("NULL"));
        assert!(is_null_log_path("null"));
        assert!(is_null_log_path("NUL"));
        assert!(is_null_log_path(r"\\.\NUL"));
        // pm2 bug: substring containing NULL used to disable logs!
        assert!(!is_null_log_path("/var/log/MY_NULL_SERVICE.log"));
        assert!(!is_null_log_path("nullable-app-out.log"));
    }

    #[test]
    fn test_windows_pipe_scoping() {
        let a = default_ipc_endpoint(Path::new("/tmp/plasma-a"));
        let b = default_ipc_endpoint(Path::new("/tmp/plasma-b"));
        assert_ne!(a, b);
    }
}

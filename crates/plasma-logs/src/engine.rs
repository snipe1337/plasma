use chrono::Utc;
use flate2::write::GzEncoder;
use flate2::Compression;
use plasma_core::{LogConfig, LogStream, LogType, PlasmaEvent, ProcessId, Result};
use plasma_platform::is_null_log_path;
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::{broadcast, Mutex};

/// bounded per-stream writer state (handles formatting, rotation, rate limit, crash ring).
struct StreamWriter {
    path: String,
    is_null: bool,
    file: Option<File>,
    current_bytes: u64,
    rate_window_start: Instant,
    rate_count: u64,
    dropped_in_window: u64,
}

impl StreamWriter {
    fn open(path: &str, disable: bool) -> Self {
        let is_null = disable || is_null_log_path(path);
        if is_null {
            return Self {
                path: path.to_string(),
                is_null: true,
                file: None,
                current_bytes: 0,
                rate_window_start: Instant::now(),
                rate_count: 0,
                dropped_in_window: 0,
            };
        }
        let p = Path::new(path);
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let file = OpenOptions::new().create(true).append(true).open(p).ok();
        let current_bytes = file
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .map(|m| m.len())
            .unwrap_or(0);
        Self {
            path: path.to_string(),
            is_null: false,
            file,
            current_bytes,
            rate_window_start: Instant::now(),
            rate_count: 0,
            dropped_in_window: 0,
        }
    }

    fn reopen(&mut self, disable: bool) {
        *self = Self::open(&self.path, disable);
    }

    fn truncate(&mut self) -> io::Result<()> {
        if self.is_null {
            return Ok(());
        }
        self.file = None;
        let _ = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&self.path)?;
        let f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        self.file = Some(f);
        self.current_bytes = 0;
        Ok(())
    }

    fn maybe_rotate(&mut self, cfg: &LogConfig) {
        if self.is_null || cfg.max_size_bytes == 0 || self.current_bytes < cfg.max_size_bytes {
            return;
        }
        // close current fd before rename
        self.file = None;
        let src = PathBuf::from(&self.path);
        let ts = Utc::now().format("%Y%m%dT%H%M%SZ");
        let rotated_name = format!(
            "{}.{ts}",
            src.file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("app.log")
        );
        let rotated = src.with_file_name(rotated_name);
        if fs::rename(&src, &rotated).is_ok() {
            if cfg.compress {
                let rot_clone = rotated.clone();
                let max_files = cfg.max_files;
                let retention_days = cfg.retention_days;
                let max_total_bytes = cfg.max_total_bytes;
                let base_path = src.clone();
                // offload gzip compression + cleanup to blocking thread pool
                tokio::task::spawn_blocking(move || {
                    let _ = compress_gzip(&rot_clone);
                    cleanup_rotated(&base_path, max_files, retention_days, max_total_bytes);
                });
            } else {
                cleanup_rotated(&src, cfg.max_files, cfg.retention_days, cfg.max_total_bytes);
            }
        }
        self.file = OpenOptions::new().create(true).append(true).open(&src).ok();
        self.current_bytes = 0;
    }

    fn write_formatted(&mut self, line: &str, cfg: &LogConfig) -> bool {
        if self.is_null {
            return true;
        }
        // rate limit check (burst protection against runaway log floods)
        if cfg.rate_limit_lines_per_sec > 0 {
            let now = Instant::now();
            if now.duration_since(self.rate_window_start) >= Duration::from_secs(1) {
                if self.dropped_in_window > 0 {
                    if let Some(f) = self.file.as_mut() {
                        let notice = format!(
                            "[plasma] rate limit: dropped {} log lines in last second\n",
                            self.dropped_in_window
                        );
                        let _ = f.write_all(notice.as_bytes());
                        self.current_bytes += notice.len() as u64;
                    }
                    self.dropped_in_window = 0;
                }
                self.rate_window_start = now;
                self.rate_count = 0;
            }
            if self.rate_count >= cfg.rate_limit_lines_per_sec {
                self.dropped_in_window += 1;
                return false;
            }
            self.rate_count += 1;
        }

        if let Some(f) = self.file.as_mut() {
            if f.write_all(line.as_bytes()).is_ok() {
                self.current_bytes += line.len() as u64;
                self.maybe_rotate(cfg);
            }
        }
        true
    }
}

struct ProcessLogInner {
    pm_id: ProcessId,
    name: String,
    namespace: String,
    config: LogConfig,
    out: StreamWriter,
    err: StreamWriter,
    combined: Option<StreamWriter>,
    crash_ring: VecDeque<String>,
}

/// handle for writing, rotating, flushing, and inspecting logs of one managed process.
#[derive(Clone)]
pub struct ProcessLogHandle {
    inner: Arc<Mutex<ProcessLogInner>>,
    events: broadcast::Sender<PlasmaEvent>,
}

impl ProcessLogHandle {
    pub fn new(
        pm_id: ProcessId,
        name: String,
        namespace: String,
        config: LogConfig,
        out_path: &str,
        err_path: &str,
        combined_path: Option<&str>,
        events: broadcast::Sender<PlasmaEvent>,
    ) -> Self {
        let out = StreamWriter::open(out_path, config.disable_logs);
        let err = StreamWriter::open(err_path, config.disable_logs);
        let combined = combined_path.map(|p| StreamWriter::open(p, config.disable_logs));
        let cap = config.crash_context_lines.max(10);
        Self {
            inner: Arc::new(Mutex::new(ProcessLogInner {
                pm_id,
                name,
                namespace,
                config,
                out,
                err,
                combined,
                crash_ring: VecDeque::with_capacity(cap),
            })),
            events,
        }
    }

    /// write one line to stdout or stderr, updating crash ring buffer & event bus.
    pub async fn write_line(&self, stream: LogStream, raw_line: &str) {
        let mut inner = self.inner.lock().await;
        if inner.config.disable_logs {
            return;
        }
        let now = Utc::now();
        let ts_ms = now.timestamp_millis();

        let formatted = match inner.config.log_type {
            LogType::Json => {
                let ts_str = match inner.config.log_date_format.as_deref() {
                    Some(fmt) => now.format(fmt).to_string(),
                    None => now.to_rfc3339(),
                };
                let obj = serde_json::json!({
                    "message": raw_line,
                    "timestamp": ts_str,
                    "type": match stream {
                        LogStream::Out => "out",
                        LogStream::Err => "err",
                        LogStream::Plasma => "plasma",
                    },
                    "process_id": inner.pm_id,
                    "app_name": inner.name,
                });
                format!("{obj}\n")
            }
            LogType::Raw => match inner.config.log_date_format.as_deref() {
                Some(fmt) => format!("{} {raw_line}\n", now.format(fmt)),
                None => format!("{raw_line}\n"),
            },
        };

        let cfg = inner.config.clone();
        let wrote = match stream {
            LogStream::Err => inner.err.write_formatted(&formatted, &cfg),
            LogStream::Out | LogStream::Plasma => inner.out.write_formatted(&formatted, &cfg),
        };
        if let Some(comb) = inner.combined.as_mut() {
            comb.write_formatted(&formatted, &cfg);
        }

        // keep bounded crash context ring buffer
        let max_ring = inner.config.crash_context_lines.max(1);
        while inner.crash_ring.len() >= max_ring {
            inner.crash_ring.pop_front();
        }
        let tag = match stream {
            LogStream::Out => "out",
            LogStream::Err => "err",
            LogStream::Plasma => "plasma",
        };
        inner.crash_ring.push_back(format!("[{tag}] {raw_line}"));

        if wrote {
            let _ = self.events.send(PlasmaEvent::LogLine {
                pm_id: inner.pm_id,
                name: inner.name.clone(),
                namespace: inner.namespace.clone(),
                stream,
                line: raw_line.to_string(),
                timestamp_ms: ts_ms,
            });
        }
    }

    pub async fn last_crash_lines(&self, max_lines: usize) -> Vec<String> {
        let inner = self.inner.lock().await;
        let len = inner.crash_ring.len();
        let skip = len.saturating_sub(max_lines);
        inner.crash_ring.iter().skip(skip).cloned().collect()
    }

    pub async fn reload(&self) {
        let mut inner = self.inner.lock().await;
        let disable = inner.config.disable_logs;
        inner.out.reopen(disable);
        inner.err.reopen(disable);
        if let Some(c) = inner.combined.as_mut() {
            c.reopen(disable);
        }
    }

    pub async fn flush(&self) -> Result<()> {
        let mut inner = self.inner.lock().await;
        let _ = inner.out.truncate();
        let _ = inner.err.truncate();
        if let Some(c) = inner.combined.as_mut() {
            let _ = c.truncate();
        }
        inner.crash_ring.clear();
        Ok(())
    }

    pub async fn update_config(&self, cfg: LogConfig) {
        let mut inner = self.inner.lock().await;
        inner.config = cfg;
    }
}

/// lightweight manager coordinating daemon log operations (`reloadLogs`, `flush`).
pub struct LogManager {
    pub daemon_log: PathBuf,
}

impl LogManager {
    pub fn new(daemon_log: PathBuf) -> Self {
        Self { daemon_log }
    }

    pub fn flush_daemon_log(&self) -> Result<()> {
        if self.daemon_log.exists() && !is_null_log_path(&self.daemon_log.to_string_lossy()) {
            let _ = OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&self.daemon_log)?;
        }
        Ok(())
    }
}

fn compress_gzip(src: &Path) -> io::Result<()> {
    let mut input = File::open(src)?;
    let gz_path = PathBuf::from(format!("{}.gz", src.display()));
    let output = File::create(&gz_path)?;
    let mut encoder = GzEncoder::new(output, Compression::default());
    io::copy(&mut input, &mut encoder)?;
    encoder.finish()?;
    let _ = fs::remove_file(src);
    Ok(())
}

fn cleanup_rotated(base_path: &Path, max_files: usize, retention_days: u32, max_total_bytes: u64) {
    let Some(parent) = base_path.parent() else {
        return;
    };
    let Some(base_name) = base_path.file_name().and_then(|s| s.to_str()) else {
        return;
    };
    let prefix = format!("{base_name}.");
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    let mut rotated: Vec<(PathBuf, SystemTime, u64)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with(&prefix) {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            if meta.is_file() {
                let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                rotated.push((entry.path(), mtime, meta.len()));
            }
        }
    }
    // newest first
    rotated.sort_by(|a, b| b.1.cmp(&a.1));

    let cutoff = if retention_days > 0 {
        SystemTime::now().checked_sub(Duration::from_secs(retention_days as u64 * 86_400))
    } else {
        None
    };

    let mut kept_bytes = 0u64;
    for (idx, (path, mtime, len)) in rotated.into_iter().enumerate() {
        let over_count = max_files > 0 && idx >= max_files;
        let expired = cutoff.is_some_and(|c| mtime < c);
        let over_disk = max_total_bytes > 0 && kept_bytes + len > max_total_bytes;
        if over_count || expired || over_disk {
            let _ = fs::remove_file(path);
        } else {
            kept_bytes = kept_bytes.saturating_add(len);
        }
    }
}

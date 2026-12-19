use plasma_core::{FsMountInfo, HostMetrics, ProcessMetrics};
use sysinfo::{Disks, Networks, Pid, ProcessesToUpdate, System};

/// cross-platform native metrics collector (zero external `ps`/`wmic` spawning).
pub struct MetricsCollector {
    sys: System,
    networks: Networks,
    disks: Disks,
    last_disk_read: u64,
    last_disk_write: u64,
    last_net_rx: u64,
    last_net_tx: u64,
    last_sample_ms: i64,
}

impl Default for MetricsCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl MetricsCollector {
    pub fn new() -> Self {
        let mut sys = System::new();
        sys.refresh_cpu_all();
        sys.refresh_memory();
        let networks = Networks::new_with_refreshed_list();
        let disks = Disks::new_with_refreshed_list();
        Self {
            sys,
            networks,
            disks,
            last_disk_read: 0,
            last_disk_write: 0,
            last_net_rx: 0,
            last_net_tx: 0,
            last_sample_ms: chrono::Utc::now().timestamp_millis(),
        }
    }

    /// refresh and return host-level system metrics.
    pub fn collect_host(&mut self) -> HostMetrics {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let dt_secs = ((now_ms - self.last_sample_ms).max(1) as f64) / 1000.0;
        self.sys.refresh_cpu_usage();
        self.sys.refresh_memory();
        self.networks.refresh(true);
        self.disks.refresh(true);

        let total_mem = self.sys.total_memory();
        let avail_mem = self.sys.available_memory();
        let used_mem = total_mem.saturating_sub(avail_mem);
        let ram_percent = if total_mem > 0 {
            ((used_mem as f64 / total_mem as f64) * 100.0) as f32
        } else {
            0.0
        };

        let mut net_rx = 0u64;
        let mut net_tx = 0u64;
        for (name, data) in &self.networks {
            if is_loopback_or_virtual(name) {
                continue;
            }
            net_rx = net_rx.saturating_add(data.total_received());
            net_tx = net_tx.saturating_add(data.total_transmitted());
        }
        let net_rx_rate = if self.last_net_rx > 0 {
            net_rx.saturating_sub(self.last_net_rx) as f64 / dt_secs
        } else {
            0.0
        };
        let net_tx_rate = if self.last_net_tx > 0 {
            net_tx.saturating_sub(self.last_net_tx) as f64 / dt_secs
        } else {
            0.0
        };
        self.last_net_rx = net_rx;
        self.last_net_tx = net_tx;

        let mut disk_r = 0u64;
        let mut disk_w = 0u64;
        let mut fs_mounts = Vec::new();
        for d in &self.disks {
            let usage = d.usage();
            disk_r = disk_r.saturating_add(usage.total_read_bytes);
            disk_w = disk_w.saturating_add(usage.total_written_bytes);
            let total = d.total_space();
            let avail = d.available_space();
            if total > 0 {
                let used = total.saturating_sub(avail);
                fs_mounts.push(FsMountInfo {
                    mount_point: d.mount_point().to_string_lossy().to_string(),
                    total_bytes: total,
                    available_bytes: avail,
                    used_percent: ((used as f64 / total as f64) * 100.0) as f32,
                });
            }
        }
        let disk_r_rate = if self.last_disk_read > 0 {
            disk_r.saturating_sub(self.last_disk_read) as f64 / dt_secs
        } else {
            0.0
        };
        let disk_w_rate = if self.last_disk_write > 0 {
            disk_w.saturating_sub(self.last_disk_write) as f64 / dt_secs
        } else {
            0.0
        };
        self.last_disk_read = disk_r;
        self.last_disk_write = disk_w;
        self.last_sample_ms = now_ms;

        let cpu_brand = self
            .sys
            .cpus()
            .first()
            .map(|c| c.brand().to_string())
            .unwrap_or_default();

        let load_avg = {
            let l = System::load_average();
            if l.one > 0.0 || cfg!(unix) {
                Some(l.one)
            } else {
                None
            }
        };

        HostMetrics {
            cpu_percent: self.sys.global_cpu_usage(),
            cpu_count: self.sys.cpus().len().max(1),
            cpu_brand,
            ram_total_bytes: total_mem,
            ram_used_bytes: used_mem,
            ram_available_bytes: avail_mem,
            ram_percent,
            disk_read_bytes_per_sec: disk_r_rate,
            disk_write_bytes_per_sec: disk_w_rate,
            net_rx_bytes_per_sec: net_rx_rate,
            net_tx_bytes_per_sec: net_tx_rate,
            load_avg_1m: load_avg,
            fs_mounts,
            timestamp_ms: now_ms,
        }
    }

    /// refresh specific PIDs only (minimal overhead even with 1000s of processes).
    pub fn collect_pids(&mut self, pids: &[u32]) -> Vec<(u32, ProcessMetrics)> {
        if pids.is_empty() {
            return Vec::new();
        }
        let target: Vec<Pid> = pids.iter().map(|&p| Pid::from_u32(p)).collect();
        self.sys
            .refresh_processes(ProcessesToUpdate::Some(&target), true);
        let now_ms = chrono::Utc::now().timestamp_millis();
        let cpu_count = self.sys.cpus().len().max(1) as f32;

        let mut out = Vec::with_capacity(pids.len());
        for &pid_u32 in pids {
            let pid = Pid::from_u32(pid_u32);
            if let Some(proc_) = self.sys.process(pid) {
                let du = proc_.disk_usage();
                out.push((
                    pid_u32,
                    ProcessMetrics {
                        // normalize per-total-system cpu percentage consistent with pm2
                        cpu_percent: (proc_.cpu_usage() / cpu_count).clamp(0.0, 100.0),
                        memory_bytes: proc_.memory(),
                        disk_read_bytes_per_sec: du.read_bytes as f64,
                        disk_write_bytes_per_sec: du.written_bytes as f64,
                        net_rx_bytes_per_sec: 0.0,
                        net_tx_bytes_per_sec: 0.0,
                        open_fds: count_open_fds(pid_u32),
                        threads: None,
                        timestamp_ms: now_ms,
                    },
                ));
            }
        }
        out
    }
}

fn is_loopback_or_virtual(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n == "lo"
        || n.starts_with("lo")
        || n.starts_with("docker")
        || n.starts_with("br-")
        || n.starts_with("veth")
        || n.contains("loopback")
}

#[cfg(target_os = "linux")]
fn count_open_fds(pid: u32) -> Option<u64> {
    std::fs::read_dir(format!("/proc/{pid}/fd"))
        .ok()
        .map(|rd| rd.count() as u64)
}

#[cfg(not(target_os = "linux"))]
fn count_open_fds(_pid: u32) -> Option<u64> {
    None
}

/// lightweight self-metrics for the daemon's own RSS & CPU.
pub fn current_process_stats() -> (u64, f32) {
    let pid = Pid::from_u32(std::process::id());
    let mut sys = System::new();
    sys.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
    if let Some(p) = sys.process(pid) {
        (p.memory(), p.cpu_usage())
    } else {
        (0, 0.0)
    }
}

/// return OS process start time (seconds since epoch) for PID-reuse detection.
pub fn pid_start_time(pid: u32) -> Option<u64> {
    let mut sys = System::new();
    let p = Pid::from_u32(pid);
    sys.refresh_processes(ProcessesToUpdate::Some(&[p]), true);
    sys.process(p).map(|proc_| proc_.start_time())
}

/// verify a PID is still alive AND matches expected start_time (prevents PID reuse).
pub fn is_pid_alive_matching(pid: u32, expected_start_time: Option<u64>) -> bool {
    let mut sys = System::new();
    let p = Pid::from_u32(pid);
    sys.refresh_processes(ProcessesToUpdate::Some(&[p]), true);
    match sys.process(p) {
        None => false,
        Some(proc_) => match expected_start_time {
            Some(expected) => proc_.start_time().abs_diff(expected) <= 2,
            None => true,
        },
    }
}

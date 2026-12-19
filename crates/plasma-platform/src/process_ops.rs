use plasma_core::{PlasmaError, ResourceLimits, Result};
use std::time::Duration;
use sysinfo::{ProcessesToUpdate, System};

#[derive(Debug, Clone, Default)]
pub struct ProcessTreeStats {
    pub killed_pids: Vec<u32>,
    pub escalated_force: bool,
}

/// resolve current OS username safely (never panics on missing passwd entry, #3184).
pub fn current_username() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "unknown".to_string())
}

/// collect descendant PIDs bottom-up (deepest children first) using native `sysinfo`.
/// avoids spawning external `ps -e` on unix.
pub fn collect_process_tree(root_pid: u32) -> Vec<u32> {
    let mut sys = System::new();
    sys.refresh_processes(ProcessesToUpdate::All, true);
    let mut children_map: std::collections::HashMap<u32, Vec<u32>> =
        std::collections::HashMap::new();
    for (pid, proc_) in sys.processes() {
        if let Some(parent) = proc_.parent() {
            children_map
                .entry(parent.as_u32())
                .or_default()
                .push(pid.as_u32());
        }
    }
    let mut order = Vec::new();
    let mut stack = vec![(root_pid, false)];
    let mut visited = std::collections::HashSet::new();
    while let Some((pid, expanded)) = stack.pop() {
        if expanded {
            order.push(pid);
            continue;
        }
        if !visited.insert(pid) {
            continue;
        }
        stack.push((pid, true));
        if let Some(kids) = children_map.get(&pid) {
            for &kid in kids {
                stack.push((kid, false));
            }
        }
    }
    order
}

/// send a named signal (e.g. `SIGINT`, `SIGTERM`, `SIGKILL`, `SIGUSR2`, `SIGHUP`) to a PID.
pub fn send_signal(pid: u32, signal_name: &str) -> Result<()> {
    #[cfg(unix)]
    {
        let sig = parse_unix_signal(signal_name)?;
        // SAFETY: sending a standard POSIX signal to a target pid.
        let rc = unsafe { libc::kill(pid as libc::pid_t, sig) };
        if rc == 0 {
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ESRCH) {
            return Ok(()); // already gone
        }
        Err(PlasmaError::Io(err))
    }
    #[cfg(windows)]
    {
        let sig = signal_name.trim().to_ascii_uppercase();
        if matches!(sig.as_str(), "SIGKILL" | "KILL" | "9") {
            return force_terminate_windows(pid);
        }
        // windows has no arbitrary POSIX signals; try graceful terminate via taskkill without /F,
        // fallback handled by caller timeout escalating to force kill.
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let status = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
        match status {
            Ok(_) => Ok(()),
            Err(_) => force_terminate_windows(pid),
        }
    }
}

#[cfg(unix)]
fn parse_unix_signal(name: &str) -> Result<libc::c_int> {
    let s = name.trim().to_ascii_uppercase();
    let s = s.strip_prefix("SIG").unwrap_or(&s);
    match s {
        "INT" | "2" => Ok(libc::SIGINT),
        "TERM" | "15" => Ok(libc::SIGTERM),
        "KILL" | "9" => Ok(libc::SIGKILL),
        "QUIT" | "3" => Ok(libc::SIGQUIT),
        "HUP" | "1" => Ok(libc::SIGHUP),
        "USR1" | "10" => Ok(libc::SIGUSR1),
        "USR2" | "12" => Ok(libc::SIGUSR2),
        "STOP" | "19" => Ok(libc::SIGSTOP),
        "CONT" | "18" => Ok(libc::SIGCONT),
        "WINCH" | "28" => Ok(libc::SIGWINCH),
        other => Err(PlasmaError::InvalidConfig(format!(
            "unsupported signal: {other}"
        ))),
    }
}

#[cfg(windows)]
fn force_terminate_windows(pid: u32) -> Result<()> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    // SAFETY: open process handle for termination, always close handle.
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if handle.is_null() {
            return Ok(()); // already exited or inaccessible
        }
        let _ = TerminateProcess(handle, 1);
        CloseHandle(handle);
    }
    Ok(())
}

/// check whether a single PID currently exists (fast native OS check, zero sysinfo scan).
pub fn is_pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: kill(pid, 0) checks existence without sending a signal.
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        const STILL_ACTIVE: u32 = 259;
        // SAFETY: valid handle checked for null and always closed.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut exit_code: u32 = 0;
            let ok = GetExitCodeProcess(handle, &mut exit_code);
            CloseHandle(handle);
            ok != 0 && exit_code == STILL_ACTIVE
        }
    }
}

/// kill a process (and optionally its full descendant tree), honoring per-process `kill_signal`,
/// waiting up to `kill_timeout_ms` before escalating to force kill.
pub async fn kill_process_tree(
    root_pid: u32,
    signal: &str,
    treekill: bool,
    kill_timeout_ms: u64,
    kill_retry_time_ms: u64,
) -> Result<ProcessTreeStats> {
    let pids = if treekill {
        let mut tree = collect_process_tree(root_pid);
        if !tree.contains(&root_pid) {
            tree.push(root_pid);
        }
        tree
    } else {
        vec![root_pid]
    };

    // phase 1: graceful signal bottom-up
    for &p in &pids {
        let _ = send_signal(p, signal);
    }

    let retry = Duration::from_millis(kill_retry_time_ms.max(20));
    let deadline = tokio::time::Instant::now() + Duration::from_millis(kill_timeout_ms);
    while tokio::time::Instant::now() < deadline {
        if pids.iter().all(|&p| !is_pid_alive(p)) {
            return Ok(ProcessTreeStats {
                killed_pids: pids,
                escalated_force: false,
            });
        }
        tokio::time::sleep(retry).await;
    }

    // phase 2: escalate to force kill (SIGKILL / TerminateProcess)
    for &p in &pids {
        if is_pid_alive(p) {
            let _ = send_signal(p, "SIGKILL");
        }
    }

    let force_deadline =
        tokio::time::Instant::now() + Duration::from_millis(kill_timeout_ms.max(500));
    while tokio::time::Instant::now() < force_deadline {
        if pids.iter().all(|&p| !is_pid_alive(p)) {
            return Ok(ProcessTreeStats {
                killed_pids: pids,
                escalated_force: true,
            });
        }
        tokio::time::sleep(retry).await;
    }

    if pids.iter().any(|&p| is_pid_alive(p)) {
        return Err(PlasmaError::Timeout(format!(
            "process {root_pid} still alive after force kill"
        )));
    }
    Ok(ProcessTreeStats {
        killed_pids: pids,
        escalated_force: true,
    })
}

/// apply best-effort OS resource controls (priority, cpu affinity, linux cgroups v2).
/// logs warnings rather than failing hard when unprivileged.
pub fn apply_resource_limits(pid: u32, limits: &ResourceLimits) -> Vec<String> {
    let mut warnings = Vec::new();

    if let Some(priority) = limits.priority {
        if let Err(e) = set_process_priority(pid, priority) {
            warnings.push(format!("priority {priority} failed for pid {pid}: {e}"));
        }
    }

    if let Some(ref cpus) = limits.cpu_affinity {
        if !cpus.is_empty() {
            if let Err(e) = set_cpu_affinity(pid, cpus) {
                warnings.push(format!("cpu affinity failed for pid {pid}: {e}"));
            }
        }
    }

    #[cfg(target_os = "linux")]
    if limits.memory_limit_bytes.is_some()
        || limits.cpu_quota_percent.is_some()
        || limits.cgroup.is_some()
    {
        if let Err(e) = apply_linux_cgroup_v2(pid, limits) {
            warnings.push(format!("cgroup v2 failed for pid {pid}: {e}"));
        }
    }

    warnings
}

fn set_process_priority(pid: u32, priority: i32) -> Result<()> {
    #[cfg(unix)]
    {
        let nice = priority.clamp(-20, 19);
        // SAFETY: setpriority on target pid.
        let rc = unsafe { libc::setpriority(libc::PRIO_PROCESS, pid, nice) };
        if rc != 0 {
            return Err(PlasmaError::Io(std::io::Error::last_os_error()));
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, SetPriorityClass, ABOVE_NORMAL_PRIORITY_CLASS,
            BELOW_NORMAL_PRIORITY_CLASS, HIGH_PRIORITY_CLASS, IDLE_PRIORITY_CLASS,
            NORMAL_PRIORITY_CLASS, PROCESS_SET_INFORMATION,
        };
        let class = if priority <= -10 {
            HIGH_PRIORITY_CLASS
        } else if priority < 0 {
            ABOVE_NORMAL_PRIORITY_CLASS
        } else if priority == 0 {
            NORMAL_PRIORITY_CLASS
        } else if priority < 10 {
            BELOW_NORMAL_PRIORITY_CLASS
        } else {
            IDLE_PRIORITY_CLASS
        };
        // SAFETY: valid process handle closed immediately.
        unsafe {
            let handle = OpenProcess(PROCESS_SET_INFORMATION, 0, pid);
            if handle.is_null() {
                return Err(PlasmaError::PermissionDenied("OpenProcess failed".into()));
            }
            let ok = SetPriorityClass(handle, class);
            CloseHandle(handle);
            if ok == 0 {
                return Err(PlasmaError::Io(std::io::Error::last_os_error()));
            }
        }
        Ok(())
    }
}

fn set_cpu_affinity(pid: u32, cpus: &[usize]) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: cpu_set_t zeroed and populated with valid indices.
        unsafe {
            let mut set: libc::cpu_set_t = std::mem::zeroed();
            for &cpu in cpus {
                if cpu < libc::CPU_SETSIZE as usize {
                    libc::CPU_SET(cpu, &mut set);
                }
            }
            let rc = libc::sched_setaffinity(
                pid as libc::pid_t,
                std::mem::size_of::<libc::cpu_set_t>(),
                &set,
            );
            if rc != 0 {
                return Err(PlasmaError::Io(std::io::Error::last_os_error()));
            }
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, SetProcessAffinityMask, PROCESS_SET_INFORMATION,
        };
        let mut mask: usize = 0;
        for &cpu in cpus {
            if cpu < usize::BITS as usize {
                mask |= 1usize << cpu;
            }
        }
        if mask == 0 {
            return Ok(());
        }
        // SAFETY: valid process handle closed immediately.
        unsafe {
            let handle = OpenProcess(PROCESS_SET_INFORMATION, 0, pid);
            if handle.is_null() {
                return Err(PlasmaError::PermissionDenied("OpenProcess failed".into()));
            }
            let ok = SetProcessAffinityMask(handle, mask);
            CloseHandle(handle);
            if ok == 0 {
                return Err(PlasmaError::Io(std::io::Error::last_os_error()));
            }
        }
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = (pid, cpus);
        Err(PlasmaError::Unsupported(
            "cpu affinity is not supported on this platform".into(),
        ))
    }
}

#[cfg(target_os = "linux")]
fn apply_linux_cgroup_v2(pid: u32, limits: &ResourceLimits) -> Result<()> {
    let base = std::path::Path::new("/sys/fs/cgroup");
    if !base.join("cgroup.controllers").exists() {
        return Err(PlasmaError::Unsupported("cgroups v2 not mounted".into()));
    }
    let rel = limits
        .cgroup
        .clone()
        .unwrap_or_else(|| format!("plasma/pid-{pid}"));
    let cg_dir = base.join(rel.trim_start_matches('/'));
    std::fs::create_dir_all(&cg_dir)?;
    if let Some(mem) = limits.memory_limit_bytes {
        std::fs::write(cg_dir.join("memory.max"), mem.to_string())?;
    }
    if let Some(pct) = limits.cpu_quota_percent {
        let period = 100_000u64;
        let quota = ((pct.max(1.0) / 100.0) * period as f64).round() as u64;
        std::fs::write(cg_dir.join("cpu.max"), format!("{quota} {period}"))?;
    }
    std::fs::write(cg_dir.join("cgroup.procs"), pid.to_string())?;
    Ok(())
}

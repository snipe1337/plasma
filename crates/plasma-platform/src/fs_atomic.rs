use plasma_core::{PlasmaError, Result};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// atomically write bytes to `path` via temp file in same directory + sync + rename.
pub fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_name = format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("plasma"),
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);

    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp_path)?;
    file.write_all(data)?;
    file.sync_all()?;
    drop(file);

    // on windows, fs::rename may fail if target exists; remove-then-rename after backup or replace
    #[cfg(windows)]
    {
        if path.exists() {
            let _ = fs::remove_file(path);
        }
    }
    fs::rename(&tmp_path, path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        PlasmaError::Io(e)
    })?;
    Ok(())
}

/// atomically write `path` while preserving the previous file at `backup`.
pub fn atomic_write_with_backup(path: &Path, backup: &Path, data: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if path.exists() {
        let prev = fs::read(path)?;
        atomic_write(backup, &prev)?;
    }
    atomic_write(path, data)
}

/// exclusive advisory lockfile preventing duplicate plasma daemon instances.
pub struct DaemonLock {
    _file: File,
    path: PathBuf,
}

impl DaemonLock {
    /// acquire an exclusive non-blocking lock on `path`.
    pub fn try_acquire(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;

        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let fd = file.as_raw_fd();
            // SAFETY: flock on a valid owned file descriptor.
            let rc = unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) };
            if rc != 0 {
                let pid = fs::read_to_string(path)
                    .ok()
                    .and_then(|s| s.trim().parse::<u32>().ok())
                    .unwrap_or(0);
                return Err(PlasmaError::DaemonAlreadyRunning(pid));
            }
        }

        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::{
                LockFileEx, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY,
            };
            use windows_sys::Win32::System::IO::OVERLAPPED;
            let handle = file.as_raw_handle();
            // SAFETY: valid owned file handle and zeroed OVERLAPPED struct.
            let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
            let ok = unsafe {
                LockFileEx(
                    handle,
                    LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                    0,
                    1,
                    0,
                    &mut overlapped,
                )
            };
            if ok == 0 {
                let pid = fs::read_to_string(path)
                    .ok()
                    .and_then(|s| s.trim().parse::<u32>().ok())
                    .unwrap_or(0);
                return Err(PlasmaError::DaemonAlreadyRunning(pid));
            }
        }

        // record our pid inside the lockfile for diagnostics (best-effort)
        let _ = file.set_len(0);
        let mut f_ref = &file;
        let _ = writeln!(f_ref, "{}", std::process::id());
        let _ = file.sync_data();

        Ok(Self {
            _file: file,
            path: path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_atomic_write_and_backup() {
        let dir = std::env::temp_dir().join(format!("plasma-atomic-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let target = dir.join("dump.plasma");
        let backup = dir.join("dump.plasma.bak");

        atomic_write_with_backup(&target, &backup, b"v1").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "v1");
        assert!(!backup.exists());

        atomic_write_with_backup(&target, &backup, b"v2").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "v2");
        assert_eq!(fs::read_to_string(&backup).unwrap(), "v1");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_daemon_lock_exclusive() {
        let path =
            std::env::temp_dir().join(format!("plasma-lock-test-{}.lock", std::process::id()));
        let _ = fs::remove_file(&path);
        let lock1 = DaemonLock::try_acquire(&path).expect("first lock succeeds");
        assert!(
            DaemonLock::try_acquire(&path).is_err(),
            "second lock must fail"
        );
        drop(lock1);
        let _lock2 = DaemonLock::try_acquire(&path).expect("lock succeeds after drop");
        let _ = fs::remove_file(&path);
    }
}

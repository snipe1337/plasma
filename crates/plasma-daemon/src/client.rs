use plasma_core::{PlasmaError, Result};
use plasma_ipc::{IpcClient, IpcRequest, IpcResponse, IpcStream};
use plasma_platform::PlasmaPaths;
use std::fs::OpenOptions;
use std::process::{Command, Stdio};
use std::time::Duration;

/// programmatic client for interacting with the plasma daemon.
pub struct PlasmaClient {
    pub paths: PlasmaPaths,
    ipc: IpcClient,
}

impl PlasmaClient {
    pub fn from_env() -> Self {
        Self::new(PlasmaPaths::from_env())
    }

    pub fn new(paths: PlasmaPaths) -> Self {
        let ipc = IpcClient::new(paths.ipc_endpoint.clone());
        Self { paths, ipc }
    }

    pub async fn is_running(&self) -> bool {
        self.ipc.ping().await.is_ok()
    }

    /// ensure the background daemon is running (spawns `<current_exe> __daemon` detached).
    pub async fn ensure_daemon(&self) -> Result<()> {
        if self.is_running().await {
            return Ok(());
        }
        self.paths.ensure_dirs()?;
        let exe = std::env::current_exe()
            .map_err(|e| PlasmaError::Other(format!("cannot locate plasma executable: {e}")))?;

        let log_file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.paths.log_file)?;
        let log_err = log_file.try_clone()?;

        let mut cmd = Command::new(exe);
        cmd.arg("__daemon")
            .env("PLASMA_HOME", &self.paths.home)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log_file))
            .stderr(Stdio::from(log_err));

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        }

        cmd.spawn()
            .map_err(|e| PlasmaError::Other(format!("failed to spawn plasma daemon: {e}")))?;

        // wait for daemon IPC to become responsive (up to 5s, fast 15ms polling)
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if self.is_running().await {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        Err(PlasmaError::Timeout(format!(
            "daemon failed to start (check {})",
            self.paths.log_file.display()
        )))
    }

    pub async fn request(&self, req: IpcRequest) -> Result<IpcResponse> {
        self.ipc.request(req).await
    }

    pub async fn ensure_and_request(&self, req: IpcRequest) -> Result<IpcResponse> {
        self.ensure_daemon().await?;
        self.ipc.request(req).await
    }

    pub async fn subscribe(&self, target: Option<String>, include_logs: bool) -> Result<IpcStream> {
        self.ensure_daemon().await?;
        self.ipc.subscribe(target, include_logs).await
    }

    pub async fn ping(&self) -> Result<(String, u32, u64)> {
        self.ipc.ping().await
    }
}

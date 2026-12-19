use crate::protocol::{
    IpcRequest, IpcResponse, RequestEnvelope, ResponseEnvelope, IPC_VERSION, MAX_FRAME_BYTES,
};
use plasma_core::{PlasmaError, PlasmaEvent, Result};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};

static NEXT_REQ_ID: AtomicU64 = AtomicU64::new(1);

/// unified async byte stream over unix domain socket or windows named pipe.
pub enum IpcStream {
    #[cfg(unix)]
    Unix(tokio::net::UnixStream),
    #[cfg(windows)]
    PipeClient(tokio::net::windows::named_pipe::NamedPipeClient),
    #[cfg(windows)]
    PipeServer(tokio::net::windows::named_pipe::NamedPipeServer),
}

impl AsyncRead for IpcStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_read(cx, buf),
            #[cfg(windows)]
            Self::PipeClient(s) => Pin::new(s).poll_read(cx, buf),
            #[cfg(windows)]
            Self::PipeServer(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for IpcStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_write(cx, buf),
            #[cfg(windows)]
            Self::PipeClient(s) => Pin::new(s).poll_write(cx, buf),
            #[cfg(windows)]
            Self::PipeServer(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_flush(cx),
            #[cfg(windows)]
            Self::PipeClient(s) => Pin::new(s).poll_flush(cx),
            #[cfg(windows)]
            Self::PipeServer(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_shutdown(cx),
            #[cfg(windows)]
            Self::PipeClient(s) => Pin::new(s).poll_shutdown(cx),
            #[cfg(windows)]
            Self::PipeServer(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

/// write a length-prefixed JSON frame (`u32 LE` + UTF-8 bytes).
pub async fn write_frame<W, T>(writer: &mut W, value: &T) -> Result<()>
where
    W: AsyncWrite + Unpin,
    T: serde::Serialize,
{
    let payload = serde_json::to_vec(value)?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(PlasmaError::Ipc(format!(
            "frame too large: {} bytes (max {MAX_FRAME_BYTES})",
            payload.len()
        )));
    }
    let len = (payload.len() as u32).to_le_bytes();
    writer
        .write_all(&len)
        .await
        .map_err(|e| PlasmaError::Ipc(format!("write length failed: {e}")))?;
    writer
        .write_all(&payload)
        .await
        .map_err(|e| PlasmaError::Ipc(format!("write payload failed: {e}")))?;
    writer
        .flush()
        .await
        .map_err(|e| PlasmaError::Ipc(format!("flush failed: {e}")))?;
    Ok(())
}

/// read a length-prefixed JSON frame; returns `Ok(None)` on clean EOF.
pub async fn read_frame<R, T>(reader: &mut R) -> Result<Option<T>>
where
    R: AsyncRead + Unpin,
    T: serde::de::DeserializeOwned,
{
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        #[cfg(windows)]
        Err(e) if e.raw_os_error() == Some(109) => return Ok(None), // ERROR_BROKEN_PIPE
        Err(e) => return Err(PlasmaError::Ipc(format!("read length failed: {e}"))),
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(PlasmaError::Ipc(format!(
            "invalid frame length: {len} (max {MAX_FRAME_BYTES})"
        )));
    }
    let mut buf = vec![0u8; len];
    reader
        .read_exact(&mut buf)
        .await
        .map_err(|e| PlasmaError::Ipc(format!("read payload failed: {e}")))?;
    let val = serde_json::from_slice(&buf)?;
    Ok(Some(val))
}

/// cross-platform IPC server listener.
pub struct IpcListener {
    endpoint: String,
    #[cfg(unix)]
    unix: tokio::net::UnixListener,
    #[cfg(windows)]
    next_pipe: tokio::net::windows::named_pipe::NamedPipeServer,
}

impl IpcListener {
    pub fn bind(endpoint: &str) -> Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = std::path::Path::new(endpoint);
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if path.exists() {
                let _ = std::fs::remove_file(path);
            }
            let unix = tokio::net::UnixListener::bind(path)
                .map_err(|e| PlasmaError::Ipc(format!("bind unix socket {endpoint}: {e}")))?;
            // restrict socket permissions to owner only (0600) for security
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
            Ok(Self {
                endpoint: endpoint.to_string(),
                unix,
            })
        }
        #[cfg(windows)]
        {
            use tokio::net::windows::named_pipe::ServerOptions;
            let next_pipe = ServerOptions::new()
                .first_pipe_instance(true)
                .reject_remote_clients(true)
                .create(endpoint)
                .map_err(|e| PlasmaError::Ipc(format!("create named pipe {endpoint}: {e}")))?;
            Ok(Self {
                endpoint: endpoint.to_string(),
                next_pipe,
            })
        }
    }

    pub async fn accept(&mut self) -> Result<IpcStream> {
        #[cfg(unix)]
        {
            let (stream, _) = self
                .unix
                .accept()
                .await
                .map_err(|e| PlasmaError::Ipc(format!("accept unix socket: {e}")))?;
            Ok(IpcStream::Unix(stream))
        }
        #[cfg(windows)]
        {
            use tokio::net::windows::named_pipe::ServerOptions;
            self.next_pipe
                .connect()
                .await
                .map_err(|e| PlasmaError::Ipc(format!("named pipe accept: {e}")))?;
            let new_next = ServerOptions::new()
                .reject_remote_clients(true)
                .create(&self.endpoint)
                .map_err(|e| PlasmaError::Ipc(format!("named pipe recreate: {e}")))?;
            let connected = std::mem::replace(&mut self.next_pipe, new_next);
            Ok(IpcStream::PipeServer(connected))
        }
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }
}

impl Drop for IpcListener {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            let _ = std::fs::remove_file(&self.endpoint);
        }
    }
}

/// connect to a running plasma daemon IPC endpoint.
pub async fn connect_ipc(endpoint: &str) -> Result<IpcStream> {
    #[cfg(unix)]
    {
        let stream = tokio::net::UnixStream::connect(endpoint)
            .await
            .map_err(|_| PlasmaError::DaemonNotRunning)?;
        Ok(IpcStream::Unix(stream))
    }
    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ClientOptions;
        use tokio::time::{sleep, Duration};
        let mut retries = 0;
        loop {
            match ClientOptions::new().open(endpoint) {
                Ok(client) => return Ok(IpcStream::PipeClient(client)),
                Err(e) if e.raw_os_error() == Some(231) && retries < 20 => {
                    // ERROR_PIPE_BUSY: wait briefly and retry
                    retries += 1;
                    sleep(Duration::from_millis(15)).await;
                }
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    return Err(PlasmaError::PermissionDenied(format!(
                        "cannot access pipe {endpoint}: {e}"
                    )));
                }
                Err(_) => return Err(PlasmaError::DaemonNotRunning),
            }
        }
    }
}

/// convenient async RPC client for communicating with the plasma daemon.
pub struct IpcClient {
    endpoint: String,
}

impl IpcClient {
    pub fn new(endpoint: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
        }
    }

    pub async fn ping(&self) -> Result<(String, u32, u64)> {
        match self.request(IpcRequest::Ping).await? {
            IpcResponse::Pong {
                version,
                pid,
                uptime_secs,
            } => Ok((version, pid, uptime_secs)),
            IpcResponse::Error { message } => Err(PlasmaError::Other(message)),
            other => Err(PlasmaError::Ipc(format!(
                "unexpected ping response: {other:?}"
            ))),
        }
    }

    pub async fn request(&self, req: IpcRequest) -> Result<IpcResponse> {
        let mut stream = connect_ipc(&self.endpoint).await?;
        let id = NEXT_REQ_ID.fetch_add(1, Ordering::Relaxed);
        let env = RequestEnvelope {
            version: IPC_VERSION,
            id,
            request: req,
        };
        write_frame(&mut stream, &env).await?;
        let resp: ResponseEnvelope = read_frame(&mut stream)
            .await?
            .ok_or_else(|| PlasmaError::Ipc("daemon closed connection before replying".into()))?;
        Ok(resp.response)
    }

    /// open a streaming event subscription connection.
    pub async fn subscribe(&self, target: Option<String>, include_logs: bool) -> Result<IpcStream> {
        let mut stream = connect_ipc(&self.endpoint).await?;
        let id = NEXT_REQ_ID.fetch_add(1, Ordering::Relaxed);
        let env = RequestEnvelope {
            version: IPC_VERSION,
            id,
            request: IpcRequest::Subscribe {
                target,
                include_logs,
            },
        };
        write_frame(&mut stream, &env).await?;
        let ack: ResponseEnvelope = read_frame(&mut stream)
            .await?
            .ok_or_else(|| PlasmaError::Ipc("subscription closed immediately".into()))?;
        match ack.response {
            IpcResponse::Subscribed => Ok(stream),
            IpcResponse::Error { message } => Err(PlasmaError::Other(message)),
            other => Err(PlasmaError::Ipc(format!(
                "unexpected subscribe ack: {other:?}"
            ))),
        }
    }

    /// read the next event from an open subscription stream.
    pub async fn next_event(stream: &mut IpcStream) -> Result<Option<PlasmaEvent>> {
        match read_frame::<_, ResponseEnvelope>(stream).await? {
            Some(env) => match env.response {
                IpcResponse::Event { event } => Ok(Some(event)),
                IpcResponse::Error { message } => Err(PlasmaError::Other(message)),
                _ => Ok(None),
            },
            None => Ok(None),
        }
    }
}

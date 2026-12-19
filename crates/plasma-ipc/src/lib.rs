#![forbid(unsafe_code)]

pub mod protocol;
pub mod transport;

pub use protocol::{
    IpcRequest, IpcResponse, LogTailResult, ProcessHistoryEntry, RequestEnvelope, ResponseEnvelope,
    IPC_VERSION, MAX_FRAME_BYTES,
};
pub use transport::{connect_ipc, read_frame, write_frame, IpcClient, IpcListener, IpcStream};

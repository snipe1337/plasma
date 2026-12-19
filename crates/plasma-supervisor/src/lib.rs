#![forbid(unsafe_code)]

pub mod serve;
pub mod supervisor;

pub use serve::spawn_static_server;
pub use supervisor::{Supervisor, SupervisorConfig};

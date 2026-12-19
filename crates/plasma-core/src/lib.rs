#![forbid(unsafe_code)]

pub mod error;
pub mod lifecycle;
pub mod parsers;
pub mod types;

pub use error::{PlasmaError, Result};
pub use lifecycle::{
    compute_backoff_delay, evaluate_exit, is_valid_transition, CrashLoopTracker, RestartDecision,
    DEFAULT_EXP_BACKOFF_CAP_MS, DEFAULT_EXP_BACKOFF_RESET_MS,
};
pub use parsers::{
    format_bytes, format_uptime, parse_bytes, parse_duration_ms, sanitize_name, split_args_safe,
};
pub use types::*;

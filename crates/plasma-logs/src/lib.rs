#![forbid(unsafe_code)]

pub mod engine;
pub mod tail;

pub use engine::{LogManager, ProcessLogHandle};
pub use tail::{format_log_line, tail_file_lines, tail_file_lines_filtered, LogLevel};

use plasma_platform::is_null_log_path;
use regex::Regex;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
    Unknown,
}

impl LogLevel {
    pub fn detect(line: &str) -> Self {
        let upper = line.to_ascii_uppercase();
        if upper.contains("ERROR") || upper.contains("FATAL") || upper.contains("PANIC") {
            Self::Error
        } else if upper.contains("WARN") {
            Self::Warn
        } else if upper.contains("INFO") {
            Self::Info
        } else if upper.contains("DEBUG") {
            Self::Debug
        } else if upper.contains("TRACE") {
            Self::Trace
        } else {
            Self::Unknown
        }
    }

    pub fn ansi_color(&self) -> &'static str {
        match self {
            Self::Error => "\x1b[31m",
            Self::Warn => "\x1b[33m",
            Self::Info => "\x1b[32m",
            Self::Debug => "\x1b[36m",
            Self::Trace => "\x1b[90m",
            Self::Unknown => "",
        }
    }
}

/// colorize a log line by detected level when ANSI colors are enabled.
pub fn format_log_line(line: &str, color: bool) -> String {
    if !color {
        return line.to_string();
    }
    let lvl = LogLevel::detect(line);
    let c = lvl.ansi_color();
    if c.is_empty() {
        line.to_string()
    } else {
        format!("{c}{line}\x1b[0m")
    }
}

/// efficient backward chunked tail reader — reads from EOF in doubling chunks
/// (handles multi-GB files without loading them into memory).
pub fn tail_file_lines(path: &Path, lines: usize) -> Vec<String> {
    tail_file_lines_filtered(path, lines, None)
}

pub fn tail_file_lines_filtered(path: &Path, lines: usize, filter: Option<&Regex>) -> Vec<String> {
    if lines == 0 || is_null_log_path(&path.to_string_lossy()) {
        return Vec::new();
    }
    let Ok(mut file) = File::open(path) else {
        return Vec::new();
    };
    let Ok(meta) = file.metadata() else {
        return Vec::new();
    };
    let file_len = meta.len();
    if file_len == 0 {
        return Vec::new();
    }

    const MAX_SCAN_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB safety cap
    let mut window = ((lines.saturating_mul(256)) as u64).clamp(4096, MAX_SCAN_BYTES);

    loop {
        let start = file_len.saturating_sub(window);
        if file.seek(SeekFrom::Start(start)).is_err() {
            return Vec::new();
        }
        let to_read = (file_len - start) as usize;
        let mut buf = vec![0u8; to_read];
        if file.read_exact(&mut buf).is_err() {
            return Vec::new();
        }
        let text = String::from_utf8_lossy(&buf);
        let mut collected: Vec<&str> = text.lines().collect();
        // drop potentially partial first line when we didn't read from offset 0
        if start > 0 && !collected.is_empty() {
            collected.remove(0);
        }

        let filtered: Vec<String> = match filter {
            Some(re) => collected
                .into_iter()
                .filter(|l| re.is_match(l))
                .map(|s| s.to_string())
                .collect(),
            None => collected.into_iter().map(|s| s.to_string()).collect(),
        };

        if filtered.len() >= lines || start == 0 || window >= MAX_SCAN_BYTES {
            let skip = filtered.len().saturating_sub(lines);
            return filtered.into_iter().skip(skip).collect();
        }
        window = (window * 2).min(MAX_SCAN_BYTES);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn test_tail_large_and_regex() {
        let path =
            std::env::temp_dir().join(format!("plasma-tail-test-{}.log", std::process::id()));
        {
            let mut f = File::create(&path).unwrap();
            for i in 0..500 {
                let kind = if i % 10 == 0 { "ERROR" } else { "INFO" };
                writeln!(f, "{kind} line {i}").unwrap();
            }
        }
        let last5 = tail_file_lines(&path, 5);
        assert_eq!(last5.len(), 5);
        assert!(last5[4].contains("line 499"));

        let re = Regex::new("ERROR").unwrap();
        let errs = tail_file_lines_filtered(&path, 3, Some(&re));
        assert_eq!(errs.len(), 3);
        assert!(errs.iter().all(|l| l.contains("ERROR")));

        let _ = std::fs::remove_file(&path);
    }
}

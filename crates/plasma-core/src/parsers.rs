use crate::error::{PlasmaError, Result};

/// parse byte sizes like `"100"`, `"512K"`, `"256M"`, `"2G"`, `"1.5gb"`, `"100mb"`.
/// uses binary 1024-base units matching pm2 `schema.json` `sbyte`.
pub fn parse_bytes(input: &str) -> Result<u64> {
    let s = input.trim();
    if s.is_empty() {
        return Err(PlasmaError::InvalidConfig("empty byte size".into()));
    }
    let split = s
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(s.len());
    let (num_str, unit_str) = s.split_at(split);
    let num: f64 = num_str
        .parse()
        .map_err(|_| PlasmaError::InvalidConfig(format!("invalid byte size: {input}")))?;
    if !num.is_finite() || num < 0.0 {
        return Err(PlasmaError::InvalidConfig(format!(
            "invalid byte size: {input}"
        )));
    }
    let mult: f64 = match unit_str.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1.0,
        "k" | "kb" | "kib" => 1024.0,
        "m" | "mb" | "mib" => 1024.0 * 1024.0,
        "g" | "gb" | "gib" => 1024.0 * 1024.0 * 1024.0,
        "t" | "tb" | "tib" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        other => {
            return Err(PlasmaError::InvalidConfig(format!(
                "unknown byte unit '{other}' in '{input}'"
            )))
        }
    };
    Ok((num * mult).round() as u64)
}

/// format byte sizes in pm2-style lowercase binary units (`0b`, `12.3kb`, `45.6mb`, `1.2gb`).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let b = bytes as f64;
    if b < KB {
        format!("{bytes}b")
    } else if b < MB {
        format!("{:.1}kb", b / KB)
    } else if b < GB {
        format!("{:.1}mb", b / MB)
    } else if b < TB {
        format!("{:.1}gb", b / GB)
    } else {
        format!("{:.1}tb", b / TB)
    }
}

/// parse duration strings into milliseconds (`"500"`, `"500ms"`, `"10s"`, `"5m"`, `"1h"`, `"2d"`).
/// matches pm2 `stime` (`s`, `m`, `h`) plus `ms` and `d`.
pub fn parse_duration_ms(input: &str) -> Result<u64> {
    let s = input.trim();
    if s.is_empty() {
        return Err(PlasmaError::InvalidConfig("empty duration".into()));
    }
    let split = s
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(s.len());
    let (num_str, unit_str) = s.split_at(split);
    let num: f64 = num_str
        .parse()
        .map_err(|_| PlasmaError::InvalidConfig(format!("invalid duration: {input}")))?;
    if !num.is_finite() || num < 0.0 {
        return Err(PlasmaError::InvalidConfig(format!(
            "invalid duration: {input}"
        )));
    }
    let mult: f64 = match unit_str.trim().to_ascii_lowercase().as_str() {
        "" | "ms" => 1.0,
        "s" | "sec" | "secs" => 1_000.0,
        "m" | "min" | "mins" => 60_000.0,
        "h" | "hr" | "hrs" => 3_600_000.0,
        "d" | "day" | "days" => 86_400_000.0,
        other => {
            return Err(PlasmaError::InvalidConfig(format!(
                "unknown duration unit '{other}' in '{input}'"
            )))
        }
    };
    Ok((num * mult).round() as u64)
}

/// format uptime in compact lowercase units (`0s`, `42s`, `12m`, `3h`, `5d`, `2mo`, `1y`).
pub fn format_uptime(uptime_ms: u64) -> String {
    let secs = uptime_ms / 1000;
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        format!("{}h", secs / 3600)
    } else if secs < 86_400 * 30 {
        format!("{}d", secs / 86_400)
    } else if secs < 86_400 * 365 {
        format!("{}mo", secs / (86_400 * 30))
    } else {
        format!("{}y", secs / (86_400 * 365))
    }
}

/// sanitize an application name for safe use in log/pid filenames (matches pm2).
pub fn sanitize_name(name: &str) -> String {
    let out: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "app".to_string()
    } else {
        trimmed.to_string()
    }
}

/// linear-time O(n) quote-aware argument splitter (immune to ReDoS / CVE-2025-5891 #6075).
/// supports `--flag="hello world"`, `--flag='a b'`, `"quoted arg"`, `'single'`, and backslash escapes.
pub fn split_args_safe(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut in_token = false;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                } else if c == '\\' && q == '"' {
                    if let Some(&next) = chars.peek() {
                        if next == '"' || next == '\\' {
                            cur.push(chars.next().unwrap());
                        } else {
                            cur.push(c);
                        }
                    } else {
                        cur.push(c);
                    }
                } else {
                    cur.push(c);
                }
            }
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    in_token = true;
                }
                ' ' | '\t' | '\r' | '\n' => {
                    if in_token {
                        args.push(std::mem::take(&mut cur));
                        in_token = false;
                    }
                }
                _ => {
                    cur.push(c);
                    in_token = true;
                }
            },
        }
    }
    if in_token {
        args.push(cur);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_bytes() {
        assert_eq!(parse_bytes("512").unwrap(), 512);
        assert_eq!(parse_bytes("2K").unwrap(), 2048);
        assert_eq!(parse_bytes("10M").unwrap(), 10 * 1024 * 1024);
        assert_eq!(parse_bytes("1G").unwrap(), 1024 * 1024 * 1024);
        assert_eq!(parse_bytes("256mb").unwrap(), 256 * 1024 * 1024);
        assert!(parse_bytes("10X").is_err());
        assert!(parse_bytes("-5M").is_err());
    }

    #[test]
    fn test_parse_duration() {
        assert_eq!(parse_duration_ms("500").unwrap(), 500);
        assert_eq!(parse_duration_ms("5s").unwrap(), 5000);
        assert_eq!(parse_duration_ms("2m").unwrap(), 120_000);
        assert_eq!(parse_duration_ms("1h").unwrap(), 3_600_000);
        assert_eq!(parse_duration_ms("1d").unwrap(), 86_400_000);
    }

    #[test]
    fn test_split_args_safe_and_redos_resistant() {
        assert_eq!(
            split_args_safe(r#"--host="127.0.0.1" --msg='hello world' -p 8080"#),
            vec!["--host=127.0.0.1", "--msg=hello world", "-p", "8080"]
        );
        // adversarial inputs from pm2 issue #6075 (must complete instantly)
        let adv1 = format!("{}=", "a".repeat(100_000));
        assert_eq!(split_args_safe(&adv1).len(), 1);
        let adv2 = format!("{}\"", "x-".repeat(50_000));
        assert_eq!(split_args_safe(&adv2).len(), 1);
    }

    #[test]
    fn test_sanitize_name() {
        assert_eq!(sanitize_name("my api/v1:prod"), "my-api-v1-prod");
        assert_eq!(sanitize_name("app.js"), "app.js");
        assert_eq!(sanitize_name("///"), "app");
    }
}

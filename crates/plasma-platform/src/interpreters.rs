use plasma_core::{ExecMode, PlasmaError, Result};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

/// resolved launch parameters for spawning a managed process.
#[derive(Debug, Clone)]
pub struct ResolvedLaunch {
    pub program: String,
    pub args: Vec<String>,
    pub script_path: String,
    pub cwd: String,
    pub interpreter: String,
    pub interpreter_args: Vec<String>,
    pub exec_mode: ExecMode,
    pub extra_env: BTreeMap<String, String>,
    pub runtime: Option<&'static str>,
}

/// find an executable in PATH (honors PATHEXT on windows).
pub fn which(bin: &str) -> Option<PathBuf> {
    let p = Path::new(bin);
    if p.components().count() > 1 {
        return is_executable(p).then(|| p.to_path_buf());
    }
    let path_var = std::env::var_os("PATH")?;
    let paths = std::env::split_paths(&path_var);

    #[cfg(windows)]
    let exts: Vec<String> = {
        let pathext =
            std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD;.PS1".to_string());
        let mut list = vec![String::new()];
        list.extend(
            pathext
                .split(';')
                .filter(|s| !s.is_empty())
                .map(|s| s.to_ascii_lowercase()),
        );
        list
    };

    for dir in paths {
        #[cfg(not(windows))]
        {
            let candidate = dir.join(bin);
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
        #[cfg(windows)]
        {
            for ext in &exts {
                let name = if ext.is_empty() || bin.to_ascii_lowercase().ends_with(ext) {
                    bin.to_string()
                } else {
                    format!("{bin}{ext}")
                };
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(path) {
            return meta.permissions().mode() & 0o111 != 0;
        }
        false
    }
    #[cfg(windows)]
    {
        true
    }
}

/// binary detection matching pm2 `isbinaryfile.js`: reads first 512 bytes.
pub fn is_binary_file(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 512];
    let Ok(n) = f.read(&mut buf) else {
        return false;
    };
    if n == 0 {
        return false;
    }
    let slice = &buf[..n];
    // UTF-8 BOM means text file
    if slice.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return false;
    }
    // null byte -> binary
    if slice.contains(&0) {
        return true;
    }
    let mut suspicious = 0usize;
    let mut i = 0usize;
    while i < slice.len() {
        let b = slice[i];
        if (7..=14).contains(&b) || (32..=127).contains(&b) {
            i += 1;
            continue;
        }
        // valid 2-byte UTF-8
        if (0xC2..=0xDF).contains(&b)
            && i + 1 < slice.len()
            && (0x80..=0xBF).contains(&slice[i + 1])
        {
            i += 2;
            continue;
        }
        // valid 3-byte UTF-8
        if (0xE0..=0xEF).contains(&b)
            && i + 2 < slice.len()
            && (0x80..=0xBF).contains(&slice[i + 1])
            && (0x80..=0xBF).contains(&slice[i + 2])
        {
            i += 3;
            continue;
        }
        // valid 4-byte UTF-8
        if (0xF0..=0xF4).contains(&b)
            && i + 3 < slice.len()
            && (0x80..=0xBF).contains(&slice[i + 1])
            && (0x80..=0xBF).contains(&slice[i + 2])
            && (0x80..=0xBF).contains(&slice[i + 3])
        {
            i += 4;
            continue;
        }
        suspicious += 1;
        i += 1;
    }
    slice.len() > 32 && (suspicious as f64 / slice.len() as f64) > 0.10
}

/// extract normalized runtime basename (strips path, extension, and trailing version tag).
/// anchored to basename end to prevent pm2 issue #5990 (`/home/ubuntu/...` matching `bun`).
fn normalized_basename(interpreter: &str) -> String {
    let last = interpreter
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(interpreter)
        .to_ascii_lowercase();
    let no_ext = last
        .strip_suffix(".exe")
        .or_else(|| last.strip_suffix(".cmd"))
        .or_else(|| last.strip_suffix(".bat"))
        .unwrap_or(&last);
    // strip trailing version suffix like -20, _18.1, @22, v22
    let bytes = no_ext.as_bytes();
    let mut end = bytes.len();
    while end > 0 && (bytes[end - 1].is_ascii_digit() || bytes[end - 1] == b'.') {
        end -= 1;
    }
    if end < bytes.len() {
        let mut s_end = end;
        if s_end > 0 && bytes[s_end - 1] == b'v' {
            s_end -= 1;
        }
        if s_end > 0 && matches!(bytes[s_end - 1], b'-' | b'@' | b'_' | b'.') {
            s_end -= 1;
        }
        if s_end > 0 && s_end < bytes.len() {
            return no_ext[..s_end].to_string();
        }
    }
    no_ext.to_string()
}

/// identify JS runtime (`"node"` or `"bun"`) strictly anchored to basename (#5990).
pub fn runtime_of(interpreter: &str) -> Option<&'static str> {
    if interpreter.is_empty() || interpreter == "none" {
        return None;
    }
    let name = normalized_basename(interpreter);
    if name == "nodejs" || name.ends_with("node") {
        Some("node")
    } else if name.ends_with("bun") {
        Some("bun")
    } else {
        None
    }
}

/// check whether script + interpreter supports JS cluster mode (#4775, #5990).
pub fn can_cluster(script: &str, interpreter: &str) -> bool {
    if runtime_of(interpreter).is_some() {
        return true;
    }
    if interpreter == "none" {
        return false;
    }
    let base = normalized_basename(interpreter);
    const NON_JS: &[&str] = &[
        "sh",
        "bash",
        "zsh",
        "dash",
        "ksh",
        "fish",
        "cmd",
        "powershell",
        "pwsh",
        "python",
        "python3",
        "ruby",
        "php",
        "perl",
        "java",
        "dotnet",
        "coffee",
        "lsc",
        "go",
        "cargo",
    ];
    if NON_JS.contains(&base.as_str()) {
        return false;
    }
    let ext = Path::new(script)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_ascii_lowercase()))
        .unwrap_or_default();
    if let Some(mapped) = ext_interpreter(&ext) {
        if runtime_of(mapped).is_none() {
            return false;
        }
    }
    true
}

/// pm2 `interpreter.json` extension table.
pub fn ext_interpreter(ext: &str) -> Option<&'static str> {
    match ext {
        ".sh" => Some("bash"),
        ".py" => Some("python"),
        ".rb" => Some("ruby"),
        ".php" => Some("php"),
        ".pl" => Some("perl"),
        ".js" | ".mjs" | ".cjs" => Some("node"),
        ".coffee" => Some("coffee"),
        ".ls" => Some("lsc"),
        ".ts" | ".tsx" => Some("bun"),
        _ => None,
    }
}

/// detect whether `node` supports TypeScript type stripping natively or via flag.
fn node_typestrip_mode() -> Option<&'static str> {
    let out = Command::new("node").arg("--version").output().ok()?;
    let ver = String::from_utf8_lossy(&out.stdout);
    let ver = ver.trim().trim_start_matches('v');
    let mut parts = ver.split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = parts.next()?.parse().ok()?;
    if (major == 22 && minor >= 18) || (major == 23 && minor >= 6) || major >= 24 {
        Some("native")
    } else if major == 22 && minor >= 6 || major == 23 {
        Some("flag")
    } else {
        None
    }
}

/// resolve script path, interpreter, shell command wrapping (`npm run start`),
/// and cluster/fork mode fallback.
pub fn resolve_interpreter(
    script: &str,
    cwd: Option<&str>,
    args: &[String],
    explicit_interpreter: Option<&str>,
    explicit_interpreter_args: &[String],
    requested_mode: ExecMode,
) -> Result<ResolvedLaunch> {
    let base_cwd = cwd
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    let resolved_cwd = if base_cwd.is_absolute() {
        base_cwd
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(base_cwd)
    };
    let cwd_str = resolved_cwd.to_string_lossy().to_string();
    let mut extra_env = BTreeMap::new();
    let mut itp_args = explicit_interpreter_args.to_vec();

    // handle command strings with spaces like `"npm run start"`
    if script.contains(' ') && !Path::new(script).exists() {
        let (shell, flag) = if cfg!(windows) {
            ("cmd.exe".to_string(), "/C".to_string())
        } else if which("bash").is_some() {
            ("bash".to_string(), "-c".to_string())
        } else {
            ("sh".to_string(), "-c".to_string())
        };
        let mut full_cmd = script.to_string();
        if !args.is_empty() {
            full_cmd.push(' ');
            full_cmd.push_str(&args.join(" "));
        }
        return Ok(ResolvedLaunch {
            program: shell.clone(),
            args: vec![flag, full_cmd],
            script_path: script.to_string(),
            cwd: cwd_str,
            interpreter: shell,
            interpreter_args: Vec::new(),
            exec_mode: ExecMode::Fork,
            extra_env,
            runtime: None,
        });
    }

    // locate script on disk or in PATH
    let candidate = {
        let p = Path::new(script);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            resolved_cwd.join(p)
        }
    };
    let script_path = if candidate.exists() {
        let p = candidate.canonicalize().unwrap_or(candidate);
        strip_windows_verbatim(p)
    } else if let Some(found) = which(script) {
        found.to_string_lossy().to_string()
    } else {
        return Err(PlasmaError::ScriptNotFound(format!(
            "{} (cwd: {})",
            script, cwd_str
        )));
    };

    let ext = Path::new(&script_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_ascii_lowercase()))
        .unwrap_or_default();

    let mut interpreter = if let Some(itp) = explicit_interpreter {
        itp.to_string()
    } else if ext == ".ts" && which("bun").is_none() {
        // node typestrip fallback matching pm2 lib/tools/typestrip.js
        match node_typestrip_mode() {
            Some("native") => "node".to_string(),
            Some("flag") => {
                itp_args.push("--experimental-strip-types".to_string());
                "node".to_string()
            }
            _ => {
                return Err(PlasmaError::InterpreterNotFound(
                    "typescript requires bun, node >= 22.18, or explicit --interpreter".into(),
                ))
            }
        }
    } else if let Some(mapped) = ext_interpreter(&ext) {
        if mapped == "python" && which("python").is_none() && which("python3").is_some() {
            "python3".to_string()
        } else {
            mapped.to_string()
        }
    } else if is_binary_file(Path::new(&script_path)) {
        "none".to_string()
    } else {
        // check shebang line as a smart plasma enhancement (pm2 didn't check #!)
        if let Some(shebang) = read_shebang(Path::new(&script_path)) {
            shebang
        } else if which("node").is_some() {
            "node".to_string()
        } else {
            "none".to_string()
        }
    };

    // verify interpreter availability in PATH (with python <-> python3 fallback
    // so explicit `"exec_interpreter": "python"` from pm2 dumps works on ubuntu/debian).
    if interpreter != "none" && which(&interpreter).is_none() {
        if interpreter == "python" && which("python3").is_some() {
            interpreter = "python3".to_string();
        } else if interpreter == "python3" && which("python").is_some() {
            interpreter = "python".to_string();
        } else if cfg!(windows) && matches!(ext.as_str(), ".cmd" | ".bat") {
            interpreter = "cmd.exe".to_string();
        } else {
            return Err(PlasmaError::InterpreterNotFound(interpreter));
        }
    }

    if interpreter.to_ascii_lowercase().contains("python") {
        extra_env.insert("PYTHONUNBUFFERED".to_string(), "1".to_string());
    }

    let runtime = runtime_of(&interpreter);

    // enforce cluster mode compatibility (#4775)
    let exec_mode =
        if requested_mode == ExecMode::Cluster && !can_cluster(&script_path, &interpreter) {
            ExecMode::Fork
        } else {
            requested_mode
        };

    let (program, launch_args) = if interpreter == "none" {
        (script_path.clone(), args.to_vec())
    } else {
        let mut a = itp_args.clone();
        if cfg!(windows) && interpreter.eq_ignore_ascii_case("cmd.exe") {
            a.push("/C".to_string());
        }
        a.push(script_path.clone());
        a.extend(args.iter().cloned());
        (interpreter.clone(), a)
    };

    Ok(ResolvedLaunch {
        program,
        args: launch_args,
        script_path,
        cwd: cwd_str,
        interpreter,
        interpreter_args: itp_args,
        exec_mode,
        extra_env,
        runtime,
    })
}

fn strip_windows_verbatim(path: PathBuf) -> String {
    let s = path.to_string_lossy().to_string();
    #[cfg(windows)]
    {
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{rest}");
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return rest.to_string();
        }
    }
    s
}

fn read_shebang(path: &Path) -> Option<String> {
    let mut f = File::open(path).ok()?;
    let mut buf = [0u8; 128];
    let n = f.read(&mut buf).ok()?;
    let text = std::str::from_utf8(&buf[..n]).ok()?;
    let line = text.lines().next()?;
    let rest = line.strip_prefix("#!")?.trim();
    let mut parts = rest.split_whitespace();
    let first = parts.next()?;
    if first.ends_with("/env") || first == "env" {
        parts.next().map(|s| s.to_string())
    } else {
        Some(first.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_issue_5990_bun_substring_match() {
        assert_eq!(runtime_of("/home/ubuntu/.venv/bin/python"), None);
        assert_eq!(runtime_of("/home/ubuntu/app/run.sh"), None);
        assert_eq!(runtime_of("/usr/local/bin/bun"), Some("bun"));
        assert_eq!(runtime_of("node"), Some("node"));
        assert_eq!(runtime_of("nodejs"), Some("node"));
        assert_eq!(runtime_of("C:\\nvm\\v22.1.0\\node.exe"), Some("node"));
        assert_eq!(runtime_of("/usr/bin/node-22"), Some("node"));
        assert!(!can_cluster(
            "/home/ubuntu/app.py",
            "/home/ubuntu/.venv/bin/python"
        ));
        assert!(can_cluster("app.js", "node"));
    }
}

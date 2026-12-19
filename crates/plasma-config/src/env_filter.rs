use plasma_core::FilterEnv;
use std::collections::BTreeMap;

/// keys owned by pm2/plasma internals that must never leak from ambient shell env.
const INTERNAL_KEYS: &[&str] = &[
    "pm_id",
    "status",
    "pm_uptime",
    "created_at",
    "restart_time",
    "unstable_restarts",
    "exit_code",
    "versioning",
    "vizion_running",
    "km_link",
    "_pm2_version",
    "prev_restart_delay",
    "pmx_module",
    "pm2_env",
    "windowsHide",
    "MODULE_DEBUG",
    "_tree_pids",
];

/// forbidden key segments preventing prototype pollution (#6089).
pub fn is_forbidden_config_key(key: &str) -> bool {
    key.split(['.', ':'])
        .any(|seg| matches!(seg, "__proto__" | "constructor" | "prototype"))
}

/// unix OS base keys preserved when `filter_env: true` (matches pm2 #6176).
const UNIX_BASE_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TZ",
    "TMPDIR",
    "PM2_HOME",
    "PLASMA_HOME",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_CTYPE",
    "LC_COLLATE",
    "LC_MESSAGES",
    "LC_MONETARY",
    "LC_NUMERIC",
    "LC_TIME",
    "LC_ADDRESS",
    "LC_IDENTIFICATION",
    "LC_MEASUREMENT",
    "LC_NAME",
    "LC_PAPER",
    "LC_TELEPHONE",
];

/// windows OS base keys preserved when `filter_env: true` (case-insensitive, matches pm2 #6176).
const WINDOWS_BASE_ENV: &[&str] = &[
    "PATH",
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "WINDIR",
    "COMSPEC",
    "PATHEXT",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "USERNAME",
    "USERDOMAIN",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "ALLUSERSPROFILE",
    "PUBLIC",
    "PROGRAMDATA",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "PROGRAMW6432",
    "COMMONPROGRAMFILES",
    "COMMONPROGRAMFILES(X86)",
    "COMMONPROGRAMW6432",
    "COMPUTERNAME",
    "NUMBER_OF_PROCESSORS",
    "PROCESSOR_ARCHITECTURE",
    "PROCESSOR_IDENTIFIER",
    "PROCESSOR_LEVEL",
    "PROCESSOR_REVISION",
    "OS",
    "TZ",
    "PM2_HOME",
    "PLASMA_HOME",
];

/// strip pm2/plasma internal keys and literal `[object Object]` values (#6073).
pub fn strip_internal_keys(env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    env.iter()
        .filter(|(k, v)| {
            !INTERNAL_KEYS.contains(&k.as_str())
                && !k.starts_with("pm_")
                && !k.starts_with("axm_")
                && v.as_str() != "[object Object]"
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// build the final environment for a spawned child process, honoring `filter_env`.
pub fn build_child_env(
    ambient: &BTreeMap<String, String>,
    app_env: &BTreeMap<String, String>,
    filter: &FilterEnv,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let cleaned = strip_internal_keys(ambient);

    for (k, v) in cleaned {
        let keep = match filter {
            FilterEnv::None | FilterEnv::AllowBaseOnly(false) => true,
            FilterEnv::AllowBaseOnly(true) => {
                if cfg!(windows) {
                    let up = k.to_ascii_uppercase();
                    WINDOWS_BASE_ENV.contains(&up.as_str())
                } else {
                    UNIX_BASE_ENV.contains(&k.as_str())
                }
            }
            FilterEnv::Exact(blocked) => blocked.is_empty() || k != *blocked,
            FilterEnv::Substrings(patterns) => patterns
                .iter()
                .all(|p| p.is_empty() || !k.contains(p.as_str())),
        };
        if keep {
            out.insert(k, v);
        }
    }

    // app-declared env always overrides ambient env
    for (k, v) in app_env {
        if v != "[object Object]" {
            out.insert(k.clone(), interpolate_env(v, &out));
        }
    }
    out
}

/// interpolate `${VAR}` and `${VAR:-default}` expressions in config strings.
pub fn interpolate_env(input: &str, lookup: &BTreeMap<String, String>) -> String {
    if !input.contains("${") {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let chars = input;
    let mut idx = 0;
    while let Some(start_rel) = chars[idx..].find("${") {
        let start = idx + start_rel;
        out.push_str(&chars[idx..start]);
        if let Some(end_rel) = chars[start + 2..].find('}') {
            let expr = &chars[start + 2..start + 2 + end_rel];
            let (var, default) = match expr.split_once(":-") {
                Some((v, d)) => (v.trim(), Some(d)),
                None => (expr.trim(), None),
            };
            let val = lookup.get(var).cloned().or_else(|| std::env::var(var).ok());
            match val {
                Some(v) if !v.is_empty() => out.push_str(&v),
                _ => {
                    if let Some(d) = default {
                        out.push_str(d);
                    }
                }
            }
            idx = start + 2 + end_rel + 1;
        } else {
            out.push_str(&chars[start..]);
            return out;
        }
    }
    out.push_str(&chars[idx..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_filter_env_modes() {
        let mut ambient = BTreeMap::new();
        ambient.insert("PATH".into(), "/usr/bin".into());
        ambient.insert("SECRET_TOKEN".into(), "xyz".into());
        ambient.insert("pm_id".into(), "0".into());
        ambient.insert("BAD_OBJ".into(), "[object Object]".into());

        let app = BTreeMap::new();
        let all = build_child_env(&ambient, &app, &FilterEnv::None);
        assert!(all.contains_key("SECRET_TOKEN"));
        assert!(!all.contains_key("pm_id"));
        assert!(!all.contains_key("BAD_OBJ"));

        let base_only = build_child_env(&ambient, &app, &FilterEnv::AllowBaseOnly(true));
        assert!(base_only.contains_key("PATH"));
        assert!(!base_only.contains_key("SECRET_TOKEN"));

        let sub = build_child_env(
            &ambient,
            &app,
            &FilterEnv::Substrings(vec!["SECRET".into()]),
        );
        assert!(sub.contains_key("PATH"));
        assert!(!sub.contains_key("SECRET_TOKEN"));
    }

    #[test]
    fn test_interpolate_env() {
        let mut m = BTreeMap::new();
        m.insert("HOST".into(), "127.0.0.1".into());
        assert_eq!(
            interpolate_env("http://${HOST}:${PORT:-8080}/api", &m),
            "http://127.0.0.1:8080/api"
        );
    }

    #[test]
    fn test_forbidden_keys() {
        assert!(is_forbidden_config_key("__proto__.polluted"));
        assert!(is_forbidden_config_key("a:constructor:b"));
        assert!(is_forbidden_config_key("prototype.x"));
        assert!(!is_forbidden_config_key("app.port"));
    }
}

use crate::env_filter::interpolate_env;
use plasma_core::{
    parse_bytes, parse_duration_ms, split_args_safe, DeployEnvConfig, ExecMode, FilterEnv,
    HealthCheckConfig, LogConfig, LogType, NotificationConfig, PlasmaError, ProcessSpec,
    ResourceLimits, Result, StaticServeConfig,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

/// parsed ecosystem configuration file (toml / json / json5 / yaml / pm2 js).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EcosystemConfig {
    pub apps: Vec<ProcessSpec>,
    pub deploy: BTreeMap<String, DeployEnvConfig>,
    pub static_apps: Vec<StaticEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaticEntry {
    pub name: String,
    pub config: StaticServeConfig,
}

/// safe hot-reload diff summary between old and new specs.
#[derive(Debug, Clone, Default)]
pub struct HotReloadDiff {
    pub hot_reloadable_changes: Vec<String>,
    pub requires_restart: Vec<String>,
}

pub fn diff_hot_reloadable(old: &ProcessSpec, next: &ProcessSpec) -> HotReloadDiff {
    let mut diff = HotReloadDiff::default();
    if old.script != next.script
        || old.args != next.args
        || old.cwd != next.cwd
        || old.interpreter != next.interpreter
        || old.interpreter_args != next.interpreter_args
        || old.exec_mode != next.exec_mode
        || old.env != next.env
    {
        diff.requires_restart
            .push("process launch/env changed".into());
    }
    if old.restart.max_memory_restart_bytes != next.restart.max_memory_restart_bytes {
        diff.hot_reloadable_changes
            .push("max_memory_restart".into());
    }
    if old.restart.cron_restart != next.restart.cron_restart {
        diff.hot_reloadable_changes.push("cron_restart".into());
    }
    if old.watch.enabled != next.watch.enabled || old.watch.paths != next.watch.paths {
        diff.hot_reloadable_changes.push("watch".into());
    }
    if old.logs.max_size_bytes != next.logs.max_size_bytes
        || old.logs.compress != next.logs.compress
        || old.logs.rate_limit_lines_per_sec != next.logs.rate_limit_lines_per_sec
    {
        diff.hot_reloadable_changes.push("logs".into());
    }
    if old.limits.alert_cpu_percent != next.limits.alert_cpu_percent
        || old.limits.alert_memory_bytes != next.limits.alert_memory_bytes
    {
        diff.hot_reloadable_changes.push("resource_alerts".into());
    }
    diff
}

/// load an ecosystem config from TOML, JSON, JSON5, YAML, or PM2 JS/CJS/MJS file.
pub fn load_ecosystem(
    path: &Path,
    env_name: Option<&str>,
    only: Option<&[String]>,
) -> Result<EcosystemConfig> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let raw_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    let value: Value = if raw_name.ends_with(".config.js")
        || raw_name.ends_with(".config.cjs")
        || raw_name.ends_with(".config.mjs")
        || matches!(ext.as_str(), "js" | "cjs" | "mjs")
    {
        eval_js_ecosystem(path)?
    } else {
        let content = std::fs::read_to_string(path).map_err(|e| {
            PlasmaError::InvalidConfig(format!("failed to read {}: {e}", path.display()))
        })?;
        match ext.as_str() {
            "toml" => {
                let tv: toml::Value = toml::from_str(&content)
                    .map_err(|e| PlasmaError::InvalidConfig(format!("toml parse error: {e}")))?;
                serde_json::to_value(tv)?
            }
            "yaml" | "yml" => serde_yaml::from_str(&content)
                .map_err(|e| PlasmaError::InvalidConfig(format!("yaml parse error: {e}")))?,
            "json5" => json5::from_str(&content)
                .map_err(|e| PlasmaError::InvalidConfig(format!("json5 parse error: {e}")))?,
            _ => {
                // try strict json first, then json5 (safe, never executes JS code!)
                serde_json::from_str(&content)
                    .or_else(|_| json5::from_str(&content))
                    .map_err(|e| PlasmaError::InvalidConfig(format!("json parse error: {e}")))?
            }
        }
    };

    let mut cfg = parse_ecosystem_value(&value, env_name)?;
    if let Some(only_names) = only {
        if !only_names.is_empty() {
            cfg.apps.retain(|a| only_names.iter().any(|n| n == &a.name));
        }
    }
    Ok(cfg)
}

/// safely evaluate an explicit PM2 JS/CJS/MJS ecosystem file using `node`.
/// never uses `vm.runInThisContext` on JSON or dump files.
fn eval_js_ecosystem(path: &Path) -> Result<Value> {
    let abs = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let abs_str = abs.to_string_lossy().to_string();
    let script = r#"
(async () => {
  const p = process.argv[1];
  let mod;
  try {
    mod = require(p);
  } catch (e) {
    if (e && (e.code === 'ERR_REQUIRE_ESM' || p.endsWith('.mjs'))) {
      const { pathToFileURL } = require('url');
      const m = await import(pathToFileURL(p).href);
      mod = m.default || m;
    } else {
      throw e;
    }
  }
  process.stdout.write(JSON.stringify(mod));
})().catch((err) => {
  process.stderr.write(String(err && err.stack || err));
  process.exit(1);
});
"#;
    let out = Command::new("node")
        .args(["-e", script, &abs_str])
        .output()
        .map_err(|e| {
            PlasmaError::InterpreterNotFound(format!(
                "loading js ecosystem '{}' requires node in PATH: {e}",
                path.display()
            ))
        })?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(PlasmaError::InvalidConfig(format!(
            "failed evaluating ecosystem {}: {}",
            path.display(),
            stderr.trim()
        )));
    }
    serde_json::from_slice(&out.stdout)
        .map_err(|e| PlasmaError::InvalidConfig(format!("ecosystem output is not valid json: {e}")))
}

/// parse a JSON value representing either `{ apps: [...], deploy: {...}, static: [...] }`,
/// `{ pm2: [...] }`, an array `[...]`, or a single app object `{ script: ... }`.
pub fn parse_ecosystem_value(root: &Value, env_name: Option<&str>) -> Result<EcosystemConfig> {
    let mut result = EcosystemConfig::default();

    if let Some(obj) = root.as_object() {
        // deploy environments
        if let Some(dep_obj) = obj.get("deploy").and_then(Value::as_object) {
            for (k, v) in dep_obj {
                if let Ok(dc) = serde_json::from_value::<DeployEnvConfig>(v.clone()) {
                    result.deploy.insert(k.clone(), dc);
                }
            }
        }
        // static servers
        if let Some(static_arr) = obj.get("static").and_then(Value::as_array) {
            for item in static_arr {
                if let Ok(sc) = serde_json::from_value::<StaticServeConfig>(item.clone()) {
                    let name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| format!("static-page-server-{}", sc.port));
                    result.static_apps.push(StaticEntry { name, config: sc });
                }
            }
        }
    }

    let deploy_env = env_name
        .and_then(|en| result.deploy.get(en))
        .map(|d| &d.env);

    let apps_val = if let Some(obj) = root.as_object() {
        obj.get("apps").or_else(|| obj.get("pm2")).unwrap_or(root)
    } else {
        root
    };

    match apps_val {
        Value::Array(arr) => {
            for item in arr {
                result
                    .apps
                    .push(pm2_app_json_to_spec(item, env_name, deploy_env)?);
            }
        }
        Value::Object(obj) => {
            // single app object if it has script/exec/cmd/command
            if obj.contains_key("script")
                || obj.contains_key("exec")
                || obj.contains_key("cmd")
                || obj.contains_key("command")
                || obj.contains_key("pm_exec_path")
            {
                result
                    .apps
                    .push(pm2_app_json_to_spec(apps_val, env_name, deploy_env)?);
            }
        }
        _ => {
            return Err(PlasmaError::InvalidConfig(
                "ecosystem must be an object or array of app definitions".into(),
            ));
        }
    }

    Ok(result)
}

/// helper: look up first present key across snake_case, camelCase, and explicit aliases.
fn get_alias<'a>(obj: &'a serde_json::Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    for k in keys {
        if let Some(v) = obj.get(*k) {
            if !v.is_null() {
                return Some(v);
            }
        }
    }
    None
}

fn val_as_str(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn val_as_bool(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Some(true),
            "false" | "0" | "no" => Some(false),
            _ => None,
        },
        Value::Number(n) => n.as_i64().map(|x| x != 0),
        _ => None,
    }
}

fn val_as_u64(v: &Value) -> Option<u64> {
    match v {
        Value::Number(n) => n.as_u64().or_else(|| n.as_f64().map(|f| f.max(0.0) as u64)),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

fn val_as_string_vec(v: &Value) -> Vec<String> {
    match v {
        Value::Array(arr) => arr.iter().filter_map(val_as_str).collect(),
        Value::String(s) => split_args_safe(s),
        _ => Vec::new(),
    }
}

fn default_app_name(script: &str) -> String {
    let base = Path::new(script)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(script);
    if let Some(dot) = base.rfind('.') {
        if dot > 0 {
            return base[..dot].to_string();
        }
    }
    base.to_string()
}

/// convert a PM2-schema or Plasma-native app JSON object into a `ProcessSpec`.
/// supports all 65 PM2 `schema.json` fields, aliases, `env_*`, and Plasma extensions.
pub fn pm2_app_json_to_spec(
    val: &Value,
    env_name: Option<&str>,
    deploy_env: Option<&BTreeMap<String, String>>,
) -> Result<ProcessSpec> {
    let obj = val
        .as_object()
        .ok_or_else(|| PlasmaError::InvalidConfig("app definition must be an object".into()))?;

    let script = get_alias(obj, &["script", "exec", "pm_exec_path", "cmd", "command"])
        .and_then(val_as_str)
        .ok_or_else(|| {
            PlasmaError::InvalidConfig("app definition missing 'script' field".into())
        })?;

    let raw_name = obj
        .get("name")
        .and_then(val_as_str)
        .unwrap_or_else(|| default_app_name(&script));

    let mut spec = ProcessSpec::new(raw_name, script);

    if let Some(ns) = obj.get("namespace").and_then(val_as_str) {
        spec.namespace = ns;
    }
    if let Some(cwd) = get_alias(obj, &["cwd", "pm_cwd"]).and_then(val_as_str) {
        spec.cwd = Some(cwd);
    }
    if let Some(args_v) = obj.get("args") {
        spec.args = val_as_string_vec(args_v);
    }
    if let Some(itp) =
        get_alias(obj, &["exec_interpreter", "execInterpreter", "interpreter"]).and_then(val_as_str)
    {
        spec.interpreter = Some(itp);
    }
    if let Some(ia) = get_alias(
        obj,
        &[
            "node_args",
            "nodeArgs",
            "interpreter_args",
            "interpreterArgs",
        ],
    ) {
        spec.interpreter_args = val_as_string_vec(ia);
    }

    // exec_mode & instances
    if let Some(m) = get_alias(obj, &["exec_mode", "execMode"]).and_then(val_as_str) {
        spec.exec_mode = match m.to_ascii_lowercase().as_str() {
            "cluster" | "cluster_mode" => ExecMode::Cluster,
            _ => ExecMode::Fork,
        };
    }
    if let Some(inst) = obj.get("instances") {
        spec.instances = match inst {
            Value::String(s) if s.trim().eq_ignore_ascii_case("max") => 0,
            Value::String(s) => s.trim().parse::<i32>().unwrap_or(1),
            Value::Number(n) => n.as_i64().unwrap_or(1) as i32,
            _ => 1,
        };
        if spec.instances == 0 || spec.instances < 0 {
            // match pm2: instances max/-N implies cluster if exec_mode not set
            if get_alias(obj, &["exec_mode", "execMode"]).is_none() {
                spec.exec_mode = ExecMode::Cluster;
            }
        }
    }

    // env merging: deploy_env < env < env_<name>
    if let Some(de) = deploy_env {
        for (k, v) in de {
            spec.env.insert(k.clone(), v.clone());
        }
    }
    if let Some(env_obj) = obj.get("env").and_then(Value::as_object) {
        for (k, v) in env_obj {
            if let Some(s) = json_env_val_to_string(v) {
                spec.env.insert(k.clone(), s);
            }
        }
    }
    if let Some(en) = env_name {
        let key = format!("env_{en}");
        if let Some(env_obj) = obj.get(&key).and_then(Value::as_object) {
            for (k, v) in env_obj {
                if let Some(s) = json_env_val_to_string(v) {
                    spec.env.insert(k.clone(), s);
                }
            }
        }
    }
    // interpolate ${VAR} in env values
    let current_env = spec.env.clone();
    for v in spec.env.values_mut() {
        *v = interpolate_env(v, &current_env);
    }

    // port shorthand copies into env.PORT (matches pm2 Common.js:125)
    if let Some(port) = obj.get("port").and_then(val_as_u64) {
        spec.env
            .entry("PORT".into())
            .or_insert_with(|| port.to_string());
    }

    // append_env_to_name & name_prefix
    if get_alias(obj, &["append_env_to_name", "appendEnvToName"])
        .and_then(val_as_bool)
        .unwrap_or(false)
    {
        if let Some(en) = env_name {
            spec.name = format!("{}-{en}", spec.name);
        }
    }
    if let Some(prefix) = get_alias(obj, &["name_prefix", "namePrefix"]).and_then(val_as_str) {
        if !spec.name.contains(&prefix) {
            spec.name = format!("{prefix}:{}", spec.name);
        }
    }

    // filter_env (#6176)
    if let Some(fe) = get_alias(obj, &["filter_env", "filterEnv"]) {
        spec.filter_env = match fe {
            Value::Bool(b) => FilterEnv::AllowBaseOnly(*b),
            Value::String(s) if s.eq_ignore_ascii_case("true") => FilterEnv::AllowBaseOnly(true),
            Value::String(s) if s.eq_ignore_ascii_case("false") => FilterEnv::AllowBaseOnly(false),
            Value::String(s) => FilterEnv::Exact(s.clone()),
            Value::Array(arr) => FilterEnv::Substrings(arr.iter().filter_map(val_as_str).collect()),
            _ => FilterEnv::None,
        };
    }

    if let Some(iv) = get_alias(obj, &["increment_var", "incrementVar"]).and_then(val_as_str) {
        spec.increment_var = Some(iv);
    }
    if let Some(iv) = get_alias(obj, &["instance_var", "instanceVar"]).and_then(val_as_str) {
        spec.instance_var = iv;
    }
    if let Some(pf) = get_alias(obj, &["pid_file", "pid", "pidFile"]).and_then(val_as_str) {
        spec.pid_file = Some(pf);
    }
    if let Some(u) = get_alias(obj, &["uid", "user"]).and_then(val_as_str) {
        spec.uid = Some(u);
    }
    if let Some(g) = obj.get("gid").and_then(val_as_str) {
        spec.gid = Some(g);
    }
    if let Some(wh) = obj.get("windowsHide").and_then(val_as_bool) {
        spec.windows_hide = wh;
    }
    if let Some(v) = obj.get("version").and_then(val_as_str) {
        spec.version = Some(v);
    }
    if let Some(f) = obj.get("force").and_then(val_as_bool) {
        spec.force = f;
    }

    // logs
    if let Some(lv) = obj.get("logs") {
        if let Ok(parsed) = serde_json::from_value::<LogConfig>(lv.clone()) {
            spec.logs = parsed;
        }
    }
    if let Some(o) = get_alias(
        obj,
        &[
            "out_file",
            "out",
            "output",
            "out_log",
            "outFile",
            "pm_out_log_path",
        ],
    )
    .and_then(val_as_str)
    {
        spec.logs.out_file = Some(o);
    }
    if let Some(e) = get_alias(
        obj,
        &[
            "error_file",
            "error",
            "err",
            "err_file",
            "err_log",
            "errorFile",
            "pm_err_log_path",
        ],
    )
    .and_then(val_as_str)
    {
        spec.logs.error_file = Some(e);
    }
    if let Some(l) = get_alias(obj, &["log_file", "log", "logFile", "pm_log_path"]) {
        match l {
            Value::Bool(true) => spec.logs.log_file = Some(String::new()),
            Value::String(s) => spec.logs.log_file = Some(s.clone()),
            _ => {}
        }
    }
    if let Some(ml) =
        get_alias(obj, &["merge_logs", "combine_logs", "mergeLogs"]).and_then(val_as_bool)
    {
        spec.logs.merge_logs = ml;
    } else if spec.exec_mode == ExecMode::Fork && spec.instances == 1 {
        spec.logs.merge_logs = true;
    }
    if let Some(dl) = get_alias(obj, &["disable_logs", "disableLogs"]).and_then(val_as_bool) {
        spec.logs.disable_logs = dl;
    }
    if let Some(lt) = get_alias(obj, &["log_type", "logType"]).and_then(val_as_str) {
        spec.logs.log_type = if lt.eq_ignore_ascii_case("json") {
            LogType::Json
        } else {
            LogType::Raw
        };
    }
    if let Some(df) = get_alias(obj, &["log_date_format", "logDateFormat"]).and_then(val_as_str) {
        spec.logs.log_date_format = Some(df);
    } else if obj.get("time").and_then(val_as_bool).unwrap_or(false) {
        spec.logs.log_date_format = Some("%Y-%m-%dT%H:%M:%S".to_string());
    }

    // restart policy
    if let Some(b) = obj.get("autostart").and_then(val_as_bool) {
        spec.restart.autostart = b;
    }
    if let Some(b) = obj.get("autorestart").and_then(val_as_bool) {
        spec.restart.autorestart = b;
    }
    if let Some(v) = get_alias(obj, &["min_uptime", "minUptime"]) {
        if let Some(ms) = val_as_str(v).and_then(|s| parse_duration_ms(&s).ok()) {
            spec.restart.min_uptime_ms = ms;
        }
    }
    if let Some(mr) = get_alias(obj, &["max_restarts", "maxRestarts"]).and_then(val_as_u64) {
        spec.restart.max_restarts = mr as u32;
    }
    if let Some(rd) = get_alias(obj, &["restart_delay", "restartDelay"]).and_then(val_as_u64) {
        spec.restart.restart_delay_ms = rd;
    }
    if let Some(eb) = get_alias(
        obj,
        &["exp_backoff_restart_delay", "expBackoffRestartDelay"],
    )
    .and_then(val_as_u64)
    {
        spec.restart.exp_backoff_restart_delay_ms = Some(eb);
    }
    if let Some(j) = obj.get("backoff_jitter").and_then(Value::as_f64) {
        spec.restart.backoff_jitter = j.clamp(0.0, 0.5);
    }
    if let Some(codes) = get_alias(obj, &["stop_exit_codes", "stopExitCodes"]) {
        spec.restart.stop_exit_codes = match codes {
            Value::Array(arr) => arr
                .iter()
                .filter_map(|x| val_as_str(x)?.parse::<i32>().ok())
                .collect(),
            Value::Number(n) => n.as_i64().map(|x| vec![x as i32]).unwrap_or_default(),
            Value::String(s) => s
                .split([',', ' '])
                .filter_map(|p| p.trim().parse::<i32>().ok())
                .collect(),
            _ => Vec::new(),
        };
    }
    if let Some(mm) = get_alias(obj, &["max_memory_restart", "maxMemoryRestart"]) {
        if let Some(bytes) = val_as_str(mm).and_then(|s| parse_bytes(&s).ok()) {
            spec.restart.max_memory_restart_bytes = Some(bytes);
        }
    }
    if let Some(cr) = get_alias(obj, &["cron_restart", "cron", "cronRestart"]).and_then(val_as_str)
    {
        if cr != "0" && !cr.is_empty() {
            spec.restart.cron_restart = Some(cr);
        }
    }
    if let Some(b) = get_alias(obj, &["wait_ready", "waitReady"]).and_then(val_as_bool) {
        spec.restart.wait_ready = b;
    }
    if let Some(v) = get_alias(obj, &["listen_timeout", "listenTimeout"]).and_then(val_as_u64) {
        spec.restart.listen_timeout_ms = v;
    }
    if let Some(v) = get_alias(obj, &["kill_timeout", "killTimeout"]).and_then(val_as_u64) {
        spec.restart.kill_timeout_ms = v;
    }
    if let Some(v) = get_alias(obj, &["kill_retry_time", "killRetryTime"]).and_then(val_as_u64) {
        spec.restart.kill_retry_time_ms = v;
    }
    if let Some(v) = get_alias(obj, &["kill_signal", "killSignal"]).and_then(val_as_str) {
        spec.restart.kill_signal = v;
    }
    if let Some(b) =
        get_alias(obj, &["shutdown_with_message", "shutdownWithMessage"]).and_then(val_as_bool)
    {
        spec.restart.shutdown_with_message = b;
    }
    if let Some(b) = obj.get("treekill").and_then(val_as_bool) {
        spec.restart.treekill = b;
    }

    // watch
    if let Some(wv) = obj.get("watch") {
        match wv {
            Value::Bool(b) => spec.watch.enabled = *b,
            Value::String(s) => {
                spec.watch.enabled = true;
                spec.watch.paths = vec![s.clone()];
            }
            Value::Array(arr) => {
                spec.watch.enabled = true;
                spec.watch.paths = arr.iter().filter_map(val_as_str).collect();
            }
            _ => {}
        }
    }
    if let Some(iw) = get_alias(obj, &["ignore_watch", "ignoreWatch"]) {
        spec.watch.ignore = match iw {
            Value::Array(arr) => arr.iter().filter_map(val_as_str).collect(),
            Value::String(s) => vec![s.clone()],
            _ => Vec::new(),
        };
    }
    if let Some(wd) = get_alias(obj, &["watch_delay", "watchDelay"]).and_then(val_as_u64) {
        spec.watch.delay_ms = wd;
    }

    // plasma extensions: health, limits, notifications
    if let Some(hv) = obj.get("health") {
        spec.health = Some(
            serde_json::from_value::<HealthCheckConfig>(hv.clone())
                .map_err(|e| PlasmaError::InvalidConfig(format!("invalid health config: {e}")))?,
        );
    }
    if let Some(lv) = obj.get("limits") {
        spec.limits = serde_json::from_value::<ResourceLimits>(lv.clone())
            .map_err(|e| PlasmaError::InvalidConfig(format!("invalid limits config: {e}")))?;
    }
    if let Some(nv) = obj.get("notifications") {
        spec.notifications = Some(
            serde_json::from_value::<NotificationConfig>(nv.clone()).map_err(|e| {
                PlasmaError::InvalidConfig(format!("invalid notifications config: {e}"))
            })?,
        );
    }

    Ok(spec)
}

fn json_env_val_to_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Object(_) | Value::Array(_) => serde_json::to_string(v).ok(),
        Value::Null => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_toml_and_pm2_aliases() {
        let toml_str = r#"
[[apps]]
name = "api"
script = "server.js"
execMode = "cluster"
instances = "max"
maxMemoryRestart = "256M"
min_uptime = "5s"
watch = ["./src"]
ignore_watch = ["node_modules"]
stop_exit_codes = [0, 143]
time = true

[apps.env]
NODE_ENV = "production"
PORT = 3000

[apps.health]
interval_secs = 10
[apps.health.probe]
type = "http"
url = "http://127.0.0.1:3000/health"
"#;
        let tv: toml::Value = toml::from_str(toml_str).unwrap();
        let jv = serde_json::to_value(tv).unwrap();
        let eco = parse_ecosystem_value(&jv, None).unwrap();
        assert_eq!(eco.apps.len(), 1);
        let app = &eco.apps[0];
        assert_eq!(app.name, "api");
        assert_eq!(app.exec_mode, ExecMode::Cluster);
        assert_eq!(app.instances, 0);
        assert_eq!(
            app.restart.max_memory_restart_bytes,
            Some(256 * 1024 * 1024)
        );
        assert_eq!(app.restart.min_uptime_ms, 5000);
        assert_eq!(app.restart.stop_exit_codes, vec![0, 143]);
        assert!(app.watch.enabled);
        assert!(app.health.is_some());
    }
}

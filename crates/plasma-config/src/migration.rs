use crate::loader::{load_ecosystem, pm2_app_json_to_spec};
use plasma_core::{PlasmaError, ProcessSpec, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Toml,
    Json,
    Yaml,
    Pm2Json,
}

impl ExportFormat {
    pub fn from_name(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "toml" => Ok(Self::Toml),
            "json" => Ok(Self::Json),
            "yaml" | "yml" => Ok(Self::Yaml),
            "pm2" | "pm2-json" | "pm2json" => Ok(Self::Pm2Json),
            other => Err(PlasmaError::InvalidConfig(format!(
                "unsupported export format '{other}' (expected toml, json, yaml, pm2)"
            ))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportReport {
    pub source_path: String,
    pub dry_run: bool,
    pub specs: Vec<ProcessSpec>,
    pub warnings: Vec<String>,
}

fn strip_json_nulls(val: &mut Value) {
    match val {
        Value::Object(map) => {
            map.retain(|_, v| !v.is_null());
            for v in map.values_mut() {
                strip_json_nulls(v);
            }
        }
        Value::Array(arr) => {
            for v in arr.iter_mut() {
                strip_json_nulls(v);
            }
        }
        _ => {}
    }
}

/// locate default PM2 dump file (`$PM2_HOME/dump.pm2` or `~/.pm2/dump.pm2`).
pub fn default_pm2_dump_path() -> PathBuf {
    if let Ok(pm2_home) = std::env::var("PM2_HOME") {
        if !pm2_home.trim().is_empty() {
            return PathBuf::from(pm2_home).join("dump.pm2");
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".pm2")
        .join("dump.pm2")
}

/// read and validate a PM2 `dump.pm2` file without modifying PM2 or terminating processes.
pub fn import_from_pm2_dump(path: &Path, dry_run: bool) -> Result<ImportReport> {
    let actual_path = if path.exists() {
        path.to_path_buf()
    } else {
        let bak = path.with_extension("pm2.bak");
        if bak.exists() {
            bak
        } else {
            return Err(PlasmaError::InvalidConfig(format!(
                "pm2 dump file not found: {}",
                path.display()
            )));
        }
    };

    let content = std::fs::read_to_string(&actual_path).map_err(|e| {
        PlasmaError::InvalidConfig(format!("cannot read {}: {e}", actual_path.display()))
    })?;

    // strictly parse JSON/JSON5 — never execute JS code!
    let val: Value = serde_json::from_str(&content)
        .or_else(|_| json5::from_str(&content))
        .map_err(|e| {
            PlasmaError::InvalidConfig(format!("invalid pm2 dump {}: {e}", actual_path.display()))
        })?;

    let arr = val.as_array().ok_or_else(|| {
        PlasmaError::InvalidConfig("pm2 dump file must contain a json array".into())
    })?;

    let mut specs = Vec::new();
    let mut warnings = Vec::new();
    for (idx, item) in arr.iter().enumerate() {
        if item
            .get("pmx_module")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            warnings.push(format!("skipped pm2 internal module at index {idx}"));
            continue;
        }
        match pm2_app_json_to_spec(item, None, None) {
            Ok(mut spec) => {
                // warn if pm2-specific runtime feature needs review
                if item.get("trace").and_then(Value::as_bool).unwrap_or(false) {
                    warnings.push(format!(
                        "{}: pm2 otel tracing flag ignored (configure external otel collector)",
                        spec.name
                    ));
                }
                if !Path::new(&spec.script).exists() {
                    warnings.push(format!(
                        "{}: script '{}' does not currently exist on disk",
                        spec.name, spec.script
                    ));
                }
                spec.force = true; // allow importing duplicate names safely if user decides
                specs.push(spec);
            }
            Err(e) => warnings.push(format!("skipped entry {idx}: {e}")),
        }
    }

    Ok(ImportReport {
        source_path: actual_path.to_string_lossy().to_string(),
        dry_run,
        specs,
        warnings,
    })
}

/// import from either a PM2 dump file or a PM2 ecosystem file (`.js`, `.json`, `.yml`, `.toml`).
pub fn import_from_pm2_path(
    path: &Path,
    env_name: Option<&str>,
    dry_run: bool,
) -> Result<ImportReport> {
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if fname.contains("dump.pm2") {
        import_from_pm2_dump(path, dry_run)
    } else {
        let eco = load_ecosystem(path, env_name, None)?;
        let mut warnings = Vec::new();
        for s in &eco.apps {
            if !Path::new(&s.script).exists() {
                warnings.push(format!(
                    "{}: script '{}' not found relative to current dir",
                    s.name, s.script
                ));
            }
        }
        Ok(ImportReport {
            source_path: path.to_string_lossy().to_string(),
            dry_run,
            specs: eco.apps,
            warnings,
        })
    }
}

/// serialize process specs into TOML, JSON, YAML, or PM2-compatible JSON.
pub fn export_specs(specs: &[ProcessSpec], format: ExportFormat) -> Result<String> {
    match format {
        ExportFormat::Toml => {
            #[derive(Serialize)]
            struct Wrap<'a> {
                apps: &'a [ProcessSpec],
            }
            let mut val = serde_json::to_value(Wrap { apps: specs })
                .map_err(|e| PlasmaError::Serde(e.to_string()))?;
            strip_json_nulls(&mut val);
            toml::to_string_pretty(&val).map_err(|e| PlasmaError::Serde(e.to_string()))
        }
        ExportFormat::Json => {
            let val = serde_json::json!({ "apps": specs });
            serde_json::to_string_pretty(&val).map_err(|e| PlasmaError::Serde(e.to_string()))
        }
        ExportFormat::Yaml => {
            let val = serde_json::json!({ "apps": specs });
            serde_yaml::to_string(&val).map_err(|e| PlasmaError::Serde(e.to_string()))
        }
        ExportFormat::Pm2Json => {
            let pm2_apps: Vec<Value> = specs
                .iter()
                .map(|s| {
                    let mut m = serde_json::Map::new();
                    m.insert("name".into(), s.name.clone().into());
                    m.insert("namespace".into(), s.namespace.clone().into());
                    m.insert("script".into(), s.script.clone().into());
                    m.insert("args".into(), serde_json::json!(s.args));
                    if let Some(ref cwd) = s.cwd {
                        m.insert("cwd".into(), cwd.clone().into());
                    }
                    if let Some(ref itp) = s.interpreter {
                        m.insert("interpreter".into(), itp.clone().into());
                    }
                    m.insert("exec_mode".into(), s.exec_mode.as_pm2_str().into());
                    m.insert("instances".into(), s.instances.into());
                    m.insert("env".into(), serde_json::json!(s.env));
                    m.insert("autorestart".into(), s.restart.autorestart.into());
                    m.insert("watch".into(), s.watch.enabled.into());
                    if let Some(mm) = s.restart.max_memory_restart_bytes {
                        m.insert("max_memory_restart".into(), mm.into());
                    }
                    Value::Object(m)
                })
                .collect();
            serde_json::to_string_pretty(&serde_json::json!({ "apps": pm2_apps }))
                .map_err(|e| PlasmaError::Serde(e.to_string()))
        }
    }
}

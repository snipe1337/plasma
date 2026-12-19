#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleMode {
    Toml,
    Simple,
    Pm2Js,
}

impl SampleMode {
    pub fn from_opt(mode: Option<&str>) -> Self {
        match mode.unwrap_or("toml").trim().to_ascii_lowercase().as_str() {
            "simple" => Self::Simple,
            "js" | "pm2" => Self::Pm2Js,
            _ => Self::Toml,
        }
    }

    pub fn filename(&self) -> &'static str {
        match self {
            Self::Toml => "plasma.toml",
            Self::Simple => "ecosystem.config.js",
            Self::Pm2Js => "ecosystem.config.js",
        }
    }
}

pub fn generate_ecosystem_sample(mode: SampleMode) -> &'static str {
    match mode {
        SampleMode::Toml => {
            r#"# plasma ecosystem configuration
# made by ryze (github.com/snipe1337) · discord.gg/cse · https://grave.lat

[[apps]]
name = "api"
namespace = "default"
script = "./app.js"
exec_mode = "fork"
instances = 1
watch = false
autorestart = true
max_memory_restart = "512M"
exp_backoff_restart_delay = 100
backoff_jitter = 0.2
kill_timeout = 3000

[apps.env]
NODE_ENV = "production"
PORT = "${PORT:-3000}"

[apps.logs]
merge_logs = true
log_date_format = "%Y-%m-%dT%H:%M:%S"
max_size_bytes = 52428800 # 50mb
max_files = 10
compress = true
rate_limit_lines_per_sec = 0

# optional health check
# [apps.health]
# interval_secs = 15
# timeout_secs = 5
# retries = 3
# grace_period_secs = 10
# [apps.health.probe]
# type = "http"
# url = "http://127.0.0.1:3000/health"
# expected_status = 200

# optional resource limits & alerts
# [apps.limits]
# priority = 0
# alert_cpu_percent = 85.0
# alert_memory_bytes = 419430400

# optional deploy section
# [deploy.production]
# user = "deploy"
# host = ["server.example.com"]
# ref = "origin/main"
# repo = "git@github.com:org/repo.git"
# path = "/var/www/app"
# post-deploy = "npm ci && plasma reload plasma.toml --env production"
"#
        }
        SampleMode::Simple => {
            r#"module.exports = {
  apps: [
    {
      name: "app1",
      script: "./app.js",
    },
  ],
};
"#
        }
        SampleMode::Pm2Js => {
            r#"module.exports = {
  apps: [
    {
      name: "api",
      script: "./index.js",
      watch: false,
      env: {
        NODE_ENV: "development",
      },
      env_production: {
        NODE_ENV: "production",
      },
    },
  ],
  deploy: {
    production: {
      user: "deploy",
      host: "server.example.com",
      ref: "origin/main",
      repo: "git@github.com:org/repo.git",
      path: "/var/www/app",
      "post-deploy": "npm install && plasma reload ecosystem.config.js --env production",
    },
  },
};
"#
        }
    }
}

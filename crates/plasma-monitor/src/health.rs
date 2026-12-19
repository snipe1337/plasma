use plasma_core::{HealthCheckConfig, HealthProbe};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::process::Command;

#[derive(Debug, Clone)]
pub struct ProbeResult {
    pub healthy: bool,
    pub message: String,
    pub latency_ms: u64,
}

/// execute one health check probe (http/https, tcp, or custom command) with timeout.
pub async fn run_health_probe(cfg: &HealthCheckConfig) -> ProbeResult {
    let start = tokio::time::Instant::now();
    let timeout = Duration::from_secs(cfg.timeout_secs.max(1));

    let res = match &cfg.probe {
        HealthProbe::Http {
            url,
            expected_status,
        } => {
            let url = url.clone();
            let expected = *expected_status;
            tokio::task::spawn_blocking(move || http_probe_blocking(&url, expected, timeout))
                .await
                .unwrap_or_else(|e| (false, format!("http task panicked: {e}")))
        }
        HealthProbe::Tcp { host, port } => {
            let addr = format!("{host}:{port}");
            match tokio::time::timeout(timeout, TcpStream::connect(&addr)).await {
                Ok(Ok(_)) => (true, format!("tcp connected to {addr}")),
                Ok(Err(e)) => (false, format!("tcp connect {addr} failed: {e}")),
                Err(_) => (false, format!("tcp connect {addr} timed out")),
            }
        }
        HealthProbe::Command { cmd, args } => {
            let mut command = Command::new(cmd);
            command
                .args(args)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            match tokio::time::timeout(timeout, command.status()).await {
                Ok(Ok(status)) if status.success() => (true, format!("command '{cmd}' exited 0")),
                Ok(Ok(status)) => (
                    false,
                    format!("command '{cmd}' exited {}", status.code().unwrap_or(-1)),
                ),
                Ok(Err(e)) => (false, format!("command '{cmd}' failed: {e}")),
                Err(_) => (false, format!("command '{cmd}' timed out")),
            }
        }
    };

    ProbeResult {
        healthy: res.0,
        message: res.1,
        latency_ms: start.elapsed().as_millis() as u64,
    }
}

fn http_probe_blocking(url: &str, expected_status: u16, timeout: Duration) -> (bool, String) {
    let agent = ureq::AgentBuilder::new().timeout(timeout).build();
    match agent.get(url).call() {
        Ok(resp) => {
            let code = resp.status();
            if code == expected_status {
                (true, format!("http {code} ok"))
            } else {
                (false, format!("http {code} != expected {expected_status}"))
            }
        }
        Err(ureq::Error::Status(code, _)) => {
            if code == expected_status {
                (true, format!("http {code} ok"))
            } else {
                (false, format!("http {code} != expected {expected_status}"))
            }
        }
        Err(e) => (false, format!("http error: {e}")),
    }
}

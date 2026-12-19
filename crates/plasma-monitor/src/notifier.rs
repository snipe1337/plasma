use plasma_core::{NotificationChannel, NotificationConfig};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub enum NotificationEvent {
    Crash {
        process_name: String,
        pm_id: u64,
        reason: String,
    },
    CrashLoop {
        process_name: String,
        pm_id: u64,
        reason: String,
    },
    Restart {
        process_name: String,
        pm_id: u64,
        reason: String,
    },
    Recovery {
        process_name: String,
        pm_id: u64,
    },
    Unhealthy {
        process_name: String,
        pm_id: u64,
        message: String,
    },
    ResourceAlert {
        process_name: String,
        pm_id: u64,
        metric: String,
        value: f64,
        threshold: f64,
    },
}

impl NotificationEvent {
    pub fn dedup_key(&self) -> String {
        match self {
            Self::Crash {
                process_name,
                pm_id,
                ..
            } => format!("crash:{pm_id}:{process_name}"),
            Self::CrashLoop {
                process_name,
                pm_id,
                ..
            } => format!("loop:{pm_id}:{process_name}"),
            Self::Restart {
                process_name,
                pm_id,
                ..
            } => format!("restart:{pm_id}:{process_name}"),
            Self::Recovery {
                process_name,
                pm_id,
            } => format!("recovery:{pm_id}:{process_name}"),
            Self::Unhealthy {
                process_name,
                pm_id,
                ..
            } => format!("unhealthy:{pm_id}:{process_name}"),
            Self::ResourceAlert {
                process_name,
                pm_id,
                metric,
                ..
            } => {
                format!("res:{pm_id}:{process_name}:{metric}")
            }
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Crash { process_name, pm_id, reason } => {
                format!("[plasma] crash · {process_name} (id {pm_id}): {reason}")
            }
            Self::CrashLoop { process_name, pm_id, reason } => {
                format!("[plasma] crash-loop · {process_name} (id {pm_id}): {reason}")
            }
            Self::Restart { process_name, pm_id, reason } => {
                format!("[plasma] restart · {process_name} (id {pm_id}): {reason}")
            }
            Self::Recovery { process_name, pm_id } => {
                format!("[plasma] recovered · {process_name} (id {pm_id}) is healthy/online")
            }
            Self::Unhealthy { process_name, pm_id, message } => {
                format!("[plasma] unhealthy · {process_name} (id {pm_id}): {message}")
            }
            Self::ResourceAlert {
                process_name,
                pm_id,
                metric,
                value,
                threshold,
            } => format!(
                "[plasma] resource alert · {process_name} (id {pm_id}): {metric} = {value:.1} (threshold {threshold:.1})"
            ),
        }
    }
}

/// lazy webhook notifier with per-key cooldown & deduplication.
/// zero background threads or network calls when no channels are configured.
#[derive(Default)]
pub struct Notifier {
    last_sent: Mutex<HashMap<String, Instant>>,
}

impl Notifier {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn dispatch(&self, cfg: Option<&NotificationConfig>, event: NotificationEvent) {
        let Some(cfg) = cfg else {
            return;
        };
        if cfg.channels.is_empty() {
            return;
        }
        let allowed = match &event {
            NotificationEvent::Crash { .. } => cfg.on_crash,
            NotificationEvent::CrashLoop { .. } => cfg.on_crash_loop,
            NotificationEvent::Restart { .. } => cfg.on_restart,
            NotificationEvent::Recovery { .. } => cfg.on_recovery,
            NotificationEvent::Unhealthy { .. } => cfg.on_unhealthy,
            NotificationEvent::ResourceAlert { .. } => cfg.on_resource_alert,
        };
        if !allowed {
            return;
        }

        // cooldown deduplication check
        let key = event.dedup_key();
        let cooldown = Duration::from_secs(cfg.cooldown_secs);
        {
            let mut map = self.last_sent.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            if let Some(prev) = map.get(&key) {
                if now.duration_since(*prev) < cooldown {
                    return;
                }
            }
            map.insert(key, now);
        }

        let text = event.message();
        let channels = cfg.channels.clone();
        // fire asynchronously in blocking pool so supervisor loop never stalls
        tokio::task::spawn_blocking(move || {
            let agent = ureq::AgentBuilder::new()
                .timeout(Duration::from_secs(5))
                .build();
            for ch in &channels {
                if let Err(e) = send_channel(&agent, ch, &text) {
                    tracing::warn!("notification delivery failed: {e}");
                }
            }
        });
    }
}

fn send_channel(agent: &ureq::Agent, ch: &NotificationChannel, text: &str) -> Result<(), String> {
    match ch {
        NotificationChannel::Discord { webhook_url } => {
            agent
                .post(webhook_url)
                .send_json(json!({ "content": text }))
                .map_err(|e| format!("discord: {e}"))?;
        }
        NotificationChannel::Slack { webhook_url } => {
            agent
                .post(webhook_url)
                .send_json(json!({ "text": text }))
                .map_err(|e| format!("slack: {e}"))?;
        }
        NotificationChannel::Telegram { bot_token, chat_id } => {
            let url = format!("https://api.telegram.org/bot{bot_token}/sendMessage");
            agent
                .post(&url)
                .send_json(json!({ "chat_id": chat_id, "text": text }))
                .map_err(|e| format!("telegram: {e}"))?;
        }
        NotificationChannel::Webhook { url, headers } => {
            let mut req = agent.post(url);
            for (k, v) in headers {
                req = req.set(k, v);
            }
            req.send_json(json!({
                "source": "plasma",
                "message": text,
                "timestamp": chrono::Utc::now().to_rfc3339(),
            }))
            .map_err(|e| format!("webhook: {e}"))?;
        }
    }
    Ok(())
}

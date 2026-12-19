use crate::types::{ProcessStatus, RestartPolicy};
use std::collections::VecDeque;

pub const DEFAULT_EXP_BACKOFF_CAP_MS: u64 = 15_000;
pub const DEFAULT_EXP_BACKOFF_RESET_MS: u64 = 30_000;

/// decision produced by evaluating a process exit event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestartDecision {
    /// do not restart; transition to stopped.
    Stop { reason: String },
    /// max restarts exceeded; transition to errored.
    Overlimit { reason: String, crash_loop: bool },
    /// restart immediately or after `delay_ms`.
    Restart {
        delay_ms: u64,
        next_prev_delay_ms: u64,
        unstable_restarts: u32,
        crash_loop: bool,
        reason: String,
    },
}

/// validates lifecycle state transitions to prevent stale-event corruption (#6178).
pub fn is_valid_transition(from: ProcessStatus, to: ProcessStatus) -> bool {
    if from == to {
        return true;
    }
    match (from, to) {
        // late ready/online MUST NOT flip stopping back to online (#6178).
        (ProcessStatus::Stopping, ProcessStatus::Online) => false,
        (ProcessStatus::Stopping, ProcessStatus::Launching) => false,
        // errored stays errored until explicitly started/restarted.
        (ProcessStatus::Errored, ProcessStatus::Online) => false,
        (ProcessStatus::Errored, ProcessStatus::WaitingRestart) => false,
        // all other transitions are permitted.
        _ => true,
    }
}

/// deterministic xorshift64-based jitter in [0.0, 1.0).
fn jitter_unit(seed: u64) -> f64 {
    let mut x = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    ((x >> 11) as f64) / ((1u64 << 53) as f64)
}

/// compute exponential backoff delay matching pm2 (`1.5x`, capped at `cap_ms`)
/// with optional symmetric jitter ratio `[0.0, 0.5]`.
pub fn compute_backoff_delay(
    initial_ms: u64,
    prev_delay_ms: u64,
    cap_ms: u64,
    jitter_ratio: f64,
    seed: u64,
) -> (u64, u64) {
    let cap = cap_ms.max(initial_ms);
    let base = if prev_delay_ms == 0 {
        initial_ms.min(cap)
    } else {
        ((prev_delay_ms as f64) * 1.5).min(cap as f64).floor() as u64
    };
    let ratio = jitter_ratio.clamp(0.0, 0.5);
    let delay = if ratio > 0.0 && base > 0 {
        let delta = (jitter_unit(seed) * 2.0 - 1.0) * ratio;
        ((base as f64) * (1.0 + delta)).max(0.0).round() as u64
    } else {
        base
    };
    (delay, base)
}

/// sliding-window crash-loop detector.
#[derive(Debug, Clone, Default)]
pub struct CrashLoopTracker {
    timestamps_ms: VecDeque<i64>,
}

impl CrashLoopTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// record a crash at `now_ms`, returning `true` if threshold is reached inside `window_secs`.
    pub fn record(&mut self, now_ms: i64, threshold: u32, window_secs: u64) -> bool {
        if threshold == 0 || window_secs == 0 {
            return false;
        }
        let cutoff = now_ms - (window_secs as i64).saturating_mul(1000);
        while let Some(&front) = self.timestamps_ms.front() {
            if front < cutoff {
                self.timestamps_ms.pop_front();
            } else {
                break;
            }
        }
        self.timestamps_ms.push_back(now_ms);
        self.timestamps_ms.len() >= threshold as usize
    }

    pub fn count_in_window(&self, now_ms: i64, window_secs: u64) -> usize {
        let cutoff = now_ms - (window_secs as i64).saturating_mul(1000);
        self.timestamps_ms.iter().filter(|&&t| t >= cutoff).count()
    }

    pub fn clear(&mut self) {
        self.timestamps_ms.clear();
    }
}

/// pure restart evaluation fixing pm2's `created_at = null` bug and `#6178`.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_exit(
    policy: &RestartPolicy,
    was_stopping: bool,
    exit_code: Option<i32>,
    signal: Option<&str>,
    uptime_ms: u64,
    current_unstable_restarts: u32,
    prev_delay_ms: u64,
    crash_loop: bool,
    jitter_seed: u64,
) -> RestartDecision {
    let exit_desc = match (exit_code, signal) {
        (Some(code), None) => format!("exit code {code}"),
        (_, Some(sig)) => format!("signal {sig}"),
        (None, None) => "unknown exit".to_string(),
    };

    if was_stopping {
        return RestartDecision::Stop {
            reason: format!("manual stop ({exit_desc})"),
        };
    }

    if !policy.autorestart {
        return RestartDecision::Stop {
            reason: format!("autorestart disabled ({exit_desc})"),
        };
    }

    if let Some(code) = exit_code {
        if policy.stop_exit_codes.contains(&code) {
            return RestartDecision::Stop {
                reason: format!("exit code {code} in stop_exit_codes"),
            };
        }
    }

    let is_unstable = uptime_ms < policy.min_uptime_ms;
    let next_unstable = if is_unstable {
        current_unstable_restarts.saturating_add(1)
    } else {
        0
    };

    if policy.max_restarts > 0 && next_unstable >= policy.max_restarts {
        return RestartDecision::Overlimit {
            reason: format!(
                "max restarts ({}) reached within min_uptime ({}ms) after {exit_desc}",
                policy.max_restarts, policy.min_uptime_ms
            ),
            crash_loop: true,
        };
    }

    // exponential backoff takes precedence over fixed restart_delay (matches pm2).
    let (delay_ms, next_prev) = if let Some(init_ms) = policy.exp_backoff_restart_delay_ms {
        let effective_prev = if uptime_ms >= policy.exp_backoff_reset_ms {
            0
        } else {
            prev_delay_ms
        };
        compute_backoff_delay(
            init_ms,
            effective_prev,
            policy.exp_backoff_cap_ms,
            policy.backoff_jitter,
            jitter_seed,
        )
    } else {
        (policy.restart_delay_ms, 0)
    };

    let reason = if crash_loop {
        format!("crash-loop detected ({exit_desc}, uptime {uptime_ms}ms), backing off {delay_ms}ms")
    } else if is_unstable {
        format!(
            "unstable exit ({exit_desc}, uptime {uptime_ms}ms < {}ms, {next_unstable}/{})",
            policy.min_uptime_ms, policy.max_restarts
        )
    } else {
        format!("unexpected exit ({exit_desc}, uptime {uptime_ms}ms)")
    };

    RestartDecision::Restart {
        delay_ms,
        next_prev_delay_ms: next_prev,
        unstable_restarts: next_unstable,
        crash_loop,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_late_ready_rejected_during_stop() {
        assert!(!is_valid_transition(
            ProcessStatus::Stopping,
            ProcessStatus::Online
        ));
        assert!(!is_valid_transition(
            ProcessStatus::Stopping,
            ProcessStatus::Launching
        ));
        assert!(is_valid_transition(
            ProcessStatus::Stopping,
            ProcessStatus::Stopped
        ));
        assert!(is_valid_transition(
            ProcessStatus::Launching,
            ProcessStatus::Online
        ));
    }

    #[test]
    fn test_exp_backoff_progression_and_cap() {
        let (d1, p1) = compute_backoff_delay(100, 0, 1000, 0.0, 1);
        assert_eq!((d1, p1), (100, 100));
        let (d2, p2) = compute_backoff_delay(100, p1, 1000, 0.0, 2);
        assert_eq!((d2, p2), (150, 150));
        let (d3, p3) = compute_backoff_delay(100, p2, 1000, 0.0, 3);
        assert_eq!((d3, p3), (225, 225));
        let (d4, _) = compute_backoff_delay(100, 900, 1000, 0.0, 4);
        assert_eq!(d4, 1000);
    }

    #[test]
    fn test_exp_backoff_jitter_bounds() {
        for seed in 0..50 {
            let (d, base) = compute_backoff_delay(1000, 0, 15_000, 0.25, seed);
            assert_eq!(base, 1000);
            assert!((750..=1250).contains(&d));
        }
    }

    #[test]
    fn test_stop_exit_codes_and_overlimit() {
        let policy = RestartPolicy {
            max_restarts: 3,
            min_uptime_ms: 1000,
            stop_exit_codes: vec![0, 42],
            ..Default::default()
        };
        assert!(matches!(
            evaluate_exit(&policy, false, Some(42), None, 100, 0, 0, false, 1),
            RestartDecision::Stop { .. }
        ));
        assert!(matches!(
            evaluate_exit(&policy, false, Some(1), None, 100, 2, 0, false, 1),
            RestartDecision::Overlimit { .. }
        ));
        assert!(matches!(
            evaluate_exit(&policy, false, Some(1), None, 5000, 2, 0, false, 1),
            RestartDecision::Restart {
                unstable_restarts: 0,
                ..
            }
        ));
    }

    #[test]
    fn test_crash_loop_tracker() {
        let mut t = CrashLoopTracker::new();
        assert!(!t.record(1000, 3, 10));
        assert!(!t.record(2000, 3, 10));
        assert!(t.record(3000, 3, 10));
        // outside window resets count
        assert!(!t.record(20_000, 3, 10));
        assert_eq!(t.count_in_window(20_000, 10), 1);
    }
}

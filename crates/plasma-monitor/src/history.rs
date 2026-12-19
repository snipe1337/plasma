use plasma_core::{HostMetrics, ProcessId, ProcessMetrics};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricSample {
    pub timestamp_ms: i64,
    pub cpu_percent: f32,
    pub memory_bytes: u64,
}

/// compact bounded circular history buffer for host and per-process metrics.
pub struct MetricsHistory {
    capacity: usize,
    host: VecDeque<MetricSample>,
    processes: HashMap<ProcessId, VecDeque<MetricSample>>,
}

impl MetricsHistory {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(10),
            host: VecDeque::with_capacity(capacity.max(10)),
            processes: HashMap::new(),
        }
    }

    pub fn push_host(&mut self, m: &HostMetrics) {
        if self.host.len() >= self.capacity {
            self.host.pop_front();
        }
        self.host.push_back(MetricSample {
            timestamp_ms: m.timestamp_ms,
            cpu_percent: m.cpu_percent,
            memory_bytes: m.ram_used_bytes,
        });
    }

    pub fn push_process(&mut self, pm_id: ProcessId, m: &ProcessMetrics) {
        let ring = self
            .processes
            .entry(pm_id)
            .or_insert_with(|| VecDeque::with_capacity(self.capacity));
        if ring.len() >= self.capacity {
            ring.pop_front();
        }
        ring.push_back(MetricSample {
            timestamp_ms: m.timestamp_ms,
            cpu_percent: m.cpu_percent,
            memory_bytes: m.memory_bytes,
        });
    }

    pub fn remove_process(&mut self, pm_id: ProcessId) {
        self.processes.remove(&pm_id);
    }

    pub fn host_samples(&self) -> Vec<MetricSample> {
        self.host.iter().cloned().collect()
    }

    pub fn process_samples(&self, pm_id: ProcessId) -> Vec<MetricSample> {
        self.processes
            .get(&pm_id)
            .map(|r| r.iter().cloned().collect())
            .unwrap_or_default()
    }
}

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use std::sync::Mutex;

use chrono::{SecondsFormat, Utc};
use serde::Serialize;

pub const STATLITE_SCHEMA: &str = "statlite-metrics/v1";
pub const STATLITE_INTEGRATION: &str = "axum";
pub const STATLITE_METRICS_PATH: &str = "/statlite/metrics";

#[derive(Debug, Clone, Serialize)]
pub struct StatLiteReport {
    pub schema: &'static str,
    pub integration: &'static str,
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub database_status: Option<&'static str>,
    pub started_at: String,
    pub metrics: StatLiteMetrics,
}

#[derive(Debug, Clone, Serialize)]
pub struct StatLiteMetrics {
    pub requests_total: u64,
    pub responses_404_total: u64,
    pub responses_4xx_total: u64,
    pub responses_5xx_total: u64,
    pub request_duration_seconds_total: f64,
    pub uptime_seconds: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process_cpu_usage: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_heap_used_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_cpu_usage: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_memory_used_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_memory_total_bytes: Option<u64>,
}

#[cfg(target_os = "linux")]
#[derive(Default)]
struct LinuxCpuState {
    prev_proc: Option<(Instant, u64)>,
    prev_host: Option<(u64, u64)>,
}

/// Collector for StatLite Metrics v1 (`GET /statlite/metrics`).
pub struct StatLiteCollector {
    started_instant: Instant,
    started_at: String,
    requests_total: AtomicU64,
    responses_404_total: AtomicU64,
    responses_4xx_total: AtomicU64,
    responses_5xx_total: AtomicU64,
    request_duration_nanos_total: AtomicU64,
    #[cfg(target_os = "linux")]
    clktck: Option<u64>,
    #[cfg(target_os = "linux")]
    cpu_state: Mutex<LinuxCpuState>,
}

impl Default for StatLiteCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl StatLiteCollector {
    pub fn new() -> Self {
        Self {
            started_instant: Instant::now(),
            started_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
            requests_total: AtomicU64::new(0),
            responses_404_total: AtomicU64::new(0),
            responses_4xx_total: AtomicU64::new(0),
            responses_5xx_total: AtomicU64::new(0),
            request_duration_nanos_total: AtomicU64::new(0),
            #[cfg(target_os = "linux")]
            clktck: read_linux_clktck(),
            #[cfg(target_os = "linux")]
            cpu_state: Mutex::new(LinuxCpuState::default()),
        }
    }

    pub fn observe(&self, status: u16, duration: Duration) {
        self.requests_total.fetch_add(1, Ordering::Relaxed);
        if status == 404 {
            self.responses_404_total.fetch_add(1, Ordering::Relaxed);
        }
        if (400..500).contains(&status) {
            self.responses_4xx_total.fetch_add(1, Ordering::Relaxed);
        }
        if (500..600).contains(&status) {
            self.responses_5xx_total.fetch_add(1, Ordering::Relaxed);
        }
        let nanos = u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
        self.request_duration_nanos_total
            .fetch_add(nanos, Ordering::Relaxed);
    }

    pub fn snapshot(&self, database_status: Option<&'static str>) -> StatLiteReport {
        #[cfg(target_os = "linux")]
        let (
            process_cpu_usage,
            runtime_heap_used_bytes,
            host_cpu_usage,
            host_memory_used_bytes,
            host_memory_total_bytes,
        ) = {
            let (mem_used, mem_total) = read_host_memory_bytes();
            (
                self.sample_process_cpu(),
                read_proc_self_rss_bytes(),
                self.sample_host_cpu(),
                mem_used,
                mem_total,
            )
        };

        #[cfg(not(target_os = "linux"))]
        let (
            process_cpu_usage,
            runtime_heap_used_bytes,
            host_cpu_usage,
            host_memory_used_bytes,
            host_memory_total_bytes,
        ) = (None, None, None, None, None);

        let duration_nanos = self.request_duration_nanos_total.load(Ordering::Relaxed);

        StatLiteReport {
            schema: STATLITE_SCHEMA,
            integration: STATLITE_INTEGRATION,
            status: "UP",
            database_status,
            started_at: self.started_at.clone(),
            metrics: StatLiteMetrics {
                requests_total: self.requests_total.load(Ordering::Relaxed),
                responses_404_total: self.responses_404_total.load(Ordering::Relaxed),
                responses_4xx_total: self.responses_4xx_total.load(Ordering::Relaxed),
                responses_5xx_total: self.responses_5xx_total.load(Ordering::Relaxed),
                request_duration_seconds_total: duration_nanos as f64 / 1_000_000_000.0,
                uptime_seconds: self.started_instant.elapsed().as_secs_f64(),
                process_cpu_usage,
                runtime_heap_used_bytes,
                host_cpu_usage,
                host_memory_used_bytes,
                host_memory_total_bytes,
            },
        }
    }

    #[cfg(target_os = "linux")]
    fn sample_process_cpu(&self) -> Option<f64> {
        let clktck = self.clktck?;
        let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
        let ticks = parse_proc_self_stat_ticks(&stat)?;
        let now = Instant::now();
        let mut guard = self.cpu_state.lock().ok()?;
        let prev = guard.prev_proc.replace((now, ticks))?;
        compute_process_cpu_usage(prev, (now, ticks), clktck)
    }

    #[cfg(target_os = "linux")]
    fn sample_host_cpu(&self) -> Option<f64> {
        let stat = std::fs::read_to_string("/proc/stat").ok()?;
        let sample = parse_proc_stat_cpu(&stat)?;
        let mut guard = self.cpu_state.lock().ok()?;
        let prev = guard.prev_host.replace(sample)?;
        compute_host_cpu_usage(prev, sample)
    }
}

pub fn is_statlite_scrape_path(path: &str) -> bool {
    path == STATLITE_METRICS_PATH
}

#[cfg(target_os = "linux")]
fn read_linux_clktck() -> Option<u64> {
    let bytes = std::fs::read("/proc/self/auxv").ok()?;
    parse_auxv_clktck(&bytes)
}

#[cfg(target_os = "linux")]
fn parse_auxv_clktck(bytes: &[u8]) -> Option<u64> {
    const AT_NULL: usize = 0;
    const AT_CLKTCK: usize = 17;
    let word = std::mem::size_of::<usize>();
    for chunk in bytes.chunks_exact(word * 2) {
        let key = usize::from_ne_bytes(chunk[..word].try_into().ok()?);
        let val = usize::from_ne_bytes(chunk[word..].try_into().ok()?);
        if key == AT_NULL {
            break;
        }
        if key == AT_CLKTCK && val > 0 {
            return u64::try_from(val).ok();
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn parse_proc_self_stat_ticks(content: &str) -> Option<u64> {
    let after_comm = content.rsplit_once(')')?.1;
    let mut fields = after_comm.split_whitespace();
    // 0-indexed fields after ')': 11 = utime, 12 = stime
    let utime: u64 = fields.nth(11)?.parse().ok()?;
    let stime: u64 = fields.next()?.parse().ok()?;
    Some(utime.saturating_add(stime))
}

#[cfg(target_os = "linux")]
fn compute_process_cpu_usage(
    prev: (Instant, u64),
    curr: (Instant, u64),
    clktck: u64,
) -> Option<f64> {
    if clktck == 0 {
        return None;
    }
    let dt_secs = curr.0.saturating_duration_since(prev.0).as_secs_f64();
    if dt_secs <= 0.0 {
        return None;
    }
    let delta_ticks = curr.1.saturating_sub(prev.1);
    let cores = (delta_ticks as f64 / clktck as f64) / dt_secs;
    cores.is_finite().then_some(cores.max(0.0))
}

#[cfg(target_os = "linux")]
fn parse_proc_kib_field(content: &str, key: &str) -> Option<u64> {
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix(key) {
            let mut parts = rest.split_whitespace();
            let val: u64 = parts.next()?.parse().ok()?;
            let unit = parts.next().unwrap_or("kB");
            let mult = match unit {
                "B" | "b" => 1,
                "mB" | "MB" | "MiB" => 1024 * 1024,
                _ => 1024,
            };
            return Some(val.saturating_mul(mult));
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn read_proc_self_rss_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    parse_proc_kib_field(&status, "VmRSS:")
}

#[cfg(target_os = "linux")]
fn parse_proc_stat_cpu(content: &str) -> Option<(u64, u64)> {
    for line in content.lines() {
        let mut parts = line.split_whitespace();
        if parts.next() != Some("cpu") {
            continue;
        }
        let mut fields = [0u64; 8];
        let mut count = 0usize;
        for part in parts.take(8) {
            fields[count] = part.parse::<u64>().ok()?;
            count += 1;
        }
        if count < 4 {
            return None;
        }
        let total = fields[..count]
            .iter()
            .copied()
            .fold(0u64, u64::saturating_add);
        let idle = fields[3].saturating_add(fields[4]);
        return Some((total, idle));
    }
    None
}

#[cfg(target_os = "linux")]
fn compute_host_cpu_usage(prev: (u64, u64), curr: (u64, u64)) -> Option<f64> {
    let delta_total = curr.0.saturating_sub(prev.0);
    if delta_total == 0 {
        return None;
    }
    let delta_idle = curr.1.saturating_sub(prev.1);
    let busy = delta_total.saturating_sub(delta_idle);
    let ratio = (busy as f64 / delta_total as f64).clamp(0.0, 1.0);
    ratio.is_finite().then_some(ratio)
}

#[cfg(target_os = "linux")]
fn parse_host_memory_bytes(content: &str) -> (Option<u64>, Option<u64>) {
    let total = parse_proc_kib_field(content, "MemTotal:");
    let avail = parse_proc_kib_field(content, "MemAvailable:");
    match (total, avail) {
        (Some(total), Some(avail)) => (Some(total.saturating_sub(avail)), Some(total)),
        _ => (None, None),
    }
}

#[cfg(target_os = "linux")]
fn read_host_memory_bytes() -> (Option<u64>, Option<u64>) {
    let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") else {
        return (None, None);
    };
    parse_host_memory_bytes(&meminfo)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collector_tracks_status_buckets_and_duration() {
        let collector = StatLiteCollector::default();
        collector.observe(200, Duration::from_millis(12));
        collector.observe(400, Duration::from_millis(5));
        collector.observe(404, Duration::from_millis(3));
        collector.observe(502, Duration::from_millis(20));

        let snap = collector.snapshot(Some("UP"));
        assert_eq!(snap.schema, "statlite-metrics/v1");
        assert_eq!(snap.integration, "axum");
        assert_eq!(snap.status, "UP");
        assert_eq!(snap.database_status, Some("UP"));
        assert!(chrono::DateTime::parse_from_rfc3339(&snap.started_at).is_ok());

        assert_eq!(snap.metrics.requests_total, 4);
        assert_eq!(snap.metrics.responses_404_total, 1);
        assert_eq!(snap.metrics.responses_4xx_total, 2);
        assert_eq!(snap.metrics.responses_5xx_total, 1);
        assert!((snap.metrics.request_duration_seconds_total - 0.04).abs() < 1e-6);
        assert!(snap.metrics.uptime_seconds >= 0.0);

        #[cfg(target_os = "linux")]
        {
            assert!(snap.metrics.process_cpu_usage.is_none());
            assert!(snap.metrics.host_cpu_usage.is_none());
            assert!(snap.metrics.runtime_heap_used_bytes.is_some_and(|v| v > 0));
            assert!(snap.metrics.host_memory_total_bytes.is_some_and(|v| v > 0));
            assert!(snap.metrics.host_memory_used_bytes <= snap.metrics.host_memory_total_bytes);
        }
    }

    #[test]
    fn scrape_path_matching() {
        assert!(is_statlite_scrape_path("/statlite/metrics"));
        assert!(!is_statlite_scrape_path("/metrics"));
        assert!(!is_statlite_scrape_path("/alexa/statlite/metrics"));
        assert!(!is_statlite_scrape_path("/statlite/metrics/extra"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_proc_parsers_handle_valid_and_edge_cases() {
        // auxv AT_CLKTCK
        let mut auxv = Vec::new();
        for (k, v) in [(3usize, 4096usize), (17usize, 100usize), (0usize, 0usize)] {
            auxv.extend_from_slice(&k.to_ne_bytes());
            auxv.extend_from_slice(&v.to_ne_bytes());
        }
        assert_eq!(parse_auxv_clktck(&auxv), Some(100));
        assert_eq!(parse_auxv_clktck(&[]), None);

        // /proc/self/stat with spaces and parens inside comm
        let stat_line = "4242 (rj (home) srv) R 1 2 3 4 5 6 7 8 9 10 120 30 0 0 20 0 1 0 999";
        assert_eq!(parse_proc_self_stat_ticks(stat_line), Some(150));
        assert_eq!(parse_proc_self_stat_ticks("malformed"), None);

        // process CPU delta
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_secs(2);
        let usage = compute_process_cpu_usage((t0, 100), (t1, 200), 100).unwrap();
        assert!((usage - 0.5).abs() < 1e-6);
        assert!(compute_process_cpu_usage((t0, 100), (t0, 200), 100).is_none());
        assert!(compute_process_cpu_usage((t0, 100), (t1, 200), 0).is_none());

        // /proc/self/status VmRSS and units
        assert_eq!(
            parse_proc_kib_field("Name:\tsrv\nVmRSS:\t  2048 kB\n", "VmRSS:"),
            Some(2048 * 1024)
        );
        assert_eq!(parse_proc_kib_field("Size: 10 B\n", "Size:"), Some(10));
        assert_eq!(
            parse_proc_kib_field("Size: 2 MB\n", "Size:"),
            Some(2 * 1024 * 1024)
        );
        assert_eq!(parse_proc_kib_field("Other: 1 kB\n", "VmRSS:"), None);

        // /proc/stat host CPU
        let proc_stat = "cpu  100 10 40 800 50 0 0 0 0 0\ncpu0 50 5 20 400 25 0 0 0 0 0\n";
        assert_eq!(parse_proc_stat_cpu(proc_stat), Some((1000, 850)));
        assert_eq!(parse_proc_stat_cpu("cpu 1 2 3\n"), None);
        assert_eq!(parse_proc_stat_cpu("intr 1 2 3\n"), None);

        let host_usage = compute_host_cpu_usage((1000, 850), (1200, 950)).unwrap();
        assert!((host_usage - 0.5).abs() < 1e-6);
        assert!(compute_host_cpu_usage((1000, 850), (1000, 850)).is_none());

        // /proc/meminfo
        let meminfo = "MemTotal:       1000 kB\nMemFree:        200 kB\nMemAvailable:    400 kB\n";
        assert_eq!(
            parse_host_memory_bytes(meminfo),
            (Some(600 * 1024), Some(1000 * 1024))
        );
        // Saturating guard when MemAvailable > MemTotal
        let weird_mem = "MemTotal:       500 kB\nMemAvailable:    700 kB\n";
        assert_eq!(
            parse_host_memory_bytes(weird_mem),
            (Some(0), Some(500 * 1024))
        );
        assert_eq!(parse_host_memory_bytes("MemTotal: 500 kB\n"), (None, None));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_second_scrape_populates_process_cpu_usage() {
        let collector = StatLiteCollector::new();
        let first = collector.snapshot(None);
        assert!(first.metrics.process_cpu_usage.is_none());
        assert!(first.database_status.is_none());

        std::thread::sleep(Duration::from_millis(20));
        let second = collector.snapshot(Some("DOWN"));
        assert_eq!(second.database_status, Some("DOWN"));
        assert!(second
            .metrics
            .process_cpu_usage
            .is_some_and(|v| v >= 0.0 && v.is_finite()));
        if let Some(host_cpu) = second.metrics.host_cpu_usage {
            assert!((0.0..=1.0).contains(&host_cpu));
        }
    }
}

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::statlite::{StatLiteCollector, StatLiteReport};

const LATENCY_BUCKETS_MS: &[f64] = &[5.0, 25.0, 100.0, 250.0, 1000.0, 3000.0, 8000.0];

type LatencyHistogramMap = BTreeMap<String, (Vec<u64>, f64, u64)>;

const KNOWN_ALEXA_LABELS: &[&str] = &[
    "LaunchRequest",
    "SessionEndedRequest",
    "PlayMusicIntent",
    "PlayQueueIntent",
    "QueueMusicIntent",
    "WhatsPlayingIntent",
    "SeekForwardIntent",
    "SeekBackwardIntent",
    "SeekToIntent",
    "SendLinkWhatsAppIntent",
    "PlayPlaylistIntent",
    "ShufflePlaylistIntent",
    "AddCurrentToPlaylistIntent",
    "AddSongToPlaylistIntent",
    "ListPlaylistsIntent",
    "AMAZON.PauseIntent",
    "AMAZON.ResumeIntent",
    "AMAZON.NextIntent",
    "AMAZON.PreviousIntent",
    "AMAZON.StartOverIntent",
    "AMAZON.RepeatIntent",
    "AMAZON.LoopOnIntent",
    "AMAZON.LoopOffIntent",
    "AMAZON.ShuffleOnIntent",
    "AMAZON.ShuffleOffIntent",
    "AMAZON.StopIntent",
    "AMAZON.CancelIntent",
    "AMAZON.HelpIntent",
    "AMAZON.FallbackIntent",
    "AudioPlayer.PlaybackStarted",
    "AudioPlayer.PlaybackStopped",
    "AudioPlayer.PlaybackNearlyFinished",
    "AudioPlayer.PlaybackFinished",
    "AudioPlayer.PlaybackFailed",
    "PlaybackController.PlayCommandIssued",
    "PlaybackController.PauseCommandIssued",
    "PlaybackController.NextCommandIssued",
    "PlaybackController.PreviousCommandIssued",
    "System.ExceptionEncountered",
];

fn escape_label(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            _ => out.push(ch),
        }
    }
    out
}

/// Low-cardinality Prometheus / OpenMetrics collector (RED + USE + domain counters).
pub struct Metrics {
    started_at: Instant,
    in_flight: AtomicI64,
    requests_total: Mutex<BTreeMap<(String, String, u16), u64>>,
    latency_buckets: Mutex<LatencyHistogramMap>,
    alexa_requests_total: Mutex<BTreeMap<String, u64>>,
    alexa_verification_failures: AtomicU64,
    stream_requests_total: AtomicU64,
    stream_errors_total: AtomicU64,
    stream_fallbacks_total: Mutex<BTreeMap<String, u64>>,
    statlite: StatLiteCollector,
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}

impl Metrics {
    pub fn new() -> Self {
        Self {
            started_at: Instant::now(),
            in_flight: AtomicI64::new(0),
            requests_total: Mutex::new(BTreeMap::new()),
            latency_buckets: Mutex::new(BTreeMap::new()),
            alexa_requests_total: Mutex::new(BTreeMap::new()),
            alexa_verification_failures: AtomicU64::new(0),
            stream_requests_total: AtomicU64::new(0),
            stream_errors_total: AtomicU64::new(0),
            stream_fallbacks_total: Mutex::new(BTreeMap::new()),
            statlite: StatLiteCollector::new(),
        }
    }

    pub fn inc_in_flight(&self) {
        self.in_flight.fetch_add(1, Ordering::Relaxed);
    }

    pub fn dec_in_flight(&self) {
        self.in_flight.fetch_sub(1, Ordering::Relaxed);
    }

    pub fn observe_http(&self, method: &str, route: &str, status: u16, duration_ms: f64) {
        if let Ok(mut map) = self.requests_total.lock() {
            *map.entry((method.to_string(), route.to_string(), status))
                .or_insert(0) += 1;
        }
        if let Ok(mut hist) = self.latency_buckets.lock() {
            let entry = hist
                .entry(route.to_string())
                .or_insert_with(|| (vec![0; LATENCY_BUCKETS_MS.len()], 0.0, 0));
            for (idx, bound) in LATENCY_BUCKETS_MS.iter().enumerate() {
                if duration_ms <= *bound {
                    entry.0[idx] += 1;
                }
            }
            entry.1 += duration_ms;
            entry.2 += 1;
        }
    }

    pub fn inc_alexa_request(&self, request_label: &str) {
        let bounded = if KNOWN_ALEXA_LABELS.contains(&request_label) {
            request_label
        } else {
            "other"
        };
        if let Ok(mut map) = self.alexa_requests_total.lock() {
            *map.entry(bounded.to_string()).or_insert(0) += 1;
        }
    }

    pub fn inc_alexa_verification_failure(&self) {
        self.alexa_verification_failures
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_stream_request(&self) {
        self.stream_requests_total.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_stream_error(&self) {
        self.stream_errors_total.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_stream_fallback(&self, reason: &str) {
        if let Ok(mut map) = self.stream_fallbacks_total.lock() {
            *map.entry(reason.to_string()).or_insert(0) += 1;
        }
    }

    pub fn observe_statlite(&self, status: u16, duration: Duration) {
        self.statlite.observe(status, duration);
    }

    pub fn statlite_snapshot(&self, database_status: Option<&'static str>) -> StatLiteReport {
        self.statlite.snapshot(database_status)
    }

    pub fn render_prometheus(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "# HELP rj_home_uptime_seconds Process uptime in seconds."
        );
        let _ = writeln!(out, "# TYPE rj_home_uptime_seconds gauge");
        let _ = writeln!(
            out,
            "rj_home_uptime_seconds {:.3}",
            self.started_at.elapsed().as_secs_f64()
        );

        let _ = writeln!(
            out,
            "# HELP rj_home_http_requests_in_flight Current in-flight HTTP requests."
        );
        let _ = writeln!(out, "# TYPE rj_home_http_requests_in_flight gauge");
        let _ = writeln!(
            out,
            "rj_home_http_requests_in_flight {}",
            self.in_flight.load(Ordering::Relaxed)
        );

        let _ = writeln!(
            out,
            "# HELP rj_home_http_requests_total Total HTTP requests by method, route, status."
        );
        let _ = writeln!(out, "# TYPE rj_home_http_requests_total counter");
        if let Ok(map) = self.requests_total.lock() {
            for ((method, route, status), count) in map.iter() {
                let m = escape_label(method);
                let r = escape_label(route);
                let _ = writeln!(
                    out,
                    "rj_home_http_requests_total{{method=\"{m}\",route=\"{r}\",status=\"{status}\"}} {count}"
                );
            }
        }

        let _ = writeln!(out, "# HELP rj_home_http_request_duration_ms HTTP request duration histogram in milliseconds.");
        let _ = writeln!(out, "# TYPE rj_home_http_request_duration_ms histogram");
        if let Ok(hist) = self.latency_buckets.lock() {
            for (route, (buckets, sum, count)) in hist.iter() {
                let r = escape_label(route);
                for (idx, bound) in LATENCY_BUCKETS_MS.iter().enumerate() {
                    let _ = writeln!(
                        out,
                        "rj_home_http_request_duration_ms_bucket{{route=\"{r}\",le=\"{bound}\"}} {}",
                        buckets[idx]
                    );
                }
                let _ = writeln!(
                    out,
                    "rj_home_http_request_duration_ms_bucket{{route=\"{r}\",le=\"+Inf\"}} {count}"
                );
                let _ = writeln!(
                    out,
                    "rj_home_http_request_duration_ms_sum{{route=\"{r}\"}} {sum:.3}"
                );
                let _ = writeln!(
                    out,
                    "rj_home_http_request_duration_ms_count{{route=\"{r}\"}} {count}"
                );
            }
        }

        let _ = writeln!(
            out,
            "# HELP rj_home_alexa_requests_total Alexa skill requests by intent/type."
        );
        let _ = writeln!(out, "# TYPE rj_home_alexa_requests_total counter");
        if let Ok(map) = self.alexa_requests_total.lock() {
            for (label, count) in map.iter() {
                let l = escape_label(label);
                let _ = writeln!(out, "rj_home_alexa_requests_total{{kind=\"{l}\"}} {count}");
            }
        }

        let _ = writeln!(
            out,
            "# HELP rj_home_alexa_verification_failures_total Failed Alexa request verifications."
        );
        let _ = writeln!(
            out,
            "# TYPE rj_home_alexa_verification_failures_total counter"
        );
        let _ = writeln!(
            out,
            "rj_home_alexa_verification_failures_total {}",
            self.alexa_verification_failures.load(Ordering::Relaxed)
        );

        let _ = writeln!(
            out,
            "# HELP rj_home_stream_requests_total Total audio stream proxy requests."
        );
        let _ = writeln!(out, "# TYPE rj_home_stream_requests_total counter");
        let _ = writeln!(
            out,
            "rj_home_stream_requests_total {}",
            self.stream_requests_total.load(Ordering::Relaxed)
        );

        let _ = writeln!(
            out,
            "# HELP rj_home_stream_errors_total Failed audio stream proxy requests."
        );
        let _ = writeln!(out, "# TYPE rj_home_stream_errors_total counter");
        let _ = writeln!(
            out,
            "rj_home_stream_errors_total {}",
            self.stream_errors_total.load(Ordering::Relaxed)
        );

        let _ = writeln!(
            out,
            "# HELP rj_home_stream_fallbacks_total Audio stream fallback invocations by reason."
        );
        let _ = writeln!(out, "# TYPE rj_home_stream_fallbacks_total counter");
        if let Ok(map) = self.stream_fallbacks_total.lock() {
            for (reason, count) in map.iter() {
                let r = escape_label(reason);
                let _ = writeln!(
                    out,
                    "rj_home_stream_fallbacks_total{{reason=\"{r}\"}} {count}"
                );
            }
        }

        out
    }
}

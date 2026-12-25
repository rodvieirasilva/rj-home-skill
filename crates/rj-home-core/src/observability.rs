use tracing_subscriber::EnvFilter;

use crate::config::LogFormat;

/// Stable MDC field key constants used across server & CLI logging.
pub mod mdc {
    pub const REQUEST_ID: &str = "request_id";
    pub const TRACE_ID: &str = "trace_id";
    pub const METHOD: &str = "method";
    pub const ROUTE: &str = "route";
    pub const STATUS: &str = "status";
    pub const DURATION_MS: &str = "duration_ms";
    pub const SCOPE_ID: &str = "scope_id";
    pub const RUN_ID: &str = "run_id";
    pub const COMMAND: &str = "command";
}

/// Initialize centralized structured tracing subscriber (writes to stderr).
pub fn init_logging(level: &str, format: LogFormat) {
    if level.eq_ignore_ascii_case("silent") {
        return;
    }

    let filter = EnvFilter::try_new(format!(
        "rj_home_core={level},rj_home_server={level},rj_home={level},tower_http=warn,warn"
    ))
    .unwrap_or_else(|_| EnvFilter::new("info"));

    match format {
        LogFormat::Json => {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_writer(std::io::stderr)
                .json()
                .flatten_event(true)
                .with_current_span(true)
                .try_init();
        }
        LogFormat::Pretty => {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_writer(std::io::stderr)
                .compact()
                .try_init();
        }
    }
}

/// Redact sensitive tokens or secrets before logging.
pub fn redact_secret(input: &str) -> String {
    if input.len() <= 8 {
        return "[REDACTED]".to_string();
    }
    format!("{}...[REDACTED]", &input[..4])
}

/// Scrub query strings (which may carry signed tokens or YouTube sigs) from URLs for safe logging.
pub fn scrub_url(raw: &str) -> String {
    match url::Url::parse(raw) {
        Ok(mut parsed) => {
            if parsed.query().is_some() {
                parsed.set_query(Some("REDACTED"));
            }
            if parsed.path().starts_with("/alexa/stream/") {
                parsed.set_path("/alexa/stream/[REDACTED]");
            }
            parsed.to_string()
        }
        Err(_) => "[INVALID_URL]".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubs_secrets_and_stream_tokens() {
        assert_eq!(redact_secret("short"), "[REDACTED]");
        assert_eq!(redact_secret("super-secret-value"), "supe...[REDACTED]");
        assert_eq!(
            scrub_url("https://motog8power.bicolor-goanna.ts.net/alexa/stream/abc.def"),
            "https://motog8power.bicolor-goanna.ts.net/alexa/stream/[REDACTED]"
        );
        assert_eq!(
            scrub_url("https://rr2.googlevideo.com/videoplayback?sig=secret&expire=123"),
            "https://rr2.googlevideo.com/videoplayback?REDACTED"
        );
    }
}

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fmt::Write as _;
use std::sync::LazyLock;

use chrono::{SecondsFormat, Utc};
use regex::Regex;
use serde_json::{Map, Value};
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::fmt::format::{FormatEvent, FormatFields, JsonFields, Writer};
use tracing_subscriber::fmt::{FmtContext, FormattedFields};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::EnvFilter;

use crate::build_info::BuildInfo;
use crate::config::LogFormat;

/// Default service identity used when `OBSERVABILITY_SERVICE` is unset.
pub const DEFAULT_SERVICE_NAME: &str = "rj-home-server";
/// Default homelab environment used when `OBSERVABILITY_ENV` is unset.
pub const DEFAULT_ENV: &str = "homelab";
/// Default direct OTLP/HTTP logs endpoint (unused unless direct export is enabled).
pub const DEFAULT_OTLP_ENDPOINT: &str = "http://observe.home.arpa/api/default/v1/logs";
/// Default OpenObserve log stream (unused unless direct export is enabled).
pub const DEFAULT_STREAM: &str = "homelab_logs";
/// Replacement for sensitive values.
pub const REDACTED: &str = "[REDACTED]";
/// Maximum length of any string field in a JSON log line.
pub const MAX_FIELD_LENGTH: usize = 8192;
/// Maximum length of an inbound `X-Request-Id`.
pub const MAX_REQUEST_ID_LENGTH: usize = 128;

/// Stable MDC field key constants used across server & CLI logging.
pub mod mdc {
    pub const REQUEST_ID: &str = "request_id";
    pub const TRACE_ID: &str = "trace_id";
    pub const SPAN_ID: &str = "span_id";
    pub const METHOD: &str = "method";
    pub const ROUTE: &str = "route";
    pub const STATUS: &str = "status";
    pub const ENDPOINT: &str = "endpoint";
    pub const HTTP_METHOD: &str = "http_method";
    pub const HTTP_STATUS: &str = "http_status";
    pub const DURATION_MS: &str = "duration_ms";
    pub const SCOPE_ID: &str = "scope_id";
    pub const RUN_ID: &str = "run_id";
    pub const COMMAND: &str = "command";
}

/// Process identity attached to every JSON log line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogMetadata {
    pub service: String,
    pub env: String,
    pub host: String,
    pub version: String,
    pub git_sha: String,
    pub release_datetime: String,
}

impl LogMetadata {
    /// Build-time identity for `service` with documented homelab defaults.
    pub fn for_service(service: &str) -> Self {
        let build = BuildInfo::current(service);
        let version = if build.version.trim().is_empty() {
            "dev".to_string()
        } else {
            build.version
        };
        let git_sha = if build.git_sha.trim().is_empty() || build.git_sha == "none" {
            "unknown".to_string()
        } else {
            build.git_sha
        };
        let release_datetime = if build.build_timestamp_utc.trim().is_empty() {
            "unknown".to_string()
        } else {
            build.build_timestamp_utc
        };
        Self {
            service: service.to_string(),
            env: DEFAULT_ENV.to_string(),
            host: default_hostname(),
            version,
            git_sha,
            release_datetime,
        }
    }

    /// Build-time identity with `OBSERVABILITY_*` environment overrides.
    pub fn resolve(default_service: &str) -> Self {
        let mut metadata = Self::for_service(default_service);
        if let Some(service) = non_empty_env("OBSERVABILITY_SERVICE") {
            metadata.service = service;
        }
        if let Some(env) = non_empty_env("OBSERVABILITY_ENV") {
            metadata.env = env;
        }
        if let Some(host) = non_empty_env("OBSERVABILITY_HOST") {
            metadata.host = host;
        }
        if let Some(version) = non_empty_env("OBSERVABILITY_VERSION") {
            metadata.version = version;
        }
        if let Some(git_sha) = non_empty_env("OBSERVABILITY_GIT_SHA") {
            metadata.git_sha = git_sha;
        }
        if let Some(release_datetime) = non_empty_env("OBSERVABILITY_RELEASE_DATETIME") {
            metadata.release_datetime = release_datetime;
        }
        metadata
    }
}

fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Best-effort OS hostname without an extra dependency.
pub fn default_hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .or_else(|| non_empty_env("HOSTNAME"))
        .unwrap_or_else(|| "unknown".to_string())
}

/// Request-scoped context derived from headers, shared by the middleware span and logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestContext {
    pub request_id: String,
    pub trace_id: String,
    pub span_id: String,
}

impl RequestContext {
    /// Resolve the request context from `X-Request-Id` and W3C `traceparent` headers.
    pub fn from_headers(request_id: Option<&str>, traceparent: Option<&str>) -> Self {
        let normalized = normalize_request_id(request_id.unwrap_or_default());
        let request_id = if normalized.is_empty() {
            random_hex(8)
        } else {
            normalized
        };
        let (trace_id, span_id) = traceparent
            .and_then(parse_traceparent)
            .unwrap_or_else(|| (random_hex(16), random_hex(8)));
        Self {
            request_id,
            trace_id,
            span_id,
        }
    }
}

/// Normalize an inbound request id: trim, strip control chars, cap at 128 chars.
pub fn normalize_request_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(trimmed.len().min(MAX_REQUEST_ID_LENGTH));
    for ch in trimmed.chars() {
        if ch.is_control() {
            continue;
        }
        if out.len() + ch.len_utf8() > MAX_REQUEST_ID_LENGTH {
            break;
        }
        out.push(ch);
    }
    out
}

/// Parse a W3C `traceparent` (`version-trace_id-span_id-flags`) into `(trace_id, span_id)`.
pub fn parse_traceparent(header: &str) -> Option<(String, String)> {
    let cleaned = header.trim().to_ascii_lowercase();
    let parts: Vec<&str> = cleaned.split('-').collect();
    if parts.len() != 4 {
        return None;
    }
    if parts[0].len() != 2 || parts[1].len() != 32 || parts[2].len() != 16 || parts[3].len() != 2 {
        return None;
    }
    if !parts
        .iter()
        .all(|part| part.chars().all(|ch| ch.is_ascii_hexdigit()))
    {
        return None;
    }
    if parts[1].chars().all(|ch| ch == '0') || parts[2].chars().all(|ch| ch == '0') {
        return None;
    }
    Some((parts[1].to_string(), parts[2].to_string()))
}

/// Generate `bytes` random bytes rendered as lowercase hex.
pub fn random_hex(bytes: usize) -> String {
    use rand::RngCore as _;
    let count = if bytes == 0 { 8 } else { bytes };
    let mut buf = vec![0_u8; count];
    rand::thread_rng().fill_bytes(&mut buf);
    let mut out = String::with_capacity(count * 2);
    for byte in buf {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Initialize centralized structured tracing subscriber (writes to stderr).
pub fn init_logging(level: &str, format: LogFormat, metadata: &LogMetadata, mdc_fields: &str) {
    if level.eq_ignore_ascii_case("silent") {
        return;
    }

    let rust_log = std::env::var("RUST_LOG").ok();
    let filter = build_filter(level, rust_log.as_deref());

    match format {
        LogFormat::Json => {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_writer(std::io::stderr)
                .fmt_fields(JsonFields::new())
                .event_format(JsonEventFormatter::new(metadata.clone(), mdc_fields))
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

fn build_filter(level: &str, rust_log: Option<&str>) -> EnvFilter {
    if let Some(raw) = rust_log.map(str::trim).filter(|raw| !raw.is_empty()) {
        if let Ok(filter) = EnvFilter::try_new(raw) {
            return filter;
        }
    }
    EnvFilter::try_new(format!(
        "rj_home_core={level},rj_home_server={level},rj_home={level},tower_http=warn,warn"
    ))
    .unwrap_or_else(|_| EnvFilter::new("info"))
}

struct JsonEventFormatter {
    metadata: LogMetadata,
    mdc_filter: Option<HashSet<String>>,
}

impl JsonEventFormatter {
    fn new(metadata: LogMetadata, mdc_fields: &str) -> Self {
        Self {
            metadata,
            mdc_filter: parse_mdc_filter(mdc_fields),
        }
    }
}

fn parse_mdc_filter(raw: &str) -> Option<HashSet<String>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("all") {
        return None;
    }
    let allowed: HashSet<String> = trimmed
        .split(',')
        .map(|field| field.trim().to_ascii_lowercase())
        .filter(|field| !field.is_empty())
        .collect();
    if allowed.is_empty() || allowed.contains("all") {
        None
    } else {
        Some(allowed)
    }
}

fn is_mdc_key(key: &str) -> bool {
    matches!(
        key,
        "request_id"
            | "trace_id"
            | "span_id"
            | "session_id"
            | "user_id"
            | "tenant_id"
            | "method"
            | "route"
            | "status"
            | "endpoint"
            | "http_method"
            | "http_status"
            | "http_route"
            | "duration_ms"
            | "remote_ip"
            | "scope_id"
            | "run_id"
            | "command"
            | "error"
            | "retry_in"
    )
}

fn should_keep(mdc_filter: Option<&HashSet<String>>, key: &str) -> bool {
    match mdc_filter {
        Some(allowed) if is_mdc_key(key) => allowed.contains(&key.to_ascii_lowercase()),
        _ => true,
    }
}

impl<S, N> FormatEvent<S, N> for JsonEventFormatter
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let mut map = Map::new();
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Micros, true);
        map.insert("timestamp".to_string(), Value::String(now.clone()));
        map.insert("observed_timestamp".to_string(), Value::String(now));

        let level = event.metadata().level();
        let level_name = level.as_str().to_ascii_lowercase();
        map.insert("level".to_string(), Value::String(level_name.clone()));
        map.insert("severity_text".to_string(), Value::String(level_name));
        map.insert(
            "severity_number".to_string(),
            Value::from(severity_number(*level)),
        );
        map.insert(
            "logger".to_string(),
            Value::String(event.metadata().target().to_string()),
        );
        map.insert(
            "service".to_string(),
            Value::String(self.metadata.service.clone()),
        );
        map.insert("env".to_string(), Value::String(self.metadata.env.clone()));
        map.insert(
            "host".to_string(),
            Value::String(self.metadata.host.clone()),
        );
        map.insert(
            "version".to_string(),
            Value::String(self.metadata.version.clone()),
        );
        map.insert(
            "git_sha".to_string(),
            Value::String(self.metadata.git_sha.clone()),
        );
        map.insert(
            "release_datetime".to_string(),
            Value::String(self.metadata.release_datetime.clone()),
        );

        if let Some(scope) = ctx.event_scope() {
            for span in scope.from_root() {
                let ext = span.extensions();
                if let Some(fields) = ext.get::<FormattedFields<N>>() {
                    if let Ok(Value::Object(obj)) =
                        serde_json::from_str::<Value>(fields.fields.as_str())
                    {
                        for (key, value) in obj {
                            insert_value(&mut map, &key, value, self.mdc_filter.as_ref());
                        }
                    }
                }
            }
        }

        let mut visitor = LogFieldVisitor {
            map: &mut map,
            mdc_filter: self.mdc_filter.as_ref(),
        };
        event.record(&mut visitor);

        map.entry("message".to_string())
            .or_insert_with(|| Value::String(String::new()));

        let line = serde_json::to_string(&Value::Object(map)).map_err(|_| fmt::Error)?;
        writeln!(writer, "{line}")
    }
}

fn severity_number(level: Level) -> u8 {
    match level {
        Level::TRACE => 1,
        Level::DEBUG => 5,
        Level::INFO => 9,
        Level::WARN => 13,
        Level::ERROR => 17,
    }
}

fn insert_value(
    map: &mut Map<String, Value>,
    key: &str,
    value: Value,
    mdc_filter: Option<&HashSet<String>>,
) {
    if !should_keep(mdc_filter, key) {
        return;
    }
    if is_sensitive_key(key) {
        map.insert(key.to_string(), Value::String(REDACTED.to_string()));
        return;
    }
    map.insert(key.to_string(), sanitize_value(value));
}

fn sanitize_value(value: Value) -> Value {
    match value {
        Value::String(text) => Value::String(sanitize_string(&text)),
        Value::Array(items) => Value::Array(items.into_iter().map(sanitize_value).collect()),
        Value::Object(obj) => Value::Object(
            obj.into_iter()
                .map(|(key, value)| {
                    let sanitized = if is_sensitive_key(&key) {
                        Value::String(REDACTED.to_string())
                    } else {
                        sanitize_value(value)
                    };
                    (key, sanitized)
                })
                .collect(),
        ),
        other => other,
    }
}

struct LogFieldVisitor<'a> {
    map: &'a mut Map<String, Value>,
    mdc_filter: Option<&'a HashSet<String>>,
}

impl LogFieldVisitor<'_> {
    fn insert_string(&mut self, field: &Field, raw: &str) {
        let key = field.name();
        if !should_keep(self.mdc_filter, key) {
            return;
        }
        let value = if is_sensitive_key(key) {
            REDACTED.to_string()
        } else {
            sanitize_string(raw)
        };
        self.map.insert(key.to_string(), Value::String(value));
    }
}

impl Visit for LogFieldVisitor<'_> {
    fn record_f64(&mut self, field: &Field, value: f64) {
        if should_keep(self.mdc_filter, field.name()) {
            self.map
                .insert(field.name().to_string(), Value::from(value));
        }
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        if should_keep(self.mdc_filter, field.name()) {
            self.map
                .insert(field.name().to_string(), Value::from(value));
        }
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        if should_keep(self.mdc_filter, field.name()) {
            self.map
                .insert(field.name().to_string(), Value::from(value));
        }
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        if should_keep(self.mdc_filter, field.name()) {
            self.map
                .insert(field.name().to_string(), Value::from(value));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.insert_string(field, value);
    }

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        self.insert_string(field, &value.to_string());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.insert_string(field, &format!("{value:?}"));
    }
}

/// Determine the concrete error type name at a call site.
pub fn exception_type_of<T: ?Sized>(value: &T) -> &'static str {
    std::any::type_name_of_val(value).trim_start_matches('&')
}

/// Format and sanitize an error's Display message.
pub fn exception_message_of<T: std::error::Error + ?Sized>(err: &T) -> String {
    sanitize_string(&err.to_string())
}

/// Capture the current Rust backtrace as a single, sanitized line.
pub fn capture_stacktrace() -> String {
    sanitize_string(&std::backtrace::Backtrace::force_capture().to_string())
}

/// Log one error record with stable `exception.*` attributes plus extra fields.
///
/// Usage: `log_exception!(error, err, request_id = %request_id, "operation failed");`
/// or `log_exception!(warn, err, ...)` for handled errors.
#[macro_export]
macro_rules! log_exception {
    (error, $err:expr, $($args:tt)+) => {{
        let __rj_err = &$err;
        let __rj_type = $crate::observability::exception_type_of(__rj_err);
        let __rj_message = $crate::observability::exception_message_of(__rj_err);
        let __rj_stacktrace = $crate::observability::capture_stacktrace();
        ::tracing::error!(
            event_name = "exception",
            exception.type = %__rj_type,
            exception.message = %__rj_message,
            exception.stacktrace = %__rj_stacktrace,
            $($args)+
        );
    }};
    (warn, $err:expr, $($args:tt)+) => {{
        let __rj_err = &$err;
        let __rj_type = $crate::observability::exception_type_of(__rj_err);
        let __rj_message = $crate::observability::exception_message_of(__rj_err);
        let __rj_stacktrace = $crate::observability::capture_stacktrace();
        ::tracing::warn!(
            event_name = "exception",
            exception.type = %__rj_type,
            exception.message = %__rj_message,
            exception.stacktrace = %__rj_stacktrace,
            $($args)+
        );
    }};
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

fn is_sensitive_key(key: &str) -> bool {
    let lowered = key.trim().to_ascii_lowercase();
    [
        "password",
        "passwd",
        "secret",
        "token",
        "authorization",
        "cookie",
        "api_key",
        "apikey",
        "private_key",
        "credential",
        "session",
    ]
    .iter()
    .any(|part| lowered.contains(part))
}

static RE_PEM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----")
        .expect("valid PEM redaction regex")
});
static RE_USERINFO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)([a-z][a-z0-9+.-]*://)([^/@\s]+)@").expect("valid userinfo regex")
});
static RE_QUERY_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)([?&](?:access_token|refresh_token|id_token|token|password|passwd|secret|api_key|apikey|key|auth|authorization|session|sig|signature)=)[^&#\s]*")
        .expect("valid query-secret regex")
});
static RE_COOKIE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(set-cookie|cookie|authorization)\s*:\s*[^\r\n]+")
        .expect("valid cookie regex")
});
static RE_AUTH_SCHEME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(bearer|basic)\s+[A-Za-z0-9._~+/=-]+").expect("valid auth-scheme regex")
});
static RE_GITHUB_TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:gh[pousr]_[A-Za-z0-9_]{10,}|github_pat_[A-Za-z0-9_]{10,})\b")
        .expect("valid github-token regex")
});
static RE_KV_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(["']?(?:password|passwd|secret|token|api_key|apikey)["']?\s*[=:]\s*)("[^"]*"|'[^']*'|[^\s,;&}]+)"#)
        .expect("valid kv-secret regex")
});

/// Centrally mask credentials in a free-form log string.
pub fn redact_string(input: &str) -> String {
    if input.is_empty() {
        return String::new();
    }
    let mut out = RE_PEM.replace_all(input, REDACTED).into_owned();
    out = RE_USERINFO
        .replace_all(&out, "${1}[REDACTED]@")
        .into_owned();
    out = RE_QUERY_SECRET
        .replace_all(&out, "${1}[REDACTED]")
        .into_owned();
    out = RE_AUTH_SCHEME
        .replace_all(&out, "${1} [REDACTED]")
        .into_owned();
    out = RE_COOKIE.replace_all(&out, "${1}: [REDACTED]").into_owned();
    out = RE_GITHUB_TOKEN.replace_all(&out, REDACTED).into_owned();
    RE_KV_SECRET
        .replace_all(&out, "${1}[REDACTED]")
        .into_owned()
}

/// Redact, escape CR/LF and cap length so one event is always one line.
pub fn sanitize_string(input: &str) -> String {
    let mut out = redact_string(input);
    out = out.replace('\r', "\\r").replace('\n', "\\n");
    if out.len() > MAX_FIELD_LENGTH {
        let mut cut = MAX_FIELD_LENGTH;
        while cut > 0 && !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
        out.push_str("…(truncated)");
    }
    out
}

/// Build a `LogMetadata` from environment overrides (used by the CLI).
pub fn resolve_metadata_from_env(default_service: &str) -> LogMetadata {
    LogMetadata::resolve(default_service)
}

/// Convenience map of the resource fields for tests and startup diagnostics.
pub fn resource_fields(metadata: &LogMetadata) -> HashMap<String, String> {
    HashMap::from([
        ("service".to_string(), metadata.service.clone()),
        ("env".to_string(), metadata.env.clone()),
        ("host".to_string(), metadata.host.clone()),
        ("version".to_string(), metadata.version.clone()),
        ("git_sha".to_string(), metadata.git_sha.clone()),
        (
            "release_datetime".to_string(),
            metadata.release_datetime.clone(),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tracing_subscriber::fmt::MakeWriter;

    use super::*;

    #[derive(Clone)]
    struct BufferWriter(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for BufferWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for BufferWriter {
        type Writer = BufferWriter;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    fn fixed_metadata() -> LogMetadata {
        LogMetadata {
            service: "rj-home-server".into(),
            env: "homelab".into(),
            host: "asus".into(),
            version: "1.2.3".into(),
            git_sha: "abc1234".into(),
            release_datetime: "2027-01-01T00:00:00Z".into(),
        }
    }

    fn capture_logs(metadata: &LogMetadata, mdc_fields: &str, run: impl FnOnce()) -> Vec<Value> {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let writer = BufferWriter(buffer.clone());
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(Level::TRACE)
            .with_writer(writer)
            .fmt_fields(JsonFields::new())
            .event_format(JsonEventFormatter::new(metadata.clone(), mdc_fields))
            .finish();
        tracing::subscriber::with_default(subscriber, run);
        let bytes = buffer.lock().unwrap().clone();
        let text = String::from_utf8(bytes).expect("utf-8 log output");
        text.lines()
            .map(|line| serde_json::from_str::<Value>(line).expect("valid JSON line"))
            .collect()
    }

    #[test]
    fn metadata_defaults_and_build_values() {
        let metadata = LogMetadata::for_service("rj-home-server");
        assert_eq!(metadata.service, "rj-home-server");
        assert_eq!(metadata.env, "homelab");
        assert_ne!(metadata.host, "");
        assert_ne!(metadata.version, "");
        assert_ne!(metadata.git_sha, "");
        assert_ne!(metadata.release_datetime, "");

        let fields = resource_fields(&metadata);
        assert_eq!(
            fields.get("service").map(String::as_str),
            Some("rj-home-server")
        );
        assert_eq!(fields.get("env").map(String::as_str), Some("homelab"));
    }

    #[test]
    fn json_formatter_injects_resource_and_span_fields() {
        let metadata = fixed_metadata();
        let records = capture_logs(&metadata, "all", || {
            let span = tracing::info_span!(
                "http_request",
                request_id = %"req-1",
                trace_id = %"4bf92f3577b34da6a3ce929d0e0e4736",
                span_id = %"00f067aa0ba902b7",
                method = %"GET",
                route = %"/healthz"
            );
            let _guard = span.enter();
            tracing::info!(
                event_name = "http.request",
                endpoint = %"/healthz",
                http_method = %"GET",
                http_status = 200_u64,
                duration_ms = 1.25_f64,
                "hello"
            );
        });
        assert_eq!(records.len(), 1);
        let record = &records[0];
        for (key, expected) in [
            ("level", Value::String("info".into())),
            ("service", Value::String("rj-home-server".into())),
            ("env", Value::String("homelab".into())),
            ("host", Value::String("asus".into())),
            ("version", Value::String("1.2.3".into())),
            ("git_sha", Value::String("abc1234".into())),
            (
                "release_datetime",
                Value::String("2027-01-01T00:00:00Z".into()),
            ),
            ("message", Value::String("hello".into())),
            ("request_id", Value::String("req-1".into())),
            ("span_id", Value::String("00f067aa0ba902b7".into())),
            ("endpoint", Value::String("/healthz".into())),
            ("http_method", Value::String("GET".into())),
            ("http_status", Value::from(200_u64)),
            ("duration_ms", Value::from(1.25_f64)),
            ("event_name", Value::String("http.request".into())),
        ] {
            assert_eq!(record.get(key), Some(&expected), "field {key}");
        }
        let timestamp = record["timestamp"].as_str().unwrap();
        assert!(timestamp.ends_with('Z'));
        assert_eq!(record["severity_text"], Value::String("info".into()));
        assert_eq!(record["severity_number"], Value::from(9_u64));
    }

    #[test]
    fn redacts_sensitive_keys_and_free_form_values() {
        let metadata = fixed_metadata();
        let records = capture_logs(&metadata, "all", || {
            tracing::info!(
                password = "hunter2",
                token = "tok-abc",
                authorization = "Bearer abc.def",
                cookie = "sid=xyz",
                api_key = "key-123",
                nested = ?serde_json::json!({
                    "Authorization": "Bearer nested-secret",
                    "X-Safe": "ok"
                }),
                "login failed password=hunter2 url https://user:S3CR3T@example.com/x?token=S3CR3T&ok=1 ghp_abcdefghijklmnop"
            );
        });
        assert_eq!(records.len(), 1);
        let record = &records[0];
        for key in ["password", "token", "authorization", "cookie", "api_key"] {
            assert_eq!(record[key], Value::String(REDACTED.into()), "key {key}");
        }
        let message = record["message"].as_str().unwrap();
        assert!(!message.contains("hunter2"));
        assert!(!message.contains("S3CR3T"));
        assert!(!message.contains("ghp_abcdefghijklmnop"));
        assert!(message.contains(REDACTED));
        let nested = record["nested"].as_str().unwrap();
        assert!(!nested.contains("nested-secret"));
        assert!(nested.contains("X-Safe"));
    }

    #[test]
    fn redaction_patterns_cover_pem_headers_urls_and_tokens() {
        let secret = "S3CR3T-value";
        let pem = format!("-----BEGIN PRIVATE KEY-----\n{secret}\n-----END PRIVATE KEY-----");
        assert_eq!(redact_string(&pem), REDACTED);
        assert!(!redact_string(&format!("https://user:{secret}@example.com/x")).contains(secret));
        assert!(!redact_string(&format!("/x?token={secret}&ok=1")).contains(secret));
        assert!(!redact_string(&format!("Authorization: Bearer {secret}")).contains(secret));
        assert!(!redact_string(&format!("Cookie: sid={secret}")).contains(secret));
        let gh_secret = "abcdefghijklmnop";
        assert!(!redact_string(&format!("ghp_{gh_secret}")).contains(gh_secret));
        assert!(!redact_string(&format!("password={secret}")).contains(secret));
    }

    #[test]
    fn sanitize_escapes_newlines_and_truncates() {
        let long = "a".repeat(MAX_FIELD_LENGTH + 50);
        let sanitized = sanitize_string(&format!("line1\nline2\r\nline3 {long}"));
        assert!(!sanitized.contains('\n'));
        assert!(!sanitized.contains('\r'));
        assert!(sanitized.contains("\\n"));
        assert!(sanitized.ends_with("…(truncated)"));
        assert!(sanitized.len() <= MAX_FIELD_LENGTH + "…(truncated)".len());
    }

    #[test]
    fn exception_macro_emits_stable_fields() {
        let metadata = fixed_metadata();
        let err = crate::error::AppError::upstream("db failed password=S3CR3T-abc");
        let records = capture_logs(&metadata, "all", || {
            log_exception!(error, err, request_id = %"req-9");
        });
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(record["level"], Value::String("error".into()));
        assert_eq!(record["event_name"], Value::String("exception".into()));
        assert_eq!(record["request_id"], Value::String("req-9".into()));
        assert_eq!(
            record["exception.type"],
            Value::String("rj_home_core::error::AppError".into())
        );
        let message = record["exception.message"].as_str().unwrap();
        assert!(message.contains("db failed"));
        assert!(!message.contains("S3CR3T-abc"));
        let stacktrace = record["exception.stacktrace"].as_str().unwrap();
        assert_ne!(stacktrace, "");
        assert!(!stacktrace.contains('\n'));
    }

    #[test]
    fn warn_exception_macro_uses_warn_level() {
        let metadata = fixed_metadata();
        let err = crate::error::AppError::validation("bad input");
        let records = capture_logs(&metadata, "all", || {
            log_exception!(warn, err, "handled failure");
        });
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["level"], Value::String("warn".into()));
        assert_eq!(records[0]["event_name"], Value::String("exception".into()));
        assert_eq!(
            records[0]["message"],
            Value::String("handled failure".into())
        );
    }

    #[test]
    fn mdc_filter_can_hide_noisy_fields() {
        let metadata = fixed_metadata();
        let records = capture_logs(&metadata, "request_id", || {
            tracing::info!(
                request_id = %"req-1",
                trace_id = %"trace-1",
                span_id = %"span-1",
                endpoint = %"/healthz",
                "filtered"
            );
        });
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["request_id"], Value::String("req-1".into()));
        assert!(records[0].get("trace_id").is_none());
        assert!(records[0].get("span_id").is_none());
        assert!(records[0].get("endpoint").is_none());
        assert_eq!(
            records[0]["service"],
            Value::String("rj-home-server".into())
        );
    }

    #[test]
    fn request_id_normalization_strips_control_chars_and_caps_length() {
        assert_eq!(normalize_request_id("  ok-id  "), "ok-id");
        let dirty = normalize_request_id("bad\r\nid\u{0}");
        assert!(!dirty.contains('\r'));
        assert!(!dirty.contains('\n'));
        assert!(dirty.contains("bad"));
        let long = normalize_request_id(&"x".repeat(300));
        assert_eq!(long.len(), MAX_REQUEST_ID_LENGTH);
    }

    #[test]
    fn traceparent_parses_only_valid_headers() {
        let parsed = parse_traceparent("00-4BF92F3577B34DA6A3CE929D0E0E4736-00F067AA0BA902B7-01");
        assert_eq!(
            parsed,
            Some((
                "4bf92f3577b34da6a3ce929d0e0e4736".to_string(),
                "00f067aa0ba902b7".to_string()
            ))
        );
        for bad in [
            "",
            "garbage",
            "00-00000000000000000000000000000000-00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-0000000000000000-01",
        ] {
            assert_eq!(parse_traceparent(bad), None, "header {bad:?}");
        }
    }

    #[test]
    fn request_context_generates_ids_when_headers_are_absent() {
        let ctx = RequestContext::from_headers(None, None);
        assert_eq!(ctx.request_id.len(), 16);
        assert_eq!(ctx.trace_id.len(), 32);
        assert_eq!(ctx.span_id.len(), 16);

        let ctx2 = RequestContext::from_headers(
            Some("req-abc"),
            Some("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"),
        );
        assert_eq!(ctx2.request_id, "req-abc");
        assert_eq!(ctx2.trace_id, "4bf92f3577b34da6a3ce929d0e0e4736");
        assert_eq!(ctx2.span_id, "00f067aa0ba902b7");
    }

    #[test]
    fn filter_prefers_rust_log_when_valid() {
        let from_rust_log = build_filter("debug", Some("warn"));
        assert_eq!(from_rust_log.to_string(), "warn");
        let from_level = build_filter("debug", Some(""));
        assert!(from_level.to_string().contains("rj_home_server=debug"));
        assert!(from_level.to_string().contains("tower_http=warn"));
    }

    #[test]
    fn redacts_secrets_and_stream_tokens() {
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

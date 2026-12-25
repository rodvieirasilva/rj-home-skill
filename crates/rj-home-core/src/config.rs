use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use url::Url;

use crate::error::AppError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Pretty,
    Json,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub bind_addr: IpAddr,
    pub port: u16,
    pub public_base_url: String,
    pub alexa_skill_id: Option<String>,
    pub alexa_verify_requests: bool,
    pub alexa_timestamp_tolerance_secs: i64,
    pub stream_signing_secret: String,
    pub stream_token_ttl_secs: u64,
    pub database_path: PathBuf,
    pub yt_dlp_bin: String,
    pub ffmpeg_bin: String,
    pub yt_search_timeout: Duration,
    pub yt_resolve_timeout: Duration,
    pub yt_search_lang: String,
    pub yt_search_region: String,
    pub yt_search_candidates: usize,
    pub stream_upstream_timeout: Duration,
    pub stream_cache_ttl: Duration,
    pub stream_cache_max_entries: usize,
    pub default_locale: String,
    pub log_level: String,
    pub log_format: LogFormat,
    pub mdc_fields: String,
    pub shutdown_timeout: Duration,
    pub max_consecutive_failures: u32,
    pub autoplay_enabled: bool,
    pub autoplay_queue_size: usize,
}

impl Config {
    pub fn from_env() -> Result<Self, AppError> {
        let map: HashMap<String, String> = std::env::vars().collect();
        Self::from_map(&map)
    }

    pub fn from_map(env: &HashMap<String, String>) -> Result<Self, AppError> {
        let bind_addr_str = get_or(env, "BIND_ADDR", "0.0.0.0");
        let bind_addr: IpAddr = bind_addr_str
            .parse()
            .map_err(|_| AppError::config(format!("invalid BIND_ADDR: {bind_addr_str}")))?;

        let port = parse_u16(env, "PORT", 8787)?;
        let public_base_url = get_or(
            env,
            "PUBLIC_BASE_URL",
            "https://motog8power.bicolor-goanna.ts.net",
        )
        .trim_end_matches('/')
        .to_string();

        let parsed_url = Url::parse(&public_base_url)
            .map_err(|e| AppError::config(format!("invalid PUBLIC_BASE_URL: {e}")))?;
        if parsed_url.scheme() != "https" && parsed_url.scheme() != "http" {
            return Err(AppError::config(
                "PUBLIC_BASE_URL must use http or https scheme",
            ));
        }

        let alexa_verify_requests = parse_bool(env, "ALEXA_VERIFY_REQUESTS", true)?;
        let alexa_skill_id = env
            .get("ALEXA_SKILL_ID")
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());

        let alexa_timestamp_tolerance_secs = parse_i64(env, "ALEXA_TIMESTAMP_TOLERANCE_SECS", 150)?;
        if !(1..=150).contains(&alexa_timestamp_tolerance_secs) {
            return Err(AppError::config(
                "ALEXA_TIMESTAMP_TOLERANCE_SECS must be between 1 and 150",
            ));
        }

        let stream_signing_secret = env
            .get("STREAM_SIGNING_SECRET")
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| AppError::config("STREAM_SIGNING_SECRET must be set"))?;
        if stream_signing_secret.len() < 16 {
            return Err(AppError::config(
                "STREAM_SIGNING_SECRET must be at least 16 characters",
            ));
        }

        let stream_token_ttl_secs = parse_u64(env, "STREAM_TOKEN_TTL_SECS", 21_600)?;
        if stream_token_ttl_secs == 0 {
            return Err(AppError::config("STREAM_TOKEN_TTL_SECS must be > 0"));
        }

        let database_path = PathBuf::from(get_or(env, "DATABASE_PATH", "./data/rj-home.db"));
        let yt_dlp_bin = get_or(env, "YT_DLP_BIN", "yt-dlp");
        let ffmpeg_bin = get_or(env, "FFMPEG_BIN", "ffmpeg");
        let yt_search_timeout = Duration::from_secs(parse_u64(env, "YT_SEARCH_TIMEOUT_SECS", 7)?);
        let yt_resolve_timeout =
            Duration::from_secs(parse_u64(env, "YT_RESOLVE_TIMEOUT_SECS", 20)?);
        let yt_search_lang = get_or(env, "YT_SEARCH_LANG", "pt").to_lowercase();
        let yt_search_region = get_or(env, "YT_SEARCH_REGION", "BR").to_uppercase();
        let yt_search_candidates = usize::try_from(parse_u64(env, "YT_SEARCH_CANDIDATES", 5)?)
            .unwrap_or(5)
            .clamp(1, 10);
        let stream_upstream_timeout =
            Duration::from_secs(parse_u64(env, "STREAM_UPSTREAM_TIMEOUT_SECS", 30)?);
        let stream_cache_ttl = Duration::from_secs(parse_u64(env, "STREAM_CACHE_TTL_SECS", 1200)?);
        let stream_cache_max_entries =
            usize::try_from(parse_u64(env, "STREAM_CACHE_MAX_ENTRIES", 128)?).unwrap_or(128);

        let default_locale = get_or(env, "DEFAULT_LOCALE", "en-US");
        let log_level = get_or(env, "LOG_LEVEL", "info").to_lowercase();
        let valid_levels = ["silent", "error", "warn", "info", "debug", "trace"];
        if !valid_levels.contains(&log_level.as_str()) {
            return Err(AppError::config(format!("invalid LOG_LEVEL: {log_level}")));
        }

        let log_format = match get_or(env, "LOG_FORMAT", "pretty").to_lowercase().as_str() {
            "json" => LogFormat::Json,
            "pretty" => LogFormat::Pretty,
            other => {
                return Err(AppError::config(format!("invalid LOG_FORMAT: {other}")));
            }
        };

        let mdc_fields = get_or(env, "MDC_FIELDS", "all");
        let shutdown_timeout = Duration::from_secs(parse_u64(env, "SHUTDOWN_TIMEOUT_SECS", 10)?);
        let max_consecutive_failures =
            u32::try_from(parse_u64(env, "MAX_CONSECUTIVE_FAILURES", 3)?).unwrap_or(3);
        let autoplay_enabled = parse_bool(env, "AUTOPLAY_ENABLED", true)?;
        let autoplay_queue_size = usize::try_from(parse_u64(env, "AUTOPLAY_QUEUE_SIZE", 8)?)
            .unwrap_or(8)
            .clamp(1, 20);

        Ok(Self {
            bind_addr,
            port,
            public_base_url,
            alexa_skill_id,
            alexa_verify_requests,
            alexa_timestamp_tolerance_secs,
            stream_signing_secret,
            stream_token_ttl_secs,
            database_path,
            yt_dlp_bin,
            ffmpeg_bin,
            yt_search_timeout,
            yt_resolve_timeout,
            yt_search_lang,
            yt_search_region,
            yt_search_candidates,
            stream_upstream_timeout,
            stream_cache_ttl,
            stream_cache_max_entries,
            default_locale,
            log_level,
            log_format,
            mdc_fields,
            shutdown_timeout,
            max_consecutive_failures,
            autoplay_enabled,
            autoplay_queue_size,
        })
    }

    pub fn stream_url_for_token(&self, token: &str) -> String {
        format!("{}/alexa/stream/{token}", self.public_base_url)
    }
}

fn get_or(env: &HashMap<String, String>, key: &str, default: &str) -> String {
    env.get(key)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn parse_u16(env: &HashMap<String, String>, key: &str, default: u16) -> Result<u16, AppError> {
    match env.get(key).filter(|v| !v.trim().is_empty()) {
        Some(v) => v
            .trim()
            .parse()
            .map_err(|_| AppError::config(format!("invalid {key}: {v}"))),
        None => Ok(default),
    }
}

fn parse_u64(env: &HashMap<String, String>, key: &str, default: u64) -> Result<u64, AppError> {
    match env.get(key).filter(|v| !v.trim().is_empty()) {
        Some(v) => v
            .trim()
            .parse()
            .map_err(|_| AppError::config(format!("invalid {key}: {v}"))),
        None => Ok(default),
    }
}

fn parse_i64(env: &HashMap<String, String>, key: &str, default: i64) -> Result<i64, AppError> {
    match env.get(key).filter(|v| !v.trim().is_empty()) {
        Some(v) => v
            .trim()
            .parse()
            .map_err(|_| AppError::config(format!("invalid {key}: {v}"))),
        None => Ok(default),
    }
}

fn parse_bool(env: &HashMap<String, String>, key: &str, default: bool) -> Result<bool, AppError> {
    match env
        .get(key)
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
    {
        Some(v) if matches!(v.as_str(), "true" | "1" | "yes") => Ok(true),
        Some(v) if matches!(v.as_str(), "false" | "0" | "no") => Ok(false),
        Some(v) => Err(AppError::config(format!("invalid boolean {key}: {v}"))),
        None => Ok(default),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_env() -> HashMap<String, String> {
        HashMap::from([
            ("ALEXA_SKILL_ID".into(), "amzn1.ask.skill.test-123".into()),
            (
                "STREAM_SIGNING_SECRET".into(),
                "0123456789abcdef0123456789abcdef".into(),
            ),
        ])
    }

    #[test]
    fn parses_valid_config_with_defaults() {
        let cfg = Config::from_map(&base_env()).expect("valid config");
        assert_eq!(cfg.port, 8787);
        assert!(cfg.alexa_verify_requests);
        assert_eq!(
            cfg.stream_url_for_token("tok123"),
            "https://motog8power.bicolor-goanna.ts.net/alexa/stream/tok123"
        );
    }

    #[test]
    fn allows_boot_without_skill_id_so_verifier_fails_closed_at_request_time() {
        let mut env = base_env();
        env.remove("ALEXA_SKILL_ID");
        let cfg = Config::from_map(&env).expect("config allows fail-closed boot");
        assert!(cfg.alexa_verify_requests);
        assert!(cfg.alexa_skill_id.is_none());
    }

    #[test]
    fn rejects_short_signing_secret() {
        let mut env = base_env();
        env.insert("STREAM_SIGNING_SECRET".into(), "short".into());
        assert!(Config::from_map(&env).is_err());
    }

    #[test]
    fn rejects_out_of_range_timestamp_tolerance() {
        let mut env = base_env();
        env.insert("ALEXA_TIMESTAMP_TOLERANCE_SECS".into(), "300".into());
        assert!(Config::from_map(&env).is_err());
    }

    #[test]
    fn allows_dev_mode_without_skill_id() {
        let mut env = base_env();
        env.remove("ALEXA_SKILL_ID");
        env.insert("ALEXA_VERIFY_REQUESTS".into(), "false".into());
        env.insert("LOG_FORMAT".into(), "json".into());
        let cfg = Config::from_map(&env).expect("dev config valid");
        assert!(!cfg.alexa_verify_requests);
        assert_eq!(cfg.log_format, LogFormat::Json);
    }
}

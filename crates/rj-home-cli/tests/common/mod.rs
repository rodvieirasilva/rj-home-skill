use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use rj_home_core::alexa::AlexaVerifier;
use rj_home_core::config::{LogFormat, ObservabilityConfig};
use rj_home_core::playback::{PlaybackStore, Track};
use rj_home_core::youtube::{ResolvedStream, SearchOutcome, YouTubeProvider};
use rj_home_core::{AppError, Config};
use rj_home_server::{build_router, AppState};
use tokio::net::TcpListener;

struct StubYouTube;

#[async_trait]
impl YouTubeProvider for StubYouTube {
    async fn search(&self, query: &str, _limit: usize) -> Result<SearchOutcome, AppError> {
        let q = query.to_lowercase();
        let track = if q.contains("bohemian") {
            Track {
                video_id: "fJ9rUzIMcZQ".into(),
                title: "Bohemian Rhapsody".into(),
                artist: "Queen".into(),
                duration_secs: Some(354),
                thumbnail_url: None,
            }
        } else if q.contains("ipanema") {
            Track {
                video_id: "c5QfXjsoNe4".into(),
                title: "Garota de Ipanema".into(),
                artist: "Tom Jobim".into(),
                duration_secs: Some(212),
                thumbnail_url: None,
            }
        } else {
            Track {
                video_id: "5NV6Rdv1a3I".into(),
                title: "Get Lucky".into(),
                artist: "Daft Punk".into(),
                duration_secs: Some(249),
                thumbnail_url: None,
            }
        };
        Ok(SearchOutcome {
            tracks: vec![track],
            is_playlist: false,
        })
    }

    async fn resolve_stream(&self, video_id: &str) -> Result<ResolvedStream, AppError> {
        Ok(ResolvedStream {
            video_id: video_id.to_string(),
            url: format!("https://example.invalid/audio/{video_id}.m4a"),
            content_type: "audio/mp4".to_string(),
            ext: "m4a".to_string(),
            requires_transcode: false,
            content_length: Some(4_025_466),
            expires_at_unix: Utc::now().timestamp() + 3600,
            http_headers: std::collections::HashMap::new(),
        })
    }

    async fn check_available(&self) -> Result<String, AppError> {
        Ok("2026.12.06-stub".to_string())
    }
}

pub async fn spawn_api_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");

    let config = Config {
        bind_addr: "127.0.0.1".parse().unwrap(),
        port: addr.port(),
        public_base_url: base_url.clone(),
        alexa_skill_id: None,
        alexa_verify_requests: false,
        alexa_timestamp_tolerance_secs: 150,
        stream_signing_secret: "cli-e2e-signing-secret-at-least-32-chars".to_string(),
        stream_token_ttl_secs: 3600,
        database_path: ":memory:".into(),
        yt_dlp_bin: "yt-dlp".into(),
        yt_dlp_force_ipv4: false,
        yt_dlp_cookies_file: None,
        ffmpeg_bin: "ffmpeg".into(),
        yt_search_timeout: Duration::from_secs(6),
        yt_resolve_timeout: Duration::from_secs(15),
        yt_search_lang: "pt".into(),
        yt_search_region: "BR".into(),
        yt_search_candidates: 5,
        stream_upstream_timeout: Duration::from_secs(15),
        prewarm_preflight_timeout: Duration::from_millis(500),
        stream_cache_ttl: Duration::from_mins(10),
        stream_cache_max_entries: 32,
        cert_cache_dir: None,
        default_locale: "en-US".into(),
        log_level: "error".into(),
        log_format: LogFormat::Pretty,
        mdc_fields: "all".into(),
        observability: ObservabilityConfig::defaults("rj-home-server"),
        shutdown_timeout: Duration::from_secs(5),
        max_consecutive_failures: 2,
        autoplay_enabled: true,
        autoplay_queue_size: 8,
        waxum_base_url: None,
        waxum_token: None,
        waxum_session_id: None,
        waxum_default_to: None,
    };

    let verifier = Arc::new(AlexaVerifier::production(false, None, 150).unwrap());
    let state = AppState::with_dependencies(
        config,
        PlaybackStore::open_in_memory().unwrap(),
        Arc::new(StubYouTube),
        verifier,
    )
    .unwrap();
    let router = build_router(state);
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    base_url
}

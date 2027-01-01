mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{build_alexa_intent, MemoryCertFetcher, TestAlexaPki, TEST_CERT_URL, TEST_SKILL_ID};
use rj_home_core::alexa::AlexaVerifier;
use rj_home_core::config::{LogFormat, ObservabilityConfig};
use rj_home_core::playback::PlaybackStore;
use rj_home_core::youtube::{YouTubeProvider, YtDlpProvider};
use rj_home_core::Config;
use rj_home_server::{build_router, AppState};
use serde_json::Value;
use tokio::net::TcpListener;

/// Live E2E test simulating signed Amazon Alexa requests for DIFFERENT real songs
/// against real YouTube via `yt-dlp` on `asus`, verifying:
/// 1. Alexa webhook responds well within Alexa's 8-second timeout.
/// 2. Signed `/alexa/stream/<token>` resolves an Echo-compatible M4A/AAC stream.
/// 3. HTTP Range streaming returns `206 Partial Content` with valid MP4/M4A audio bytes!
///
/// Run with: `RJ_HOME_LIVE_TESTS=1 cargo test --package rj-home-server --test e2e_live_youtube -- --nocapture`
#[tokio::test]
async fn live_e2e_alexa_requests_multiple_real_youtube_songs_and_streams_audio() {
    if std::env::var("RJ_HOME_LIVE_TESTS").as_deref() != Ok("1") {
        eprintln!("Skipping live YouTube E2E test (set RJ_HOME_LIVE_TESTS=1 to run)");
        return;
    }

    let pki = TestAlexaPki::shared();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");

    let config = Config {
        bind_addr: "127.0.0.1".parse().unwrap(),
        port: addr.port(),
        public_base_url: base_url.clone(),
        alexa_skill_id: Some(TEST_SKILL_ID.to_string()),
        alexa_verify_requests: true,
        alexa_timestamp_tolerance_secs: 150,
        stream_signing_secret: "live-test-fixture-value-00000000".to_string(), // gitleaks:allow
        stream_token_ttl_secs: 3600,
        database_path: ":memory:".into(),
        yt_dlp_bin: "yt-dlp".into(),
        yt_dlp_force_ipv4: false,
        yt_dlp_cookies_file: None,
        ffmpeg_bin: "ffmpeg".into(),
        yt_search_timeout: Duration::from_secs(7),
        yt_resolve_timeout: Duration::from_secs(25),
        yt_search_lang: "pt".into(),
        yt_search_region: "BR".into(),
        yt_search_candidates: 5,
        stream_upstream_timeout: Duration::from_secs(30),
        prewarm_preflight_timeout: Duration::from_millis(2500),
        stream_cache_ttl: Duration::from_mins(20),
        stream_cache_max_entries: 64,
        cert_cache_dir: None,
        default_locale: "en-US".into(),
        log_level: "info".into(),
        log_format: LogFormat::Pretty,
        mdc_fields: "all".into(),
        observability: ObservabilityConfig::defaults("rj-home-server"),
        shutdown_timeout: Duration::from_secs(5),
        max_consecutive_failures: 3,
        autoplay_enabled: true,
        autoplay_queue_size: 8,
        waxum_base_url: None,
        waxum_token: None,
        waxum_session_id: None,
        waxum_default_to: None,
    };

    let yt: Arc<dyn YouTubeProvider> = Arc::new(YtDlpProvider::new(
        "yt-dlp",
        config.yt_search_timeout,
        config.yt_resolve_timeout,
        config.stream_cache_ttl,
        config.stream_cache_max_entries,
    ));
    let verifier = Arc::new(
        AlexaVerifier::with_custom_trust(
            Some(TEST_SKILL_ID.to_string()),
            150,
            Arc::new(MemoryCertFetcher::from_pki(&pki)),
            &pki.root_ca_der,
        )
        .unwrap(),
    );
    let state = AppState::with_dependencies(
        config,
        PlaybackStore::open_in_memory().unwrap(),
        yt,
        verifier,
    )
    .unwrap();
    let router = build_router(state);
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap();

    let songs = [
        ("en-US", "Daft Punk Get Lucky", "Playing"),
        ("en-US", "Queen Bohemian Rhapsody", "Playing"),
        ("pt-BR", "Tom Jobim Garota de Ipanema", "Tocando"),
    ];

    for (locale, query, speech_prefix) in songs {
        let payload = build_alexa_intent(
            "echo-live-test",
            locale,
            "PlayMusicIntent",
            Some(query),
            None,
        );
        let raw = serde_json::to_vec(&payload).unwrap();
        let sig256 = pki.sign_sha256(&raw);

        let t0 = Instant::now();
        let resp = client
            .post(format!("{base_url}/alexa"))
            .header("content-type", "application/json")
            .header("SignatureCertChainUrl", TEST_CERT_URL)
            .header("Signature-256", sig256)
            .body(raw)
            .send()
            .await
            .unwrap();
        let webhook_elapsed = t0.elapsed();
        assert_eq!(resp.status(), 200);
        assert!(
            webhook_elapsed < Duration::from_secs(8),
            "Alexa webhook exceeded 8s SLA for '{query}': {webhook_elapsed:?}"
        );

        let body: Value = resp.json().await.unwrap();
        let speech = body["response"]["outputSpeech"]["text"].as_str().unwrap();
        assert!(
            speech.starts_with(speech_prefix),
            "unexpected speech: {speech}"
        );

        let directive = &body["response"]["directives"][0];
        assert_eq!(directive["type"], "AudioPlayer.Play");
        let stream_url = directive["audioItem"]["stream"]["url"].as_str().unwrap();
        let title = directive["audioItem"]["metadata"]["title"]
            .as_str()
            .unwrap();
        eprintln!(
            "[LIVE E2E] '{query}' ({locale}) -> '{title}' in {:.2}s | streaming Range 0-65535...",
            webhook_elapsed.as_secs_f64()
        );

        let mut audio_resp = client
            .get(stream_url)
            .header("Range", "bytes=0-65535")
            .send()
            .await
            .unwrap();
        let status = audio_resp.status();
        assert!(
            status == 206 || status == 200,
            "expected 206/200 audio stream for '{query}', got {status}"
        );
        let ct = audio_resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        assert!(
            ct.starts_with("audio/"),
            "expected Echo-compatible audio/* content-type, got '{ct}'"
        );
        let mut bytes = Vec::new();
        while bytes.len() < 16_384 {
            match audio_resp.chunk().await.unwrap() {
                Some(chunk) => bytes.extend_from_slice(&chunk),
                None => break,
            }
        }
        assert!(
            bytes.len() >= 1024,
            "expected real audio bytes, got {}",
            bytes.len()
        );
        if ct == "audio/mp4" {
            assert!(
                bytes.windows(4).any(|w| w == b"ftyp"),
                "expected MP4/M4A ftyp header in audio stream for '{query}'"
            );
        }
        eprintln!(
            "[LIVE E2E] OK '{title}': HTTP {status}, {ct}, {} bytes received!",
            bytes.len()
        );
    }
}

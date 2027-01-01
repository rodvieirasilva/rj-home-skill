use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;
use chrono::Utc;
use rj_home_core::alexa::AlexaVerifier;
use rj_home_core::config::{LogFormat, ObservabilityConfig};
use rj_home_core::playback::PlaybackStore;
use rj_home_core::youtube::{ResolvedStream, SearchOutcome, YouTubeProvider};
use rj_home_core::{AppError, Config};
use rj_home_server::{build_router, AppState};
use tokio::net::TcpListener;

struct FallbackProvider {
    upstream_url: String,
}

#[async_trait::async_trait]
impl YouTubeProvider for FallbackProvider {
    async fn search(&self, _q: &str, _l: usize) -> Result<SearchOutcome, AppError> {
        Ok(SearchOutcome {
            tracks: vec![],
            is_playlist: false,
        })
    }

    async fn resolve_stream(&self, video_id: &str) -> Result<ResolvedStream, AppError> {
        let transcode = video_id == "OpusTrack01";
        Ok(ResolvedStream {
            video_id: video_id.to_string(),
            url: self.upstream_url.clone(),
            content_type: if transcode { "audio/aac" } else { "audio/mp4" }.to_string(),
            ext: if transcode { "webm" } else { "m4a" }.to_string(),
            requires_transcode: transcode,
            content_length: Some(24),
            expires_at_unix: Utc::now().timestamp() + 3600,
            http_headers: HashMap::from([("User-Agent".into(), "TestAgent".into())]),
        })
    }

    async fn check_available(&self) -> Result<String, AppError> {
        Ok("mock".into())
    }
}

#[tokio::test]
async fn e2e_stream_fallbacks_403_yt_dlp_pipe_and_ffmpeg_transcode() {
    let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    let upstream_app = Router::new().route(
        "/forbidden",
        get(|| async { StatusCode::FORBIDDEN }).head(|| async { StatusCode::FORBIDDEN }),
    );
    tokio::spawn(async move {
        let _ = axum::serve(upstream_listener, upstream_app).await;
    });

    let tmp = tempfile::tempdir().unwrap();
    let fake_yt = tmp.path().join("fake-yt.sh");
    let fake_ff = tmp.path().join("fake-ff.sh");
    std::fs::write(
        &fake_yt,
        "#!/usr/bin/env bash\nprintf 'ftypM4A_YTDLP_PIPE_BYTES'\n",
    )
    .unwrap();
    std::fs::write(
        &fake_ff,
        "#!/usr/bin/env bash\nprintf 'ADTS_FFMPEG_AAC_BYTES'\n",
    )
    .unwrap();
    for p in [&fake_yt, &fake_ff] {
        let mut perms = std::fs::metadata(p).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(p, perms).unwrap();
    }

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
        stream_signing_secret: "fallback-test-fixture-value-00000".to_string(), // gitleaks:allow
        stream_token_ttl_secs: 3600,
        database_path: ":memory:".into(),
        yt_dlp_bin: fake_yt.to_string_lossy().into_owned(),
        yt_dlp_force_ipv4: false,
        yt_dlp_cookies_file: None,
        ffmpeg_bin: fake_ff.to_string_lossy().into_owned(),
        yt_search_timeout: Duration::from_secs(5),
        yt_resolve_timeout: Duration::from_secs(5),
        yt_search_lang: "pt".into(),
        yt_search_region: "BR".into(),
        yt_search_candidates: 5,
        stream_upstream_timeout: Duration::from_secs(5),
        prewarm_preflight_timeout: Duration::from_millis(1000),
        stream_cache_ttl: Duration::from_mins(5),
        stream_cache_max_entries: 16,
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

    let state = AppState::with_dependencies(
        config,
        PlaybackStore::open_in_memory().unwrap(),
        Arc::new(FallbackProvider {
            upstream_url: format!("http://{upstream_addr}/forbidden"),
        }),
        Arc::new(AlexaVerifier::production(false, None, 150).unwrap()),
    )
    .unwrap();
    let signer = state.signer.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(state)).await;
    });

    let client = reqwest::Client::new();

    let tok_403 = signer.sign("5NV6Rdv1a3I").unwrap();
    let head_403 = client
        .head(format!("{base_url}/alexa/stream/{tok_403}"))
        .send()
        .await
        .unwrap();
    assert_eq!(head_403.status(), 200);
    assert_eq!(head_403.headers().get("content-type").unwrap(), "audio/mp4");

    let get_403 = client
        .get(format!("{base_url}/alexa/stream/{tok_403}"))
        .send()
        .await
        .unwrap();
    assert_eq!(get_403.status(), 200);
    assert_eq!(get_403.headers().get("content-type").unwrap(), "audio/mp4");
    assert_eq!(get_403.text().await.unwrap(), "ftypM4A_YTDLP_PIPE_BYTES");

    let tok_opus = signer.sign("OpusTrack01").unwrap();
    let get_opus = client
        .get(format!("{base_url}/alexa/stream/{tok_opus}"))
        .send()
        .await
        .unwrap();
    assert_eq!(get_opus.status(), 200);
    assert_eq!(get_opus.headers().get("content-type").unwrap(), "audio/aac");
    assert_eq!(get_opus.text().await.unwrap(), "ADTS_FFMPEG_AAC_BYTES");
}

struct MultiCandidateProvider {
    fail_search: bool,
}

#[async_trait::async_trait]
impl YouTubeProvider for MultiCandidateProvider {
    async fn search(&self, _q: &str, _l: usize) -> Result<SearchOutcome, AppError> {
        if self.fail_search {
            return Err(AppError::upstream("simulated youtube search outage"));
        }
        Ok(SearchOutcome {
            tracks: vec![
                rj_home_core::playback::Track {
                    video_id: "CVigm_9XHj0".into(),
                    title: "Bach BWV 75".into(),
                    artist: "Netherlands Bach Society".into(),
                    duration_secs: Some(1780),
                    thumbnail_url: None,
                },
                rj_home_core::playback::Track {
                    video_id: "5NV6Rdv1a3I".into(),
                    title: "Get Lucky".into(),
                    artist: "Daft Punk".into(),
                    duration_secs: Some(249),
                    thumbnail_url: None,
                },
            ],
            is_playlist: false,
        })
    }

    async fn resolve_stream(&self, video_id: &str) -> Result<ResolvedStream, AppError> {
        Ok(ResolvedStream {
            video_id: video_id.to_string(),
            url: "http://127.0.0.1:9/unused.m4a".into(),
            content_type: "audio/mp4".into(),
            ext: "m4a".into(),
            requires_transcode: false,
            content_length: None,
            expires_at_unix: Utc::now().timestamp() + 3600,
            http_headers: HashMap::new(),
        })
    }

    async fn check_available(&self) -> Result<String, AppError> {
        Ok("mock".into())
    }
}

#[tokio::test]
async fn e2e_alexa_speaks_informative_error_when_youtube_blocks_playback_or_search_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let bot_fail_yt = tmp.path().join("fake-bot-yt.sh");
    std::fs::write(
        &bot_fail_yt,
        "#!/usr/bin/env bash\necho 'ERROR: [youtube] Sign in to confirm you are not a bot' >&2\nexit 1\n",
    )
    .unwrap();
    let mut perms = std::fs::metadata(&bot_fail_yt).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&bot_fail_yt, perms).unwrap();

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
        stream_signing_secret: "bot-test-fixture-value-000000000".to_string(), // gitleaks:allow
        stream_token_ttl_secs: 3600,
        database_path: tmp.path().join("bot.db"),
        yt_dlp_bin: bot_fail_yt.to_string_lossy().into_owned(),
        yt_dlp_force_ipv4: false,
        yt_dlp_cookies_file: None,
        ffmpeg_bin: "ffmpeg".into(),
        yt_search_timeout: Duration::from_secs(5),
        yt_resolve_timeout: Duration::from_secs(5),
        yt_search_lang: "pt".into(),
        yt_search_region: "BR".into(),
        yt_search_candidates: 5,
        stream_upstream_timeout: Duration::from_secs(5),
        prewarm_preflight_timeout: Duration::from_secs(2),
        stream_cache_ttl: Duration::from_mins(5),
        stream_cache_max_entries: 16,
        cert_cache_dir: None,
        default_locale: "pt-BR".into(),
        log_level: "error".into(),
        log_format: LogFormat::Pretty,
        mdc_fields: "all".into(),
        observability: ObservabilityConfig::defaults("rj-home-server"),
        shutdown_timeout: Duration::from_secs(5),
        max_consecutive_failures: 2,
        autoplay_enabled: false,
        autoplay_queue_size: 4,
        waxum_base_url: None,
        waxum_token: None,
        waxum_session_id: None,
        waxum_default_to: None,
    };

    let state = AppState::with_dependencies_and_prewarmer(
        config,
        PlaybackStore::open_in_memory().unwrap(),
        Arc::new(MultiCandidateProvider { fail_search: false }),
        Arc::new(AlexaVerifier::production(false, None, 150).unwrap()),
        rj_home_server::StreamPrewarmer::new(bot_fail_yt.to_string_lossy().into_owned()),
    )
    .unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(state)).await;
    });

    let client = reqwest::Client::new();
    let play_req = serde_json::json!({
        "version": "1.0",
        "context": {
            "System": {
                "application": { "applicationId": "test" },
                "user": { "userId": "u1" },
                "device": { "deviceId": "echo-bot-test" }
            }
        },
        "request": {
            "type": "IntentRequest",
            "requestId": "req-bot-1",
            "timestamp": Utc::now().to_rfc3339(),
            "locale": "pt-BR",
            "intent": {
                "name": "PlayMusicIntent",
                "slots": { "query": { "name": "query", "value": "Bach BWV 75" } }
            }
        }
    });

    let resp: serde_json::Value = client
        .post(format!("{base_url}/alexa"))
        .json(&play_req)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let speech = resp["response"]["outputSpeech"]["text"].as_str().unwrap();
    assert!(
        speech.contains("bloqueando") && speech.contains("tarde"),
        "expected informative PT-BR YouTube error speech, got: {speech}"
    );
    assert!(
        resp["response"]["directives"].is_null(),
        "must not emit broken AudioPlayer.Play directive when preflight fails"
    );

    // Asking WhatsPlayingIntent after failure should tell the user the last track failed.
    let wp_req = serde_json::json!({
        "version": "1.0",
        "context": {
            "System": {
                "application": { "applicationId": "test" },
                "user": { "userId": "u1" },
                "device": { "deviceId": "echo-bot-test" }
            }
        },
        "request": {
            "type": "IntentRequest",
            "requestId": "req-bot-2",
            "timestamp": Utc::now().to_rfc3339(),
            "locale": "pt-BR",
            "intent": { "name": "WhatsPlayingIntent", "slots": {} }
        }
    });
    let wp_resp: serde_json::Value = client
        .post(format!("{base_url}/alexa"))
        .json(&wp_req)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(wp_resp["response"]["outputSpeech"]["text"]
        .as_str()
        .unwrap()
        .contains("falhou"));

    // QueueMusicIntent search error returns HTTP 200 with spoken Alexa error (never 502 JSON).
    let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr2 = listener2.local_addr().unwrap();
    let base2 = format!("http://{addr2}");
    let mut cfg2 = Config::from_map(&HashMap::from([(
        "STREAM_SIGNING_SECRET".into(),
        "queue-err-fixture-value-00000000".into(),
    )]))
    .unwrap();
    cfg2.alexa_verify_requests = false;
    cfg2.public_base_url = base2.clone();
    let st2 = AppState::with_dependencies(
        cfg2,
        PlaybackStore::open_in_memory().unwrap(),
        Arc::new(MultiCandidateProvider { fail_search: true }),
        Arc::new(AlexaVerifier::production(false, None, 150).unwrap()),
    )
    .unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener2, build_router(st2)).await;
    });
    let queue_req = serde_json::json!({
        "version": "1.0",
        "context": {
            "System": {
                "application": { "applicationId": "test" },
                "user": { "userId": "u1" },
                "device": { "deviceId": "echo-q-err" }
            }
        },
        "request": {
            "type": "IntentRequest",
            "requestId": "req-q-err",
            "timestamp": Utc::now().to_rfc3339(),
            "locale": "en-US",
            "intent": {
                "name": "QueueMusicIntent",
                "slots": { "query": { "name": "query", "value": "anything" } }
            }
        }
    });
    let q_resp = client
        .post(format!("{base2}/alexa"))
        .json(&queue_req)
        .send()
        .await
        .unwrap();
    assert_eq!(q_resp.status(), 200);
    let q_json: serde_json::Value = q_resp.json().await.unwrap();
    assert!(q_json["response"]["outputSpeech"]["text"]
        .as_str()
        .unwrap()
        .contains("try again later"));
}

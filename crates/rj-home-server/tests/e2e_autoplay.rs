mod common;

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use common::{build_alexa_intent, build_alexa_launch, build_audio_player_event};
use rj_home_core::alexa::AlexaVerifier;
use rj_home_core::config::{LogFormat, ObservabilityConfig};
use rj_home_core::playback::{PlaybackStore, Track};
use rj_home_core::youtube::{ResolvedStream, SearchOptions, SearchOutcome, YouTubeProvider};
use rj_home_core::{AppError, Config};
use rj_home_server::{build_router, AppState};
use serde_json::Value;
use tokio::net::TcpListener;

struct RadioProvider;

#[async_trait::async_trait]
impl YouTubeProvider for RadioProvider {
    async fn search(&self, _query: &str, _limit: usize) -> Result<SearchOutcome, AppError> {
        Ok(SearchOutcome {
            tracks: vec![Track {
                video_id: "AsV3zDQKklg".into(),
                title: "Monkey Man".into(),
                artist: "Amy Winehouse".into(),
                duration_secs: Some(201),
                thumbnail_url: None,
            }],
            is_playlist: false,
        })
    }

    async fn related_tracks(
        &self,
        seed_video_id: &str,
        _limit: usize,
        _options: &SearchOptions,
    ) -> Result<Vec<Track>, AppError> {
        if seed_video_id == "AsV3zDQKklg" {
            Ok(vec![
                Track {
                    video_id: "9PpWBS3mf7w".into(),
                    title: "I Heard It Through The Grapevine".into(),
                    artist: "Amy Winehouse".into(),
                    duration_secs: Some(226),
                    thumbnail_url: None,
                },
                Track {
                    video_id: "jAGE7J9rjro".into(),
                    title: "Valerie".into(),
                    artist: "Amy Winehouse".into(),
                    duration_secs: Some(224),
                    thumbnail_url: None,
                },
            ])
        } else {
            Ok(vec![Track {
                video_id: "1lzo1Zrx_ic".into(),
                title: "Rehab".into(),
                artist: "Amy Winehouse".into(),
                duration_secs: Some(220),
                thumbnail_url: None,
            }])
        }
    }

    async fn resolve_stream(&self, video_id: &str) -> Result<ResolvedStream, AppError> {
        Ok(ResolvedStream {
            video_id: video_id.to_string(),
            url: format!("http://127.0.0.1:9/{video_id}.m4a"),
            content_type: "audio/mp4".into(),
            ext: "m4a".into(),
            requires_transcode: false,
            content_length: None,
            expires_at_unix: Utc::now().timestamp() + 3600,
            http_headers: std::collections::HashMap::new(),
        })
    }

    async fn check_available(&self) -> Result<String, AppError> {
        Ok("mock".into())
    }
}

#[tokio::test]
async fn e2e_youtube_radio_autoplay_seeds_refills_and_launch_skips_autoplay() {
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
        stream_signing_secret: "radio-test-fixture-value-00000000".to_string(), // gitleaks:allow
        stream_token_ttl_secs: 3600,
        database_path: ":memory:".into(),
        yt_dlp_bin: "yt-dlp".into(),
        yt_dlp_force_ipv4: false,
        yt_dlp_cookies_file: None,
        ffmpeg_bin: "ffmpeg".into(),
        yt_search_timeout: Duration::from_secs(5),
        yt_resolve_timeout: Duration::from_secs(5),
        yt_search_lang: "pt".into(),
        yt_search_region: "BR".into(),
        yt_search_candidates: 5,
        stream_upstream_timeout: Duration::from_secs(5),
        prewarm_preflight_timeout: Duration::from_millis(500),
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
        autoplay_enabled: true,
        autoplay_queue_size: 4,
        waxum_base_url: None,
        waxum_token: None,
        waxum_session_id: None,
        waxum_default_to: None,
    };

    let state = AppState::with_dependencies(
        config,
        PlaybackStore::open_in_memory().unwrap(),
        Arc::new(RadioProvider),
        Arc::new(AlexaVerifier::production(false, None, 150).unwrap()),
    )
    .unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(state)).await;
    });

    let client = reqwest::Client::new();
    let play_payload = build_alexa_intent(
        "echo-radio",
        "pt-BR",
        "PlayMusicIntent",
        Some("Amy Winehouse Monkey Man"),
        None,
    );
    let play_resp: Value = client
        .post(format!("{base_url}/alexa"))
        .json(&play_payload)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token1 = play_resp["response"]["directives"][0]["audioItem"]["stream"]["token"]
        .as_str()
        .unwrap()
        .to_string();

    let mut queued_len = 0;
    for _ in 0..20 {
        let status: Value = client
            .get(format!("{base_url}/api/v1/status?scope=device:echo-radio"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        queued_len = status["snapshot"]["queue"].as_array().unwrap().len();
        if queued_len == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(queued_len, 2);

    // LaunchRequest skips background autoplay items and elicits a new song directly.
    let launch_resp: Value = client
        .post(format!("{base_url}/alexa"))
        .json(&build_alexa_launch("echo-radio", "pt-BR"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(launch_resp["response"]["shouldEndSession"], false);
    assert_eq!(
        launch_resp["response"]["directives"][0]["type"],
        "Dialog.ElicitSlot"
    );
    assert_eq!(
        launch_resp["response"]["directives"][0]["updatedIntent"]["name"],
        "PlayMusicIntent"
    );

    let nf1_resp: Value = client
        .post(format!("{base_url}/alexa"))
        .json(&build_audio_player_event(
            "echo-radio",
            "AudioPlayer.PlaybackNearlyFinished",
            &token1,
            190_000,
            None,
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        nf1_resp["response"]["directives"][0]["audioItem"]["metadata"]["title"],
        "I Heard It Through The Grapevine"
    );
    let token2 = nf1_resp["response"]["directives"][0]["audioItem"]["stream"]["token"]
        .as_str()
        .unwrap()
        .to_string();

    // Promote Track 2 via PlaybackStarted (matches real Echo lifecycle) before Track 2 nears finish.
    let started2 = client
        .post(format!("{base_url}/alexa"))
        .json(&build_audio_player_event(
            "echo-radio",
            "AudioPlayer.PlaybackStarted",
            &token2,
            0,
            None,
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(started2.status(), 200);

    client
        .delete(format!("{base_url}/api/v1/queue?scope=device:echo-radio"))
        .send()
        .await
        .unwrap();

    let nf2_resp: Value = client
        .post(format!("{base_url}/alexa"))
        .json(&build_audio_player_event(
            "echo-radio",
            "AudioPlayer.PlaybackNearlyFinished",
            &token2,
            210_000,
            None,
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        nf2_resp["response"]["directives"][0]["audioItem"]["metadata"]["title"],
        "Rehab"
    );

    // Clear queue again and verify AMAZON.NextIntent also refills via YouTube Radio autoplay.
    client
        .delete(format!("{base_url}/api/v1/queue?scope=device:echo-radio"))
        .send()
        .await
        .unwrap();
    let next_autoplay: Value = client
        .post(format!("{base_url}/alexa"))
        .json(&build_alexa_intent(
            "echo-radio",
            "pt-BR",
            "AMAZON.NextIntent",
            None,
            None,
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        next_autoplay["response"]["directives"][0]["audioItem"]["metadata"]["title"],
        "Rehab"
    );

    // Verify PlaybackController hardware buttons: Pause persists offset, Play resumes,
    // Previous goes back through history, Next advances/refills.
    let pc_pause: Value = client
        .post(format!("{base_url}/alexa"))
        .json(&build_audio_player_event(
            "echo-radio",
            "PlaybackController.PauseCommandIssued",
            &token2,
            42_000,
            None,
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        pc_pause["response"]["directives"][0]["type"],
        "AudioPlayer.Stop"
    );

    let pc_play: Value = client
        .post(format!("{base_url}/alexa"))
        .json(&build_audio_player_event(
            "echo-radio",
            "PlaybackController.PlayCommandIssued",
            &token2,
            42_000,
            None,
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        pc_play["response"]["directives"][0]["audioItem"]["stream"]["offsetInMilliseconds"],
        42_000
    );

    let pc_prev: Value = client
        .post(format!("{base_url}/alexa"))
        .json(&build_audio_player_event(
            "echo-radio",
            "PlaybackController.PreviousCommandIssued",
            &token2,
            10_000,
            None,
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        pc_prev["response"]["directives"][0]["type"],
        "AudioPlayer.Play"
    );

    let pc_next: Value = client
        .post(format!("{base_url}/alexa"))
        .json(&build_audio_player_event(
            "echo-radio",
            "PlaybackController.NextCommandIssued",
            &token2,
            10_000,
            None,
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        pc_next["response"]["directives"][0]["type"],
        "AudioPlayer.Play"
    );
}

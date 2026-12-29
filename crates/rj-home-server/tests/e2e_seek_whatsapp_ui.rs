mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::State as AxumState;
use axum::http::{header, HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use rj_home_core::alexa::AlexaVerifier;
use rj_home_core::playback::{PlaybackStore, Track};
use rj_home_core::whatsapp::WaxumClient;
use rj_home_core::youtube::{ResolvedStream, SearchOutcome, YouTubeProvider};
use rj_home_core::{AppError, Config};
use rj_home_server::{build_router, AppState};
use serde_json::{json, Value};
use tokio::net::TcpListener;

struct StaticYouTube;

#[async_trait::async_trait]
impl YouTubeProvider for StaticYouTube {
    async fn search(&self, _q: &str, _l: usize) -> Result<SearchOutcome, AppError> {
        Ok(SearchOutcome {
            tracks: vec![Track {
                video_id: "CVigm_9XHj0".into(),
                title: "Bach Cantata BWV 75".into(),
                artist: "Netherlands Bach Society".into(),
                duration_secs: Some(300),
                thumbnail_url: None,
            }],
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

fn intent_with_slot(
    device: &str,
    locale: &str,
    intent_name: &str,
    slot_name: Option<&str>,
    slot_value: Option<&str>,
    offset_ms: Option<u64>,
) -> Value {
    let slots = match (slot_name, slot_value) {
        (Some(k), Some(v)) => json!({ k: { "name": k, "value": v } }),
        _ => json!({}),
    };
    let mut ctx = json!({
        "System": {
            "application": { "applicationId": "amzn1.ask.skill.test" },
            "user": { "userId": "u1" },
            "device": { "deviceId": device }
        }
    });
    if let Some(off) = offset_ms {
        ctx["AudioPlayer"] = json!({ "offsetInMilliseconds": off, "playerActivity": "PLAYING" });
    }
    json!({
        "version": "1.0",
        "context": ctx,
        "request": {
            "type": "IntentRequest",
            "requestId": format!("req-{}", uuid::Uuid::new_v4()),
            "timestamp": Utc::now().to_rfc3339(),
            "locale": locale,
            "intent": { "name": intent_name, "slots": slots }
        }
    })
}

#[tokio::test]
async fn e2e_seek_whats_playing_waxum_whatsapp_and_private_web_ui() {
    // 1. Spawn a real mock Waxum HTTP server to verify Bearer auth, device JID stripping, and text send.
    let sent_messages: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let waxum_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let waxum_addr = waxum_listener.local_addr().unwrap();
    let sent_ref = sent_messages.clone();
    let waxum_app = Router::new()
        .route(
            "/api/v1/sessions/rodrigo/device",
            get(|headers: HeaderMap| async move {
                assert_eq!(
                    headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok()),
                    Some("Bearer test-waxum-token")
                );
                Json(json!({ "phone_number": "5511999990000:33@s.whatsapp.net" }))
            }),
        )
        .route(
            "/api/v1/sessions/rodrigo/messages/text",
            post(
                |AxumState(store): AxumState<Arc<Mutex<Vec<Value>>>>,
                 headers: HeaderMap,
                 Json(body): Json<Value>| async move {
                    assert_eq!(
                        headers
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok()),
                        Some("Bearer test-waxum-token")
                    );
                    store.lock().unwrap().push(body);
                    (StatusCode::OK, Json(json!({ "id": "msg-1" })))
                },
            ),
        )
        .with_state(sent_ref);
    tokio::spawn(async move {
        let _ = axum::serve(waxum_listener, waxum_app).await;
    });

    // 2. Spawn rj-home-server wired to the mock Waxum client.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");
    let mut config = Config::from_map(&HashMap::from([(
        "STREAM_SIGNING_SECRET".into(),
        "seek-waxum-ui-test-secret-00000000".into(),
    )]))
    .unwrap();
    config.alexa_verify_requests = false;
    config.public_base_url = base_url.clone();
    config.autoplay_enabled = false;
    config.default_locale = "pt-BR".into();

    let waxum = Arc::new(
        WaxumClient::new(
            format!("http://{waxum_addr}"),
            "test-waxum-token",
            "rodrigo",
            None,
        )
        .unwrap(),
    );
    let state = AppState::with_dependencies_and_whatsapp(
        config,
        PlaybackStore::open_in_memory().unwrap(),
        Arc::new(StaticYouTube),
        Arc::new(AlexaVerifier::production(false, None, 150).unwrap()),
        waxum,
    )
    .unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(state)).await;
    });

    let client = reqwest::Client::new();
    let device = "echo-living";

    // 3. Play track -> SeekForward (+30s from 40s = 70s) -> SeekBackward (-15s = 55s) -> SeekTo (PT2M = 120s)
    let play_resp: Value = client
        .post(format!("{base_url}/alexa"))
        .json(&intent_with_slot(
            device,
            "pt-BR",
            "PlayMusicIntent",
            Some("query"),
            Some("Bach BWV 75"),
            None,
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        play_resp["response"]["directives"][0]["type"],
        "AudioPlayer.Play"
    );

    let fwd: Value = client
        .post(format!("{base_url}/alexa"))
        .json(&intent_with_slot(
            device,
            "pt-BR",
            "SeekForwardIntent",
            Some("duration"),
            Some("PT30S"),
            Some(40_000),
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        fwd["response"]["directives"][0]["audioItem"]["stream"]["offsetInMilliseconds"],
        70_000
    );
    assert!(fwd["response"]["outputSpeech"]["text"]
        .as_str()
        .unwrap()
        .contains("30 segundos"));

    let back: Value = client
        .post(format!("{base_url}/alexa"))
        .json(&intent_with_slot(
            device,
            "en-US",
            "SeekBackwardIntent",
            Some("duration"),
            Some("PT15S"),
            Some(70_000),
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        back["response"]["directives"][0]["audioItem"]["stream"]["offsetInMilliseconds"],
        55_000
    );

    let seek_to: Value = client
        .post(format!("{base_url}/alexa"))
        .json(&intent_with_slot(
            device,
            "pt-BR",
            "SeekToIntent",
            Some("duration"),
            Some("PT2M"),
            Some(55_000),
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        seek_to["response"]["directives"][0]["audioItem"]["stream"]["offsetInMilliseconds"],
        120_000
    );

    // 4. WhatsPlayingIntent reports song name, artist, and current position.
    let wp: Value = client
        .post(format!("{base_url}/alexa"))
        .json(&intent_with_slot(
            device,
            "pt-BR",
            "WhatsPlayingIntent",
            None,
            None,
            Some(120_000),
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let wp_speech = wp["response"]["outputSpeech"]["text"].as_str().unwrap();
    assert!(wp_speech.contains("Bach Cantata BWV 75"));
    assert!(wp_speech.contains("2 minutos"));

    // 5. SendLinkWhatsAppIntent sends link via Waxum with normalized JID (no `:33`).
    let wa_voice: Value = client
        .post(format!("{base_url}/alexa"))
        .json(&intent_with_slot(
            device,
            "pt-BR",
            "SendLinkWhatsAppIntent",
            None,
            None,
            Some(120_000),
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(wa_voice["response"]["outputSpeech"]["text"]
        .as_str()
        .unwrap()
        .contains("WhatsApp"));

    {
        let msgs = sent_messages.lock().unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0]["to"], "5511999990000@s.whatsapp.net");
        assert_eq!(msgs[0]["link_preview"], true);
        assert!(msgs[0]["text"]
            .as_str()
            .unwrap()
            .contains("https://www.youtube.com/watch?v=CVigm_9XHj0"));
    }

    // 6. Private Web UI (embedded React SPA) + static assets + strict /alexa/* surface isolation.
    for path in ["/", "/ui"] {
        let r = client
            .get(format!("{base_url}{path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        let body = r.text().await.unwrap();
        assert!(body.contains("RJ Home"));
        assert!(body.contains("id=\"app\""));
    }
    for asset in ["/favicon.svg", "/manifest.webmanifest", "/robots.txt"] {
        let r = client
            .get(format!("{base_url}{asset}"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200, "asset {asset} failed");
    }
    for blocked in ["/alexa/ui", "/alexa/assets/index.js", "/alexa/favicon.svg"] {
        let blocked_ui = client
            .get(format!("{base_url}{blocked}"))
            .send()
            .await
            .unwrap();
        assert_eq!(blocked_ui.status(), 404, "expected 404 for {blocked}");
    }

    let scopes: Value = client
        .get(format!("{base_url}/api/v1/scopes"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(scopes["whatsapp_configured"], true);
    assert!(scopes["scopes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["scope_id"] == "device:echo-living"));

    let api_seek: Value = client
        .post(format!("{base_url}/api/v1/seek"))
        .json(&json!({ "scope": "device:echo-living", "delta_secs": 30 }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(api_seek["offset_ms"], 150_000);

    let api_wa: Value = client
        .post(format!("{base_url}/api/v1/whatsapp/send"))
        .json(&json!({ "scope": "device:echo-living" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(api_wa["video_id"], "CVigm_9XHj0");
    assert_eq!(sent_messages.lock().unwrap().len(), 2);
}

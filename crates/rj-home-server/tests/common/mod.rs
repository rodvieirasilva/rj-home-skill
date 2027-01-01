#![allow(dead_code, unused_imports)]

pub mod crypto;
pub mod media;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use rj_home_core::alexa::AlexaVerifier;
use rj_home_core::config::{LogFormat, ObservabilityConfig};
use rj_home_core::playback::PlaybackStore;
use rj_home_core::Config;
use rj_home_server::{build_router, AppState};
use serde_json::{json, Value};
use tokio::net::TcpListener;

pub use crypto::{
    MemoryCertFetcher, TestAlexaPki, TEST_CERT_URL, TEST_SKILL_ID, TEST_WRONG_SAN_CERT_URL,
};
pub use media::{spawn_mock_media_server, synthetic_m4a_payload, CatalogYouTubeProvider};

pub struct TestServerHandle {
    pub base_url: String,
    pub pki: TestAlexaPki,
    pub client: reqwest::Client,
    pub media_payloads: HashMap<String, Vec<u8>>,
}

pub async fn spawn_test_server() -> TestServerHandle {
    let pki = TestAlexaPki::shared();
    let placeholder_addr: SocketAddr = "127.0.0.1:1".parse().unwrap();
    let (_, media_payloads) = CatalogYouTubeProvider::with_default_songs(placeholder_addr);
    let media_addr = spawn_mock_media_server(media_payloads.clone()).await;
    let (yt_provider, _) = CatalogYouTubeProvider::with_default_songs(media_addr);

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
        stream_signing_secret: "test-signing-fixture-value-00000000".to_string(), // gitleaks:allow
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
        stream_cache_ttl: Duration::from_secs(600),
        stream_cache_max_entries: 64,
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

    let store = PlaybackStore::open_in_memory().unwrap();
    let fetcher = Arc::new(MemoryCertFetcher::from_pki(&pki));
    let verifier = Arc::new(
        AlexaVerifier::with_custom_trust(
            Some(TEST_SKILL_ID.to_string()),
            150,
            fetcher,
            &pki.root_ca_der,
        )
        .unwrap(),
    );

    let state =
        AppState::with_dependencies(config, store, Arc::new(yt_provider), verifier).unwrap();
    let router = build_router(state);

    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    TestServerHandle {
        base_url,
        pki,
        client: reqwest::Client::new(),
        media_payloads,
    }
}

impl TestServerHandle {
    pub async fn post_signed_alexa(&self, payload: &Value) -> reqwest::Response {
        let raw = serde_json::to_vec(payload).unwrap();
        let sig256 = self.pki.sign_sha256(&raw);
        self.client
            .post(format!("{}/alexa", self.base_url))
            .header("content-type", "application/json")
            .header("SignatureCertChainUrl", TEST_CERT_URL)
            .header("Signature-256", sig256)
            .body(raw)
            .send()
            .await
            .expect("POST /alexa failed")
    }
}

pub fn build_alexa_intent(
    device_id: &str,
    locale: &str,
    intent_name: &str,
    query_slot: Option<&str>,
    audio_offset_ms: Option<u64>,
) -> Value {
    build_alexa_intent_at(
        TEST_SKILL_ID,
        device_id,
        locale,
        intent_name,
        query_slot,
        audio_offset_ms,
        Utc::now(),
    )
}

pub fn build_alexa_intent_at(
    skill_id: &str,
    device_id: &str,
    locale: &str,
    intent_name: &str,
    query_slot: Option<&str>,
    audio_offset_ms: Option<u64>,
    ts: DateTime<Utc>,
) -> Value {
    let slots = match query_slot {
        Some(q) => json!({ "query": { "name": "query", "value": q } }),
        None => json!({}),
    };
    let mut context = json!({
        "System": {
            "application": { "applicationId": skill_id },
            "user": { "userId": "amzn1.ask.account.TESTUSER" },
            "device": { "deviceId": device_id }
        }
    });
    if let Some(off) = audio_offset_ms {
        context["AudioPlayer"] = json!({
            "offsetInMilliseconds": off,
            "playerActivity": "PLAYING"
        });
    }
    json!({
        "version": "1.0",
        "session": {
            "application": { "applicationId": skill_id },
            "user": { "userId": "amzn1.ask.account.TESTUSER" }
        },
        "context": context,
        "request": {
            "type": "IntentRequest",
            "requestId": format!("amzn1.echo-api.request.{}", uuid::Uuid::new_v4()),
            "timestamp": ts.to_rfc3339(),
            "locale": locale,
            "intent": {
                "name": intent_name,
                "slots": slots
            }
        }
    })
}

pub fn build_alexa_launch(device_id: &str, locale: &str) -> Value {
    json!({
        "version": "1.0",
        "session": {
            "application": { "applicationId": TEST_SKILL_ID },
            "user": { "userId": "amzn1.ask.account.TESTUSER" }
        },
        "context": {
            "System": {
                "application": { "applicationId": TEST_SKILL_ID },
                "user": { "userId": "amzn1.ask.account.TESTUSER" },
                "device": { "deviceId": device_id }
            }
        },
        "request": {
            "type": "LaunchRequest",
            "requestId": format!("amzn1.echo-api.request.{}", uuid::Uuid::new_v4()),
            "timestamp": Utc::now().to_rfc3339(),
            "locale": locale
        }
    })
}

pub fn build_audio_player_event(
    device_id: &str,
    event_type: &str,
    token: &str,
    offset_ms: u64,
    error: Option<Value>,
) -> Value {
    let mut req = json!({
        "type": event_type,
        "requestId": format!("amzn1.echo-api.request.{}", uuid::Uuid::new_v4()),
        "timestamp": Utc::now().to_rfc3339(),
        "locale": "en-US",
        "token": token,
        "offsetInMilliseconds": offset_ms
    });
    if let Some(err) = error {
        req["error"] = err;
    }
    json!({
        "version": "1.0",
        "context": {
            "System": {
                "application": { "applicationId": TEST_SKILL_ID },
                "user": { "userId": "amzn1.ask.account.TESTUSER" },
                "device": { "deviceId": device_id }
            },
            "AudioPlayer": {
                "token": token,
                "offsetInMilliseconds": offset_ms
            }
        },
        "request": req
    })
}

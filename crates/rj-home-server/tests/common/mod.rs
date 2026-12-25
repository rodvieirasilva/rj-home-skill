#![allow(dead_code)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use chrono::{DateTime, Utc};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
    KeyUsagePurpose, SanType,
};
use rj_home_core::alexa::{AlexaVerifier, CertFetcher};
use rj_home_core::config::LogFormat;
use rj_home_core::playback::{PlaybackStore, Track};
use rj_home_core::youtube::{ResolvedStream, SearchOutcome, YouTubeProvider};
use rj_home_core::{AppError, Config};
use rj_home_server::{build_router, AppState};
use rsa::pkcs1v15::SigningKey;
use rsa::pkcs8::EncodePrivateKey;
use rsa::signature::{RandomizedSigner, SignatureEncoding};
use rsa::RsaPrivateKey;
use serde_json::{json, Value};
use sha1::Sha1;
use sha2::Sha256;
use tokio::net::TcpListener;

pub const TEST_SKILL_ID: &str = "amzn1.ask.skill.e2e-test-1234";
pub const TEST_CERT_URL: &str = "https://s3.amazonaws.com/echo.api/echo-api-cert-test.pem";
pub const TEST_WRONG_SAN_CERT_URL: &str = "https://s3.amazonaws.com/echo.api/wrong-san.pem";

/// Cryptographic Alexa request signer backed by a real ephemeral RSA X.509 CA & leaf cert.
#[derive(Clone)]
pub struct TestAlexaPki {
    pub root_ca_der: Vec<u8>,
    pub valid_chain_pem: Vec<u8>,
    pub wrong_san_chain_pem: Vec<u8>,
    pub leaf_private_key: RsaPrivateKey,
    pub wrong_san_private_key: RsaPrivateKey,
}

impl TestAlexaPki {
    pub fn shared() -> Self {
        static PKI: OnceLock<TestAlexaPki> = OnceLock::new();
        PKI.get_or_init(Self::generate).clone()
    }

    pub fn generate() -> Self {
        let mut rng = rand::thread_rng();

        // Root CA (RSA 2048)
        let ca_rsa = RsaPrivateKey::new(&mut rng, 2048).expect("generate CA RSA key");
        let ca_pkcs8 = ca_rsa.to_pkcs8_pem(rsa::pkcs8::LineEnding::LF).unwrap();
        let ca_kp = KeyPair::from_pem(&ca_pkcs8).expect("CA keypair");
        let mut ca_params = CertificateParams::new(Vec::new()).unwrap();
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        ca_params
            .distinguished_name
            .push(DnType::CommonName, "RJ Test Root CA");
        let ca_cert = ca_params.self_signed(&ca_kp).expect("self-sign CA");

        // Valid Alexa leaf cert with SAN echo-api.amazon.com
        let leaf_rsa = RsaPrivateKey::new(&mut rng, 2048).expect("generate leaf RSA key");
        let leaf_pkcs8 = leaf_rsa.to_pkcs8_pem(rsa::pkcs8::LineEnding::LF).unwrap();
        let leaf_kp = KeyPair::from_pem(&leaf_pkcs8).expect("leaf keypair");
        let mut leaf_params = CertificateParams::new(Vec::new()).unwrap();
        leaf_params.subject_alt_names =
            vec![SanType::DnsName("echo-api.amazon.com".try_into().unwrap())];
        leaf_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        leaf_params.key_usages = vec![
            KeyUsagePurpose::DigitalSignature,
            KeyUsagePurpose::KeyEncipherment,
        ];
        let leaf_cert = leaf_params
            .signed_by(&leaf_kp, &ca_cert, &ca_kp)
            .expect("sign leaf cert");
        let valid_chain_pem = format!("{}\n{}", leaf_cert.pem(), ca_cert.pem()).into_bytes();

        // Wrong SAN leaf cert
        let bad_rsa = RsaPrivateKey::new(&mut rng, 2048).expect("generate bad RSA key");
        let bad_pkcs8 = bad_rsa.to_pkcs8_pem(rsa::pkcs8::LineEnding::LF).unwrap();
        let bad_kp = KeyPair::from_pem(&bad_pkcs8).expect("bad keypair");
        let mut bad_params = CertificateParams::new(Vec::new()).unwrap();
        bad_params.subject_alt_names =
            vec![SanType::DnsName("evil.example.com".try_into().unwrap())];
        bad_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let bad_cert = bad_params
            .signed_by(&bad_kp, &ca_cert, &ca_kp)
            .expect("sign bad cert");
        let wrong_san_chain_pem = format!("{}\n{}", bad_cert.pem(), ca_cert.pem()).into_bytes();

        Self {
            root_ca_der: ca_cert.der().to_vec(),
            valid_chain_pem,
            wrong_san_chain_pem,
            leaf_private_key: leaf_rsa,
            wrong_san_private_key: bad_rsa,
        }
    }

    pub fn sign_sha256(&self, body: &[u8]) -> String {
        let mut rng = rand::thread_rng();
        let key = SigningKey::<Sha256>::new(self.leaf_private_key.clone());
        let sig = key.sign_with_rng(&mut rng, body);
        STANDARD.encode(sig.to_bytes())
    }

    pub fn sign_sha1(&self, body: &[u8]) -> String {
        let mut rng = rand::thread_rng();
        let key = SigningKey::<Sha1>::new(self.leaf_private_key.clone());
        let sig = key.sign_with_rng(&mut rng, body);
        STANDARD.encode(sig.to_bytes())
    }

    pub fn sign_wrong_san_sha256(&self, body: &[u8]) -> String {
        let mut rng = rand::thread_rng();
        let key = SigningKey::<Sha256>::new(self.wrong_san_private_key.clone());
        let sig = key.sign_with_rng(&mut rng, body);
        STANDARD.encode(sig.to_bytes())
    }
}

pub struct MemoryCertFetcher {
    certs: HashMap<String, Vec<u8>>,
}

impl MemoryCertFetcher {
    pub fn from_pki(pki: &TestAlexaPki) -> Self {
        let mut certs = HashMap::new();
        certs.insert(TEST_CERT_URL.to_string(), pki.valid_chain_pem.clone());
        certs.insert(
            TEST_WRONG_SAN_CERT_URL.to_string(),
            pki.wrong_san_chain_pem.clone(),
        );
        Self { certs }
    }
}

#[async_trait]
impl CertFetcher for MemoryCertFetcher {
    async fn fetch_pem(&self, url: &str) -> Result<Vec<u8>, AppError> {
        self.certs
            .get(url)
            .cloned()
            .ok_or_else(|| AppError::unauthorized(format!("unknown test cert url: {url}")))
    }
}

/// Deterministic local media server simulating `googlevideo.com` M4A streams with HTTP Range support.
pub async fn spawn_mock_media_server(payloads: HashMap<String, Vec<u8>>) -> SocketAddr {
    let state = Arc::new(payloads);
    let app = Router::new()
        .route("/media/{id}", get(serve_media).head(serve_media))
        .with_state(state);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

async fn serve_media(
    State(map): State<Arc<HashMap<String, Vec<u8>>>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(bytes) = map.get(&id) else {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::empty())
            .unwrap();
    };
    let total = bytes.len();

    if let Some(range_hdr) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        if let Some(spec) = range_hdr.strip_prefix("bytes=") {
            let mut parts = spec.split('-');
            let start: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            let end: usize = parts
                .next()
                .and_then(|s| if s.is_empty() { None } else { s.parse().ok() })
                .unwrap_or(total.saturating_sub(1))
                .min(total.saturating_sub(1));

            if start <= end && start < total {
                let slice = bytes[start..=end].to_vec();
                return Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(header::CONTENT_TYPE, "audio/mp4")
                    .header(header::ACCEPT_RANGES, "bytes")
                    .header(
                        header::CONTENT_RANGE,
                        format!("bytes {start}-{end}/{total}"),
                    )
                    .header(header::CONTENT_LENGTH, slice.len().to_string())
                    .body(Body::from(slice))
                    .unwrap();
            }
        }
    }

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "audio/mp4")
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, total.to_string())
        .body(Body::from(bytes.clone()))
        .unwrap()
}

/// Deterministic YouTube catalog provider with multiple realistic English & Portuguese songs.
pub struct CatalogYouTubeProvider {
    pub media_addr: SocketAddr,
    pub tracks: Vec<Track>,
}

impl CatalogYouTubeProvider {
    pub fn with_default_songs(media_addr: SocketAddr) -> (Self, HashMap<String, Vec<u8>>) {
        let tracks = vec![
            Track {
                video_id: "mGgMZpGYiy8".into(),
                title: "Friday I'm in Love".into(),
                artist: "The Cure".into(),
                duration_secs: Some(215),
                thumbnail_url: Some("https://i.ytimg.com/vi/mGgMZpGYiy8/hqdefault.jpg".into()),
            },
            Track {
                video_id: "5NV6Rdv1a3I".into(),
                title: "Get Lucky".into(),
                artist: "Daft Punk".into(),
                duration_secs: Some(249),
                thumbnail_url: Some("https://i.ytimg.com/vi/5NV6Rdv1a3I/hqdefault.jpg".into()),
            },
            Track {
                video_id: "fJ9rUzIMcZQ".into(),
                title: "Bohemian Rhapsody".into(),
                artist: "Queen".into(),
                duration_secs: Some(354),
                thumbnail_url: Some("https://i.ytimg.com/vi/fJ9rUzIMcZQ/hqdefault.jpg".into()),
            },
            Track {
                video_id: "c5QfXjsoNe4".into(),
                title: "Garota de Ipanema".into(),
                artist: "Tom Jobim".into(),
                duration_secs: Some(212),
                thumbnail_url: Some("https://i.ytimg.com/vi/c5QfXjsoNe4/hqdefault.jpg".into()),
            },
            Track {
                video_id: "ePjtnSPFWK8".into(),
                title: "Evidências".into(),
                artist: "Chitãozinho e Xororó".into(),
                duration_secs: Some(278),
                thumbnail_url: Some("https://i.ytimg.com/vi/ePjtnSPFWK8/hqdefault.jpg".into()),
            },
            Track {
                video_id: "Zi_XLOBDo_Y".into(),
                title: "Billie Jean".into(),
                artist: "Michael Jackson".into(),
                duration_secs: Some(294),
                thumbnail_url: Some("https://i.ytimg.com/vi/Zi_XLOBDo_Y/hqdefault.jpg".into()),
            },
            Track {
                video_id: "jfKfPfyJRdk".into(),
                title: "lofi hip hop radio".into(),
                artist: "Lofi Girl".into(),
                duration_secs: Some(0),
                thumbnail_url: Some("https://i.ytimg.com/vi/jfKfPfyJRdk/hqdefault.jpg".into()),
            },
        ];

        let mut payloads = HashMap::new();
        for (idx, t) in tracks.iter().enumerate() {
            payloads.insert(
                t.video_id.clone(),
                synthetic_m4a_payload(&t.video_id, idx as u8),
            );
        }

        (Self { media_addr, tracks }, payloads)
    }
}

pub fn synthetic_m4a_payload(video_id: &str, seed: u8) -> Vec<u8> {
    // Realistic ISO BMFF / M4A header (`ftypM4A `) followed by deterministic 32KB song-unique audio data.
    let mut data = Vec::with_capacity(32_768);
    data.extend_from_slice(&[0x00, 0x00, 0x00, 0x18]);
    data.extend_from_slice(b"ftypM4A \x00\x00\x00\x00M4A mp42isom");
    data.extend_from_slice(video_id.as_bytes());
    while data.len() < 32_768 {
        let pos = data.len();
        data.push(seed.wrapping_add((pos % 251) as u8));
    }
    data
}

#[async_trait]
impl YouTubeProvider for CatalogYouTubeProvider {
    async fn search(&self, query: &str, limit: usize) -> Result<SearchOutcome, AppError> {
        let q = query.to_lowercase();
        if q.contains("nonexistent-song-xyz") {
            return Ok(SearchOutcome {
                tracks: vec![],
                is_playlist: false,
            });
        }
        if q.contains("list=pl") || q.contains("playlist") {
            return Ok(SearchOutcome {
                tracks: self.tracks.iter().take(3).cloned().collect(),
                is_playlist: true,
            });
        }

        // Match by video ID in URL or substring in title/artist
        let matched: Vec<Track> = self
            .tracks
            .iter()
            .filter(|t| {
                q.contains(&t.video_id.to_lowercase())
                    || t.title.to_lowercase().contains(&q)
                    || t.artist.to_lowercase().contains(&q)
                    || q.split_whitespace().any(|word| {
                        word.len() >= 4
                            && (t.title.to_lowercase().contains(word)
                                || t.artist.to_lowercase().contains(word))
                    })
            })
            .take(limit)
            .cloned()
            .collect();

        Ok(SearchOutcome {
            tracks: matched,
            is_playlist: false,
        })
    }

    async fn resolve_stream(&self, video_id: &str) -> Result<ResolvedStream, AppError> {
        Ok(ResolvedStream {
            video_id: video_id.to_string(),
            url: format!("http://{}/media/{video_id}", self.media_addr),
            content_type: "audio/mp4".to_string(),
            ext: "m4a".to_string(),
            requires_transcode: false,
            content_length: Some(32_768),
            expires_at_unix: Utc::now().timestamp() + 3600,
            http_headers: HashMap::new(),
        })
    }

    async fn check_available(&self) -> Result<String, AppError> {
        Ok("2026.12.06-test".to_string())
    }
}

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
        ffmpeg_bin: "ffmpeg".into(),
        yt_search_timeout: Duration::from_secs(6),
        yt_resolve_timeout: Duration::from_secs(15),
        yt_search_lang: "pt".into(),
        yt_search_region: "BR".into(),
        yt_search_candidates: 5,
        stream_upstream_timeout: Duration::from_secs(15),
        stream_cache_ttl: Duration::from_secs(600),
        stream_cache_max_entries: 64,
        default_locale: "en-US".into(),
        log_level: "error".into(),
        log_format: LogFormat::Pretty,
        mdc_fields: "all".into(),
        shutdown_timeout: Duration::from_secs(5),
        max_consecutive_failures: 2,
        autoplay_enabled: true,
        autoplay_queue_size: 8,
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

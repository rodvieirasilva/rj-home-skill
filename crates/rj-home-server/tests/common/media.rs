#![allow(dead_code)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use chrono::Utc;
use rj_home_core::playback::Track;
use rj_home_core::youtube::{ResolvedStream, SearchOutcome, YouTubeProvider};
use rj_home_core::AppError;
use tokio::net::TcpListener;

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

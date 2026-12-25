use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use rj_home_core::alexa::AlexaVerifier;
use rj_home_core::config::LogFormat;
use rj_home_core::playback::{PlaybackStore, Track};
use rj_home_core::youtube::{ResolvedStream, SearchOutcome, YouTubeProvider};
use rj_home_core::{AppError, Config};
use rj_home_server::{build_router, AppState};
use serde_json::Value;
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

async fn spawn_api_server() -> String {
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
        ffmpeg_bin: "ffmpeg".into(),
        yt_search_timeout: Duration::from_secs(6),
        yt_resolve_timeout: Duration::from_secs(15),
        yt_search_lang: "pt".into(),
        yt_search_region: "BR".into(),
        yt_search_candidates: 5,
        stream_upstream_timeout: Duration::from_secs(15),
        stream_cache_ttl: Duration::from_mins(10),
        stream_cache_max_entries: 32,
        default_locale: "en-US".into(),
        log_level: "error".into(),
        log_format: LogFormat::Pretty,
        mdc_fields: "all".into(),
        shutdown_timeout: Duration::from_secs(5),
        max_consecutive_failures: 2,
        autoplay_enabled: true,
        autoplay_queue_size: 8,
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_cli_commands_against_running_http_server() {
    let bin = env!("CARGO_BIN_EXE_rj-home");
    let base_url = spawn_api_server().await;

    // 1. --version --json & text
    let ver = Command::new(bin)
        .args(["--version", "--json"])
        .output()
        .unwrap();
    assert!(ver.status.success());
    assert_eq!(ver.stderr.len(), 0);
    let ver_json: Value = serde_json::from_slice(&ver.stdout).unwrap();
    assert_eq!(ver_json["name"], "rj-home");
    assert!(ver_json["commit_url"]
        .as_str()
        .unwrap()
        .starts_with("https://github.com/"));

    let ver_cmd = Command::new(bin).args(["version"]).output().unwrap();
    assert!(ver_cmd.status.success());
    assert!(String::from_utf8_lossy(&ver_cmd.stdout).contains("rj-home v"));

    // 2. search --resolve-stream --json and human text
    let search = Command::new(bin)
        .args([
            "--api-url",
            &base_url,
            "search",
            "Bohemian Rhapsody",
            "--resolve-stream",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(search.status.success());
    assert_eq!(search.stderr.len(), 0);
    let search_json: Value = serde_json::from_slice(&search.stdout).unwrap();
    assert_eq!(search_json["tracks"][0]["video_id"], "fJ9rUzIMcZQ");
    assert_eq!(search_json["resolved_stream"]["content_type"], "audio/mp4");
    assert!(search_json["signed_stream_url"]
        .as_str()
        .unwrap()
        .contains("/alexa/stream/"));

    let search_txt = Command::new(bin)
        .args([
            "--api-url",
            &base_url,
            "search",
            "Bohemian Rhapsody",
            "--resolve-stream",
        ])
        .output()
        .unwrap();
    assert!(search_txt.status.success());
    assert!(String::from_utf8_lossy(&search_txt.stdout).contains("Bohemian Rhapsody"));

    // 3. --dry-run across play, queue add, queue clear
    for args in [
        vec![
            "--api-url",
            &base_url,
            "--dry-run",
            "--json",
            "play",
            "Get Lucky",
        ],
        vec![
            "--api-url",
            &base_url,
            "--dry-run",
            "queue",
            "add",
            "Get Lucky",
        ],
        vec!["--api-url", &base_url, "--dry-run", "queue", "clear"],
    ] {
        let out = Command::new(bin).args(&args).output().unwrap();
        assert!(out.status.success(), "dry-run failed for {args:?}");
    }

    // 4. play, queue add, queue list (text & json), status (text & yaml)
    let play = Command::new(bin)
        .args(["--api-url", &base_url, "play", "Get Lucky", "--json"])
        .output()
        .unwrap();
    assert!(play.status.success());
    let play_json: Value = serde_json::from_slice(&play.stdout).unwrap();
    assert_eq!(play_json["queued"][0]["track"]["title"], "Get Lucky");

    let qadd = Command::new(bin)
        .args([
            "--api-url",
            &base_url,
            "queue",
            "add",
            "Garota de Ipanema",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(qadd.status.success());

    let qlist = Command::new(bin)
        .args(["--api-url", &base_url, "queue", "list", "--json"])
        .output()
        .unwrap();
    assert!(qlist.status.success());
    let qlist_json: Value = serde_json::from_slice(&qlist.stdout).unwrap();
    assert_eq!(qlist_json["items"].as_array().unwrap().len(), 2);

    let qlist_txt = Command::new(bin)
        .args(["--api-url", &base_url, "queue", "list"])
        .output()
        .unwrap();
    assert!(qlist_txt.status.success());
    assert!(String::from_utf8_lossy(&qlist_txt.stdout).contains("Garota de Ipanema"));

    let status = Command::new(bin)
        .args(["--api-url", &base_url, "status"])
        .output()
        .unwrap();
    assert!(status.status.success());
    let status_text = String::from_utf8(status.stdout).unwrap();
    assert!(status_text.contains("Get Lucky"));
    assert!(status_text.contains("Garota de Ipanema"));

    let status_yaml = Command::new(bin)
        .args(["--api-url", &base_url, "-o", "yaml", "status"])
        .output()
        .unwrap();
    assert!(status_yaml.status.success());
    assert!(String::from_utf8_lossy(&status_yaml.stdout).contains("scope_id"));

    let audits_json = Command::new(bin)
        .args(["--api-url", &base_url, "audits", "--limit", "5", "--json"])
        .output()
        .unwrap();
    assert!(audits_json.status.success());
    let audits_val: Value = serde_json::from_slice(&audits_json.stdout).unwrap();
    assert!(audits_val["audits"].as_array().unwrap().len() >= 2);

    let audits_txt = Command::new(bin)
        .args(["--api-url", &base_url, "audits", "--candidates"])
        .output()
        .unwrap();
    assert!(audits_txt.status.success());
    let audits_str = String::from_utf8_lossy(&audits_txt.stdout);
    assert!(audits_str.contains("Get Lucky"));
    assert!(audits_str.contains("cand 1:"));

    // 5. queue clear
    let clear = Command::new(bin)
        .args(["--api-url", &base_url, "queue", "clear", "--json"])
        .output()
        .unwrap();
    assert!(clear.status.success());
    let clear_json: Value = serde_json::from_slice(&clear.stdout).unwrap();
    assert_eq!(clear_json["cleared"], 2);

    // 6. completions bash
    let comp = Command::new(bin)
        .args(["completions", "bash"])
        .output()
        .unwrap();
    assert!(comp.status.success());
    assert!(String::from_utf8_lossy(&comp.stdout).contains("rj-home"));

    // 7. Unreachable server returns exit code 1 with structured error on stderr
    let fail = Command::new(bin)
        .args(["--api-url", "http://127.0.0.1:9", "status", "--json"])
        .output()
        .unwrap();
    assert_eq!(fail.status.code(), Some(1));
    assert_eq!(fail.stdout.len(), 0);
    assert!(String::from_utf8_lossy(&fail.stderr).contains("error"));

    // 8. No subcommand returns usage exit code 2
    let no_cmd = Command::new(bin).output().unwrap();
    assert_eq!(no_cmd.status.code(), Some(2));

    // 9. Stdio MCP bridge roundtrip (tools/list + invalid json parse error)
    let mut child = Command::new(bin)
        .args(["--api-url", &base_url, "mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"tools/list"}}"#).unwrap();
        writeln!(stdin, "not-json").unwrap();
    }
    let mcp_out = child.wait_with_output().unwrap();
    assert!(mcp_out.status.success());
    let mcp_stdout = String::from_utf8(mcp_out.stdout).unwrap();
    assert!(mcp_stdout.contains("rj_home_status"));
    assert!(mcp_stdout.contains("-32700"));

    // 10. Named playlists CLI workflow (add, list, show, play sequential & random, remove, delete)
    let pl_add = Command::new(bin)
        .args([
            "--api-url",
            &base_url,
            "playlist",
            "add",
            "Friday",
            "Bohemian Rhapsody",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(pl_add.status.success());
    let pl_add2 = Command::new(bin)
        .args([
            "--api-url",
            &base_url,
            "playlist",
            "add",
            "Friday",
            "Garota de Ipanema",
        ])
        .output()
        .unwrap();
    assert!(pl_add2.status.success());

    let pl_list = Command::new(bin)
        .args(["--api-url", &base_url, "playlist", "list"])
        .output()
        .unwrap();
    assert!(pl_list.status.success());
    assert!(String::from_utf8_lossy(&pl_list.stdout).contains("Friday (2 track(s))"));

    let pl_show = Command::new(bin)
        .args(["--api-url", &base_url, "playlist", "show", "Friday"])
        .output()
        .unwrap();
    assert!(pl_show.status.success());
    assert!(String::from_utf8_lossy(&pl_show.stdout).contains("Bohemian Rhapsody"));

    let pl_play_seq = Command::new(bin)
        .args(["--api-url", &base_url, "playlist", "play", "Friday"])
        .output()
        .unwrap();
    assert!(pl_play_seq.status.success());
    assert!(String::from_utf8_lossy(&pl_play_seq.stdout).contains("mode=sequential"));

    let pl_play_rnd = Command::new(bin)
        .args([
            "--api-url",
            &base_url,
            "playlist",
            "play",
            "Friday",
            "--random",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(pl_play_rnd.status.success());
    let pl_rnd_json: Value = serde_json::from_slice(&pl_play_rnd.stdout).unwrap();
    assert_eq!(pl_rnd_json["mode"], "random");

    let pl_rm = Command::new(bin)
        .args([
            "--api-url",
            &base_url,
            "playlist",
            "remove",
            "Friday",
            "fJ9rUzIMcZQ",
        ])
        .output()
        .unwrap();
    assert!(pl_rm.status.success());

    let pl_del = Command::new(bin)
        .args(["--api-url", &base_url, "playlist", "delete", "Friday"])
        .output()
        .unwrap();
    assert!(pl_del.status.success());
}

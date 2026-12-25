mod common;

use chrono::Utc;
use common::{
    build_alexa_intent, build_alexa_intent_at, build_alexa_launch, build_audio_player_event,
    spawn_test_server, TEST_CERT_URL, TEST_SKILL_ID, TEST_WRONG_SAN_CERT_URL,
};
use serde_json::{json, Value};

#[tokio::test]
async fn e2e_alexa_plays_different_songs_in_english_and_portuguese_and_streams_range_audio() {
    let srv = spawn_test_server().await;
    let device = "echo-living-room";

    let song_cases = vec![
        (
            "en-US",
            "Daft Punk Get Lucky",
            "5NV6Rdv1a3I",
            "Get Lucky",
            "Playing",
        ),
        (
            "en-US",
            "Bohemian Rhapsody Queen",
            "fJ9rUzIMcZQ",
            "Bohemian Rhapsody",
            "Playing",
        ),
        (
            "pt-BR",
            "Tom Jobim Garota de Ipanema",
            "c5QfXjsoNe4",
            "Garota de Ipanema",
            "Tocando",
        ),
        (
            "pt-BR",
            "Evidências",
            "ePjtnSPFWK8",
            "Evidências",
            "Tocando",
        ),
        (
            "en-US",
            "https://www.youtube.com/watch?v=Zi_XLOBDo_Y",
            "Zi_XLOBDo_Y",
            "Billie Jean",
            "Playing",
        ),
        (
            "en-US",
            "lofi hip hop",
            "jfKfPfyJRdk",
            "lofi hip hop radio",
            "Playing",
        ),
    ];

    for (locale, query, expected_vid, expected_title, expected_prefix) in song_cases {
        let req = build_alexa_intent(device, locale, "PlayMusicIntent", Some(query), None);
        let resp = srv.post_signed_alexa(&req).await;
        assert_eq!(resp.status(), 200, "failed for query={query}");
        assert!(resp.headers().get("x-request-id").is_some());

        let body: Value = resp.json().await.unwrap();
        let speech = body["response"]["outputSpeech"]["text"].as_str().unwrap();
        assert!(
            speech.starts_with(expected_prefix) && speech.contains(expected_title),
            "unexpected speech for {query}: {speech}"
        );

        let directives = body["response"]["directives"].as_array().unwrap();
        assert_eq!(directives.len(), 1);
        let play = &directives[0];
        assert_eq!(play["type"], "AudioPlayer.Play");
        assert_eq!(play["playBehavior"], "REPLACE_ALL");
        assert_eq!(play["audioItem"]["metadata"]["title"], expected_title);

        let stream_url = play["audioItem"]["stream"]["url"].as_str().unwrap();
        assert!(stream_url.contains("/alexa/stream/"));
        let token_val = play["audioItem"]["stream"]["token"].as_str().unwrap();
        assert!(token_val.starts_with(&format!("{expected_vid}:")));

        // Echo HEAD check
        let head_resp = srv.client.head(stream_url).send().await.unwrap();
        assert_eq!(head_resp.status(), 200);
        assert_eq!(head_resp.headers().get("accept-ranges").unwrap(), "bytes");
        assert_eq!(
            head_resp.headers().get("content-type").unwrap(),
            "audio/mp4"
        );

        // Echo Range GET chunk 1 (0..4095)
        let r1 = srv
            .client
            .get(stream_url)
            .header("Range", "bytes=0-4095")
            .send()
            .await
            .unwrap();
        assert_eq!(r1.status(), 206);
        assert_eq!(r1.headers().get("content-type").unwrap(), "audio/mp4");
        assert_eq!(
            r1.headers().get("content-range").unwrap(),
            "bytes 0-4095/32768"
        );
        let chunk1 = r1.bytes().await.unwrap();
        let expected_full = &srv.media_payloads[expected_vid];
        assert_eq!(&chunk1[..], &expected_full[0..=4095]);

        // Echo Range GET chunk 2 (4096..8191)
        let r2 = srv
            .client
            .get(stream_url)
            .header("Range", "bytes=4096-8191")
            .send()
            .await
            .unwrap();
        assert_eq!(r2.status(), 206);
        let chunk2 = r2.bytes().await.unwrap();
        assert_eq!(&chunk2[..], &expected_full[4096..=8191]);
    }
}

#[tokio::test]
async fn e2e_alexa_full_audio_player_lifecycle_queue_pause_resume_loop_and_failure_skip() {
    let srv = spawn_test_server().await;
    let device = "echo-bedroom";

    // 1. Launch on empty queue gives welcome + reprompt
    let launch_empty = srv
        .post_signed_alexa(&build_alexa_launch(device, "en-US"))
        .await;
    assert_eq!(launch_empty.status(), 200);
    let body: Value = launch_empty.json().await.unwrap();
    assert_eq!(body["response"]["shouldEndSession"], false);
    assert!(body["response"]["reprompt"]["outputSpeech"]["text"].is_string());

    // 1b. PlayMusicIntent without query elicits the query slot ("Qual música?" / "What song?")
    let elicit = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "pt-BR",
            "PlayMusicIntent",
            None,
            None,
        ))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(elicit["response"]["shouldEndSession"], false);
    assert_eq!(elicit["response"]["outputSpeech"]["text"], "Qual música?");
    assert_eq!(
        elicit["response"]["directives"][0]["type"],
        "Dialog.ElicitSlot"
    );
    assert_eq!(elicit["response"]["directives"][0]["slotToElicit"], "query");

    // 2. Play Song 1: Get Lucky
    let play1 = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "en-US",
            "PlayMusicIntent",
            Some("Get Lucky"),
            None,
        ))
        .await
        .json::<Value>()
        .await
        .unwrap();
    let tok1 = play1["response"]["directives"][0]["audioItem"]["stream"]["token"]
        .as_str()
        .unwrap()
        .to_string();

    // 3. Echo reports PlaybackStarted
    let started = srv
        .post_signed_alexa(&build_audio_player_event(
            device,
            "AudioPlayer.PlaybackStarted",
            &tok1,
            0,
            None,
        ))
        .await;
    assert_eq!(started.status(), 200);

    // 4. Queue Song 2 (Bohemian Rhapsody) & Song 3 (Garota de Ipanema)
    let q2 = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "en-US",
            "QueueMusicIntent",
            Some("Bohemian Rhapsody"),
            None,
        ))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert!(q2["response"]["outputSpeech"]["text"]
        .as_str()
        .unwrap()
        .contains("Bohemian Rhapsody"));

    let _q3 = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "pt-BR",
            "QueueMusicIntent",
            Some("Garota de Ipanema"),
            None,
        ))
        .await
        .json::<Value>()
        .await
        .unwrap();

    // 5. Ask "what's playing?" -> reports Get Lucky + 2 queued tracks
    let wp = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "en-US",
            "WhatsPlayingIntent",
            None,
            None,
        ))
        .await
        .json::<Value>()
        .await
        .unwrap();
    let wp_text = wp["response"]["outputSpeech"]["text"].as_str().unwrap();
    assert!(wp_text.contains("Get Lucky") && wp_text.contains('2'));

    // 6. Pause + PlaybackStopped at 47,500ms, then Resume -> resumes at exact 47,500ms
    let pause = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "en-US",
            "AMAZON.PauseIntent",
            None,
            Some(47_500),
        ))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        pause["response"]["directives"][0]["type"],
        "AudioPlayer.Stop"
    );

    let _stopped = srv
        .post_signed_alexa(&build_audio_player_event(
            device,
            "AudioPlayer.PlaybackStopped",
            &tok1,
            47_500,
            None,
        ))
        .await;

    let resumed = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "en-US",
            "AMAZON.ResumeIntent",
            None,
            None,
        ))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        resumed["response"]["directives"][0]["audioItem"]["stream"]["offsetInMilliseconds"],
        47_500
    );
    let tok1_resumed = resumed["response"]["directives"][0]["audioItem"]["stream"]["token"]
        .as_str()
        .unwrap()
        .to_string();

    // 7. PlaybackNearlyFinished -> auto-enqueues Song 2 (Bohemian Rhapsody) with expectedPreviousToken
    let nearly = srv
        .post_signed_alexa(&build_audio_player_event(
            device,
            "AudioPlayer.PlaybackNearlyFinished",
            &tok1_resumed,
            235_000,
            None,
        ))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert!(nearly["response"]["outputSpeech"].is_null());
    let enq = &nearly["response"]["directives"][0];
    assert_eq!(enq["type"], "AudioPlayer.Play");
    assert_eq!(enq["playBehavior"], "ENQUEUE");
    assert_eq!(
        enq["audioItem"]["stream"]["expectedPreviousToken"],
        tok1_resumed
    );
    assert_eq!(enq["audioItem"]["metadata"]["title"], "Bohemian Rhapsody");
    let tok2 = enq["audioItem"]["stream"]["token"]
        .as_str()
        .unwrap()
        .to_string();

    // 8. Loop ON -> PlaybackNearlyFinished repeats Bohemian Rhapsody instead of popping Song 3
    let _loop_on = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "en-US",
            "AMAZON.LoopOnIntent",
            None,
            None,
        ))
        .await;
    let nearly_loop = srv
        .post_signed_alexa(&build_audio_player_event(
            device,
            "AudioPlayer.PlaybackNearlyFinished",
            &tok2,
            340_000,
            None,
        ))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        nearly_loop["response"]["directives"][0]["audioItem"]["metadata"]["title"],
        "Bohemian Rhapsody"
    );
    let _loop_off = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "en-US",
            "AMAZON.LoopOffIntent",
            None,
            None,
        ))
        .await;

    // 9. StartOver -> restarts Bohemian Rhapsody at 0ms, then PlaybackFinished records it in history
    let start_over = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "en-US",
            "AMAZON.StartOverIntent",
            None,
            None,
        ))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        start_over["response"]["directives"][0]["audioItem"]["stream"]["offsetInMilliseconds"],
        0
    );
    let finished = srv
        .post_signed_alexa(&build_audio_player_event(
            device,
            "AudioPlayer.PlaybackFinished",
            &tok2,
            354_000,
            None,
        ))
        .await;
    assert_eq!(finished.status(), 200);

    // 10. PlaybackFailed -> gracefully skips to Song 3 (Garota de Ipanema)
    let failed = srv
        .post_signed_alexa(&build_audio_player_event(
            device,
            "AudioPlayer.PlaybackFailed",
            &tok2,
            1000,
            Some(json!({ "type": "MEDIA_ERROR_UNKNOWN", "message": "simulated failure" })),
        ))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        failed["response"]["directives"][0]["audioItem"]["metadata"]["title"],
        "Garota de Ipanema"
    );

    // 11. PreviousIntent -> jumps back to history track (Bohemian Rhapsody)
    let prev = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "en-US",
            "AMAZON.PreviousIntent",
            None,
            None,
        ))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        prev["response"]["directives"][0]["audioItem"]["metadata"]["title"],
        "Bohemian Rhapsody"
    );

    // 12. NextIntent -> returns to Garota de Ipanema (which PreviousIntent pushed to front!)
    let next = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "en-US",
            "AMAZON.NextIntent",
            None,
            None,
        ))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        next["response"]["directives"][0]["audioItem"]["metadata"]["title"],
        "Garota de Ipanema"
    );

    // 13. Shuffle + Help + Stop
    let _shuf = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "en-US",
            "AMAZON.ShuffleOnIntent",
            None,
            None,
        ))
        .await;
    let help = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "en-US",
            "AMAZON.HelpIntent",
            None,
            None,
        ))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(help["response"]["shouldEndSession"], false);
    let stop = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "en-US",
            "AMAZON.StopIntent",
            None,
            None,
        ))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        stop["response"]["directives"][0]["type"],
        "AudioPlayer.Stop"
    );
}

#[tokio::test]
async fn e2e_playlist_and_api_queue_bridge_to_alexa_launch() {
    let srv = spawn_test_server().await;

    // Queue a song via private REST API (as CLI does)
    let add_resp = srv
        .client
        .post(format!("{}/api/v1/queue", srv.base_url))
        .json(&json!({ "query": "Evidências" }))
        .send()
        .await
        .unwrap();
    assert_eq!(add_resp.status(), 200);

    // Now say "Alexa, open RJ Home" from an Echo -> automatically starts Evidências!
    let launch = srv
        .post_signed_alexa(&build_alexa_launch("echo-kitchen", "pt-BR"))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        launch["response"]["directives"][0]["audioItem"]["metadata"]["title"],
        "Evidências"
    );

    // Play a YouTube playlist URL via Alexa -> plays first track and enqueues remaining 2
    let pl_resp = srv
        .post_signed_alexa(&build_alexa_intent(
            "echo-kitchen",
            "en-US",
            "PlayMusicIntent",
            Some("https://www.youtube.com/playlist?list=PLtest123"),
            None,
        ))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert!(pl_resp["response"]["outputSpeech"]["text"]
        .as_str()
        .unwrap()
        .contains("queued 2 more tracks"));

    // Not-found song returns graceful localized speech instead of 500
    let not_found = srv
        .post_signed_alexa(&build_alexa_intent(
            "echo-kitchen",
            "pt-BR",
            "PlayMusicIntent",
            Some("nonexistent-song-xyz"),
            None,
        ))
        .await;
    assert_eq!(not_found.status(), 200);
    let nf_body: Value = not_found.json().await.unwrap();
    assert!(nf_body["response"]["outputSpeech"]["text"]
        .as_str()
        .unwrap()
        .contains("Não encontrei"));
}

#[tokio::test]
async fn e2e_alexa_security_verification_and_public_surface_isolation() {
    let srv = spawn_test_server().await;
    let payload = build_alexa_intent(
        "echo-sec",
        "en-US",
        "PlayMusicIntent",
        Some("Get Lucky"),
        None,
    );
    let raw = serde_json::to_vec(&payload).unwrap();

    // 1. Valid SHA-1 Signature fallback works
    let sig1 = srv.pki.sign_sha1(&raw);
    let ok_sha1 = srv
        .client
        .post(format!("{}/alexa", srv.base_url))
        .header("content-type", "application/json")
        .header("SignatureCertChainUrl", TEST_CERT_URL)
        .header("Signature", sig1)
        .body(raw.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(ok_sha1.status(), 200);

    // 2. Tampered body rejected with 401 RFC 9457
    let sig256 = srv.pki.sign_sha256(&raw);
    let mut tampered = raw.clone();
    tampered.push(b' ');
    let tampered_resp = srv
        .client
        .post(format!("{}/alexa", srv.base_url))
        .header("content-type", "application/json")
        .header("SignatureCertChainUrl", TEST_CERT_URL)
        .header("Signature-256", sig256)
        .body(tampered)
        .send()
        .await
        .unwrap();
    assert_eq!(tampered_resp.status(), 401);
    assert_eq!(
        tampered_resp.headers().get("content-type").unwrap(),
        "application/problem+json"
    );

    // 3. Expired timestamp (-200s) rejected with 401
    let old_payload = build_alexa_intent_at(
        TEST_SKILL_ID,
        "echo-sec",
        "en-US",
        "PlayMusicIntent",
        Some("Get Lucky"),
        None,
        Utc::now() - chrono::Duration::seconds(200),
    );
    let old_resp = srv.post_signed_alexa(&old_payload).await;
    assert_eq!(old_resp.status(), 401);

    // 4. Wrong Skill ID rejected with 403
    let wrong_skill = build_alexa_intent_at(
        "amzn1.ask.skill.wrong-attacker-id",
        "echo-sec",
        "en-US",
        "PlayMusicIntent",
        Some("Get Lucky"),
        None,
        Utc::now(),
    );
    let wrong_skill_resp = srv.post_signed_alexa(&wrong_skill).await;
    assert_eq!(wrong_skill_resp.status(), 403);

    // 5. Bad SignatureCertChainUrl (path traversal & wrong host) rejected with 401
    for bad_url in [
        "http://s3.amazonaws.com/echo.api/echo-api-cert-test.pem",
        "https://evil.example.com/echo.api/cert.pem",
        "https://s3.amazonaws.com/echo.api/../evil/cert.pem",
    ] {
        let resp = srv
            .client
            .post(format!("{}/alexa", srv.base_url))
            .header("content-type", "application/json")
            .header("SignatureCertChainUrl", bad_url)
            .header("Signature-256", srv.pki.sign_sha256(&raw))
            .body(raw.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 401, "expected 401 for bad url {bad_url}");
    }

    // 6. Wrong SAN certificate rejected with 401
    let wrong_san_resp = srv
        .client
        .post(format!("{}/alexa", srv.base_url))
        .header("content-type", "application/json")
        .header("SignatureCertChainUrl", TEST_WRONG_SAN_CERT_URL)
        .header("Signature-256", srv.pki.sign_wrong_san_sha256(&raw))
        .body(raw)
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_san_resp.status(), 401);

    // 7. Invalid & tampered stream tokens rejected with 401
    let bad_stream = srv
        .client
        .get(format!("{}/alexa/stream/not-a-valid-token", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_stream.status(), 401);

    // 8. Private routes never exposed under /alexa/*
    for path in [
        "/alexa/api/status",
        "/alexa/api/v1/status",
        "/alexa/api/v1/audits",
        "/alexa/metrics",
        "/alexa/healthz",
    ] {
        let r = srv
            .client
            .get(format!("{}{path}", srv.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(
            r.status(),
            404,
            "path {path} must not be mounted under /alexa"
        );
    }
}

#[tokio::test]
async fn e2e_operational_docs_metrics_and_mcp_endpoints() {
    let srv = spawn_test_server().await;

    let health = srv
        .client
        .get(format!("{}/healthz", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(health.status(), 200);

    let ready = srv
        .client
        .get(format!("{}/readyz", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(ready.status(), 200);

    let version: Value = srv
        .client
        .get(format!("{}/version", srv.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(version["version"].is_string());
    assert!(version["git_sha"].is_string());
    assert!(version["build_timestamp_utc"].is_string());

    let openapi: Value = srv
        .client
        .get(format!("{}/openapi.json", srv.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(openapi["openapi"], "3.1.0");
    assert!(openapi["paths"]["/alexa"].is_object());

    let docs = srv
        .client
        .get(format!("{}/docs", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(docs.status(), 200);

    let llms = srv
        .client
        .get(format!("{}/llms.txt", srv.base_url))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(llms.contains("POST /alexa"));

    // MCP initialize + tools/list + tools/call + Origin protection
    let bad_origin = srv
        .client
        .post(format!("{}/mcp", srv.base_url))
        .header("Origin", "https://evil.attacker.com")
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"initialize"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_origin.status(), 403);

    let mcp_list: Value = srv
        .client
        .post(format!("{}/mcp", srv.base_url))
        .header("Origin", "http://localhost:3000")
        .json(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(mcp_list["result"]["tools"].as_array().unwrap().len() >= 5);

    let mcp_call: Value = srv
        .client
        .post(format!("{}/mcp", srv.base_url))
        .json(&json!({
            "jsonrpc":"2.0",
            "id":3,
            "method":"tools/call",
            "params": { "name": "rj_home_search", "arguments": { "query": "Queen" } }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(mcp_call["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Bohemian Rhapsody"));

    // Exercise all remaining MCP tools + error branches
    for req_body in [
        json!({"jsonrpc":"2.0","id":4,"method":"initialize"}),
        json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"rj_home_play","arguments":{"query":"Get Lucky","replace_queue":true}}}),
        json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"rj_home_queue_add","arguments":{"query":"Garota de Ipanema"}}}),
        json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"rj_home_status","arguments":{}}}),
        json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"rj_home_queue_clear","arguments":{"dry_run":true}}}),
        json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"rj_home_queue_clear","arguments":{"dry_run":false}}}),
        json!({"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"unknown_tool","arguments":{}}}),
        json!({"jsonrpc":"2.0","id":11,"method":"unknown/method"}),
    ] {
        let r = srv
            .client
            .post(format!("{}/mcp", srv.base_url))
            .json(&req_body)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
    }

    // Exercise PlaybackController, SessionEndedRequest & malformed JSON
    for pc_type in [
        "PlaybackController.PlayCommandIssued",
        "PlaybackController.PauseCommandIssued",
        "PlaybackController.NextCommandIssued",
        "PlaybackController.PreviousCommandIssued",
        "SessionEndedRequest",
    ] {
        let ev = build_audio_player_event("echo-pc", pc_type, "tok", 0, None);
        let r = srv.post_signed_alexa(&ev).await;
        assert_eq!(r.status(), 200);
    }

    let bad_json = srv
        .client
        .post(format!("{}/alexa", srv.base_url))
        .header("content-type", "application/json")
        .body("{not valid json")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_json.status(), 400);

    // Exercise server binary CLI flags (--version --json and --migrate-only)
    let server_bin = env!("CARGO_BIN_EXE_rj-home-server");
    let ver_out = std::process::Command::new(server_bin)
        .args(["--version", "--json"])
        .output()
        .unwrap();
    assert!(ver_out.status.success());
    let ver_json: Value = serde_json::from_slice(&ver_out.stdout).unwrap();
    assert_eq!(ver_json["name"], "rj-home-server");

    let tmp_dir = tempfile::tempdir().unwrap();
    let tmp_db = tmp_dir.path().join("migrate-test.db");
    let mig_out = std::process::Command::new(server_bin)
        .env("DATABASE_PATH", &tmp_db)
        .arg("--migrate-only")
        .output()
        .unwrap();
    assert!(mig_out.status.success());
    assert!(tmp_db.exists());

    let metrics = srv
        .client
        .get(format!("{}/metrics", srv.base_url))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(metrics.contains("rj_home_http_requests_total"));
    assert!(metrics.contains("rj_home_http_request_duration_ms_bucket"));
}

struct FallbackProvider {
    upstream_url: String,
}

#[async_trait::async_trait]
impl rj_home_core::youtube::YouTubeProvider for FallbackProvider {
    async fn search(
        &self,
        _q: &str,
        _l: usize,
    ) -> Result<rj_home_core::youtube::SearchOutcome, rj_home_core::AppError> {
        Ok(rj_home_core::youtube::SearchOutcome {
            tracks: vec![],
            is_playlist: false,
        })
    }

    async fn resolve_stream(
        &self,
        video_id: &str,
    ) -> Result<rj_home_core::youtube::ResolvedStream, rj_home_core::AppError> {
        let transcode = video_id == "OpusTrack01";
        Ok(rj_home_core::youtube::ResolvedStream {
            video_id: video_id.to_string(),
            url: self.upstream_url.clone(),
            content_type: if transcode { "audio/aac" } else { "audio/mp4" }.to_string(),
            ext: if transcode { "webm" } else { "m4a" }.to_string(),
            requires_transcode: transcode,
            content_length: Some(24),
            expires_at_unix: Utc::now().timestamp() + 3600,
            http_headers: std::collections::HashMap::from([(
                "User-Agent".into(),
                "TestAgent".into(),
            )]),
        })
    }

    async fn check_available(&self) -> Result<String, rj_home_core::AppError> {
        Ok("mock".into())
    }
}

#[tokio::test]
async fn e2e_stream_fallbacks_403_yt_dlp_pipe_and_ffmpeg_transcode() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    use std::time::Duration;

    use axum::http::StatusCode;
    use axum::routing::get;
    use axum::Router;
    use rj_home_core::alexa::AlexaVerifier;
    use rj_home_core::config::LogFormat;
    use rj_home_core::playback::PlaybackStore;
    use rj_home_core::Config;
    use rj_home_server::{build_router, AppState};
    use tokio::net::TcpListener;

    // 1. Upstream server that always returns 403 Forbidden (simulates VEVO/YouTube 403)
    let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    let upstream_app = Router::new().route(
        "/forbidden",
        get(|| async { StatusCode::FORBIDDEN }).head(|| async { StatusCode::FORBIDDEN }),
    );
    tokio::spawn(async move {
        let _ = axum::serve(upstream_listener, upstream_app).await;
    });

    // 2. Stub yt-dlp & ffmpeg binaries outputting recognizable audio bytes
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
        ffmpeg_bin: fake_ff.to_string_lossy().into_owned(),
        yt_search_timeout: Duration::from_secs(5),
        yt_resolve_timeout: Duration::from_secs(5),
        yt_search_lang: "pt".into(),
        yt_search_region: "BR".into(),
        yt_search_candidates: 5,
        stream_upstream_timeout: Duration::from_secs(5),
        stream_cache_ttl: Duration::from_mins(5),
        stream_cache_max_entries: 16,
        default_locale: "en-US".into(),
        log_level: "error".into(),
        log_format: LogFormat::Pretty,
        mdc_fields: "all".into(),
        shutdown_timeout: Duration::from_secs(5),
        max_consecutive_failures: 2,
        autoplay_enabled: true,
        autoplay_queue_size: 8,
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

    // Case A: Upstream returns 403 -> HEAD returns 200 with metadata, GET falls back to yt-dlp pipe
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

    // Case B: Non-M4A opus track -> transcodes cleanly via ffmpeg pipe as audio/aac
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

#[tokio::test]
async fn e2e_named_playlists_friday_add_list_and_play_sequential_or_random() {
    let srv = spawn_test_server().await;
    let device = "echo-friday";

    // 1. Add songs to playlist "Friday" via REST API + Alexa voice intents
    let r1 = srv
        .client
        .post(format!("{}/api/v1/playlists/Friday/tracks", srv.base_url))
        .json(&json!({ "query": "Friday I'm in Love" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), 200);

    // Add a second song via Alexa AddSongToPlaylistIntent
    let mut add_song_req =
        build_alexa_intent(device, "pt-BR", "AddSongToPlaylistIntent", None, None);
    add_song_req["request"]["intent"]["slots"] = json!({
        "song": { "name": "song", "value": "Get Lucky" },
        "playlist": { "name": "playlist", "value": "Friday" }
    });
    let add_song_resp = srv
        .post_signed_alexa(&add_song_req)
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert!(add_song_resp["response"]["outputSpeech"]["text"]
        .as_str()
        .unwrap()
        .contains("Friday"));

    // Play Bohemian Rhapsody then save current track to Friday via AddCurrentToPlaylistIntent
    let _ = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "en-US",
            "PlayMusicIntent",
            Some("Bohemian Rhapsody"),
            None,
        ))
        .await;
    let mut add_cur_req =
        build_alexa_intent(device, "en-US", "AddCurrentToPlaylistIntent", None, None);
    add_cur_req["request"]["intent"]["slots"] = json!({
        "playlist": { "name": "playlist", "value": "Friday" }
    });
    let add_cur_resp = srv
        .post_signed_alexa(&add_cur_req)
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert!(add_cur_resp["response"]["outputSpeech"]["text"]
        .as_str()
        .unwrap()
        .contains("3 tracks"));

    // 2. ListPlaylistsIntent announces Friday (3)
    let list_resp = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "en-US",
            "ListPlaylistsIntent",
            None,
            None,
        ))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert!(list_resp["response"]["outputSpeech"]["text"]
        .as_str()
        .unwrap()
        .contains("Friday (3)"));

    // 3. PlayPlaylistIntent (sequential) starts with track #1 ("Friday I'm in Love") and queues #2 & #3
    let mut play_seq_req = build_alexa_intent(device, "en-US", "PlayPlaylistIntent", None, None);
    play_seq_req["request"]["intent"]["slots"] = json!({
        "playlist": { "name": "playlist", "value": "Friday" }
    });
    let seq_resp = srv
        .post_signed_alexa(&play_seq_req)
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        seq_resp["response"]["directives"][0]["audioItem"]["metadata"]["title"],
        "Friday I'm in Love"
    );
    assert!(seq_resp["response"]["outputSpeech"]["text"]
        .as_str()
        .unwrap()
        .contains("in order"));

    // 4. ShufflePlaylistIntent (random) plays a track from Friday in pt-BR and enables shuffle
    let mut play_rnd_req = build_alexa_intent(device, "pt-BR", "ShufflePlaylistIntent", None, None);
    play_rnd_req["request"]["intent"]["slots"] = json!({
        "playlist": { "name": "playlist", "value": "Friday" }
    });
    let rnd_resp = srv
        .post_signed_alexa(&play_rnd_req)
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert!(rnd_resp["response"]["outputSpeech"]["text"]
        .as_str()
        .unwrap()
        .contains("aleatório"));
    assert_eq!(
        rnd_resp["response"]["directives"][0]["type"],
        "AudioPlayer.Play"
    );

    // 5. MCP playlist tools work cleanly
    for req_body in [
        json!({"jsonrpc":"2.0","id":20,"method":"tools/call","params":{"name":"rj_home_playlist_list","arguments":{}}}),
        json!({"jsonrpc":"2.0","id":21,"method":"tools/call","params":{"name":"rj_home_playlist_add","arguments":{"playlist":"Friday","query":"Garota de Ipanema"}}}),
        json!({"jsonrpc":"2.0","id":22,"method":"tools/call","params":{"name":"rj_home_playlist_play","arguments":{"playlist":"Friday","mode":"random"}}}),
    ] {
        let r = srv
            .client
            .post(format!("{}/mcp", srv.base_url))
            .json(&req_body)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
    }

    // 6. REST GET / DELETE playlist track & playlist
    let detail: Value = srv
        .client
        .get(format!("{}/api/v1/playlists/Friday", srv.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["tracks"].as_array().unwrap().len(), 4);

    let play_api = srv
        .client
        .post(format!("{}/api/v1/playlists/Friday/play", srv.base_url))
        .json(&json!({ "mode": "sequential" }))
        .send()
        .await
        .unwrap();
    assert_eq!(play_api.status(), 200);

    let rm_track = srv
        .client
        .delete(format!(
            "{}/api/v1/playlists/Friday/tracks/5NV6Rdv1a3I",
            srv.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(rm_track.status(), 200);

    let del_pl = srv
        .client
        .delete(format!("{}/api/v1/playlists/Friday", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(del_pl.status(), 200);
}

#[tokio::test]
async fn e2e_voice_search_normalization_and_audit_trail() {
    let srv = spawn_test_server().await;

    // Signed pt-BR request with leading verb ("tocar ") leaking into the query slot.
    let payload = build_alexa_intent(
        "echo-audit",
        "pt-BR",
        "PlayMusicIntent",
        Some("tocar Garota de Ipanema"),
        None,
    );
    let resp = srv.post_signed_alexa(&payload).await;
    assert_eq!(resp.status(), 200);

    let audits: Value = srv
        .client
        .get(format!("{}/api/v1/audits?limit=5", srv.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let rows = audits["audits"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let latest = &rows[0];
    assert_eq!(latest["source"], "alexa");
    assert_eq!(latest["intent"], "PlayMusicIntent");
    assert_eq!(latest["locale"], "pt-BR");
    assert_eq!(latest["search_lang"], "pt");
    assert_eq!(latest["search_region"], "BR");
    assert_eq!(latest["raw_query"], "tocar Garota de Ipanema");
    assert_eq!(latest["normalized_query"], "Garota de Ipanema");
    assert_eq!(latest["outcome"], "played");
    assert!(latest["chosen_video_id"].is_string());
    assert_eq!(latest["candidates"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn e2e_youtube_radio_autoplay_seeds_and_refills_on_nearly_finished() {
    use std::time::Duration;

    use common::build_audio_player_event;
    use rj_home_core::playback::Track;
    use rj_home_core::youtube::{ResolvedStream, SearchOptions, SearchOutcome, YouTubeProvider};
    use rj_home_core::{AppError, Config};
    use rj_home_server::{build_router, AppState};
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
        stream_signing_secret: "autoplay-test-fixture-value-00000".to_string(), // gitleaks:allow
        stream_token_ttl_secs: 3600,
        database_path: ":memory:".into(),
        yt_dlp_bin: "yt-dlp".into(),
        ffmpeg_bin: "ffmpeg".into(),
        yt_search_timeout: Duration::from_secs(5),
        yt_resolve_timeout: Duration::from_secs(5),
        yt_search_lang: "pt".into(),
        yt_search_region: "BR".into(),
        yt_search_candidates: 5,
        stream_upstream_timeout: Duration::from_secs(5),
        stream_cache_ttl: Duration::from_mins(5),
        stream_cache_max_entries: 16,
        default_locale: "pt-BR".into(),
        log_level: "error".into(),
        log_format: rj_home_core::config::LogFormat::Pretty,
        mdc_fields: "all".into(),
        shutdown_timeout: Duration::from_secs(5),
        max_consecutive_failures: 2,
        autoplay_enabled: true,
        autoplay_queue_size: 4,
    };

    let state = AppState::with_dependencies(
        config,
        rj_home_core::playback::PlaybackStore::open_in_memory().unwrap(),
        std::sync::Arc::new(RadioProvider),
        std::sync::Arc::new(
            rj_home_core::alexa::AlexaVerifier::production(false, None, 150).unwrap(),
        ),
    )
    .unwrap();
    let router = build_router(state);
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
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

    // Wait briefly for background autoplay seeding to populate the queue.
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
    assert_eq!(
        queued_len, 2,
        "background Radio Mix should enqueue 2 related tracks"
    );

    // First PlaybackNearlyFinished pops track #1 from autoplay queue ("I Heard It Through The Grapevine").
    let nf1 = build_audio_player_event(
        "echo-radio",
        "AudioPlayer.PlaybackNearlyFinished",
        &token1,
        190_000,
        None,
    );
    let nf1_resp: Value = client
        .post(format!("{base_url}/alexa"))
        .json(&nf1)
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

    // Clear queue to test on-demand continuous Radio refill on PlaybackNearlyFinished.
    client
        .delete(format!("{base_url}/api/v1/queue?scope=device:echo-radio"))
        .send()
        .await
        .unwrap();

    let nf2 = build_audio_player_event(
        "echo-radio",
        "AudioPlayer.PlaybackNearlyFinished",
        &token2,
        210_000,
        None,
    );
    let nf2_resp: Value = client
        .post(format!("{base_url}/alexa"))
        .json(&nf2)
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
}

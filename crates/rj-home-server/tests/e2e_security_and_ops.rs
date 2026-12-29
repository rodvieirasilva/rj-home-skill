mod common;

use chrono::Utc;
use common::{
    build_alexa_intent, build_alexa_intent_at, build_audio_player_event, spawn_test_server,
    TEST_CERT_URL, TEST_SKILL_ID, TEST_WRONG_SAN_CERT_URL,
};
use serde_json::{json, Value};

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

    let old_payload = build_alexa_intent_at(
        TEST_SKILL_ID,
        "echo-sec",
        "en-US",
        "PlayMusicIntent",
        Some("Get Lucky"),
        None,
        Utc::now() - chrono::Duration::seconds(200),
    );
    assert_eq!(srv.post_signed_alexa(&old_payload).await.status(), 401);

    let wrong_skill = build_alexa_intent_at(
        "amzn1.ask.skill.wrong-attacker-id",
        "echo-sec",
        "en-US",
        "PlayMusicIntent",
        Some("Get Lucky"),
        None,
        Utc::now(),
    );
    assert_eq!(srv.post_signed_alexa(&wrong_skill).await.status(), 403);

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

    let bad_stream = srv
        .client
        .get(format!("{}/alexa/stream/not-a-valid-token", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_stream.status(), 401);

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
        assert_eq!(r.status(), 404, "path {path} must not be under /alexa");
    }
}

#[tokio::test]
async fn e2e_operational_docs_metrics_and_mcp_endpoints() {
    let srv = spawn_test_server().await;

    for path in ["/healthz", "/readyz", "/docs"] {
        let r = srv
            .client
            .get(format!("{}{path}", srv.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
    }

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
    assert!(openapi["paths"]["/alexa/stream/{token}"]["head"].is_object());
    assert!(openapi["paths"]["/api/v1/audits"]["get"].is_object());
    assert!(openapi["paths"]["/api/v1/playlists/{name}/tracks/{video_id}"]["delete"].is_object());

    // Verify RFC 9457 ProblemDetails on /api/v1/* always carries request_id
    let bad_api = srv
        .client
        .post(format!("{}/api/v1/play", srv.base_url))
        .header("x-request-id", "test-req-9457")
        .json(&json!({"query": ""}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_api.status(), 400);
    assert_eq!(
        bad_api.headers().get("content-type").unwrap(),
        "application/problem+json"
    );
    let problem: Value = bad_api.json().await.unwrap();
    assert_eq!(problem["request_id"], "test-req-9457");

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

    for pc_type in [
        "PlaybackController.PlayCommandIssued",
        "PlaybackController.PauseCommandIssued",
        "PlaybackController.NextCommandIssued",
        "PlaybackController.PreviousCommandIssued",
        "SessionEndedRequest",
    ] {
        let ev = build_audio_player_event("echo-pc", pc_type, "tok", 0, None);
        assert_eq!(srv.post_signed_alexa(&ev).await.status(), 200);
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

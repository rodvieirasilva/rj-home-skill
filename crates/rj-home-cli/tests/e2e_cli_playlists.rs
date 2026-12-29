mod common;

use std::process::Command;

use serde_json::Value;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_cli_named_playlists_workflow() {
    let bin = env!("CARGO_BIN_EXE_rj-home");
    let base_url = common::spawn_api_server().await;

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

    let pl_list_table = Command::new(bin)
        .args(["--api-url", &base_url, "-o", "table", "playlist", "list"])
        .output()
        .unwrap();
    assert!(pl_list_table.status.success());
    let pl_table_str = String::from_utf8_lossy(&pl_list_table.stdout);
    assert!(pl_table_str.contains("PLAYLIST") && pl_table_str.contains("Friday"));

    let pl_rm_dry = Command::new(bin)
        .args([
            "--api-url",
            &base_url,
            "--dry-run",
            "--json",
            "playlist",
            "remove",
            "Friday",
            "fJ9rUzIMcZQ",
        ])
        .output()
        .unwrap();
    assert!(pl_rm_dry.status.success());
    let rm_dry_json: Value = serde_json::from_slice(&pl_rm_dry.stdout).unwrap();
    assert_eq!(rm_dry_json["dry_run"], true);
    assert_eq!(rm_dry_json["action"], "playlist_remove");

    for dry_args in [
        vec!["playlist", "add", "Friday", "Queen"],
        vec!["playlist", "play", "Friday"],
        vec!["playlist", "delete", "Friday"],
        vec!["queue", "add", "Queen"],
        vec!["queue", "clear"],
        vec!["seek", "--delta", "30"],
        vec!["whatsapp"],
    ] {
        let out = Command::new(bin)
            .args(["--api-url", &base_url, "--dry-run"])
            .args(&dry_args)
            .output()
            .unwrap();
        assert!(out.status.success(), "dry-run failed for {dry_args:?}");
        assert!(String::from_utf8_lossy(&out.stdout).contains("[dry-run]"));
    }

    for table_args in [
        vec!["status"],
        vec!["queue", "list"],
        vec!["search", "Bohemian"],
        vec!["audits"],
    ] {
        let out = Command::new(bin)
            .args(["--api-url", &base_url, "-o", "table"])
            .args(&table_args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "table output failed for {table_args:?}"
        );
    }

    // Load a current track on scope `device:cli-test` via Alexa PlayMusicIntent so live seek succeeds.
    let http = reqwest::Client::new();
    let play_intent = serde_json::json!({
        "version": "1.0",
        "context": {
            "System": {
                "application": { "applicationId": "amzn1.ask.skill.cli" },
                "user": { "userId": "u1" },
                "device": { "deviceId": "cli-test" }
            }
        },
        "request": {
            "type": "IntentRequest",
            "requestId": "req-cli-seek-1",
            "timestamp": chrono::Utc::now().to_rfc3339(),
            "locale": "en-US",
            "intent": {
                "name": "PlayMusicIntent",
                "slots": { "query": { "name": "query", "value": "Bohemian Rhapsody" } }
            }
        }
    });
    let alexa_resp = http
        .post(format!("{base_url}/alexa"))
        .json(&play_intent)
        .send()
        .await
        .unwrap();
    assert!(alexa_resp.status().is_success());

    let seek_live = Command::new(bin)
        .args([
            "--api-url",
            &base_url,
            "--scope",
            "device:cli-test",
            "seek",
            "--delta",
            "30",
        ])
        .output()
        .unwrap();
    assert!(
        seek_live.status.success(),
        "seek failed: {}",
        String::from_utf8_lossy(&seek_live.stderr)
    );
    assert!(String::from_utf8_lossy(&seek_live.stdout).contains("Updated offset"));

    let seek_to_json = Command::new(bin)
        .args([
            "--api-url",
            &base_url,
            "--scope",
            "device:cli-test",
            "--json",
            "seek",
            "--to",
            "45",
        ])
        .output()
        .unwrap();
    assert!(seek_to_json.status.success());
    let seek_val: Value = serde_json::from_slice(&seek_to_json.stdout).unwrap();
    assert_eq!(seek_val["offset_ms"], 45_000);

    // Without Waxum configured on the test server, whatsapp returns a clean non-zero error.
    let wa_err = Command::new(bin)
        .args([
            "--api-url",
            &base_url,
            "--scope",
            "device:cli-test",
            "whatsapp",
        ])
        .output()
        .unwrap();
    assert!(!wa_err.status.success());

    let pl_rm = Command::new(bin)
        .args([
            "--api-url",
            &base_url,
            "--yes",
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

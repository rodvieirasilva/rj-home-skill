mod common;

use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::Value;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_cli_commands_against_running_http_server() {
    let bin = env!("CARGO_BIN_EXE_rj-home");
    let base_url = common::spawn_api_server().await;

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

    let clear = Command::new(bin)
        .args(["--api-url", &base_url, "queue", "clear", "--json"])
        .output()
        .unwrap();
    assert!(clear.status.success());
    let clear_json: Value = serde_json::from_slice(&clear.stdout).unwrap();
    assert_eq!(clear_json["cleared"], 2);

    let comp = Command::new(bin)
        .args(["completions", "bash"])
        .output()
        .unwrap();
    assert!(comp.status.success());
    assert!(String::from_utf8_lossy(&comp.stdout).contains("rj-home"));

    let fail = Command::new(bin)
        .args(["--api-url", "http://127.0.0.1:9", "status", "--json"])
        .output()
        .unwrap();
    assert_eq!(fail.status.code(), Some(1));
    assert_eq!(fail.stdout.len(), 0);
    assert!(String::from_utf8_lossy(&fail.stderr).contains("error"));

    let no_cmd = Command::new(bin).output().unwrap();
    assert_eq!(no_cmd.status.code(), Some(2));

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
}

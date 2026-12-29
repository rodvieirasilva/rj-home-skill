mod common;

use common::{build_alexa_intent, spawn_test_server};
use serde_json::{json, Value};

#[tokio::test]
async fn e2e_named_playlists_friday_add_list_and_play_sequential_or_random() {
    let srv = spawn_test_server().await;
    let device = "echo-friday";

    let r1 = srv
        .client
        .post(format!("{}/api/v1/playlists/Friday/tracks", srv.base_url))
        .json(&json!({ "query": "Friday I'm in Love" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), 200);

    let mut add_song_req =
        build_alexa_intent(device, "pt-BR", "AddSongToPlaylistIntent", None, None);
    add_song_req["request"]["intent"]["slots"] = json!({
        "song": { "name": "song", "value": "Get Lucky" },
        "playlist": { "name": "playlist", "value": "Friday" }
    });
    let add_song_resp: Value = srv
        .post_signed_alexa(&add_song_req)
        .await
        .json()
        .await
        .unwrap();
    assert!(add_song_resp["response"]["outputSpeech"]["text"]
        .as_str()
        .unwrap()
        .contains("Friday"));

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
    let add_cur_resp: Value = srv
        .post_signed_alexa(&add_cur_req)
        .await
        .json()
        .await
        .unwrap();
    assert!(add_cur_resp["response"]["outputSpeech"]["text"]
        .as_str()
        .unwrap()
        .contains("3 tracks"));

    let list_resp: Value = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "en-US",
            "ListPlaylistsIntent",
            None,
            None,
        ))
        .await
        .json()
        .await
        .unwrap();
    assert!(list_resp["response"]["outputSpeech"]["text"]
        .as_str()
        .unwrap()
        .contains("Friday (3)"));

    let mut play_seq_req = build_alexa_intent(device, "en-US", "PlayPlaylistIntent", None, None);
    play_seq_req["request"]["intent"]["slots"] = json!({
        "playlist": { "name": "playlist", "value": "Friday" }
    });
    let seq_resp: Value = srv
        .post_signed_alexa(&play_seq_req)
        .await
        .json()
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

    let mut play_rnd_req = build_alexa_intent(device, "pt-BR", "ShufflePlaylistIntent", None, None);
    play_rnd_req["request"]["intent"]["slots"] = json!({
        "playlist": { "name": "playlist", "value": "Friday" }
    });
    let rnd_resp: Value = srv
        .post_signed_alexa(&play_rnd_req)
        .await
        .json()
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

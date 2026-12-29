mod common;

use common::{build_alexa_intent, build_alexa_launch, spawn_test_server};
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

        let head_resp = srv.client.head(stream_url).send().await.unwrap();
        assert_eq!(head_resp.status(), 200);
        assert_eq!(head_resp.headers().get("accept-ranges").unwrap(), "bytes");
        assert_eq!(
            head_resp.headers().get("content-type").unwrap(),
            "audio/mp4"
        );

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
async fn e2e_playlist_and_api_queue_bridge_to_alexa_launch() {
    let srv = spawn_test_server().await;

    let add_resp = srv
        .client
        .post(format!("{}/api/v1/queue", srv.base_url))
        .json(&json!({ "query": "Evidências" }))
        .send()
        .await
        .unwrap();
    assert_eq!(add_resp.status(), 200);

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

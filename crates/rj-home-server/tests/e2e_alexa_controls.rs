mod common;

use chrono::Utc;
use common::{build_alexa_intent, spawn_test_server, TEST_SKILL_ID};
use serde_json::{json, Value};

#[tokio::test]
async fn e2e_start_over_while_playing_changes_song_without_session_and_repeat_restarts_track() {
    let srv = spawn_test_server().await;
    let device = "echo-kitchen";

    let play1: Value = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "pt-BR",
            "PlayMusicIntent",
            Some("Daft Punk Get Lucky"),
            None,
        ))
        .await
        .json()
        .await
        .unwrap();
    let token1 = play1["response"]["directives"][0]["audioItem"]["stream"]["token"]
        .as_str()
        .unwrap()
        .to_string();

    // Out-of-session AMAZON.StartOverIntent ("Alexa, reiniciar") while AudioPlayer is playing
    let sessionless_start_over = json!({
        "version": "1.0",
        "context": {
            "System": {
                "application": { "applicationId": TEST_SKILL_ID },
                "user": { "userId": "amzn1.ask.account.TESTUSER" },
                "device": { "deviceId": device }
            },
            "AudioPlayer": {
                "token": token1,
                "offsetInMilliseconds": 42_000,
                "playerActivity": "PLAYING"
            }
        },
        "request": {
            "type": "IntentRequest",
            "requestId": format!("amzn1.echo-api.request.{}", uuid::Uuid::new_v4()),
            "timestamp": Utc::now().to_rfc3339(),
            "locale": "pt-BR",
            "intent": { "name": "AMAZON.StartOverIntent", "slots": {} }
        }
    });
    let restart_resp: Value = srv
        .post_signed_alexa(&sessionless_start_over)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(restart_resp["response"]["shouldEndSession"], false);
    assert_eq!(
        restart_resp["response"]["outputSpeech"]["text"],
        "Qual música?"
    );
    assert_eq!(
        restart_resp["response"]["directives"][0]["type"],
        "Dialog.ElicitSlot"
    );
    assert_eq!(
        restart_resp["response"]["directives"][0]["updatedIntent"]["name"],
        "PlayMusicIntent"
    );

    let play2: Value = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "pt-BR",
            "PlayMusicIntent",
            Some("Tom Jobim Garota de Ipanema"),
            None,
        ))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        play2["response"]["directives"][0]["audioItem"]["metadata"]["title"],
        "Garota de Ipanema"
    );

    let repeat_resp: Value = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "pt-BR",
            "AMAZON.RepeatIntent",
            None,
            None,
        ))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        repeat_resp["response"]["directives"][0]["audioItem"]["stream"]["offsetInMilliseconds"],
        0
    );

    let idle_repeat: Value = srv
        .post_signed_alexa(&build_alexa_intent(
            "echo-idle-repeat",
            "pt-BR",
            "AMAZON.RepeatIntent",
            None,
            None,
        ))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(idle_repeat["response"]["shouldEndSession"], true);
    assert!(idle_repeat["response"]["outputSpeech"]["text"]
        .as_str()
        .unwrap()
        .contains("Nada está tocando"));

    // Greedy AMAZON.SearchQuery capture of generic prompt phrases still elicits "Qual música?"
    for phrase in [
        "escolher música",
        "trocar música",
        "reiniciar",
        "change song",
    ] {
        let prompt_resp: Value = srv
            .post_signed_alexa(&build_alexa_intent(
                device,
                "pt-BR",
                "PlayMusicIntent",
                Some(phrase),
                None,
            ))
            .await
            .json()
            .await
            .unwrap();
        assert_eq!(prompt_resp["response"]["shouldEndSession"], false);
        assert_eq!(
            prompt_resp["response"]["outputSpeech"]["text"],
            "Qual música?"
        );
        assert_eq!(
            prompt_resp["response"]["directives"][0]["type"],
            "Dialog.ElicitSlot"
        );
    }
}

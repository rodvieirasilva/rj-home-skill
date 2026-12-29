mod common;

use common::{
    build_alexa_intent, build_alexa_launch, build_audio_player_event, spawn_test_server,
    TestServerHandle,
};
use serde_json::{json, Value};

async fn post_json(srv: &TestServerHandle, payload: &Value) -> Value {
    srv.post_signed_alexa(payload).await.json().await.unwrap()
}

#[tokio::test]
async fn e2e_alexa_full_audio_player_lifecycle_queue_pause_resume_loop_and_failure_skip() {
    let srv = spawn_test_server().await;
    let device = "echo-bedroom";

    // 1. Launch on empty queue elicits PlayMusicIntent.query with welcome + reprompt
    let launch_empty = post_json(&srv, &build_alexa_launch(device, "en-US")).await;
    assert_eq!(launch_empty["response"]["shouldEndSession"], false);
    assert!(launch_empty["response"]["reprompt"]["outputSpeech"]["text"].is_string());
    assert_eq!(
        launch_empty["response"]["directives"][0]["type"],
        "Dialog.ElicitSlot"
    );
    assert_eq!(
        launch_empty["response"]["directives"][0]["updatedIntent"]["name"],
        "PlayMusicIntent"
    );

    // 1b. PlayMusicIntent without query elicits the query slot ("Qual música?")
    let elicit = post_json(
        &srv,
        &build_alexa_intent(device, "pt-BR", "PlayMusicIntent", None, None),
    )
    .await;
    assert_eq!(elicit["response"]["shouldEndSession"], false);
    assert_eq!(elicit["response"]["outputSpeech"]["text"], "Qual música?");
    assert_eq!(
        elicit["response"]["directives"][0]["type"],
        "Dialog.ElicitSlot"
    );

    // 2. Play Song 1 (Get Lucky) + PlaybackStarted
    let play1 = post_json(
        &srv,
        &build_alexa_intent(device, "en-US", "PlayMusicIntent", Some("Get Lucky"), None),
    )
    .await;
    let tok1 = play1["response"]["directives"][0]["audioItem"]["stream"]["token"]
        .as_str()
        .unwrap()
        .to_string();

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

    // 3. Queue Song 2 (Bohemian Rhapsody) & Song 3 (Garota de Ipanema) + WhatsPlaying
    let q2 = post_json(
        &srv,
        &build_alexa_intent(
            device,
            "en-US",
            "QueueMusicIntent",
            Some("Bohemian Rhapsody"),
            None,
        ),
    )
    .await;
    assert!(q2["response"]["outputSpeech"]["text"]
        .as_str()
        .unwrap()
        .contains("Bohemian Rhapsody"));
    let _ = post_json(
        &srv,
        &build_alexa_intent(
            device,
            "pt-BR",
            "QueueMusicIntent",
            Some("Garota de Ipanema"),
            None,
        ),
    )
    .await;

    let wp = post_json(
        &srv,
        &build_alexa_intent(device, "en-US", "WhatsPlayingIntent", None, None),
    )
    .await;
    let wp_text = wp["response"]["outputSpeech"]["text"].as_str().unwrap();
    assert!(wp_text.contains("Get Lucky") && wp_text.contains('2'));

    // 4. Pause + PlaybackStopped at 47,500ms, then Resume -> resumes at exact 47,500ms
    let pause = post_json(
        &srv,
        &build_alexa_intent(device, "en-US", "AMAZON.PauseIntent", None, Some(47_500)),
    )
    .await;
    assert_eq!(
        pause["response"]["directives"][0]["type"],
        "AudioPlayer.Stop"
    );
    let _ = srv
        .post_signed_alexa(&build_audio_player_event(
            device,
            "AudioPlayer.PlaybackStopped",
            &tok1,
            47_500,
            None,
        ))
        .await;

    let resumed = post_json(
        &srv,
        &build_alexa_intent(device, "en-US", "AMAZON.ResumeIntent", None, None),
    )
    .await;
    assert_eq!(
        resumed["response"]["directives"][0]["audioItem"]["stream"]["offsetInMilliseconds"],
        47_500
    );
    let tok1_resumed = resumed["response"]["directives"][0]["audioItem"]["stream"]["token"]
        .as_str()
        .unwrap()
        .to_string();

    // 5. PlaybackNearlyFinished -> auto-enqueues Song 2 (Bohemian Rhapsody)
    let nearly = post_json(
        &srv,
        &build_audio_player_event(
            device,
            "AudioPlayer.PlaybackNearlyFinished",
            &tok1_resumed,
            235_000,
            None,
        ),
    )
    .await;
    assert!(nearly["response"]["outputSpeech"].is_null());
    let enq = &nearly["response"]["directives"][0];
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

    // While Track 1 is still playing after PlaybackNearlyFinished, WhatsPlaying MUST still report Track 1!
    let wp_still_t1 = post_json(
        &srv,
        &build_alexa_intent(device, "en-US", "WhatsPlayingIntent", None, None),
    )
    .await;
    assert!(wp_still_t1["response"]["outputSpeech"]["text"]
        .as_str()
        .unwrap()
        .contains("Get Lucky"));

    // Transition to Track 2 via PlaybackStarted (promotes enqueued_track -> current_track & records Track 1 history)
    let started2 = srv
        .post_signed_alexa(&build_audio_player_event(
            device,
            "AudioPlayer.PlaybackStarted",
            &tok2,
            0,
            None,
        ))
        .await;
    assert_eq!(started2.status(), 200);

    // 6. Loop ON -> repeats Bohemian Rhapsody; then Loop OFF
    let _ = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "en-US",
            "AMAZON.LoopOnIntent",
            None,
            None,
        ))
        .await;
    let nearly_loop = post_json(
        &srv,
        &build_audio_player_event(
            device,
            "AudioPlayer.PlaybackNearlyFinished",
            &tok2,
            340_000,
            None,
        ),
    )
    .await;
    assert_eq!(
        nearly_loop["response"]["directives"][0]["audioItem"]["metadata"]["title"],
        "Bohemian Rhapsody"
    );
    let _ = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "en-US",
            "AMAZON.LoopOffIntent",
            None,
            None,
        ))
        .await;

    // 7. Repeat -> restarts Bohemian Rhapsody at 0ms; StartOver -> elicits a new song
    let repeat_track = post_json(
        &srv,
        &build_alexa_intent(device, "en-US", "AMAZON.RepeatIntent", None, None),
    )
    .await;
    assert_eq!(
        repeat_track["response"]["directives"][0]["audioItem"]["stream"]["offsetInMilliseconds"],
        0
    );

    let start_over = post_json(
        &srv,
        &build_alexa_intent(device, "pt-BR", "AMAZON.StartOverIntent", None, None),
    )
    .await;
    assert_eq!(start_over["response"]["shouldEndSession"], false);
    assert_eq!(
        start_over["response"]["outputSpeech"]["text"],
        "Qual música?"
    );
    assert_eq!(
        start_over["response"]["directives"][0]["type"],
        "Dialog.ElicitSlot"
    );
    assert_eq!(
        start_over["response"]["directives"][0]["updatedIntent"]["name"],
        "PlayMusicIntent"
    );

    // 8. PlaybackFinished -> PlaybackFailed -> Previous -> Next -> Shuffle -> Help -> Stop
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

    let failed = post_json(
        &srv,
        &build_audio_player_event(
            device,
            "AudioPlayer.PlaybackFailed",
            &tok2,
            1000,
            Some(json!({ "type": "MEDIA_ERROR_UNKNOWN", "message": "simulated failure" })),
        ),
    )
    .await;
    assert_eq!(
        failed["response"]["directives"][0]["audioItem"]["metadata"]["title"],
        "Garota de Ipanema"
    );

    let prev = post_json(
        &srv,
        &build_alexa_intent(device, "en-US", "AMAZON.PreviousIntent", None, None),
    )
    .await;
    assert_eq!(
        prev["response"]["directives"][0]["audioItem"]["metadata"]["title"],
        "Bohemian Rhapsody"
    );

    let next = post_json(
        &srv,
        &build_alexa_intent(device, "en-US", "AMAZON.NextIntent", None, None),
    )
    .await;
    assert_eq!(
        next["response"]["directives"][0]["audioItem"]["metadata"]["title"],
        "Garota de Ipanema"
    );

    let _ = srv
        .post_signed_alexa(&build_alexa_intent(
            device,
            "en-US",
            "AMAZON.ShuffleOnIntent",
            None,
            None,
        ))
        .await;
    let help = post_json(
        &srv,
        &build_alexa_intent(device, "en-US", "AMAZON.HelpIntent", None, None),
    )
    .await;
    assert_eq!(help["response"]["shouldEndSession"], false);
    let stop = post_json(
        &srv,
        &build_alexa_intent(device, "en-US", "AMAZON.StopIntent", None, None),
    )
    .await;
    assert_eq!(
        stop["response"]["directives"][0]["type"],
        "AudioPlayer.Stop"
    );
}

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;

use crate::youtube::provider::{YouTubeProvider, YtDlpProvider};

#[tokio::test]
async fn yt_dlp_provider_executes_search_caches_stream_and_handles_errors() {
    let dir = tempfile::tempdir().unwrap();
    let script_path = dir.path().join("fake-yt-dlp.sh");
    let counter_path = dir.path().join("resolve-count.txt");
    let script = format!(
        "#!/usr/bin/env bash\n\
         case \"$*\" in\n\
           *--version*) echo '2026.12.06-mock'; exit 0 ;;\n\
           *fail-query*) echo 'simulated yt-dlp failure' >&2; exit 1 ;;\n\
           *--flat-playlist*)\n\
             echo '{{\"_type\":\"playlist\",\"entries\":[{{\"id\":\"5NV6Rdv1a3I\",\"title\":\"Get Lucky\",\"channel\":\"Daft Punk\",\"duration\":249}}]}}'\n\
             exit 0 ;;\n\
           *--dump-single-json*)\n\
             echo 1 >> \"{}\"\n\
             echo '{{\"url\":\"https://rr1.googlevideo.com/videoplayback?expire=9999999999\",\"ext\":\"m4a\",\"acodec\":\"mp4a.40.2\",\"filesize\":4025466,\"http_headers\":{{\"User-Agent\":\"MockUA\"}}}}'\n\
             exit 0 ;;\n\
         esac\n\
         exit 1\n",
        counter_path.display()
    );
    std::fs::write(&script_path, script).unwrap();
    let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script_path, perms).unwrap();

    let provider = Arc::new(YtDlpProvider::new(
        script_path.to_str().unwrap(),
        Duration::from_secs(5),
        Duration::from_secs(5),
        Duration::from_mins(10),
        8,
    ));

    assert_eq!(provider.check_available().await.unwrap(), "2026.12.06-mock");

    let outcome = provider.search("Get Lucky", 3).await.unwrap();
    assert_eq!(outcome.tracks.len(), 1);
    assert_eq!(outcome.tracks[0].video_id, "5NV6Rdv1a3I");

    assert!(provider.search("fail-query", 1).await.is_err());
    assert!(provider.search("   ", 1).await.is_err());
    assert!(provider.resolve_stream("bad").await.is_err());

    let p1 = provider.clone();
    let p2 = provider.clone();
    let (r1, r2) = tokio::join!(
        p1.resolve_stream("5NV6Rdv1a3I"),
        p2.resolve_stream("5NV6Rdv1a3I")
    );
    let s1 = r1.unwrap();
    let s2 = r2.unwrap();
    assert_eq!(s1.content_type, "audio/mp4");
    assert_eq!(
        s2.http_headers.get("User-Agent").map(String::as_str),
        Some("MockUA")
    );

    let s3 = provider.resolve_stream("5NV6Rdv1a3I").await.unwrap();
    assert_eq!(s3.video_id, "5NV6Rdv1a3I");
    let invocations = std::fs::read_to_string(&counter_path)
        .unwrap()
        .lines()
        .count();
    assert_eq!(
        invocations, 1,
        "single-flight + cache should invoke yt-dlp once"
    );

    // Invalidating cache forces a fresh resolve on the next call.
    provider.invalidate_stream("5NV6Rdv1a3I").await;
    let _ = provider.resolve_stream("5NV6Rdv1a3I").await.unwrap();
    let invocations_after = std::fs::read_to_string(&counter_path)
        .unwrap()
        .lines()
        .count();
    assert_eq!(invocations_after, 2);
}

#[tokio::test]
async fn yt_dlp_provider_retries_with_fallback_clients_on_bot_check() {
    let dir = tempfile::tempdir().unwrap();
    let script_path = dir.path().join("fake-bot-retry.sh");
    let script = "#!/usr/bin/env bash\n\
         case \"$*\" in\n\
           *player_client=tv*)\n\
             echo '{\"url\":\"https://rr2.googlevideo.com/videoplayback?expire=9999999999\",\"ext\":\"m4a\",\"acodec\":\"mp4a.40.2\",\"filesize\":2048}'\n\
             exit 0 ;;\n\
           *)\n\
             echo 'ERROR: [youtube] Sign in to confirm you are not a bot' >&2\n\
             exit 1 ;;\n\
         esac\n";
    std::fs::write(&script_path, script).unwrap();
    let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script_path, perms).unwrap();

    let cookies = dir.path().join("cookies.txt");
    std::fs::write(&cookies, "# Netscape HTTP Cookie File\n").unwrap();
    let provider = YtDlpProvider::new(
        script_path.to_str().unwrap(),
        Duration::from_secs(5),
        Duration::from_secs(5),
        Duration::from_mins(5),
        8,
    )
    .with_yt_dlp_options(true, Some(cookies));

    let stream = provider.resolve_stream("CVigm_9XHj0").await.unwrap();
    assert_eq!(stream.ext, "m4a");
    assert_eq!(stream.content_length, Some(2048));
}

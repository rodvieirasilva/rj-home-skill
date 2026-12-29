use super::*;

fn track(id: &str, title: &str) -> Track {
    Track {
        video_id: id.to_string(),
        title: title.to_string(),
        artist: "The Cure".to_string(),
        duration_secs: Some(215),
        thumbnail_url: None,
    }
}

#[test]
fn manages_named_playlists_and_sequential_vs_random_ordering() {
    let store = PlaybackStore::open_in_memory().unwrap();
    let t1 = track("mGgMZpGYiy8", "Friday I'm in Love");
    let t2 = track("5NV6Rdv1a3I", "Get Lucky");
    let t3 = track("fJ9rUzIMcZQ", "Bohemian Rhapsody");

    let (summary, added) = store
        .add_tracks_to_playlist("Friday", &[t1.clone(), t2.clone(), t3.clone()])
        .unwrap();
    assert_eq!(summary.name, "Friday");
    assert_eq!(summary.track_count, 3);
    assert_eq!(added.len(), 3);

    let detail = store.get_playlist("  friday  ").unwrap().unwrap();
    assert_eq!(detail.tracks.len(), 3);
    assert_eq!(detail.tracks[0].track.video_id, "mGgMZpGYiy8");

    let (_, seq) = store
        .ordered_playlist_tracks("FRIDAY", PlaylistPlayMode::Sequential)
        .unwrap();
    assert_eq!(
        seq.iter().map(|t| t.video_id.as_str()).collect::<Vec<_>>(),
        vec!["mGgMZpGYiy8", "5NV6Rdv1a3I", "fJ9rUzIMcZQ"]
    );

    let (_, rnd) = store
        .ordered_playlist_tracks("friday", PlaylistPlayMode::Random)
        .unwrap();
    assert_eq!(rnd.len(), 3);

    assert_eq!(store.list_playlists().unwrap().len(), 1);
    assert_eq!(
        store
            .remove_track_from_playlist("Friday", "5NV6Rdv1a3I")
            .unwrap(),
        1
    );
    assert_eq!(
        store.get_playlist("Friday").unwrap().unwrap().tracks.len(),
        2
    );
    assert!(store.delete_playlist("friday").unwrap());
    assert_eq!(store.list_playlists().unwrap().len(), 0);
}

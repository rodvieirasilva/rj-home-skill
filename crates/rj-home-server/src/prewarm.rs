use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{mpsc, Mutex};
use tracing::{debug, warn};

const PREWARM_TTL: Duration = Duration::from_secs(45);
const MAX_PREWARMED_STREAMS: usize = 4;
const PREWARM_CHANNEL_CHUNKS: usize = 32;
const PREWARM_CHUNK_BYTES: usize = 16 * 1024;

struct PrewarmedStream {
    rx: mpsc::Receiver<Result<Bytes, std::io::Error>>,
    created_at: Instant,
}

/// Live streaming audio pre-warmer that starts `yt-dlp --force-ipv4 -o -` in the background
/// while Alexa is speaking ("Tocando...") so the Echo gets the first audio byte in <5 ms.
///
/// Uses a bounded channel (~512 KB max buffered per track) with `kill_on_drop(true)` and
/// automatic TTL eviction so unclaimed streams never leak memory or child processes.
#[derive(Clone)]
pub struct StreamPrewarmer {
    yt_dlp_bin: Option<String>,
    entries: Arc<Mutex<HashMap<String, PrewarmedStream>>>,
}

impl StreamPrewarmer {
    pub fn new(yt_dlp_bin: impl Into<String>) -> Self {
        Self {
            yt_dlp_bin: Some(yt_dlp_bin.into()),
            entries: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn disabled() -> Self {
        Self {
            yt_dlp_bin: None,
            entries: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Start pre-warming a YouTube video's M4A/AAC audio stream in the background.
    pub fn prewarm(&self, video_id: String) {
        let Some(yt_dlp_bin) = self.yt_dlp_bin.clone() else {
            return;
        };
        let entries = self.entries.clone();
        tokio::spawn(async move {
            {
                let mut guard = entries.lock().await;
                prune_expired(&mut guard);
                if guard.contains_key(&video_id) {
                    return;
                }
            }

            let watch_url = format!("https://www.youtube.com/watch?v={video_id}");
            let mut child = match Command::new(&yt_dlp_bin)
                .args([
                    "--no-playlist",
                    "--no-warnings",
                    "--quiet",
                    "--force-ipv4",
                    "-f",
                    "bestaudio[ext=m4a]/140/bestaudio[ext=mp3]/bestaudio",
                    "-o",
                    "-",
                    &watch_url,
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
            {
                Ok(c) => c,
                Err(err) => {
                    warn!(video_id = %video_id, error = %err, "failed to spawn prewarm yt-dlp");
                    return;
                }
            };

            let Some(mut stdout) = child.stdout.take() else {
                return;
            };

            let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(PREWARM_CHANNEL_CHUNKS);
            let vid_for_task = video_id.clone();

            tokio::spawn(async move {
                let mut buf = vec![0_u8; PREWARM_CHUNK_BYTES];
                loop {
                    match stdout.read(&mut buf).await {
                        Ok(0) => break,
                        Ok(n) => {
                            if tx
                                .send(Ok(Bytes::copy_from_slice(&buf[..n])))
                                .await
                                .is_err()
                            {
                                // Consumer dropped or entry expired; kill_on_drop cleans up child.
                                break;
                            }
                        }
                        Err(err) => {
                            let _ = tx.send(Err(err)).await;
                            break;
                        }
                    }
                }
                let _ = child.wait().await;
                debug!(video_id = %vid_for_task, "prewarmed yt-dlp stream finished");
            });

            {
                let mut guard = entries.lock().await;
                prune_expired(&mut guard);
                while guard.len() >= MAX_PREWARMED_STREAMS {
                    if let Some(oldest_key) = guard
                        .iter()
                        .min_by_key(|(_, v)| v.created_at)
                        .map(|(k, _)| k.clone())
                    {
                        guard.remove(&oldest_key);
                    } else {
                        break;
                    }
                }
                guard.insert(
                    video_id.clone(),
                    PrewarmedStream {
                        rx,
                        created_at: Instant::now(),
                    },
                );
            }

            // Reap unclaimed pre-warmed streams after PREWARM_TTL so idle processes don't linger.
            let cleanup_entries = entries.clone();
            let cleanup_vid = video_id;
            tokio::spawn(async move {
                tokio::time::sleep(PREWARM_TTL + Duration::from_secs(1)).await;
                let mut guard = cleanup_entries.lock().await;
                if let Some(entry) = guard.get(&cleanup_vid) {
                    if entry.created_at.elapsed() >= PREWARM_TTL {
                        guard.remove(&cleanup_vid);
                    }
                }
            });
        });
    }

    /// Claim a live pre-warmed stream if available and fresh.
    pub async fn take(
        &self,
        video_id: &str,
    ) -> Option<mpsc::Receiver<Result<Bytes, std::io::Error>>> {
        let mut guard = self.entries.lock().await;
        prune_expired(&mut guard);
        guard.remove(video_id).map(|entry| entry.rx)
    }
}

fn prune_expired(entries: &mut HashMap<String, PrewarmedStream>) {
    entries.retain(|_, v| v.created_at.elapsed() < PREWARM_TTL);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn prewarmer_streams_bytes_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-prewarm.sh");
        std::fs::write(&script, "#!/usr/bin/env bash\nprintf 'HELLO-AUDIO-BYTES'\n").unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();

        let prewarmer = StreamPrewarmer::new(script.to_string_lossy().into_owned());
        prewarmer.prewarm("5NV6Rdv1a3I".to_string());

        let mut rx = None;
        for _ in 0..30 {
            if let Some(found) = prewarmer.take("5NV6Rdv1a3I").await {
                rx = Some(found);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let mut rx = rx.expect("prewarmed stream should be claimable");
        let mut collected = Vec::new();
        while let Some(chunk) = rx.recv().await {
            collected.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(collected, b"HELLO-AUDIO-BYTES");
        assert!(prewarmer.take("5NV6Rdv1a3I").await.is_none());

        let disabled = StreamPrewarmer::disabled();
        disabled.prewarm("5NV6Rdv1a3I".to_string());
        assert!(disabled.take("5NV6Rdv1a3I").await.is_none());
    }
}

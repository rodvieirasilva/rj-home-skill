use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use async_trait::async_trait;
use rand::Rng;
use tokio::sync::Mutex;

use crate::error::AppError;

const MAX_CERT_CHAIN_BYTES: usize = 64 * 1024;
const CERT_CACHE_TTL: Duration = Duration::from_hours(24);
const MAX_FETCH_ATTEMPTS: usize = 3;

/// Trait abstracting certificate PEM fetching (enables deterministic cryptographic E2E tests).
#[async_trait]
pub trait CertFetcher: Send + Sync {
    async fn fetch_pem(&self, url: &str) -> Result<Vec<u8>, AppError>;
}

/// Production HTTP certificate fetcher with in-memory + atomic disk caching, backoff retry, and strict byte limits.
pub struct HttpCertFetcher {
    client: reqwest::Client,
    cache: Mutex<HashMap<String, (Vec<u8>, Instant)>>,
    disk_cache_dir: PathBuf,
}

impl HttpCertFetcher {
    pub fn new() -> Result<Self, AppError> {
        Self::with_cache_dir(default_cert_cache_dir())
    }

    pub fn with_cache_dir(disk_cache_dir: PathBuf) -> Result<Self, AppError> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(4))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| AppError::internal(format!("failed to build cert http client: {e}")))?;
        Ok(Self {
            client,
            cache: Mutex::new(HashMap::new()),
            disk_cache_dir,
        })
    }

    fn disk_cache_path(dir: &Path, url: &str) -> PathBuf {
        let safe_name: String = url
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        dir.join(format!("{safe_name}.pem"))
    }

    fn read_disk_cache_sync(dir: &Path, url: &str) -> Option<Vec<u8>> {
        let path = Self::disk_cache_path(dir, url);
        let meta = std::fs::symlink_metadata(&path).ok()?;
        if !meta.file_type().is_file() {
            return None;
        }
        let modified = meta.modified().ok()?;
        let age = SystemTime::now().duration_since(modified).ok()?;
        if age >= CERT_CACHE_TTL || meta.len() > MAX_CERT_CHAIN_BYTES as u64 {
            return None;
        }
        std::fs::read(path).ok()
    }

    fn write_disk_cache_sync(dir: &Path, url: &str, pem: &[u8]) {
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        let target = Self::disk_cache_path(dir, url);
        let tmp = dir.join(format!(".cert-{}.tmp", uuid::Uuid::new_v4().simple()));
        if std::fs::write(&tmp, pem).is_ok() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
            }
            if std::fs::rename(&tmp, &target).is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }
}

fn default_cert_cache_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CACHE_HOME") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed)
                .join("rj-home-skill")
                .join("alexa-certs");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed)
                .join(".cache")
                .join("rj-home-skill")
                .join("alexa-certs");
        }
    }
    PathBuf::from("./data/alexa-certs")
}

#[async_trait]
impl CertFetcher for HttpCertFetcher {
    async fn fetch_pem(&self, url: &str) -> Result<Vec<u8>, AppError> {
        {
            let guard = self.cache.lock().await;
            if let Some((pem, fetched_at)) = guard.get(url) {
                if fetched_at.elapsed() < CERT_CACHE_TTL {
                    return Ok(pem.clone());
                }
            }
        }

        let dir_for_read = self.disk_cache_dir.clone();
        let url_for_read = url.to_string();
        if let Ok(Some(pem)) = tokio::task::spawn_blocking(move || {
            Self::read_disk_cache_sync(&dir_for_read, &url_for_read)
        })
        .await
        {
            let mut guard = self.cache.lock().await;
            guard.insert(url.to_string(), (pem.clone(), Instant::now()));
            return Ok(pem);
        }

        let mut last_err = None;
        let mut fetched = None;
        for attempt in 0..MAX_FETCH_ATTEMPTS {
            match self.client.get(url).send().await {
                Ok(resp) if resp.status().is_success() => {
                    let bytes = resp.bytes().await.map_err(|e| {
                        AppError::unauthorized(format!("failed to read cert chain body: {e}"))
                    })?;
                    if bytes.len() > MAX_CERT_CHAIN_BYTES {
                        return Err(AppError::unauthorized("cert chain exceeds maximum size"));
                    }
                    fetched = Some(bytes.to_vec());
                    break;
                }
                Ok(resp) => {
                    last_err = Some(AppError::unauthorized(format!(
                        "cert chain URL returned status {}",
                        resp.status()
                    )));
                }
                Err(e) => {
                    last_err = Some(AppError::unauthorized(format!(
                        "failed to fetch cert chain (attempt {}): {e}",
                        attempt + 1
                    )));
                }
            }
            if attempt + 1 < MAX_FETCH_ATTEMPTS {
                let jitter_ms: u64 = rand::thread_rng().gen_range(25..125);
                let backoff = Duration::from_millis((150_u64 << attempt) + jitter_ms);
                tokio::time::sleep(backoff).await;
            }
        }

        let Some(vec) = fetched else {
            return Err(
                last_err.unwrap_or_else(|| AppError::unauthorized("failed to fetch cert chain"))
            );
        };

        let dir_for_write = self.disk_cache_dir.clone();
        let url_for_write = url.to_string();
        let pem_for_write = vec.clone();
        let _ = tokio::task::spawn_blocking(move || {
            Self::write_disk_cache_sync(&dir_for_write, &url_for_write, &pem_for_write);
        })
        .await;

        let mut guard = self.cache.lock().await;
        if guard.len() >= 32 {
            guard.clear();
        }
        guard.insert(url.to_string(), (vec.clone(), Instant::now()));
        Ok(vec)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn http_cert_fetcher_reads_and_writes_disk_cache() {
        let dir = tempfile::tempdir().unwrap();
        let fetcher = HttpCertFetcher::with_cache_dir(dir.path().to_path_buf()).unwrap();

        let url = "https://s3.amazonaws.com/echo.api/echo-api-cert-test-disk.pem";
        assert!(HttpCertFetcher::read_disk_cache_sync(dir.path(), url).is_none());

        let fake_pem = b"-----BEGIN CERTIFICATE-----\nTEST\n-----END CERTIFICATE-----\n";
        HttpCertFetcher::write_disk_cache_sync(dir.path(), url, fake_pem);

        let loaded = fetcher.fetch_pem(url).await.unwrap();
        assert_eq!(loaded, fake_pem);
    }
}

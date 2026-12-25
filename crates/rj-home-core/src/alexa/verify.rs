use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use chrono::{DateTime, Utc};
use rsa::pkcs1v15::{Signature as RsaSignature, VerifyingKey};
use rsa::pkcs8::DecodePublicKey;
use rsa::signature::Verifier as SignatureVerifier;
use rsa::RsaPublicKey;
use rustls_pki_types::{CertificateDer, ServerName, TrustAnchor, UnixTime};
use sha1::Sha1;
use sha2::Sha256;
use tokio::sync::Mutex;
use url::Url;
use webpki::{EndEntityCert, KeyUsage};
use x509_parser::extensions::GeneralName;
use x509_parser::prelude::{FromDer, X509Certificate};

use crate::alexa::models::AlexaRequestEnvelope;
use crate::error::AppError;

const ALEXA_CERT_HOST: &str = "s3.amazonaws.com";
const ALEXA_CERT_PATH_PREFIX: &str = "/echo.api/";
const ALEXA_SAN_DNS: &str = "echo-api.amazon.com";
const MAX_CERT_CHAIN_BYTES: usize = 64 * 1024;
const CERT_CACHE_TTL: Duration = Duration::from_hours(24);

/// HTTP headers used for Alexa Request Verification.
#[derive(Debug, Clone, Default)]
pub struct VerificationHeaders {
    pub cert_chain_url: Option<String>,
    pub signature: Option<String>,
    pub signature_256: Option<String>,
}

/// Trait abstracting certificate PEM fetching (enables deterministic cryptographic E2E tests).
#[async_trait]
pub trait CertFetcher: Send + Sync {
    async fn fetch_pem(&self, url: &str) -> Result<Vec<u8>, AppError>;
}

/// Production HTTP certificate fetcher with in-memory + disk caching, retry, and strict byte limits.
pub struct HttpCertFetcher {
    client: reqwest::Client,
    cache: Mutex<HashMap<String, (Vec<u8>, Instant)>>,
    disk_cache_dir: PathBuf,
}

impl HttpCertFetcher {
    pub fn new() -> Result<Self, AppError> {
        let client = reqwest::Client::builder()
            .local_address(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(4))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| AppError::internal(format!("failed to build cert http client: {e}")))?;
        Ok(Self {
            client,
            cache: Mutex::new(HashMap::new()),
            disk_cache_dir: std::env::temp_dir().join("rj-home-alexa-certs"),
        })
    }

    fn disk_cache_path(&self, url: &str) -> PathBuf {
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
        self.disk_cache_dir.join(format!("{safe_name}.pem"))
    }

    fn read_disk_cache(&self, url: &str) -> Option<Vec<u8>> {
        let path = self.disk_cache_path(url);
        let meta = std::fs::metadata(&path).ok()?;
        let modified = meta.modified().ok()?;
        let age = SystemTime::now().duration_since(modified).ok()?;
        if age >= CERT_CACHE_TTL || meta.len() > MAX_CERT_CHAIN_BYTES as u64 {
            return None;
        }
        std::fs::read(path).ok()
    }

    fn write_disk_cache(&self, url: &str, pem: &[u8]) {
        if std::fs::create_dir_all(&self.disk_cache_dir).is_ok() {
            let _ = std::fs::write(self.disk_cache_path(url), pem);
        }
    }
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

        if let Some(pem) = self.read_disk_cache(url) {
            let mut guard = self.cache.lock().await;
            guard.insert(url.to_string(), (pem.clone(), Instant::now()));
            return Ok(pem);
        }

        let mut last_err = None;
        let mut fetched = None;
        for attempt in 0..2 {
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
        }

        let Some(vec) = fetched else {
            return Err(
                last_err.unwrap_or_else(|| AppError::unauthorized("failed to fetch cert chain"))
            );
        };

        self.write_disk_cache(url, &vec);
        let mut guard = self.cache.lock().await;
        if guard.len() >= 32 {
            guard.clear();
        }
        guard.insert(url.to_string(), (vec.clone(), Instant::now()));
        Ok(vec)
    }
}

/// Full Amazon Alexa Request Verifier (URL, X.509 chain + SAN, RSA signature, timestamp, skill ID).
pub struct AlexaVerifier {
    enabled: bool,
    expected_skill_id: Option<String>,
    timestamp_tolerance_secs: i64,
    fetcher: Arc<dyn CertFetcher>,
    custom_trust_anchors: Option<Vec<TrustAnchor<'static>>>,
}

impl AlexaVerifier {
    pub fn production(
        enabled: bool,
        expected_skill_id: Option<String>,
        timestamp_tolerance_secs: i64,
    ) -> Result<Self, AppError> {
        Ok(Self {
            enabled,
            expected_skill_id,
            timestamp_tolerance_secs,
            fetcher: Arc::new(HttpCertFetcher::new()?),
            custom_trust_anchors: None,
        })
    }

    /// Constructor allowing custom trust anchors and fetcher (for deterministic crypto E2E tests).
    pub fn with_custom_trust(
        expected_skill_id: Option<String>,
        timestamp_tolerance_secs: i64,
        fetcher: Arc<dyn CertFetcher>,
        root_ca_der: &[u8],
    ) -> Result<Self, AppError> {
        let cert_der = CertificateDer::from(root_ca_der.to_vec());
        let anchor = webpki::anchor_from_trusted_cert(&cert_der)
            .map_err(|e| AppError::config(format!("invalid custom root CA: {e:?}")))?
            .to_owned();
        Ok(Self {
            enabled: true,
            expected_skill_id,
            timestamp_tolerance_secs,
            fetcher,
            custom_trust_anchors: Some(vec![anchor]),
        })
    }

    pub async fn verify(
        &self,
        headers: &VerificationHeaders,
        raw_body: &[u8],
        envelope: &AlexaRequestEnvelope,
    ) -> Result<(), AppError> {
        self.verify_at(headers, raw_body, envelope, Utc::now())
            .await
    }

    pub async fn verify_at(
        &self,
        headers: &VerificationHeaders,
        raw_body: &[u8],
        envelope: &AlexaRequestEnvelope,
        now: DateTime<Utc>,
    ) -> Result<(), AppError> {
        if !self.enabled {
            return Ok(());
        }

        // 1. Validate Application / Skill ID (fail-closed if ALEXA_SKILL_ID is unset while verify=true).
        let expected = self.expected_skill_id.as_deref().ok_or_else(|| {
            AppError::forbidden(
                "ALEXA_SKILL_ID is not configured; refusing Alexa webhook fail-closed",
            )
        })?;
        let actual = envelope
            .application_id()
            .ok_or_else(|| AppError::forbidden("missing Alexa applicationId"))?;
        if actual != expected {
            return Err(AppError::forbidden("Alexa applicationId mismatch"));
        }

        // 2. Validate request timestamp within +-150s.
        verify_timestamp(
            envelope.request.timestamp.as_deref(),
            now,
            self.timestamp_tolerance_secs,
        )?;

        // 3. Validate SignatureCertChainUrl.
        let cert_url = headers
            .cert_chain_url
            .as_deref()
            .ok_or_else(|| AppError::unauthorized("missing SignatureCertChainUrl header"))?;
        validate_cert_chain_url(cert_url)?;

        // 4. Fetch & parse PEM certificate chain.
        let pem_bytes = self.fetcher.fetch_pem(cert_url).await?;
        let der_certs = parse_pem_chain(&pem_bytes)?;
        let (leaf_der, intermediates) = der_certs
            .split_first()
            .ok_or_else(|| AppError::unauthorized("empty certificate chain"))?;

        // 5. Verify X.509 chain, validity dates, and SAN echo-api.amazon.com.
        self.verify_cert_chain(leaf_der, intermediates, now)?;

        // 6. Verify RSA signature (prefer Signature-256 when present, fallback to Signature SHA-1).
        let spki_der = extract_spki_der(leaf_der.as_ref())?;
        let rsa_pub = RsaPublicKey::from_public_key_der(&spki_der)
            .map_err(|e| AppError::unauthorized(format!("invalid RSA public key in cert: {e}")))?;

        if let Some(sig256) = headers.signature_256.as_deref().filter(|s| !s.is_empty()) {
            verify_rsa_sha256(&rsa_pub, raw_body, sig256)?;
        } else if let Some(sig1) = headers.signature.as_deref().filter(|s| !s.is_empty()) {
            verify_rsa_sha1(&rsa_pub, raw_body, sig1)?;
        } else {
            return Err(AppError::unauthorized(
                "missing Signature / Signature-256 header",
            ));
        }

        Ok(())
    }

    fn verify_cert_chain(
        &self,
        leaf: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        now: DateTime<Utc>,
    ) -> Result<(), AppError> {
        let (_, x509) = X509Certificate::from_der(leaf.as_ref())
            .map_err(|e| AppError::unauthorized(format!("invalid leaf X.509 cert: {e}")))?;

        // Check SAN explicitly for clear diagnostics.
        if !has_alexa_san(&x509) {
            return Err(AppError::unauthorized(
                "certificate SAN does not contain echo-api.amazon.com",
            ));
        }

        let end_entity = EndEntityCert::try_from(leaf)
            .map_err(|e| AppError::unauthorized(format!("invalid end-entity cert: {e:?}")))?;

        let unix_secs = u64::try_from(now.timestamp())
            .map_err(|_| AppError::unauthorized("invalid verification timestamp"))?;
        let time = UnixTime::since_unix_epoch(Duration::from_secs(unix_secs));

        let anchors: &[TrustAnchor<'_>] = match &self.custom_trust_anchors {
            Some(custom) => custom.as_slice(),
            None => webpki_roots::TLS_SERVER_ROOTS,
        };

        end_entity
            .verify_for_usage(
                webpki::ALL_VERIFICATION_ALGS,
                anchors,
                intermediates,
                time,
                KeyUsage::server_auth(),
                None,
                None,
            )
            .map_err(|e| {
                AppError::unauthorized(format!(
                    "X.509 certificate chain verification failed: {e:?}"
                ))
            })?;

        let server_name = ServerName::try_from(ALEXA_SAN_DNS)
            .map_err(|_| AppError::internal("invalid static SAN name"))?;
        end_entity
            .verify_is_valid_for_subject_name(&server_name)
            .map_err(|e| {
                AppError::unauthorized(format!("certificate subject name mismatch: {e:?}"))
            })?;

        Ok(())
    }
}

/// Strictly validates the Alexa `SignatureCertChainUrl` per Amazon's spec.
pub fn validate_cert_chain_url(raw: &str) -> Result<Url, AppError> {
    if raw.contains("..") || raw.to_ascii_lowercase().contains("%2e") {
        return Err(AppError::unauthorized(
            "SignatureCertChainUrl contains disallowed path traversal",
        ));
    }

    let parsed = Url::parse(raw)
        .map_err(|e| AppError::unauthorized(format!("invalid SignatureCertChainUrl: {e}")))?;

    if parsed.scheme() != "https" {
        return Err(AppError::unauthorized(
            "SignatureCertChainUrl must use https scheme",
        ));
    }

    let host = parsed
        .host_str()
        .ok_or_else(|| AppError::unauthorized("SignatureCertChainUrl missing host"))?;
    if !host.eq_ignore_ascii_case(ALEXA_CERT_HOST) {
        return Err(AppError::unauthorized(
            "SignatureCertChainUrl host must be s3.amazonaws.com",
        ));
    }

    if let Some(port) = parsed.port() {
        if port != 443 {
            return Err(AppError::unauthorized(
                "SignatureCertChainUrl port must be 443 or omitted",
            ));
        }
    }

    if !parsed.path().starts_with(ALEXA_CERT_PATH_PREFIX) {
        return Err(AppError::unauthorized(
            "SignatureCertChainUrl path must start with /echo.api/",
        ));
    }

    Ok(parsed)
}

fn verify_timestamp(
    timestamp: Option<&str>,
    now: DateTime<Utc>,
    tolerance_secs: i64,
) -> Result<(), AppError> {
    let ts_str = timestamp.ok_or_else(|| AppError::unauthorized("missing request.timestamp"))?;
    let parsed = DateTime::parse_from_rfc3339(ts_str)
        .map_err(|e| AppError::unauthorized(format!("invalid request.timestamp: {e}")))?
        .with_timezone(&Utc);
    let diff = (now - parsed).num_seconds().abs();
    if diff > tolerance_secs {
        return Err(AppError::unauthorized(format!(
            "request timestamp skew ({diff}s) exceeds tolerance ({tolerance_secs}s)"
        )));
    }
    Ok(())
}

fn parse_pem_chain(pem_bytes: &[u8]) -> Result<Vec<CertificateDer<'static>>, AppError> {
    let blocks = pem::parse_many(pem_bytes)
        .map_err(|e| AppError::unauthorized(format!("invalid PEM certificate chain: {e}")))?;
    let certs: Vec<CertificateDer<'static>> = blocks
        .into_iter()
        .filter(|b| b.tag() == "CERTIFICATE")
        .map(|b| CertificateDer::from(b.into_contents()))
        .collect();
    if certs.is_empty() {
        return Err(AppError::unauthorized(
            "no CERTIFICATE blocks found in cert chain",
        ));
    }
    Ok(certs)
}

fn has_alexa_san(cert: &X509Certificate<'_>) -> bool {
    let Ok(Some(san_ext)) = cert.subject_alternative_name() else {
        return false;
    };
    san_ext.value.general_names.iter().any(|gn| match gn {
        GeneralName::DNSName(name) => name.eq_ignore_ascii_case(ALEXA_SAN_DNS),
        _ => false,
    })
}

fn extract_spki_der(leaf_der: &[u8]) -> Result<Vec<u8>, AppError> {
    let (_, cert) = X509Certificate::from_der(leaf_der)
        .map_err(|e| AppError::unauthorized(format!("invalid X.509 cert: {e}")))?;
    Ok(cert.public_key().raw.to_vec())
}

fn verify_rsa_sha256(key: &RsaPublicKey, body: &[u8], sig_b64: &str) -> Result<(), AppError> {
    let sig_bytes = STANDARD
        .decode(sig_b64.trim())
        .map_err(|_| AppError::unauthorized("invalid base64 Signature-256"))?;
    let signature = RsaSignature::try_from(sig_bytes.as_slice())
        .map_err(|_| AppError::unauthorized("malformed RSA Signature-256"))?;
    let verifier = VerifyingKey::<Sha256>::new(key.clone());
    verifier
        .verify(body, &signature)
        .map_err(|_| AppError::unauthorized("RSA SHA-256 signature verification failed"))
}

fn verify_rsa_sha1(key: &RsaPublicKey, body: &[u8], sig_b64: &str) -> Result<(), AppError> {
    let sig_bytes = STANDARD
        .decode(sig_b64.trim())
        .map_err(|_| AppError::unauthorized("invalid base64 Signature"))?;
    let signature = RsaSignature::try_from(sig_bytes.as_slice())
        .map_err(|_| AppError::unauthorized("malformed RSA Signature"))?;
    let verifier = VerifyingKey::<Sha1>::new(key.clone());
    verifier
        .verify(body, &signature)
        .map_err(|_| AppError::unauthorized("RSA SHA-1 signature verification failed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_cert_chain_urls_strictly() {
        assert!(
            validate_cert_chain_url("https://s3.amazonaws.com/echo.api/echo-api-cert-10.pem")
                .is_ok()
        );
        assert!(validate_cert_chain_url("https://S3.AMAZONAWS.COM:443/echo.api/cert.pem").is_ok());

        assert!(validate_cert_chain_url("http://s3.amazonaws.com/echo.api/cert.pem").is_err());
        assert!(validate_cert_chain_url("https://evil.example.com/echo.api/cert.pem").is_err());
        assert!(
            validate_cert_chain_url("https://s3.amazonaws.com:8443/echo.api/cert.pem").is_err()
        );
        assert!(validate_cert_chain_url("https://s3.amazonaws.com/other/cert.pem").is_err());
        assert!(
            validate_cert_chain_url("https://s3.amazonaws.com/echo.api/../evil/cert.pem").is_err()
        );
        assert!(
            validate_cert_chain_url("https://s3.amazonaws.com/echo.api/%2e%2e/evil.pem").is_err()
        );
    }

    #[test]
    fn validates_timestamp_window() {
        let now = Utc::now();
        let valid = now.to_rfc3339();
        assert!(verify_timestamp(Some(&valid), now, 150).is_ok());

        let old = (now - chrono::Duration::seconds(151)).to_rfc3339();
        assert!(verify_timestamp(Some(&old), now, 150).is_err());

        let future = (now + chrono::Duration::seconds(151)).to_rfc3339();
        assert!(verify_timestamp(Some(&future), now, 150).is_err());
    }

    #[tokio::test]
    async fn http_cert_fetcher_reads_and_writes_disk_cache() {
        let dir = tempfile::tempdir().unwrap();
        let mut fetcher = HttpCertFetcher::new().unwrap();
        fetcher.disk_cache_dir = dir.path().to_path_buf();

        let url = "https://s3.amazonaws.com/echo.api/echo-api-cert-test-disk.pem";
        assert!(fetcher.read_disk_cache(url).is_none());

        let fake_pem = b"-----BEGIN CERTIFICATE-----\nTEST\n-----END CERTIFICATE-----\n";
        fetcher.write_disk_cache(url, fake_pem);

        let loaded = fetcher.fetch_pem(url).await.unwrap();
        assert_eq!(loaded, fake_pem);
    }
}

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use rsa::pkcs8::DecodePublicKey;
use rsa::RsaPublicKey;
use rustls_pki_types::{CertificateDer, ServerName, TrustAnchor, UnixTime};
use webpki::{EndEntityCert, KeyUsage};
use x509_parser::prelude::{FromDer, X509Certificate};

pub use crate::alexa::cert_fetcher::{CertFetcher, HttpCertFetcher};
pub use crate::alexa::crypto::validate_cert_chain_url;
use crate::alexa::crypto::{
    extract_spki_der, has_alexa_san, parse_pem_chain, verify_rsa_sha1, verify_rsa_sha256,
    verify_timestamp, ALEXA_SAN_DNS,
};
use crate::alexa::models::AlexaRequestEnvelope;
use crate::error::AppError;

/// HTTP headers used for Alexa Request Verification.
#[derive(Debug, Clone, Default)]
pub struct VerificationHeaders {
    pub cert_chain_url: Option<String>,
    pub signature: Option<String>,
    pub signature_256: Option<String>,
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
        Self::production_with_cache_dir(enabled, expected_skill_id, timestamp_tolerance_secs, None)
    }

    pub fn production_with_cache_dir(
        enabled: bool,
        expected_skill_id: Option<String>,
        timestamp_tolerance_secs: i64,
        cert_cache_dir: Option<std::path::PathBuf>,
    ) -> Result<Self, AppError> {
        let fetcher = match cert_cache_dir {
            Some(dir) => HttpCertFetcher::with_cache_dir(dir)?,
            None => HttpCertFetcher::new()?,
        };
        Ok(Self {
            enabled,
            expected_skill_id,
            timestamp_tolerance_secs,
            fetcher: Arc::new(fetcher),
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

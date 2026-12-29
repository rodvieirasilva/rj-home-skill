use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use chrono::{DateTime, Utc};
use rsa::pkcs1v15::{Signature as RsaSignature, VerifyingKey};
use rsa::signature::Verifier as SignatureVerifier;
use rsa::RsaPublicKey;
use rustls_pki_types::CertificateDer;
use sha1::Sha1;
use sha2::Sha256;
use url::Url;
use x509_parser::extensions::GeneralName;
use x509_parser::prelude::{FromDer, X509Certificate};

use crate::error::AppError;

pub(crate) const ALEXA_CERT_HOST: &str = "s3.amazonaws.com";
pub(crate) const ALEXA_CERT_PATH_PREFIX: &str = "/echo.api/";
pub(crate) const ALEXA_SAN_DNS: &str = "echo-api.amazon.com";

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

pub(crate) fn verify_timestamp(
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

pub(crate) fn parse_pem_chain(pem_bytes: &[u8]) -> Result<Vec<CertificateDer<'static>>, AppError> {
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

pub(crate) fn has_alexa_san(cert: &X509Certificate<'_>) -> bool {
    let Ok(Some(san_ext)) = cert.subject_alternative_name() else {
        return false;
    };
    san_ext.value.general_names.iter().any(|gn| match gn {
        GeneralName::DNSName(name) => name.eq_ignore_ascii_case(ALEXA_SAN_DNS),
        _ => false,
    })
}

pub(crate) fn extract_spki_der(leaf_der: &[u8]) -> Result<Vec<u8>, AppError> {
    let (_, cert) = X509Certificate::from_der(leaf_der)
        .map_err(|e| AppError::unauthorized(format!("invalid X.509 cert: {e}")))?;
    Ok(cert.public_key().raw.to_vec())
}

pub(crate) fn verify_rsa_sha256(
    key: &RsaPublicKey,
    body: &[u8],
    sig_b64: &str,
) -> Result<(), AppError> {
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

pub(crate) fn verify_rsa_sha1(
    key: &RsaPublicKey,
    body: &[u8],
    sig_b64: &str,
) -> Result<(), AppError> {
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
}

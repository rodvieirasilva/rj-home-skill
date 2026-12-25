use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::Utc;
use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::error::AppError;

type HmacSha256 = Hmac<Sha256>;

/// Validated claims extracted from an HMAC-SHA256 signed stream token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedStreamClaims {
    pub video_id: String,
    pub expires_at: i64,
}

/// Issues and verifies HMAC-SHA256 signed tokens for `/alexa/stream/<token>`.
#[derive(Debug, Clone)]
pub struct StreamTokenSigner {
    secret: Vec<u8>,
    ttl_secs: u64,
}

impl StreamTokenSigner {
    pub fn new(secret: impl Into<Vec<u8>>, ttl_secs: u64) -> Self {
        Self {
            secret: secret.into(),
            ttl_secs,
        }
    }

    pub fn sign(&self, video_id: &str) -> Result<String, AppError> {
        self.sign_at(video_id, Utc::now().timestamp())
    }

    pub fn sign_at(&self, video_id: &str, now_unix: i64) -> Result<String, AppError> {
        if !is_valid_video_id(video_id) {
            return Err(AppError::validation(format!(
                "invalid YouTube video id: {video_id}"
            )));
        }
        let exp = now_unix.saturating_add(i64::try_from(self.ttl_secs).unwrap_or(21_600));
        let payload = format!("v1.{video_id}.{exp}");
        let encoded_payload = URL_SAFE_NO_PAD.encode(payload.as_bytes());
        let mac = self.compute_mac(encoded_payload.as_bytes())?;
        let encoded_mac = URL_SAFE_NO_PAD.encode(mac);
        Ok(format!("{encoded_payload}.{encoded_mac}"))
    }

    pub fn verify(&self, token: &str) -> Result<SignedStreamClaims, AppError> {
        self.verify_at(token, Utc::now().timestamp())
    }

    pub fn verify_at(&self, token: &str, now_unix: i64) -> Result<SignedStreamClaims, AppError> {
        let (encoded_payload, encoded_mac) = token
            .split_once('.')
            .ok_or_else(|| AppError::unauthorized("malformed stream token"))?;
        if encoded_mac.contains('.') {
            return Err(AppError::unauthorized("malformed stream token"));
        }

        let provided_mac = URL_SAFE_NO_PAD
            .decode(encoded_mac)
            .map_err(|_| AppError::unauthorized("invalid stream token encoding"))?;

        let mut verifier = HmacSha256::new_from_slice(&self.secret)
            .map_err(|_| AppError::internal("invalid HMAC key"))?;
        verifier.update(encoded_payload.as_bytes());
        verifier
            .verify_slice(&provided_mac)
            .map_err(|_| AppError::unauthorized("invalid stream token signature"))?;

        let payload_bytes = URL_SAFE_NO_PAD
            .decode(encoded_payload)
            .map_err(|_| AppError::unauthorized("invalid stream token payload"))?;
        let payload = String::from_utf8(payload_bytes)
            .map_err(|_| AppError::unauthorized("invalid stream token utf8"))?;

        let mut parts = payload.split('.');
        let version = parts.next();
        let video_id = parts.next();
        let exp_str = parts.next();
        if version != Some("v1") || parts.next().is_some() {
            return Err(AppError::unauthorized("unsupported stream token format"));
        }

        let video_id = video_id.ok_or_else(|| AppError::unauthorized("missing video id"))?;
        if !is_valid_video_id(video_id) {
            return Err(AppError::unauthorized("invalid video id in token"));
        }

        let expires_at: i64 = exp_str
            .ok_or_else(|| AppError::unauthorized("missing expiration"))?
            .parse()
            .map_err(|_| AppError::unauthorized("invalid expiration timestamp"))?;

        if now_unix > expires_at {
            return Err(AppError::unauthorized("stream token has expired"));
        }

        Ok(SignedStreamClaims {
            video_id: video_id.to_string(),
            expires_at,
        })
    }

    fn compute_mac(&self, data: &[u8]) -> Result<Vec<u8>, AppError> {
        let mut mac = HmacSha256::new_from_slice(&self.secret)
            .map_err(|_| AppError::internal("invalid HMAC key"))?;
        mac.update(data);
        Ok(mac.finalize().into_bytes().to_vec())
    }
}

/// Validates a standard 11-character YouTube video ID.
pub fn is_valid_video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_and_verifies_valid_token() {
        let signer = StreamTokenSigner::new("super-secret-signing-key-32-chars", 3600);
        let token = signer.sign_at("5NV6Rdv1a3I", 1_700_000_000).unwrap();
        let claims = signer.verify_at(&token, 1_700_001_000).unwrap();
        assert_eq!(claims.video_id, "5NV6Rdv1a3I");
        assert_eq!(claims.expires_at, 1_700_003_600);
    }

    #[test]
    fn rejects_expired_tampered_and_wrong_secret_tokens() {
        let signer = StreamTokenSigner::new("super-secret-signing-key-32-chars", 60);
        let token = signer.sign_at("5NV6Rdv1a3I", 1_700_000_000).unwrap();

        assert!(signer.verify_at(&token, 1_700_000_061).is_err());

        let mut tampered = token.clone();
        tampered.push('A');
        assert!(signer.verify_at(&tampered, 1_700_000_010).is_err());

        let other = StreamTokenSigner::new("different-secret-signing-key-32ch", 60);
        assert!(other.verify_at(&token, 1_700_000_010).is_err());
    }

    #[test]
    fn rejects_invalid_video_ids() {
        let signer = StreamTokenSigner::new("super-secret-signing-key-32-chars", 60);
        assert!(signer.sign("short").is_err());
        assert!(signer.sign("../../etc/p").is_err());
    }
}

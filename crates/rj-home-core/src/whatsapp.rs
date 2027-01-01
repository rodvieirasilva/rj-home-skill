use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tracing::{debug, info, warn};

use crate::error::AppError;
use crate::playback::Track;

/// Result returned when a YouTube track link is sent via WhatsApp.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WhatsAppSendResult {
    pub to: String,
    pub video_id: String,
    pub watch_url: String,
    pub text: String,
}

/// Port/trait for sending track links to WhatsApp (enables deterministic E2E tests).
#[async_trait]
pub trait WhatsAppSender: Send + Sync {
    async fn send_track_link(
        &self,
        track: &Track,
        to_override: Option<&str>,
        locale: Option<&str>,
    ) -> Result<WhatsAppSendResult, AppError>;

    fn is_configured(&self) -> bool {
        true
    }
}

/// Waxum REST API client (`http://waxum.home.arpa/api/v1`) for sending track links to WhatsApp.
pub struct WaxumClient {
    base_url: String,
    token: String,
    session_id: String,
    default_to: Option<String>,
    http: reqwest::Client,
    cached_self_jid: Mutex<Option<String>>,
}

impl WaxumClient {
    pub fn new(
        base_url: impl Into<String>,
        token: impl Into<String>,
        session_id: impl Into<String>,
        default_to: Option<String>,
    ) -> Result<Self, AppError> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| AppError::internal(format!("failed to build waxum http client: {e}")))?;
        Ok(Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            token: token.into(),
            session_id: session_id.into(),
            default_to: default_to.map(|s| normalize_whatsapp_jid(&s)),
            http,
            cached_self_jid: Mutex::new(None),
        })
    }

    async fn resolve_recipient(&self, to_override: Option<&str>) -> Result<String, AppError> {
        if let Some(raw) = to_override.map(str::trim).filter(|s| !s.is_empty()) {
            return Ok(normalize_whatsapp_jid(raw));
        }
        if let Some(ref to) = self.default_to {
            return Ok(to.clone());
        }
        {
            let guard = self.cached_self_jid.lock().await;
            if let Some(ref cached) = *guard {
                return Ok(cached.clone());
            }
        }

        // Auto-discover own WhatsApp JID ("Message Yourself") via GET /api/v1/sessions/{id}/device.
        let url = format!(
            "{}/api/v1/sessions/{}/device",
            self.base_url, self.session_id
        );
        let resp = self
            .http
            .get(&url)
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|e| {
                let is_timeout = e.is_timeout();
                let is_connect = e.is_connect();
                let e = e.without_url();
                crate::log_exception!(
                    warn,
                    e,
                    session = %self.session_id,
                    is_timeout,
                    is_connect,
                    "waxum device lookup failed"
                );
                AppError::upstream(format!("waxum device lookup failed: {e}"))
            })?;

        if !resp.status().is_success() {
            return Err(AppError::upstream(format!(
                "waxum device lookup returned HTTP {}",
                resp.status()
            )));
        }

        let body: Value = resp
            .json()
            .await
            .map_err(|e| AppError::upstream(format!("invalid waxum device JSON: {e}")))?;
        let raw_phone = body
            .get("phone_number")
            .or_else(|| body.get("data").and_then(|d| d.get("phone_number")))
            .or_else(|| body.get("jid"))
            .or_else(|| body.get("data").and_then(|d| d.get("jid")))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                AppError::upstream(
                    "waxum did not return own phone_number; set WAXUM_DEFAULT_TO explicitly",
                )
            })?;

        let normalized = normalize_whatsapp_jid(raw_phone);
        debug!(to = %normalized, "resolved own WhatsApp JID from waxum");
        let mut guard = self.cached_self_jid.lock().await;
        *guard = Some(normalized.clone());
        Ok(normalized)
    }
}

#[async_trait]
impl WhatsAppSender for WaxumClient {
    async fn send_track_link(
        &self,
        track: &Track,
        to_override: Option<&str>,
        locale: Option<&str>,
    ) -> Result<WhatsAppSendResult, AppError> {
        let to = self.resolve_recipient(to_override).await?;
        let watch_url = track.watch_url();
        let text = format_track_whatsapp_message(track, locale);

        let url = format!(
            "{}/api/v1/sessions/{}/messages/text",
            self.base_url, self.session_id
        );
        let resp = self
            .http
            .post(&url)
            .bearer_auth(&self.token)
            .json(&json!({
                "to": to,
                "text": text,
                "link_preview": true,
            }))
            .send()
            .await
            .map_err(|e| {
                let is_timeout = e.is_timeout();
                let is_connect = e.is_connect();
                let e = e.without_url();
                crate::log_exception!(
                    warn,
                    e,
                    session = %self.session_id,
                    video_id = %track.video_id,
                    is_timeout,
                    is_connect,
                    "waxum send failed"
                );
                AppError::upstream(format!("waxum send failed: {e}"))
            })?;

        if !resp.status().is_success() {
            let status = resp.status();
            let err_body = resp.text().await.unwrap_or_default();
            let snippet: String = err_body.chars().take(160).collect();
            warn!(
                session = %self.session_id,
                video_id = %track.video_id,
                status = %status,
                body = %snippet.trim(),
                "waxum returned non-success status"
            );
            return Err(AppError::upstream(format!(
                "waxum returned HTTP {status}: {}",
                snippet.trim()
            )));
        }

        info!(
            session = %self.session_id,
            video_id = %track.video_id,
            "sent YouTube track link via waxum WhatsApp"
        );
        Ok(WhatsAppSendResult {
            to,
            video_id: track.video_id.clone(),
            watch_url,
            text,
        })
    }
}

/// Normalize a WhatsApp phone number or JID (stripping device suffix like `:33` per waxum quirk).
pub fn normalize_whatsapp_jid(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some((user, domain)) = trimmed.split_once('@') {
        let base_user = user.split(':').next().unwrap_or(user);
        return format!("{base_user}@{domain}");
    }
    let digits: String = trimmed.chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() {
        trimmed.to_string()
    } else {
        format!("{digits}@s.whatsapp.net")
    }
}

pub fn format_track_whatsapp_message(track: &Track, locale: Option<&str>) -> String {
    let is_pt = locale.is_some_and(|l| l.to_ascii_lowercase().starts_with("pt"));
    let watch_url = track.watch_url();
    let header = if is_pt {
        "Tocando na Alexa"
    } else {
        "Playing on Alexa"
    };
    if track.artist.is_empty() || track.artist.eq_ignore_ascii_case("YouTube") {
        format!("{header}: {}\n{watch_url}", track.title)
    } else {
        format!("{header}: {} — {}\n{watch_url}", track.title, track.artist)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_whatsapp_jids_and_formats_messages() {
        assert_eq!(
            normalize_whatsapp_jid("5511999999999:33@s.whatsapp.net"),
            "5511999999999@s.whatsapp.net"
        );
        assert_eq!(
            normalize_whatsapp_jid("+55 (11) 99999-9999"),
            "5511999999999@s.whatsapp.net"
        );
        assert_eq!(normalize_whatsapp_jid("12036301@g.us"), "12036301@g.us");

        let track = Track {
            video_id: "5NV6Rdv1a3I".into(),
            title: "Get Lucky".into(),
            artist: "Daft Punk".into(),
            duration_secs: Some(249),
            thumbnail_url: None,
        };
        let pt = format_track_whatsapp_message(&track, Some("pt-BR"));
        assert!(pt.contains("Tocando na Alexa: Get Lucky — Daft Punk"));
        assert!(pt.contains("https://www.youtube.com/watch?v=5NV6Rdv1a3I"));

        let en = format_track_whatsapp_message(&track, Some("en-US"));
        assert!(en.contains("Playing on Alexa: Get Lucky — Daft Punk"));
    }
}

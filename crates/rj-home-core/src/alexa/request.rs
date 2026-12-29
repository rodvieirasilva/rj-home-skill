use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// Top-level Amazon Alexa Custom Skill request envelope.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AlexaRequestEnvelope {
    pub version: Option<String>,
    pub session: Option<AlexaSession>,
    pub context: Option<AlexaContext>,
    pub request: AlexaRequest,
}

impl AlexaRequestEnvelope {
    pub fn application_id(&self) -> Option<&str> {
        self.context
            .as_ref()
            .and_then(|c| c.system.as_ref())
            .and_then(|s| s.application.as_ref())
            .map(|a| a.application_id.as_str())
            .or_else(|| {
                self.session
                    .as_ref()
                    .and_then(|s| s.application.as_ref())
                    .map(|a| a.application_id.as_str())
            })
    }

    pub fn scope_id(&self) -> String {
        if let Some(device_id) = self
            .context
            .as_ref()
            .and_then(|c| c.system.as_ref())
            .and_then(|s| s.device.as_ref())
            .and_then(|d| d.device_id.as_deref())
            .filter(|id| !id.trim().is_empty())
        {
            return format!("device:{device_id}");
        }
        if let Some(user_id) = self
            .context
            .as_ref()
            .and_then(|c| c.system.as_ref())
            .and_then(|s| s.user.as_ref())
            .and_then(|u| u.user_id.as_deref())
            .or_else(|| {
                self.session
                    .as_ref()
                    .and_then(|s| s.user.as_ref())
                    .and_then(|u| u.user_id.as_deref())
            })
            .filter(|id| !id.trim().is_empty())
        {
            return format!("user:{user_id}");
        }
        crate::playback::store::DEFAULT_SCOPE.to_string()
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AlexaSession {
    pub application: Option<AlexaApplication>,
    pub user: Option<AlexaUser>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AlexaContext {
    #[serde(rename = "System")]
    pub system: Option<AlexaSystem>,
    #[serde(rename = "AudioPlayer")]
    pub audio_player: Option<AlexaAudioPlayerContext>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AlexaSystem {
    pub application: Option<AlexaApplication>,
    pub user: Option<AlexaUser>,
    pub device: Option<AlexaDevice>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AlexaApplication {
    #[serde(rename = "applicationId")]
    pub application_id: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AlexaUser {
    #[serde(rename = "userId")]
    pub user_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AlexaDevice {
    #[serde(rename = "deviceId")]
    pub device_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AlexaAudioPlayerContext {
    pub token: Option<String>,
    #[serde(rename = "offsetInMilliseconds")]
    pub offset_in_milliseconds: Option<u64>,
    #[serde(rename = "playerActivity")]
    pub player_activity: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AlexaRequest {
    #[serde(rename = "type")]
    pub request_type: String,
    #[serde(rename = "requestId")]
    pub request_id: Option<String>,
    pub timestamp: Option<String>,
    pub locale: Option<String>,
    pub intent: Option<AlexaIntent>,
    pub token: Option<String>,
    #[serde(rename = "offsetInMilliseconds")]
    pub offset_in_milliseconds: Option<u64>,
    pub error: Option<serde_json::Value>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AlexaIntent {
    pub name: String,
    #[serde(default)]
    pub slots: HashMap<String, AlexaSlot>,
}

impl AlexaIntent {
    pub fn slot_value(&self, name: &str) -> Option<String> {
        self.slots
            .get(name)
            .and_then(|slot| slot.value.as_deref())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(ToOwned::to_owned)
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AlexaSlot {
    pub name: Option<String>,
    pub value: Option<String>,
}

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

/// Top-level Amazon Alexa Custom Skill response envelope.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlexaResponseEnvelope {
    pub version: String,
    pub response: AlexaResponseBody,
}

impl AlexaResponseEnvelope {
    pub fn empty() -> Self {
        Self {
            version: "1.0".to_string(),
            response: AlexaResponseBody {
                output_speech: None,
                reprompt: None,
                directives: Vec::new(),
                should_end_session: None,
            },
        }
    }

    pub fn speak(text: impl Into<String>, end_session: bool) -> Self {
        Self {
            version: "1.0".to_string(),
            response: AlexaResponseBody {
                output_speech: Some(OutputSpeech::plain_text(text)),
                reprompt: None,
                directives: Vec::new(),
                should_end_session: Some(end_session),
            },
        }
    }

    pub fn speak_with_reprompt(text: impl Into<String>, reprompt: impl Into<String>) -> Self {
        Self {
            version: "1.0".to_string(),
            response: AlexaResponseBody {
                output_speech: Some(OutputSpeech::plain_text(text)),
                reprompt: Some(Reprompt {
                    output_speech: OutputSpeech::plain_text(reprompt),
                }),
                directives: Vec::new(),
                should_end_session: Some(false),
            },
        }
    }

    #[must_use]
    pub fn with_directive(mut self, directive: AlexaDirective) -> Self {
        self.response.directives.push(directive);
        self
    }

    pub fn audio_only(directive: AlexaDirective) -> Self {
        Self {
            version: "1.0".to_string(),
            response: AlexaResponseBody {
                output_speech: None,
                reprompt: None,
                directives: vec![directive],
                should_end_session: None,
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlexaResponseBody {
    #[serde(rename = "outputSpeech", skip_serializing_if = "Option::is_none")]
    pub output_speech: Option<OutputSpeech>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reprompt: Option<Reprompt>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub directives: Vec<AlexaDirective>,
    #[serde(rename = "shouldEndSession", skip_serializing_if = "Option::is_none")]
    pub should_end_session: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputSpeech {
    #[serde(rename = "type")]
    pub speech_type: String,
    pub text: String,
}

impl OutputSpeech {
    pub fn plain_text(text: impl Into<String>) -> Self {
        Self {
            speech_type: "PlainText".to_string(),
            text: text.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reprompt {
    #[serde(rename = "outputSpeech")]
    pub output_speech: OutputSpeech,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum AlexaDirective {
    #[serde(rename = "AudioPlayer.Play")]
    AudioPlayerPlay {
        #[serde(rename = "playBehavior")]
        play_behavior: PlayBehavior,
        #[serde(rename = "audioItem")]
        audio_item: AudioItem,
    },
    #[serde(rename = "AudioPlayer.Stop")]
    AudioPlayerStop,
    #[serde(rename = "AudioPlayer.ClearQueue")]
    AudioPlayerClearQueue {
        #[serde(rename = "clearBehavior")]
        clear_behavior: String,
    },
    #[serde(rename = "Dialog.ElicitSlot")]
    DialogElicitSlot {
        #[serde(rename = "slotToElicit")]
        slot_to_elicit: String,
        #[serde(rename = "updatedIntent")]
        updated_intent: DialogIntent,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DialogIntent {
    pub name: String,
    #[serde(rename = "confirmationStatus")]
    pub confirmation_status: String,
    pub slots: HashMap<String, DialogSlot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DialogSlot {
    pub name: String,
    #[serde(rename = "confirmationStatus")]
    pub confirmation_status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum PlayBehavior {
    #[serde(rename = "REPLACE_ALL")]
    ReplaceAll,
    #[serde(rename = "ENQUEUE")]
    Enqueue,
    #[serde(rename = "REPLACE_ENQUEUED")]
    ReplaceEnqueued,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioItem {
    pub stream: AudioStream,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<AudioMetadata>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioStream {
    pub token: String,
    pub url: String,
    #[serde(
        rename = "expectedPreviousToken",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_previous_token: Option<String>,
    #[serde(rename = "offsetInMilliseconds")]
    pub offset_in_milliseconds: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioMetadata {
    pub title: String,
    pub subtitle: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub art: Option<AudioImage>,
    #[serde(rename = "backgroundImage", skip_serializing_if = "Option::is_none")]
    pub background_image: Option<AudioImage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioImage {
    pub sources: Vec<AudioImageSource>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioImageSource {
    pub url: String,
}

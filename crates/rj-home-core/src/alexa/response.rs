use std::collections::HashMap;

use serde::{Deserialize, Serialize};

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

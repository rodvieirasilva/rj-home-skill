pub mod music;
pub mod music_playlists;

use std::sync::Arc;

use async_trait::async_trait;
use tracing::{debug, info};

use crate::alexa::{AlexaRequestEnvelope, AlexaResponseEnvelope, LocalizedSpeech};
use crate::error::AppError;

/// Shared context passed to every skill module handler.
pub struct SkillContext {
    pub default_locale: String,
}

/// Extensible plugin trait for RJ Homelab Alexa capabilities.
///
/// Milestone 1 ships `MusicModule`. Planned future modules (`homelab`, `tv`,
/// `assistant`, `comms`) plug directly into `ModuleRegistry` without changing
/// core Alexa routing or request verification.
#[async_trait]
pub trait SkillModule: Send + Sync {
    fn name(&self) -> &'static str;
    fn can_handle(&self, envelope: &AlexaRequestEnvelope) -> bool;
    async fn handle(
        &self,
        envelope: &AlexaRequestEnvelope,
        ctx: &SkillContext,
    ) -> Result<AlexaResponseEnvelope, AppError>;
}

/// Registry dispatching Alexa requests to the first matching `SkillModule`.
pub struct ModuleRegistry {
    modules: Vec<Arc<dyn SkillModule>>,
    default_locale: String,
}

impl ModuleRegistry {
    pub fn new(default_locale: impl Into<String>) -> Self {
        Self {
            modules: Vec::new(),
            default_locale: default_locale.into(),
        }
    }

    pub fn register(&mut self, module: Arc<dyn SkillModule>) {
        info!(module = module.name(), "registered Alexa skill module");
        self.modules.push(module);
    }

    pub fn module_names(&self) -> Vec<&'static str> {
        self.modules.iter().map(|m| m.name()).collect()
    }

    pub async fn dispatch(
        &self,
        envelope: &AlexaRequestEnvelope,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let req_type = envelope.request.request_type.as_str();
        if req_type == "SessionEndedRequest" || req_type == "System.ExceptionEncountered" {
            info!(
                request_type = req_type,
                reason = ?envelope.request.reason,
                error = ?envelope.request.error,
                "Alexa session ended or system exception"
            );
            return Ok(AlexaResponseEnvelope::empty());
        }

        let ctx = SkillContext {
            default_locale: self.default_locale.clone(),
        };

        for module in &self.modules {
            if module.can_handle(envelope) {
                debug!(
                    module = module.name(),
                    request_type = req_type,
                    "dispatching Alexa request"
                );
                return module.handle(envelope, &ctx).await;
            }
        }

        let speech = LocalizedSpeech::new(envelope.request.locale.as_deref(), &self.default_locale);
        Ok(AlexaResponseEnvelope::speak(speech.get("fallback"), false))
    }
}

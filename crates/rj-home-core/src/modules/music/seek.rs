use crate::alexa::{AlexaResponseEnvelope, LocalizedSpeech};
use crate::error::AppError;
use crate::modules::music::MusicModule;

const DEFAULT_SEEK_MS: u64 = 30_000;

/// Parse an Alexa `AMAZON.DURATION` ISO-8601 duration (e.g. `PT30S`, `PT2M`, `PT1M30S`, `PT1H5M`)
/// or plain integer seconds into milliseconds.
pub fn parse_iso8601_duration_ms(raw: &str) -> Option<u64> {
    let s = raw.trim().to_ascii_uppercase();
    if s.is_empty() {
        return None;
    }
    if let Ok(plain_secs) = s.parse::<u64>() {
        return plain_secs.checked_mul(1000);
    }
    let rest = s.strip_prefix('P')?;
    let time_part = rest.split_once('T').map_or("", |(_, t)| t);
    if time_part.is_empty() {
        return None;
    }

    let mut total_secs: u64 = 0;
    let mut num_buf = String::new();
    let mut matched_any = false;
    for ch in time_part.chars() {
        if ch.is_ascii_digit() {
            num_buf.push(ch);
            continue;
        }
        let val: u64 = num_buf.parse().ok()?;
        num_buf.clear();
        let mult = match ch {
            'H' => 3600,
            'M' => 60,
            'S' => 1,
            _ => return None,
        };
        total_secs = total_secs.saturating_add(val.saturating_mul(mult));
        matched_any = true;
    }
    if !matched_any || !num_buf.is_empty() {
        return None;
    }
    Some(total_secs.saturating_mul(1000))
}

/// Format milliseconds into natural spoken duration for PT-BR or EN-US.
pub fn format_duration_speech(ms: u64, is_pt: bool) -> String {
    let total_secs = ms / 1000;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;

    let mut parts = Vec::new();
    if hours > 0 {
        parts.push(unit_phrase(
            hours,
            is_pt,
            ("hora", "horas"),
            ("hour", "hours"),
        ));
    }
    if mins > 0 {
        parts.push(unit_phrase(
            mins,
            is_pt,
            ("minuto", "minutos"),
            ("minute", "minutes"),
        ));
    }
    if secs > 0 || parts.is_empty() {
        parts.push(unit_phrase(
            secs,
            is_pt,
            ("segundo", "segundos"),
            ("second", "seconds"),
        ));
    }
    let joiner = if is_pt { " e " } else { " and " };
    parts.join(joiner)
}

fn unit_phrase(val: u64, is_pt: bool, pt: (&str, &str), en: (&str, &str)) -> String {
    let (singular, plural) = if is_pt { pt } else { en };
    let label = if val == 1 { singular } else { plural };
    format!("{val} {label}")
}

impl MusicModule {
    pub(crate) fn handle_seek_relative(
        &self,
        scope_id: &str,
        forward: bool,
        offset_from_ctx: Option<u64>,
        duration_slot: Option<&str>,
        locale: Option<&str>,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let state = self.store.get_state(scope_id)?;
        let Some(track) = state.current_track else {
            return Ok(AlexaResponseEnvelope::speak(
                speech.get("nothing_playing"),
                true,
            ));
        };

        let delta_ms = duration_slot
            .and_then(parse_iso8601_duration_ms)
            .filter(|&d| d > 0)
            .unwrap_or(DEFAULT_SEEK_MS);

        let base_offset = offset_from_ctx.unwrap_or(state.offset_ms);
        let raw_target = if forward {
            base_offset.saturating_add(delta_ms)
        } else {
            base_offset.saturating_sub(delta_ms)
        };
        let target_ms = clamp_offset_to_track(raw_target, track.duration_secs);

        let is_pt = locale.is_some_and(|l| l.to_ascii_lowercase().starts_with("pt"));
        let amount = format_duration_speech(delta_ms, is_pt);
        let key = if forward {
            "seeking_forward"
        } else {
            "seeking_backward"
        };
        let spoken = speech.render(key, &[("amount", &amount)]);
        self.start_track_response(scope_id, &track, target_ms, spoken)
    }

    pub(crate) fn handle_seek_to(
        &self,
        scope_id: &str,
        duration_slot: Option<&str>,
        locale: Option<&str>,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let state = self.store.get_state(scope_id)?;
        let Some(track) = state.current_track else {
            return Ok(AlexaResponseEnvelope::speak(
                speech.get("nothing_playing"),
                true,
            ));
        };

        let Some(raw_target) = duration_slot.and_then(parse_iso8601_duration_ms) else {
            return Ok(AlexaResponseEnvelope::speak(
                speech.get("seek_invalid"),
                true,
            ));
        };

        let target_ms = clamp_offset_to_track(raw_target, track.duration_secs);
        let is_pt = locale.is_some_and(|l| l.to_ascii_lowercase().starts_with("pt"));
        let pos = format_duration_speech(target_ms, is_pt);
        let spoken = speech.render("seeking_to", &[("position", &pos)]);
        self.start_track_response(scope_id, &track, target_ms, spoken)
    }

    pub(crate) async fn handle_send_link_whatsapp(
        &self,
        scope_id: &str,
        locale: Option<&str>,
        speech: LocalizedSpeech,
    ) -> Result<AlexaResponseEnvelope, AppError> {
        let state = self.store.get_state(scope_id)?;
        let Some(track) = state.current_track else {
            return Ok(AlexaResponseEnvelope::speak(
                speech.get("nothing_playing"),
                true,
            ));
        };

        let Some(ref sender) = self.whatsapp else {
            return Ok(AlexaResponseEnvelope::speak(
                speech.get("whatsapp_not_configured"),
                true,
            ));
        };

        match sender.send_track_link(&track, None, locale).await {
            Ok(_) => Ok(AlexaResponseEnvelope::speak(
                speech.render("whatsapp_sent", &[("title", &track.title)]),
                true,
            )),
            Err(err) => {
                crate::log_exception!(
                    warn,
                    err,
                    scope_id,
                    video_id = %track.video_id,
                    "failed to send track link to WhatsApp via waxum"
                );
                Ok(AlexaResponseEnvelope::speak(
                    speech.get("whatsapp_failed"),
                    true,
                ))
            }
        }
    }
}

pub fn clamp_offset_to_track(target_ms: u64, duration_secs: Option<u64>) -> u64 {
    match duration_secs {
        Some(secs) if secs > 2 => target_ms.min(secs.saturating_sub(2).saturating_mul(1000)),
        _ => target_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_iso8601_durations_and_formats_speech() {
        assert_eq!(parse_iso8601_duration_ms("PT30S"), Some(30_000));
        assert_eq!(parse_iso8601_duration_ms("PT2M"), Some(120_000));
        assert_eq!(parse_iso8601_duration_ms("PT1M30S"), Some(90_000));
        assert_eq!(parse_iso8601_duration_ms("PT1H2M3S"), Some(3_723_000));
        assert_eq!(parse_iso8601_duration_ms("45"), Some(45_000));
        assert_eq!(parse_iso8601_duration_ms("invalid"), None);
        assert_eq!(parse_iso8601_duration_ms("P1D"), None);

        assert_eq!(format_duration_speech(30_000, true), "30 segundos");
        assert_eq!(
            format_duration_speech(90_000, true),
            "1 minuto e 30 segundos"
        );
        assert_eq!(
            format_duration_speech(90_000, false),
            "1 minute and 30 seconds"
        );
        assert_eq!(clamp_offset_to_track(500_000, Some(200)), 198_000);
        assert_eq!(clamp_offset_to_track(50_000, Some(200)), 50_000);
    }
}

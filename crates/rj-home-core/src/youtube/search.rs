pub use crate::youtube::ranking::rank_music_candidates;

/// Localization and candidate-ranking options for YouTube searches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchOptions {
    /// YouTube interface language code (`pt`, `en`, ...).
    pub lang: String,
    /// Two-letter ISO 3166-1 alpha-2 region code (`BR`, `US`, ...).
    pub region: String,
    /// Full BCP-47 locale tag (`pt-BR`, `en-US`, ...).
    pub locale: String,
    /// How many flat-playlist candidates to fetch and score when resolving a text search.
    pub candidate_count: usize,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            lang: "pt".to_string(),
            region: "BR".to_string(),
            locale: "pt-BR".to_string(),
            candidate_count: 5,
        }
    }
}

impl SearchOptions {
    /// Build search options from an optional Alexa locale (e.g. `pt-BR`, `en-US`),
    /// falling back to configured defaults.
    pub fn from_locale(
        locale: Option<&str>,
        default_lang: &str,
        default_region: &str,
        candidate_count: usize,
    ) -> Self {
        let fallback_lang = sanitize_lang(default_lang).unwrap_or_else(|| "pt".to_string());
        let fallback_region = sanitize_region(default_region).unwrap_or_else(|| "BR".to_string());

        let (lang, region, full_locale) =
            if let Some(loc) = locale.map(str::trim).filter(|s| !s.is_empty()) {
                let mut parts = loc.split(['-', '_']);
                let parsed_lang = parts
                    .next()
                    .and_then(sanitize_lang)
                    .unwrap_or_else(|| fallback_lang.clone());
                let parsed_region = parts
                    .next()
                    .and_then(sanitize_region)
                    .unwrap_or_else(|| fallback_region.clone());
                let canonical = format!("{parsed_lang}-{parsed_region}");
                (parsed_lang, parsed_region, canonical)
            } else {
                let canonical = format!("{fallback_lang}-{fallback_region}");
                (fallback_lang, fallback_region, canonical)
            };

        Self {
            lang,
            region,
            locale: full_locale,
            candidate_count: candidate_count.clamp(1, 10),
        }
    }

    /// HTTP `Accept-Language` header value matching this search locale.
    pub fn accept_language_header(&self) -> String {
        format!("{},{};q=0.9", self.locale, self.lang)
    }
}

fn sanitize_lang(input: &str) -> Option<String> {
    let clean: String = input
        .trim()
        .chars()
        .filter(char::is_ascii_alphabetic)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    (2..=3).contains(&clean.len()).then_some(clean)
}

fn sanitize_region(input: &str) -> Option<String> {
    let clean: String = input
        .trim()
        .chars()
        .filter(char::is_ascii_alphabetic)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    (clean.len() == 2).then_some(clean)
}

const LEADING_VOICE_PREFIXES: &[&str] = &[
    "por favor ",
    "please ",
    "quero ouvir ",
    "quero escutar ",
    "pode tocar ",
    "pode colocar ",
    "pode botar ",
    "listen to ",
    "put on ",
    "tocar ",
    "toca ",
    "toque ",
    "ouvir ",
    "ouve ",
    "ouça ",
    "ouca ",
    "escutar ",
    "escuta ",
    "botar ",
    "bota ",
    "colocar ",
    "coloca ",
    "põe ",
    "poe ",
    "soltar ",
    "solta ",
    "mandar ",
    "manda ",
    "play ",
];

/// Clean up raw voice slot transcriptions before querying YouTube.
///
/// Strips repeated whitespace and leading command verbs that occasionally leak into
/// `AMAZON.SearchQuery` slots during `Dialog.ElicitSlot` (e.g. `"tocar galinha pintadinha"`
/// becomes `"galinha pintadinha"`). URLs and raw video IDs are returned untouched.
pub fn normalize_voice_query(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() || collapsed.starts_with("http://") || collapsed.starts_with("https://")
    {
        return collapsed;
    }

    let mut current = collapsed.as_str();
    loop {
        let lower = current.to_lowercase();
        let mut stripped = None;
        for prefix in LEADING_VOICE_PREFIXES {
            if lower.starts_with(prefix) {
                let candidate = current[prefix.len()..].trim();
                if !candidate.is_empty() {
                    stripped = Some(candidate);
                    break;
                }
            }
        }
        match stripped {
            Some(next) => current = next,
            None => break,
        }
    }

    current.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_search_options_from_locale_or_defaults() {
        let br = SearchOptions::from_locale(Some("pt-BR"), "en", "US", 5);
        assert_eq!(br.lang, "pt");
        assert_eq!(br.region, "BR");
        assert_eq!(br.locale, "pt-BR");
        assert_eq!(br.accept_language_header(), "pt-BR,pt;q=0.9");

        let us = SearchOptions::from_locale(Some("en-US"), "pt", "BR", 5);
        assert_eq!(us.lang, "en");
        assert_eq!(us.region, "US");
        assert_eq!(us.accept_language_header(), "en-US,en;q=0.9");

        let fallback = SearchOptions::from_locale(None, "pt", "BR", 20);
        assert_eq!(fallback.lang, "pt");
        assert_eq!(fallback.region, "BR");
        assert_eq!(fallback.candidate_count, 10);
    }

    #[test]
    fn normalizes_voice_queries_without_breaking_titles_or_urls() {
        assert_eq!(
            normalize_voice_query("tocar galinha pintadinha"),
            "galinha pintadinha"
        );
        assert_eq!(
            normalize_voice_query("Por favor   ouvir   Concerto de Natal OSESP"),
            "Concerto de Natal OSESP"
        );
        assert_eq!(
            normalize_voice_query("play bohemian rhapsody"),
            "bohemian rhapsody"
        );
        assert_eq!(normalize_voice_query("tocar"), "tocar");
        assert_eq!(
            normalize_voice_query("https://www.youtube.com/watch?v=5NV6Rdv1a3I"),
            "https://www.youtube.com/watch?v=5NV6Rdv1a3I"
        );
    }
}

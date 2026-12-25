use crate::playback::Track;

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

/// Rank YouTube search candidates to favor actual music/audio matching the query and avoid
/// Shorts, reaction videos, podcasts, or off-topic clips.
pub fn rank_music_candidates(query: &str, tracks: Vec<Track>) -> Vec<Track> {
    if tracks.len() <= 1 {
        return tracks;
    }

    let folded_query = fold_text(query);
    let query_tokens: Vec<&str> = folded_query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.len() >= 3 && !is_stopword(t))
        .collect();

    let mut scored: Vec<(i32, usize, Track)> = tracks
        .into_iter()
        .enumerate()
        .map(|(idx, track)| {
            let score = score_candidate(&folded_query, &query_tokens, idx, &track);
            (score, idx, track)
        })
        .collect();

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, t)| t).collect()
}

const MUSIC_CUES: &[&str] = &[
    "official audio",
    "official video",
    "audio oficial",
    "clipe oficial",
    "concerto",
    "sinfonia",
    "orquestra",
    "album completo",
    "acustico",
    "ao vivo",
    "musica",
    "cancao",
    "lyric",
];

const NON_MUSIC_TRAPS: &[&str] = &[
    "#shorts",
    "react",
    "reagindo",
    "podcast",
    "entrevista",
    "review",
    "trailer",
    "vlog",
    "gameplay",
    "unboxing",
    "complete mess",
    "stand up",
];

fn score_candidate(folded_query: &str, query_tokens: &[&str], idx: usize, track: &Track) -> i32 {
    // Preserve YouTube's relevance ordering as a gentle prior.
    let mut score: i32 = 10 - (idx as i32 * 2);

    let title = fold_text(&track.title);
    let artist = fold_text(&track.artist);
    let combined = format!("{title} {artist}");

    // Reward strong token coverage from the requested query.
    let mut matched_tokens = 0_i32;
    for token in query_tokens {
        if combined.contains(token) {
            matched_tokens += 1;
        }
    }
    score += matched_tokens * 4;
    if !query_tokens.is_empty() && matched_tokens as usize == query_tokens.len() {
        score += 4;
    }

    // Boost official / music channel & title cues.
    if track.artist.ends_with(" - Topic")
        || artist.contains("vevo")
        || artist.contains("official")
        || artist.contains("oficial")
        || artist.contains("orquestra")
        || artist.contains("osesp")
    {
        score += 4;
    }

    if MUSIC_CUES.iter().any(|cue| title.contains(cue)) {
        score += 3;
    }

    // Penalize YouTube Shorts & ultra-short clips unless the query explicitly asks for them.
    if let Some(secs) = track.duration_secs {
        if secs > 0 && secs < 45 {
            score -= 12;
        }
    }

    // Penalize common non-music traps unless the user asked for them.
    for trap in NON_MUSIC_TRAPS {
        if title.contains(trap) && !folded_query.contains(trap) {
            score -= 10;
        }
    }

    score
}

fn is_stopword(token: &str) -> bool {
    matches!(
        token,
        "the" | "and" | "for" | "with" | "que" | "com" | "para" | "por" | "dos" | "das" | "uma"
    )
}

/// Lowercase + basic Latin diacritic folding so PT-BR queries match YouTube titles reliably.
fn fold_text(input: &str) -> String {
    input
        .chars()
        .map(|c| match c.to_lowercase().next().unwrap_or(c) {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            other => other,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str, title: &str, artist: &str, duration_secs: Option<u64>) -> Track {
        Track {
            video_id: id.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            duration_secs,
            thumbnail_url: None,
        }
    }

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

    #[test]
    fn ranks_music_and_query_matching_candidates_above_traps() {
        let candidates = vec![
            track(
                "16FFjmtUTMI",
                "Christmas in Brazil is a complete mess",
                "Matando Matheus a Grito",
                Some(900),
            ),
            track(
                "short123456",
                "Concerto de Natal OSESP #shorts",
                "Random Clips",
                Some(25),
            ),
            track(
                "osesp123456",
                "Concerto de Natal 2024 | Osesp",
                "Osesp - Orquestra Sinfônica do Estado de São Paulo",
                Some(4200),
            ),
        ];

        let ranked = rank_music_candidates("concerto de natal osesp", candidates);
        assert_eq!(ranked[0].video_id, "osesp123456");
        assert_eq!(ranked[2].video_id, "16FFjmtUTMI");
    }
}

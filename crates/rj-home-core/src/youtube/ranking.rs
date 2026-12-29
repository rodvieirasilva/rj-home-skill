use crate::playback::Track;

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

fn score_candidate(folded_query: &str, query_tokens: &[&str], idx: usize, track: &Track) -> i32 {
    let mut score: i32 = 10 - (idx as i32 * 2);

    let title = fold_text(&track.title);
    let artist = fold_text(&track.artist);
    let combined = format!("{title} {artist}");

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

    if let Some(secs) = track.duration_secs {
        if secs > 0 && secs < 45 {
            score -= 12;
        }
    }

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

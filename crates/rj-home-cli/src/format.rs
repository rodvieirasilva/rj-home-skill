use anyhow::Result;
use clap::ValueEnum;
use serde_json::Value;

#[derive(Debug, Clone, Copy, ValueEnum, PartialEq, Eq)]
pub enum OutputFormat {
    Text,
    Table,
    Json,
    Yaml,
}

pub fn render_structured(
    format: OutputFormat,
    value: &Value,
    human: impl FnOnce() -> String,
) -> Result<String> {
    match format {
        OutputFormat::Json => Ok(serde_json::to_string_pretty(value)?),
        OutputFormat::Yaml => Ok(serde_yaml::to_string(value)?),
        OutputFormat::Text | OutputFormat::Table => Ok(human()),
    }
}

pub fn format_status_human(val: &Value) -> String {
    let mut lines = Vec::new();
    let state = &val["snapshot"]["state"];
    let scope = state["scope_id"].as_str().unwrap_or("default");
    let playing = state["is_playing"].as_bool().unwrap_or(false);
    let offset_s = state["offset_ms"].as_u64().unwrap_or(0) / 1000;
    let loop_on = state["loop_enabled"].as_bool().unwrap_or(false);
    let shuffle_on = state["shuffle_enabled"].as_bool().unwrap_or(false);

    lines.push(format!("Scope:   {scope}"));
    if let Some(track) = state.get("current_track").filter(|t| !t.is_null()) {
        let title = track["title"].as_str().unwrap_or("Unknown");
        let artist = track["artist"].as_str().unwrap_or("Unknown");
        let vid = track["video_id"].as_str().unwrap_or("");
        let status_label = if playing { "Playing" } else { "Paused/Stopped" };
        lines.push(format!("Status:  {status_label} ({offset_s}s)"));
        lines.push(format!("Track:   {title} — {artist} [{vid}]"));
    } else {
        lines.push("Status:  Idle (nothing playing)".to_string());
    }
    lines.push(format!(
        "Flags:   loop={} shuffle={}",
        if loop_on { "on" } else { "off" },
        if shuffle_on { "on" } else { "off" }
    ));

    let queue = val["snapshot"]["queue"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    lines.push(format!("Queue:   {} item(s)", queue.len()));
    for (idx, item) in queue.iter().enumerate() {
        let t = &item["track"];
        lines.push(format!(
            "  {}. {} — {} [{}]",
            idx + 1,
            t["title"].as_str().unwrap_or("?"),
            t["artist"].as_str().unwrap_or("?"),
            t["video_id"].as_str().unwrap_or("?")
        ));
    }

    let history = val["snapshot"]["recent_history"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    if !history.is_empty() {
        lines.push(format!("History: {} recent item(s)", history.len()));
        for (idx, item) in history.iter().take(5).enumerate() {
            let t = &item["track"];
            lines.push(format!(
                "  {}. {} — {}",
                idx + 1,
                t["title"].as_str().unwrap_or("?"),
                t["artist"].as_str().unwrap_or("?")
            ));
        }
    }

    lines.join("\n")
}

pub fn format_queue_human(val: &Value) -> String {
    let items = val["items"].as_array().map_or(&[][..], Vec::as_slice);
    if items.is_empty() {
        return "Queue is empty.".to_string();
    }
    let mut lines = vec![format!("Queue ({} item(s)):", items.len())];
    for (idx, item) in items.iter().enumerate() {
        let t = &item["track"];
        lines.push(format!(
            "  {}. {} — {} [{}]",
            idx + 1,
            t["title"].as_str().unwrap_or("?"),
            t["artist"].as_str().unwrap_or("?"),
            t["video_id"].as_str().unwrap_or("?")
        ));
    }
    lines.join("\n")
}

pub fn format_search_human(val: &Value) -> String {
    let tracks = val["tracks"].as_array().map_or(&[][..], Vec::as_slice);
    if tracks.is_empty() {
        return "No matching tracks found.".to_string();
    }
    let mut lines = Vec::new();
    for (idx, t) in tracks.iter().enumerate() {
        let dur = t["duration_secs"]
            .as_u64()
            .map_or_else(|| "?".to_string(), |s| format!("{}:{:02}", s / 60, s % 60));
        lines.push(format!(
            "  {}. {} — {} ({dur}) [{}]",
            idx + 1,
            t["title"].as_str().unwrap_or("?"),
            t["artist"].as_str().unwrap_or("?"),
            t["video_id"].as_str().unwrap_or("?")
        ));
    }
    if let Some(stream) = val.get("resolved_stream").filter(|s| !s.is_null()) {
        lines.push(format!(
            "Resolved stream: ext={} content_type={} transcode={}",
            stream["ext"].as_str().unwrap_or("?"),
            stream["content_type"].as_str().unwrap_or("?"),
            stream["requires_transcode"].as_bool().unwrap_or(false)
        ));
    }
    if let Some(url) = val["signed_stream_url"].as_str() {
        lines.push(format!("Signed proxy URL: {url}"));
    }
    lines.join("\n")
}

pub fn format_playlists_human(val: &Value) -> String {
    let lists = val["playlists"].as_array().map_or(&[][..], Vec::as_slice);
    if lists.is_empty() {
        return "No saved playlists yet.".to_string();
    }
    let mut lines = vec![format!("Playlists ({}):", lists.len())];
    for p in lists {
        lines.push(format!(
            "  - {} ({} track(s))",
            p["name"].as_str().unwrap_or("?"),
            p["track_count"].as_u64().unwrap_or(0)
        ));
    }
    lines.join("\n")
}

pub fn format_playlist_detail_human(val: &Value) -> String {
    let name = val["summary"]["name"].as_str().unwrap_or("?");
    let tracks = val["tracks"].as_array().map_or(&[][..], Vec::as_slice);
    let mut lines = vec![format!("Playlist '{name}' ({} track(s)):", tracks.len())];
    for (idx, item) in tracks.iter().enumerate() {
        let t = &item["track"];
        lines.push(format!(
            "  {}. {} — {} [{}]",
            idx + 1,
            t["title"].as_str().unwrap_or("?"),
            t["artist"].as_str().unwrap_or("?"),
            t["video_id"].as_str().unwrap_or("?")
        ));
    }
    lines.join("\n")
}

pub fn format_audits_human(val: &Value, show_candidates: bool) -> String {
    let audits = val["audits"].as_array().map_or(&[][..], Vec::as_slice);
    if audits.is_empty() {
        return "No search audit records yet.".to_string();
    }
    let mut lines = vec![format!("Search Audits ({} recent):", audits.len())];
    for entry in audits {
        let id = entry["id"].as_i64().unwrap_or(0);
        let ts = entry["created_at"].as_str().unwrap_or("?");
        let src = entry["source"].as_str().unwrap_or("?");
        let intent = entry["intent"].as_str().unwrap_or("-");
        let locale = entry["locale"].as_str().unwrap_or("-");
        let raw = entry["raw_query"].as_str().unwrap_or("");
        let norm = entry["normalized_query"].as_str().unwrap_or("");
        let outcome = entry["outcome"].as_str().unwrap_or("?");
        let ms = entry["duration_ms"].as_u64().unwrap_or(0);

        let query_part = if raw == norm {
            format!("\"{raw}\"")
        } else {
            format!("\"{raw}\" -> \"{norm}\"")
        };
        let result_part = if let Some(title) = entry["chosen_title"].as_str() {
            let artist = entry["chosen_artist"].as_str().unwrap_or("?");
            let vid = entry["chosen_video_id"].as_str().unwrap_or("?");
            format!("{title} — {artist} [{vid}]")
        } else if let Some(err) = entry["error_message"].as_str() {
            format!("ERROR: {err}")
        } else {
            "(no match)".to_string()
        };

        lines.push(format!(
            "  #{id} [{ts}] {src}/{intent} ({locale}, {ms}ms, {outcome})\n     query:  {query_part}\n     result: {result_part}"
        ));

        if show_candidates {
            let cands = entry["candidates"]
                .as_array()
                .map_or(&[][..], Vec::as_slice);
            for (idx, c) in cands.iter().enumerate() {
                lines.push(format!(
                    "       cand {}: {} — {} [{}]",
                    idx + 1,
                    c["title"].as_str().unwrap_or("?"),
                    c["artist"].as_str().unwrap_or("?"),
                    c["video_id"].as_str().unwrap_or("?")
                ));
            }
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn formats_status_and_search_cleanly() {
        let status = json!({
            "snapshot": {
                "state": {
                    "scope_id": "default",
                    "is_playing": true,
                    "offset_ms": 30000,
                    "loop_enabled": false,
                    "shuffle_enabled": true,
                    "current_track": {
                        "video_id": "5NV6Rdv1a3I",
                        "title": "Get Lucky",
                        "artist": "Daft Punk"
                    }
                },
                "queue": [],
                "recent_history": []
            }
        });
        let text = format_status_human(&status);
        assert!(text.contains("Get Lucky"));
        assert!(text.contains("Playing (30s)"));
        assert!(text.contains("shuffle=on"));

        let json_out = render_structured(OutputFormat::Json, &status, || text.clone()).unwrap();
        assert!(json_out.contains("\"video_id\": \"5NV6Rdv1a3I\""));
    }
}

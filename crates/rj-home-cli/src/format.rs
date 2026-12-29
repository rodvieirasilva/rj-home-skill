use std::io::{self, IsTerminal};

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

/// Determine whether ANSI color styling should be enabled (honors `--no-color`, `NO_COLOR`, `CI`, and TTY).
pub fn should_use_color(no_color_flag: bool) -> bool {
    if no_color_flag || std::env::var_os("NO_COLOR").is_some() || std::env::var_os("CI").is_some() {
        return false;
    }
    io::stdout().is_terminal()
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

pub fn render_output(
    format: OutputFormat,
    value: &Value,
    text: impl FnOnce() -> String,
    table: impl FnOnce() -> String,
) -> Result<String> {
    match format {
        OutputFormat::Json => Ok(serde_json::to_string_pretty(value)?),
        OutputFormat::Yaml => Ok(serde_yaml::to_string(value)?),
        OutputFormat::Text => Ok(text()),
        OutputFormat::Table => Ok(table()),
    }
}

fn render_ascii_table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            if let Some(w) = widths.get_mut(i) {
                *w = (*w).max(cell.chars().count());
            }
        }
    }
    let format_row = |cells: &[String]| -> String {
        cells
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let width = widths.get(i).copied().unwrap_or(0);
                format!("{c:<width$}")
            })
            .collect::<Vec<_>>()
            .join(" | ")
    };
    let header_cells: Vec<String> = headers.iter().map(|h| (*h).to_string()).collect();
    let sep: String = widths
        .iter()
        .map(|w| "-".repeat(*w))
        .collect::<Vec<_>>()
        .join("-+-");
    let mut lines = vec![format_row(&header_cells), sep];
    for row in rows {
        lines.push(format_row(row));
    }
    lines.join("\n")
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
    if let Some(err) = state["last_error"].as_str() {
        lines.push(format!("Error:   {err}"));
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

pub fn format_status_table(val: &Value) -> String {
    let state = &val["snapshot"]["state"];
    let queue_len = val["snapshot"]["queue"].as_array().map_or(0, Vec::len);
    let track = state
        .get("current_track")
        .filter(|t| !t.is_null())
        .map_or_else(
            || "(idle)".to_string(),
            |t| {
                format!(
                    "{} — {}",
                    t["title"].as_str().unwrap_or("?"),
                    t["artist"].as_str().unwrap_or("?")
                )
            },
        );
    let mut rows = vec![
        vec![
            "scope".into(),
            state["scope_id"].as_str().unwrap_or("default").into(),
        ],
        vec![
            "playing".into(),
            state["is_playing"].as_bool().unwrap_or(false).to_string(),
        ],
        vec!["track".into(), track],
        vec!["queue_len".into(), queue_len.to_string()],
    ];
    if let Some(err) = state["last_error"].as_str() {
        rows.push(vec!["last_error".into(), err.to_string()]);
    }
    render_ascii_table(&["FIELD", "VALUE"], &rows)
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

pub fn format_queue_table(val: &Value) -> String {
    let items = val["items"].as_array().map_or(&[][..], Vec::as_slice);
    if items.is_empty() {
        return "Queue is empty.".to_string();
    }
    let rows: Vec<Vec<String>> = items
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            let t = &item["track"];
            vec![
                (idx + 1).to_string(),
                t["video_id"].as_str().unwrap_or("?").into(),
                t["title"].as_str().unwrap_or("?").into(),
                t["artist"].as_str().unwrap_or("?").into(),
            ]
        })
        .collect();
    render_ascii_table(&["#", "VIDEO_ID", "TITLE", "ARTIST"], &rows)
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

pub fn format_search_table(val: &Value) -> String {
    let tracks = val["tracks"].as_array().map_or(&[][..], Vec::as_slice);
    if tracks.is_empty() {
        return "No matching tracks found.".to_string();
    }
    let rows: Vec<Vec<String>> = tracks
        .iter()
        .enumerate()
        .map(|(idx, t)| {
            let dur = t["duration_secs"]
                .as_u64()
                .map_or_else(|| "?".into(), |s| format!("{}:{:02}", s / 60, s % 60));
            vec![
                (idx + 1).to_string(),
                t["video_id"].as_str().unwrap_or("?").into(),
                dur,
                t["title"].as_str().unwrap_or("?").into(),
                t["artist"].as_str().unwrap_or("?").into(),
            ]
        })
        .collect();
    render_ascii_table(&["#", "VIDEO_ID", "DUR", "TITLE", "ARTIST"], &rows)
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

pub fn format_playlists_table(val: &Value) -> String {
    let lists = val["playlists"].as_array().map_or(&[][..], Vec::as_slice);
    if lists.is_empty() {
        return "No saved playlists yet.".to_string();
    }
    let rows: Vec<Vec<String>> = lists
        .iter()
        .map(|p| {
            vec![
                p["name"].as_str().unwrap_or("?").into(),
                p["track_count"].as_u64().unwrap_or(0).to_string(),
            ]
        })
        .collect();
    render_ascii_table(&["PLAYLIST", "TRACKS"], &rows)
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

pub fn format_audits_table(val: &Value) -> String {
    let audits = val["audits"].as_array().map_or(&[][..], Vec::as_slice);
    if audits.is_empty() {
        return "No search audit records yet.".to_string();
    }
    let rows: Vec<Vec<String>> = audits
        .iter()
        .map(|entry| {
            vec![
                entry["id"].as_i64().unwrap_or(0).to_string(),
                entry["outcome"].as_str().unwrap_or("?").into(),
                entry["raw_query"].as_str().unwrap_or("").into(),
                entry["chosen_title"].as_str().unwrap_or("-").into(),
            ]
        })
        .collect();
    render_ascii_table(&["ID", "OUTCOME", "QUERY", "CHOSEN"], &rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn formats_status_and_tables_cleanly() {
        let status = json!({
            "snapshot": {
                "state": {
                    "scope_id": "default",
                    "is_playing": true,
                    "offset_ms": 30000,
                    "loop_enabled": false,
                    "shuffle_enabled": true,
                    "last_error": "YouTube bot check",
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
        assert!(text.contains("YouTube bot check"));
        assert!(!should_use_color(true));

        let table = format_status_table(&status);
        assert!(table.contains("FIELD"));
        assert!(table.contains("YouTube bot check"));

        let json_out = render_structured(OutputFormat::Json, &status, || text.clone()).unwrap();
        assert!(json_out.contains("\"video_id\": \"5NV6Rdv1a3I\""));

        let queue = json!({
            "items": [{ "track": { "video_id": "5NV6Rdv1a3I", "title": "Get Lucky", "artist": "Daft Punk" } }]
        });
        assert!(format_queue_table(&queue).contains("VIDEO_ID"));
        assert!(format_queue_table(&json!({"items": []})).contains("empty"));

        let search = json!({
            "tracks": [{ "video_id": "5NV6Rdv1a3I", "title": "Get Lucky", "artist": "Daft Punk", "duration_secs": 249 }]
        });
        assert!(format_search_table(&search).contains("4:09"));
        assert!(format_search_table(&json!({"tracks": []})).contains("No matching"));

        let playlists = json!({ "playlists": [{ "name": "Friday", "track_count": 3 }] });
        assert!(format_playlists_table(&playlists).contains("Friday"));
        assert!(format_playlists_table(&json!({"playlists": []})).contains("No saved"));

        let audits = json!({
            "audits": [{ "id": 1, "outcome": "played", "raw_query": "bach", "chosen_title": "BWV 75" }]
        });
        assert!(format_audits_table(&audits).contains("BWV 75"));
        assert!(format_audits_table(&json!({"audits": []})).contains("No search"));

        assert_eq!(
            render_output(OutputFormat::Table, &status, || "t".into(), || "tbl".into()).unwrap(),
            "tbl"
        );
        assert!(
            render_output(OutputFormat::Yaml, &status, || "t".into(), || "tbl".into())
                .unwrap()
                .contains("default")
        );
    }
}

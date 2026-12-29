use std::time::Duration;

use anyhow::Result;
use clap::Subcommand;
use serde_json::json;

use crate::client::ApiClient;
use crate::commands::{confirm_destructive, RunOptions};
use crate::format::{
    format_playlist_detail_human, format_playlists_human, format_playlists_table, render_output,
    render_structured,
};

#[derive(Debug, Subcommand)]
pub enum PlaylistAction {
    /// List all saved playlists
    List,
    /// Show tracks inside a saved playlist
    Show { name: String },
    /// Search YouTube and add a song (or YouTube playlist URL) to a named playlist
    Add { name: String, query: String },
    /// Remove a track by video ID from a named playlist
    Remove { name: String, video_id: String },
    /// Delete a saved playlist
    Delete { name: String },
    /// Play a saved playlist sequentially (default) or randomly (--random)
    Play {
        name: String,
        /// Play tracks in random shuffled order
        #[arg(long, alias = "shuffle")]
        random: bool,
        /// Keep existing queue items instead of replacing the queue
        #[arg(long)]
        append: bool,
    },
}

pub async fn run_playlist(action: PlaylistAction, opts: RunOptions<'_>) -> Result<()> {
    match action {
        PlaylistAction::List => {
            let client = ApiClient::new(opts.api_url, Duration::from_secs(opts.timeout_secs))?;
            let resp = client.playlist_list().await?;
            println!(
                "{}",
                render_output(
                    opts.format,
                    &resp,
                    || format_playlists_human(&resp),
                    || format_playlists_table(&resp),
                )?
            );
            Ok(())
        }
        PlaylistAction::Show { name } => {
            let client = ApiClient::new(opts.api_url, Duration::from_secs(opts.timeout_secs))?;
            let resp = client.playlist_show(&name).await?;
            println!(
                "{}",
                render_structured(opts.format, &resp, || format_playlist_detail_human(&resp))?
            );
            Ok(())
        }
        PlaylistAction::Add { name, query } => {
            if opts.dry_run {
                let preview = json!({
                    "dry_run": true,
                    "action": "playlist_add",
                    "playlist": name,
                    "query": query,
                });
                println!(
                    "{}",
                    render_structured(opts.format, &preview, || format!(
                        "[dry-run] Would add '{query}' to playlist '{name}'"
                    ))?
                );
                return Ok(());
            }
            let client = ApiClient::new(opts.api_url, Duration::from_secs(opts.timeout_secs))?;
            let resp = client.playlist_add(&name, &query).await?;
            let rendered = render_structured(opts.format, &resp, || {
                let added_count = resp["added"].as_array().map_or(0, Vec::len);
                let total = resp["playlist"]["track_count"].as_u64().unwrap_or(0);
                let pname = resp["playlist"]["name"].as_str().unwrap_or(&name);
                format!("Added {added_count} track(s) to playlist '{pname}' ({total} total).")
            })?;
            println!("{rendered}");
            Ok(())
        }
        PlaylistAction::Remove { name, video_id } => {
            if opts.dry_run {
                let preview = json!({
                    "dry_run": true,
                    "action": "playlist_remove",
                    "playlist": name,
                    "video_id": video_id,
                });
                println!(
                    "{}",
                    render_structured(opts.format, &preview, || format!(
                        "[dry-run] Would remove track [{video_id}] from playlist '{name}'"
                    ))?
                );
                return Ok(());
            }
            if !confirm_destructive(
                &format!("Remove track [{video_id}] from playlist '{name}'?"),
                opts.yes,
            )? {
                eprintln!("Aborted.");
                return Ok(());
            }
            let client = ApiClient::new(opts.api_url, Duration::from_secs(opts.timeout_secs))?;
            let resp = client.playlist_remove(&name, &video_id).await?;
            let rendered = render_structured(opts.format, &resp, || {
                format!(
                    "Removed {} matching track(s) [{video_id}] from playlist '{name}'.",
                    resp["removed"].as_u64().unwrap_or(0)
                )
            })?;
            println!("{rendered}");
            Ok(())
        }
        PlaylistAction::Delete { name } => {
            if opts.dry_run {
                let preview = json!({
                    "dry_run": true,
                    "action": "playlist_delete",
                    "playlist": name,
                });
                println!(
                    "{}",
                    render_structured(opts.format, &preview, || format!(
                        "[dry-run] Would delete playlist '{name}'"
                    ))?
                );
                return Ok(());
            }
            if !confirm_destructive(&format!("Delete playlist '{name}'?"), opts.yes)? {
                eprintln!("Aborted.");
                return Ok(());
            }
            let client = ApiClient::new(opts.api_url, Duration::from_secs(opts.timeout_secs))?;
            let resp = client.playlist_delete(&name).await?;
            let rendered = render_structured(opts.format, &resp, || {
                format!(
                    "Deleted playlist '{name}': {}",
                    resp["deleted"].as_bool().unwrap_or(false)
                )
            })?;
            println!("{rendered}");
            Ok(())
        }
        PlaylistAction::Play {
            name,
            random,
            append,
        } => {
            let mode = if random { "random" } else { "sequential" };
            if opts.dry_run {
                let preview = json!({
                    "dry_run": true,
                    "action": "playlist_play",
                    "playlist": name,
                    "mode": mode,
                    "scope": opts.scope,
                });
                println!(
                    "{}",
                    render_structured(opts.format, &preview, || format!(
                        "[dry-run] Would play playlist '{name}' in {mode} mode"
                    ))?
                );
                return Ok(());
            }
            let client = ApiClient::new(opts.api_url, Duration::from_secs(opts.timeout_secs))?;
            let resp = client
                .playlist_play(&name, mode, opts.scope, !append)
                .await?;
            let rendered = render_structured(opts.format, &resp, || {
                let count = resp["queued"].as_array().map_or(0, Vec::len);
                let first = &resp["queued"][0]["track"];
                format!(
                    "Loaded playlist '{}' ({count} track(s), mode={mode}). Next: {} — {}",
                    resp["playlist"]["name"].as_str().unwrap_or(&name),
                    first["title"].as_str().unwrap_or("?"),
                    first["artist"].as_str().unwrap_or("?")
                )
            })?;
            println!("{rendered}");
            Ok(())
        }
    }
}

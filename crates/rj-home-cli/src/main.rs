use std::io;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Result;
use clap::{CommandFactory, Parser, Subcommand};
use clap_complete::{generate, Shell};
use rj_home_cli::client::ApiClient;
use rj_home_cli::format::{
    format_audits_human, format_playlist_detail_human, format_playlists_human, format_queue_human,
    format_search_human, format_status_human, render_structured, OutputFormat,
};
use rj_home_cli::mcp::run_stdio_mcp;
use rj_home_core::config::LogFormat;
use rj_home_core::observability::init_logging;
use rj_home_core::BuildInfo;
use serde_json::json;

#[derive(Debug, Parser)]
#[command(
    name = "rj-home",
    about = "CLI for the RJ Homelab Alexa Custom Skill & YouTube audio queue",
    disable_version_flag = true,
    after_help = "Examples:\n  rj-home play \"Daft Punk Get Lucky\"\n  rj-home queue add \"Tom Jobim Garota de Ipanema\"\n  rj-home status --json\n  rj-home search \"Bohemian Rhapsody\" --resolve-stream"
)]
struct Cli {
    /// Base URL of the private rj-home-server API
    #[arg(
        long,
        env = "RJ_HOME_API_URL",
        default_value = "http://127.0.0.1:8787",
        global = true
    )]
    api_url: String,

    /// Playback scope (default household queue or device:<id>)
    #[arg(long, env = "RJ_HOME_SCOPE", default_value = "default", global = true)]
    scope: String,

    /// Output format
    #[arg(short = 'o', long = "output", value_enum, default_value_t = OutputFormat::Text, global = true)]
    output: OutputFormat,

    /// Shorthand for --output json
    #[arg(long, global = true)]
    json: bool,

    /// Preview state-mutating operations without calling the server
    #[arg(long, global = true)]
    dry_run: bool,

    /// Request timeout in seconds
    #[arg(
        long,
        env = "RJ_HOME_TIMEOUT_SECS",
        default_value_t = 20,
        global = true
    )]
    timeout_secs: u64,

    /// Suppress non-essential diagnostic output
    #[arg(short = 'q', long, global = true)]
    quiet: bool,

    /// Enable verbose diagnostic logging to stderr
    #[arg(short = 'v', long, global = true)]
    verbose: bool,

    /// Enable debug diagnostics to stderr
    #[arg(long, global = true)]
    debug: bool,

    /// Disable ANSI color output
    #[arg(long, global = true)]
    no_color: bool,

    /// Skip interactive confirmation prompts
    #[arg(short = 'y', long, global = true)]
    yes: bool,

    /// Print version and build metadata
    #[arg(short = 'V', long = "version", global = true)]
    version: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Queue a song/URL next (or replace the queue) for Alexa playback
    Play {
        /// Song name, artist, mood, or YouTube video/playlist URL
        query: String,
        /// Replace the existing queue instead of inserting next
        #[arg(long)]
        replace: bool,
    },
    /// Manage the playback queue
    Queue {
        #[command(subcommand)]
        action: QueueAction,
    },
    /// Manage saved playlists (create, add songs, play sequentially or randomly)
    Playlist {
        #[command(subcommand)]
        action: PlaylistAction,
    },
    /// Show currently playing track, offset, queue, and recent history
    Status {
        /// Number of recent history entries to fetch
        #[arg(long, default_value_t = 10)]
        history_limit: usize,
    },
    /// Search YouTube and optionally test audio stream resolution
    Search {
        /// Song name, artist, or YouTube URL
        query: String,
        /// Maximum results to return
        #[arg(long, default_value_t = 5)]
        limit: usize,
        /// Also resolve M4A/AAC stream URL and generate signed proxy link
        #[arg(long)]
        resolve_stream: bool,
    },
    /// Show recent voice/API search audit logs (exact transcribed text, normalized query, candidates, and match)
    Audits {
        /// Number of recent audit records to show
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Include top YouTube candidates considered for each search
        #[arg(long)]
        candidates: bool,
    },
    /// Print build version, commit SHA, and UTC build timestamp
    Version,
    /// Generate shell completion scripts
    Completions {
        #[arg(value_enum)]
        shell: Shell,
    },
    /// Run a stdio MCP server backed by rj-home-server
    Mcp,
}

#[derive(Debug, Subcommand)]
enum QueueAction {
    /// Add a song, query, or YouTube URL/playlist to the queue
    Add { query: String },
    /// List queued tracks
    List,
    /// Clear all queued tracks
    Clear,
}

#[derive(Debug, Subcommand)]
enum PlaylistAction {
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

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let format = if cli.json {
        OutputFormat::Json
    } else {
        cli.output
    };

    let log_level = if cli.quiet {
        "silent"
    } else if cli.debug {
        "debug"
    } else if cli.verbose {
        "info"
    } else {
        "error"
    };
    let log_fmt = if format == OutputFormat::Json {
        LogFormat::Json
    } else {
        LogFormat::Pretty
    };
    init_logging(log_level, log_fmt);

    if cli.version {
        return print_version(format);
    }

    let Some(cmd) = cli.command else {
        let mut c = Cli::command();
        let _ = c.print_help();
        eprintln!();
        return ExitCode::from(2);
    };

    match run(
        cmd,
        &cli.api_url,
        &cli.scope,
        format,
        cli.dry_run,
        cli.timeout_secs,
    )
    .await
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            if format == OutputFormat::Json {
                let payload = json!({ "error": err.to_string() });
                eprintln!("{}", serde_json::to_string(&payload).unwrap_or_default());
            } else {
                eprintln!("error: {err}");
            }
            ExitCode::FAILURE
        }
    }
}

fn print_version(format: OutputFormat) -> ExitCode {
    let info = BuildInfo::current("rj-home");
    let val = serde_json::to_value(&info).unwrap_or_default();
    match render_structured(format, &val, || info.human_line()) {
        Ok(out) => {
            println!("{out}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run(
    cmd: Commands,
    api_url: &str,
    scope: &str,
    format: OutputFormat,
    dry_run: bool,
    timeout_secs: u64,
) -> Result<()> {
    match cmd {
        Commands::Version => {
            let info = BuildInfo::current("rj-home");
            let val = serde_json::to_value(&info)?;
            println!("{}", render_structured(format, &val, || info.human_line())?);
            Ok(())
        }
        Commands::Completions { shell } => {
            let mut app = Cli::command();
            generate(shell, &mut app, "rj-home", &mut io::stdout());
            Ok(())
        }
        Commands::Mcp => {
            let client = ApiClient::new(api_url, Duration::from_secs(timeout_secs))?;
            run_stdio_mcp(&client).await
        }
        Commands::Play { query, replace } => {
            if dry_run {
                let preview = json!({
                    "dry_run": true,
                    "action": "play",
                    "api_url": api_url,
                    "scope": scope,
                    "query": query,
                    "replace_queue": replace,
                });
                println!(
                    "{}",
                    render_structured(format, &preview, || format!(
                        "[dry-run] Would play '{query}' on scope '{scope}' (replace={replace})"
                    ))?
                );
                return Ok(());
            }
            let client = ApiClient::new(api_url, Duration::from_secs(timeout_secs))?;
            let resp = client.play(&query, scope, replace).await?;
            let rendered = render_structured(format, &resp, || {
                let first = &resp["queued"][0]["track"];
                format!(
                    "Queued next: {} — {} [{}]\nStream URL: {}",
                    first["title"].as_str().unwrap_or("?"),
                    first["artist"].as_str().unwrap_or("?"),
                    first["video_id"].as_str().unwrap_or("?"),
                    resp["stream_url"].as_str().unwrap_or("?")
                )
            })?;
            println!("{rendered}");
            Ok(())
        }
        Commands::Queue { action } => match action {
            QueueAction::Add { query } => {
                if dry_run {
                    let preview = json!({
                        "dry_run": true,
                        "action": "queue_add",
                        "scope": scope,
                        "query": query,
                    });
                    println!(
                        "{}",
                        render_structured(format, &preview, || format!(
                            "[dry-run] Would add '{query}' to queue '{scope}'"
                        ))?
                    );
                    return Ok(());
                }
                let client = ApiClient::new(api_url, Duration::from_secs(timeout_secs))?;
                let resp = client.queue_add(&query, scope).await?;
                let rendered = render_structured(format, &resp, || format_queue_human(&resp))?;
                println!("{rendered}");
                Ok(())
            }
            QueueAction::List => {
                let client = ApiClient::new(api_url, Duration::from_secs(timeout_secs))?;
                let resp = client.queue_list(scope).await?;
                let rendered = render_structured(format, &resp, || format_queue_human(&resp))?;
                println!("{rendered}");
                Ok(())
            }
            QueueAction::Clear => {
                if dry_run {
                    let preview = json!({
                        "dry_run": true,
                        "action": "queue_clear",
                        "scope": scope,
                    });
                    println!(
                        "{}",
                        render_structured(format, &preview, || format!(
                            "[dry-run] Would clear queue for scope '{scope}'"
                        ))?
                    );
                    return Ok(());
                }
                let client = ApiClient::new(api_url, Duration::from_secs(timeout_secs))?;
                let resp = client.queue_clear(scope).await?;
                let rendered = render_structured(format, &resp, || {
                    format!(
                        "Cleared {} queued track(s) from scope '{}'.",
                        resp["cleared"].as_u64().unwrap_or(0),
                        resp["scope_id"].as_str().unwrap_or(scope)
                    )
                })?;
                println!("{rendered}");
                Ok(())
            }
        },
        Commands::Playlist { action } => match action {
            PlaylistAction::List => {
                let client = ApiClient::new(api_url, Duration::from_secs(timeout_secs))?;
                let resp = client.playlist_list().await?;
                let rendered = render_structured(format, &resp, || format_playlists_human(&resp))?;
                println!("{rendered}");
                Ok(())
            }
            PlaylistAction::Show { name } => {
                let client = ApiClient::new(api_url, Duration::from_secs(timeout_secs))?;
                let resp = client.playlist_show(&name).await?;
                let rendered =
                    render_structured(format, &resp, || format_playlist_detail_human(&resp))?;
                println!("{rendered}");
                Ok(())
            }
            PlaylistAction::Add { name, query } => {
                if dry_run {
                    let preview = json!({
                        "dry_run": true,
                        "action": "playlist_add",
                        "playlist": name,
                        "query": query,
                    });
                    println!(
                        "{}",
                        render_structured(format, &preview, || format!(
                            "[dry-run] Would add '{query}' to playlist '{name}'"
                        ))?
                    );
                    return Ok(());
                }
                let client = ApiClient::new(api_url, Duration::from_secs(timeout_secs))?;
                let resp = client.playlist_add(&name, &query).await?;
                let rendered = render_structured(format, &resp, || {
                    let added_count = resp["added"].as_array().map_or(0, Vec::len);
                    let total = resp["playlist"]["track_count"].as_u64().unwrap_or(0);
                    let pname = resp["playlist"]["name"].as_str().unwrap_or(&name);
                    format!("Added {added_count} track(s) to playlist '{pname}' ({total} total).")
                })?;
                println!("{rendered}");
                Ok(())
            }
            PlaylistAction::Remove { name, video_id } => {
                let client = ApiClient::new(api_url, Duration::from_secs(timeout_secs))?;
                let resp = client.playlist_remove(&name, &video_id).await?;
                let rendered = render_structured(format, &resp, || {
                    format!(
                        "Removed {} matching track(s) [{video_id}] from playlist '{name}'.",
                        resp["removed"].as_u64().unwrap_or(0)
                    )
                })?;
                println!("{rendered}");
                Ok(())
            }
            PlaylistAction::Delete { name } => {
                if dry_run {
                    let preview = json!({
                        "dry_run": true,
                        "action": "playlist_delete",
                        "playlist": name,
                    });
                    println!(
                        "{}",
                        render_structured(format, &preview, || format!(
                            "[dry-run] Would delete playlist '{name}'"
                        ))?
                    );
                    return Ok(());
                }
                let client = ApiClient::new(api_url, Duration::from_secs(timeout_secs))?;
                let resp = client.playlist_delete(&name).await?;
                let rendered = render_structured(format, &resp, || {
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
                if dry_run {
                    let preview = json!({
                        "dry_run": true,
                        "action": "playlist_play",
                        "playlist": name,
                        "mode": mode,
                        "scope": scope,
                    });
                    println!(
                        "{}",
                        render_structured(format, &preview, || format!(
                            "[dry-run] Would play playlist '{name}' in {mode} mode"
                        ))?
                    );
                    return Ok(());
                }
                let client = ApiClient::new(api_url, Duration::from_secs(timeout_secs))?;
                let resp = client.playlist_play(&name, mode, scope, !append).await?;
                let rendered = render_structured(format, &resp, || {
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
        },
        Commands::Status { history_limit } => {
            let client = ApiClient::new(api_url, Duration::from_secs(timeout_secs))?;
            let resp = client.status(scope, history_limit).await?;
            let rendered = render_structured(format, &resp, || format_status_human(&resp))?;
            println!("{rendered}");
            Ok(())
        }
        Commands::Search {
            query,
            limit,
            resolve_stream,
        } => {
            let client = ApiClient::new(api_url, Duration::from_secs(timeout_secs))?;
            let resp = client.search(&query, limit, resolve_stream).await?;
            let rendered = render_structured(format, &resp, || format_search_human(&resp))?;
            println!("{rendered}");
            Ok(())
        }
        Commands::Audits { limit, candidates } => {
            let client = ApiClient::new(api_url, Duration::from_secs(timeout_secs))?;
            let resp = client.audits(limit).await?;
            let rendered =
                render_structured(format, &resp, || format_audits_human(&resp, candidates))?;
            println!("{rendered}");
            Ok(())
        }
    }
}

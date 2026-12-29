use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Result;
use clap::{CommandFactory, Parser, Subcommand};
use clap_complete::{generate, Shell};
use rj_home_core::BuildInfo;
use serde_json::json;

use crate::client::ApiClient;
use crate::format::{
    format_audits_human, format_audits_table, format_queue_human, format_queue_table,
    format_search_human, format_search_table, format_status_human, format_status_table,
    render_output, render_structured, OutputFormat,
};
use crate::mcp::run_stdio_mcp;
use crate::playlist_cmd::{run_playlist, PlaylistAction};

#[derive(Debug, Parser)]
#[command(
    name = "rj-home",
    about = "CLI for the RJ Homelab Alexa Custom Skill & YouTube audio queue",
    disable_version_flag = true,
    after_help = "Examples:\n  rj-home play \"Daft Punk Get Lucky\"\n  rj-home queue add \"Tom Jobim Garota de Ipanema\"\n  rj-home status --json\n  rj-home search \"Bohemian Rhapsody\" --resolve-stream"
)]
pub struct Cli {
    /// Base URL of the private rj-home-server API
    #[arg(
        long,
        env = "RJ_HOME_API_URL",
        default_value = "http://127.0.0.1:8787",
        global = true
    )]
    pub api_url: String,

    /// Playback scope (default household queue or device:<id>)
    #[arg(long, env = "RJ_HOME_SCOPE", default_value = "default", global = true)]
    pub scope: String,

    /// Output format
    #[arg(short = 'o', long = "output", value_enum, default_value_t = OutputFormat::Text, global = true)]
    pub output: OutputFormat,

    /// Shorthand for --output json
    #[arg(long, global = true)]
    pub json: bool,

    /// Preview state-mutating operations without calling the server
    #[arg(long, global = true)]
    pub dry_run: bool,

    /// Request timeout in seconds
    #[arg(
        long,
        env = "RJ_HOME_TIMEOUT_SECS",
        default_value_t = 20,
        global = true
    )]
    pub timeout_secs: u64,

    /// Diagnostic log level (silent, error, warn, info, debug, trace)
    #[arg(long, env = "LOG_LEVEL", global = true)]
    pub log_level: Option<String>,

    /// Suppress non-essential diagnostic output
    #[arg(short = 'q', long, global = true)]
    pub quiet: bool,

    /// Enable verbose diagnostic logging to stderr
    #[arg(short = 'v', long, global = true)]
    pub verbose: bool,

    /// Enable debug diagnostics to stderr
    #[arg(long, global = true)]
    pub debug: bool,

    /// Disable ANSI color output
    #[arg(long, global = true)]
    pub no_color: bool,

    /// Skip interactive confirmation prompts
    #[arg(short = 'y', long, global = true)]
    pub yes: bool,

    /// Print version and build metadata
    #[arg(short = 'V', long = "version", global = true)]
    pub version: bool,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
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
    /// Seek forward/backward by seconds or jump to an absolute second offset
    Seek {
        /// Relative seconds to shift (positive = forward, negative = backward)
        #[arg(long, allow_hyphen_values = true)]
        delta: Option<i64>,
        /// Absolute timestamp in seconds to jump to
        #[arg(long)]
        to: Option<u64>,
    },
    /// Send the current track (or a specific video ID) YouTube link to WhatsApp via Waxum
    Whatsapp {
        /// Optional YouTube video ID (defaults to currently playing track)
        #[arg(long)]
        video_id: Option<String>,
        /// Optional recipient WhatsApp phone number or JID
        #[arg(long)]
        to: Option<String>,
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
pub enum QueueAction {
    /// Add a song, query, or YouTube URL/playlist to the queue
    Add { query: String },
    /// List queued tracks
    List,
    /// Clear all queued tracks
    Clear,
}

#[derive(Debug, Clone, Copy)]
pub struct RunOptions<'a> {
    pub api_url: &'a str,
    pub scope: &'a str,
    pub format: OutputFormat,
    pub dry_run: bool,
    pub yes: bool,
    pub no_color: bool,
    pub timeout_secs: u64,
}

pub fn confirm_destructive(prompt: &str, yes: bool) -> Result<bool> {
    if yes || !io::stdin().is_terminal() {
        return Ok(true);
    }
    eprint!("{prompt} [y/N]: ");
    io::stderr().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

pub fn print_version(format: OutputFormat) -> ExitCode {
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

pub async fn run(cmd: Commands, opts: RunOptions<'_>) -> Result<()> {
    match cmd {
        Commands::Version => {
            let info = BuildInfo::current("rj-home");
            let val = serde_json::to_value(&info)?;
            println!(
                "{}",
                render_structured(opts.format, &val, || info.human_line())?
            );
            Ok(())
        }
        Commands::Completions { shell } => {
            let mut app = Cli::command();
            generate(shell, &mut app, "rj-home", &mut io::stdout());
            Ok(())
        }
        Commands::Mcp => {
            let client = ApiClient::new(opts.api_url, Duration::from_secs(opts.timeout_secs))?;
            run_stdio_mcp(&client).await
        }
        Commands::Play { query, replace } => run_play(&query, replace, opts).await,
        Commands::Queue { action } => run_queue(action, opts).await,
        Commands::Playlist { action } => run_playlist(action, opts).await,
        Commands::Status { history_limit } => {
            let client = ApiClient::new(opts.api_url, Duration::from_secs(opts.timeout_secs))?;
            let resp = client.status(opts.scope, history_limit).await?;
            println!(
                "{}",
                render_output(
                    opts.format,
                    &resp,
                    || format_status_human(&resp),
                    || format_status_table(&resp),
                )?
            );
            Ok(())
        }
        Commands::Search {
            query,
            limit,
            resolve_stream,
        } => {
            let client = ApiClient::new(opts.api_url, Duration::from_secs(opts.timeout_secs))?;
            let resp = client.search(&query, limit, resolve_stream).await?;
            println!(
                "{}",
                render_output(
                    opts.format,
                    &resp,
                    || format_search_human(&resp),
                    || format_search_table(&resp),
                )?
            );
            Ok(())
        }
        Commands::Audits { limit, candidates } => {
            let client = ApiClient::new(opts.api_url, Duration::from_secs(opts.timeout_secs))?;
            let resp = client.audits(limit).await?;
            println!(
                "{}",
                render_output(
                    opts.format,
                    &resp,
                    || format_audits_human(&resp, candidates),
                    || format_audits_table(&resp),
                )?
            );
            Ok(())
        }
        Commands::Seek { delta, to } => run_seek(delta, to, opts).await,
        Commands::Whatsapp { video_id, to } => {
            run_whatsapp(video_id.as_deref(), to.as_deref(), opts).await
        }
    }
}

async fn run_seek(delta: Option<i64>, to: Option<u64>, opts: RunOptions<'_>) -> Result<()> {
    if opts.dry_run {
        let preview = json!({
            "dry_run": true,
            "action": "seek",
            "scope": opts.scope,
            "delta_secs": delta,
            "position_secs": to,
        });
        println!(
            "{}",
            render_structured(opts.format, &preview, || format!(
                "[dry-run] Would seek scope '{}' (delta={delta:?}, to={to:?})",
                opts.scope
            ))?
        );
        return Ok(());
    }
    let client = ApiClient::new(opts.api_url, Duration::from_secs(opts.timeout_secs))?;
    let resp = client.seek(opts.scope, delta, to).await?;
    println!(
        "{}",
        render_structured(opts.format, &resp, || format!(
            "Updated offset for '{}': {}s",
            resp["scope_id"].as_str().unwrap_or(opts.scope),
            resp["offset_ms"].as_u64().unwrap_or(0) / 1000
        ))?
    );
    Ok(())
}

async fn run_whatsapp(
    video_id: Option<&str>,
    to: Option<&str>,
    opts: RunOptions<'_>,
) -> Result<()> {
    if opts.dry_run {
        let preview = json!({
            "dry_run": true,
            "action": "whatsapp_send",
            "scope": opts.scope,
            "video_id": video_id,
            "to": to,
        });
        println!(
            "{}",
            render_structured(opts.format, &preview, || format!(
                "[dry-run] Would send YouTube link to WhatsApp (scope='{}')",
                opts.scope
            ))?
        );
        return Ok(());
    }
    let client = ApiClient::new(opts.api_url, Duration::from_secs(opts.timeout_secs))?;
    let resp = client.send_whatsapp(opts.scope, video_id, to).await?;
    println!(
        "{}",
        render_structured(opts.format, &resp, || format!(
            "Sent {} to WhatsApp ({})",
            resp["watch_url"].as_str().unwrap_or("?"),
            resp["to"].as_str().unwrap_or("?")
        ))?
    );
    Ok(())
}

async fn run_play(query: &str, replace: bool, opts: RunOptions<'_>) -> Result<()> {
    if opts.dry_run {
        let preview = json!({
            "dry_run": true,
            "action": "play",
            "api_url": opts.api_url,
            "scope": opts.scope,
            "query": query,
            "replace_queue": replace,
        });
        println!(
            "{}",
            render_structured(opts.format, &preview, || format!(
                "[dry-run] Would play '{query}' on scope '{}' (replace={replace})",
                opts.scope
            ))?
        );
        return Ok(());
    }
    let client = ApiClient::new(opts.api_url, Duration::from_secs(opts.timeout_secs))?;
    let resp = client.play(query, opts.scope, replace).await?;
    let rendered = render_structured(opts.format, &resp, || {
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

async fn run_queue(action: QueueAction, opts: RunOptions<'_>) -> Result<()> {
    match action {
        QueueAction::Add { query } => {
            if opts.dry_run {
                let preview = json!({
                    "dry_run": true,
                    "action": "queue_add",
                    "scope": opts.scope,
                    "query": query,
                });
                println!(
                    "{}",
                    render_structured(opts.format, &preview, || format!(
                        "[dry-run] Would add '{query}' to queue '{}'",
                        opts.scope
                    ))?
                );
                return Ok(());
            }
            let client = ApiClient::new(opts.api_url, Duration::from_secs(opts.timeout_secs))?;
            let resp = client.queue_add(&query, opts.scope).await?;
            println!(
                "{}",
                render_output(
                    opts.format,
                    &resp,
                    || format_queue_human(&resp),
                    || format_queue_table(&resp),
                )?
            );
            Ok(())
        }
        QueueAction::List => {
            let client = ApiClient::new(opts.api_url, Duration::from_secs(opts.timeout_secs))?;
            let resp = client.queue_list(opts.scope).await?;
            println!(
                "{}",
                render_output(
                    opts.format,
                    &resp,
                    || format_queue_human(&resp),
                    || format_queue_table(&resp),
                )?
            );
            Ok(())
        }
        QueueAction::Clear => {
            if opts.dry_run {
                let preview = json!({
                    "dry_run": true,
                    "action": "queue_clear",
                    "scope": opts.scope,
                });
                println!(
                    "{}",
                    render_structured(opts.format, &preview, || format!(
                        "[dry-run] Would clear queue for scope '{}'",
                        opts.scope
                    ))?
                );
                return Ok(());
            }
            if !confirm_destructive(
                &format!("Clear all queued tracks for scope '{}'?", opts.scope),
                opts.yes,
            )? {
                eprintln!("Aborted.");
                return Ok(());
            }
            let client = ApiClient::new(opts.api_url, Duration::from_secs(opts.timeout_secs))?;
            let resp = client.queue_clear(opts.scope).await?;
            let rendered = render_structured(opts.format, &resp, || {
                format!(
                    "Cleared {} queued track(s) from scope '{}'.",
                    resp["cleared"].as_u64().unwrap_or(0),
                    resp["scope_id"].as_str().unwrap_or(opts.scope)
                )
            })?;
            println!("{rendered}");
            Ok(())
        }
    }
}

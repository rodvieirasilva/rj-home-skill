use std::process::ExitCode;

use clap::{CommandFactory, Parser};
use rj_home_cli::commands::{print_version, run, Cli, RunOptions};
use rj_home_cli::format::{should_use_color, OutputFormat};
use rj_home_core::config::LogFormat;
use rj_home_core::observability::{init_logging, resolve_metadata_from_env};
use serde_json::json;

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let format = if cli.json {
        OutputFormat::Json
    } else {
        cli.output
    };

    let log_level = if cli.quiet {
        "silent".to_string()
    } else if cli.debug {
        "debug".to_string()
    } else if cli.verbose {
        "info".to_string()
    } else if let Some(ref level) = cli.log_level {
        level.clone()
    } else {
        "error".to_string()
    };
    let log_fmt = if format == OutputFormat::Json {
        LogFormat::Json
    } else {
        LogFormat::Pretty
    };
    let metadata = resolve_metadata_from_env("rj-home");
    let mdc_fields = std::env::var("MDC_FIELDS").unwrap_or_else(|_| "all".to_string());
    init_logging(&log_level, log_fmt, &metadata, &mdc_fields);

    if cli.version {
        return print_version(format);
    }

    let Some(cmd) = cli.command else {
        let mut c = Cli::command();
        let _ = c.print_help();
        eprintln!();
        return ExitCode::from(2);
    };

    let use_color = should_use_color(cli.no_color);
    let opts = RunOptions {
        api_url: &cli.api_url,
        scope: &cli.scope,
        format,
        dry_run: cli.dry_run,
        yes: cli.yes,
        no_color: !use_color,
        timeout_secs: cli.timeout_secs,
    };

    match run(cmd, opts).await {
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

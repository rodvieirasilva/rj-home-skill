use std::net::SocketAddr;

use anyhow::Result;
use rj_home_core::observability::init_logging;
use rj_home_core::playback::PlaybackStore;
use rj_home_core::{BuildInfo, Config};
use rj_home_server::{build_router, AppState};
use tokio::net::TcpListener;
use tracing::{info, warn};

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        let info = BuildInfo::current("rj-home-server");
        if args.iter().any(|a| a == "--json") {
            println!("{}", serde_json::to_string_pretty(&info)?);
        } else {
            println!("{}", info.human_line());
        }
        return Ok(());
    }

    if args.iter().any(|a| a == "--migrate-only") {
        let db_path = std::env::var("DATABASE_PATH").unwrap_or_else(|_| "./data/rj-home.db".into());
        let store = PlaybackStore::open(std::path::Path::new(&db_path))?;
        store.health_check()?;
        println!("Migrations applied successfully to {db_path}");
        return Ok(());
    }

    let config = Config::from_env()?;
    let log_metadata = config.observability.log_metadata();
    init_logging(
        &config.log_level,
        config.log_format,
        &log_metadata,
        &config.mdc_fields,
    );

    let build_info = BuildInfo::current("rj-home-server");
    info!(
        version = %build_info.version,
        git_sha = %build_info.git_sha,
        build_ts = %build_info.build_timestamp_utc,
        commit_url = %build_info.commit_url,
        bind = %config.bind_addr,
        port = config.port,
        public_base_url = %config.public_base_url,
        alexa_verify = config.alexa_verify_requests,
        "starting rj-home-server"
    );

    if config.observability.enabled {
        warn!(
            "OBSERVABILITY_ENABLED=true but direct OTLP export is intentionally not enabled for this process-compose-managed service; stdout/stderr JSON logs are shipped by the host otelcol-host filelog pipeline"
        );
    }

    if !config.alexa_verify_requests {
        warn!("ALEXA_VERIFY_REQUESTS=false (development mode only - DO NOT expose publicly)");
    } else if config.alexa_skill_id.is_none() {
        warn!(
            "ALEXA_SKILL_ID is not set yet; POST /alexa will reject all requests fail-closed (403) until ALEXA_SKILL_ID is configured"
        );
    }

    let addr = SocketAddr::new(config.bind_addr, config.port);
    let shutdown_timeout = config.shutdown_timeout;
    let state = AppState::from_config(config)?;
    let router = build_router(state);

    let listener = TcpListener::bind(addr).await?;
    info!(address = %listener.local_addr()?, "listening for HTTP traffic");

    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
    let signal_task = tokio::spawn(async move {
        shutdown_signal().await;
        let _ = shutdown_tx.send(true);
    });

    let serve_handle = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.changed().await;
            })
            .await
    });

    let _ = signal_task.await;
    match tokio::time::timeout(shutdown_timeout, serve_handle).await {
        Ok(Ok(Ok(()))) => {
            info!(
                drain_timeout_secs = shutdown_timeout.as_secs(),
                "rj-home-server shut down cleanly"
            );
        }
        Ok(Ok(Err(err))) => anyhow::bail!("server error: {err}"),
        Ok(Err(err)) => anyhow::bail!("server task panicked: {err}"),
        Err(_) => {
            warn!(
                drain_timeout_secs = shutdown_timeout.as_secs(),
                "graceful shutdown drain timeout reached; forcing exit"
            );
        }
    }
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => info!("received SIGINT, initiating graceful shutdown"),
        () = terminate => info!("received SIGTERM, initiating graceful shutdown"),
    }
}

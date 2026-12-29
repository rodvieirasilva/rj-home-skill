use std::sync::Arc;

use rj_home_core::alexa::AlexaVerifier;
use rj_home_core::modules::{music::MusicModule, ModuleRegistry};
use rj_home_core::playback::PlaybackStore;
use rj_home_core::stream::StreamTokenSigner;
use rj_home_core::whatsapp::{WaxumClient, WhatsAppSender};
use rj_home_core::youtube::{SearchOptions, YouTubeProvider, YtDlpProvider};
use rj_home_core::{AppError, BuildInfo, Config};

use crate::metrics::Metrics;
use crate::prewarm::StreamPrewarmer;

/// Shared application state injected into Axum handlers.
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub build_info: Arc<BuildInfo>,
    pub store: PlaybackStore,
    pub youtube: Arc<dyn YouTubeProvider>,
    pub signer: StreamTokenSigner,
    pub verifier: Arc<AlexaVerifier>,
    pub registry: Arc<ModuleRegistry>,
    pub http_client: reqwest::Client,
    pub prewarmer: StreamPrewarmer,
    pub whatsapp: Option<Arc<dyn WhatsAppSender>>,
    pub metrics: Arc<Metrics>,
}

impl AppState {
    pub fn from_config(config: Config) -> Result<Self, AppError> {
        let store = PlaybackStore::open(&config.database_path)?;
        let search_defaults = SearchOptions::from_locale(
            None,
            &config.yt_search_lang,
            &config.yt_search_region,
            config.yt_search_candidates,
        );
        let youtube: Arc<dyn YouTubeProvider> = Arc::new(
            YtDlpProvider::with_search_defaults(
                config.yt_dlp_bin.clone(),
                config.yt_search_timeout,
                config.yt_resolve_timeout,
                config.stream_cache_ttl,
                config.stream_cache_max_entries,
                search_defaults,
            )
            .with_yt_dlp_options(config.yt_dlp_force_ipv4, config.yt_dlp_cookies_file.clone()),
        );
        let verifier = Arc::new(AlexaVerifier::production_with_cache_dir(
            config.alexa_verify_requests,
            config.alexa_skill_id.clone(),
            config.alexa_timestamp_tolerance_secs,
            config.cert_cache_dir.clone(),
        )?);
        let prewarmer =
            StreamPrewarmer::with_args(config.yt_dlp_bin.clone(), config.yt_dlp_common_args());
        let whatsapp: Option<Arc<dyn WhatsAppSender>> = match (
            config.waxum_base_url.as_deref(),
            config.waxum_token.as_deref(),
            config.waxum_session_id.as_deref(),
        ) {
            (Some(base), Some(tok), Some(sess)) => Some(Arc::new(WaxumClient::new(
                base,
                tok,
                sess,
                config.waxum_default_to.clone(),
            )?)),
            _ => None,
        };
        Self::build_with_prewarmer(config, store, youtube, verifier, prewarmer, whatsapp)
    }

    pub fn with_dependencies(
        config: Config,
        store: PlaybackStore,
        youtube: Arc<dyn YouTubeProvider>,
        verifier: Arc<AlexaVerifier>,
    ) -> Result<Self, AppError> {
        Self::build_with_prewarmer(
            config,
            store,
            youtube,
            verifier,
            StreamPrewarmer::disabled(),
            None,
        )
    }

    pub fn with_dependencies_and_prewarmer(
        config: Config,
        store: PlaybackStore,
        youtube: Arc<dyn YouTubeProvider>,
        verifier: Arc<AlexaVerifier>,
        prewarmer: StreamPrewarmer,
    ) -> Result<Self, AppError> {
        Self::build_with_prewarmer(config, store, youtube, verifier, prewarmer, None)
    }

    pub fn with_dependencies_and_whatsapp(
        config: Config,
        store: PlaybackStore,
        youtube: Arc<dyn YouTubeProvider>,
        verifier: Arc<AlexaVerifier>,
        whatsapp: Arc<dyn WhatsAppSender>,
    ) -> Result<Self, AppError> {
        Self::build_with_prewarmer(
            config,
            store,
            youtube,
            verifier,
            StreamPrewarmer::disabled(),
            Some(whatsapp),
        )
    }

    fn build_with_prewarmer(
        config: Config,
        store: PlaybackStore,
        youtube: Arc<dyn YouTubeProvider>,
        verifier: Arc<AlexaVerifier>,
        prewarmer: StreamPrewarmer,
        whatsapp: Option<Arc<dyn WhatsAppSender>>,
    ) -> Result<Self, AppError> {
        let signer = StreamTokenSigner::new(
            config.stream_signing_secret.as_bytes().to_vec(),
            config.stream_token_ttl_secs,
        );
        let search_defaults = SearchOptions::from_locale(
            None,
            &config.yt_search_lang,
            &config.yt_search_region,
            config.yt_search_candidates,
        );
        let pw_for_prefetch = prewarmer.clone();
        let pw_for_preflight = prewarmer.clone();
        let pw_for_error = prewarmer.clone();
        let preflight_timeout = config.prewarm_preflight_timeout;
        let mut music = MusicModule::with_search_defaults(
            store.clone(),
            youtube.clone(),
            signer.clone(),
            config.public_base_url.clone(),
            config.max_consecutive_failures,
            search_defaults,
        )
        .with_autoplay(config.autoplay_enabled, config.autoplay_queue_size)
        .with_prefetch_hook(Arc::new(move |vid| pw_for_prefetch.prewarm(vid)))
        .with_preflight_hook(Arc::new(move |vid| {
            let pw = pw_for_preflight.clone();
            Box::pin(async move { pw.prewarm_and_probe(vid, preflight_timeout).await })
        }))
        .with_last_stream_error_hook(Arc::new(move |vid| pw_for_error.last_error_sync(vid)));
        if let Some(ref wa) = whatsapp {
            music = music.with_whatsapp(wa.clone());
        }
        let music = Arc::new(music);
        let mut registry = ModuleRegistry::new(config.default_locale.clone());
        registry.register(music);

        let mut http_builder = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(4))
            .read_timeout(config.stream_upstream_timeout);
        if config.yt_dlp_force_ipv4 {
            http_builder =
                http_builder.local_address(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
        }
        let http_client = http_builder
            .build()
            .map_err(|e| AppError::internal(format!("failed to build stream http client: {e}")))?;

        Ok(Self {
            config: Arc::new(config),
            build_info: Arc::new(BuildInfo::current("rj-home-server")),
            store,
            youtube,
            signer,
            verifier,
            registry: Arc::new(registry),
            http_client,
            prewarmer,
            whatsapp,
            metrics: Arc::new(Metrics::new()),
        })
    }
}

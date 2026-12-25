pub mod innertube;
pub mod models;
pub mod provider;
pub mod search;

pub use innertube::InnerTubeClient;
pub use models::{ResolvedStream, SearchOutcome};
pub use provider::{parse_youtube_video_id, YouTubeProvider, YtDlpProvider};
pub use search::{normalize_voice_query, rank_music_candidates, SearchOptions};

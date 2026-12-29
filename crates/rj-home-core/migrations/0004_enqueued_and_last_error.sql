-- 0004_enqueued_and_last_error.sql: Track pending AudioPlayer ENQUEUE items separately and persist last playback error.
ALTER TABLE playback_state ADD COLUMN enqueued_video_id TEXT;
ALTER TABLE playback_state ADD COLUMN enqueued_title TEXT;
ALTER TABLE playback_state ADD COLUMN enqueued_artist TEXT;
ALTER TABLE playback_state ADD COLUMN enqueued_duration_secs INTEGER;
ALTER TABLE playback_state ADD COLUMN enqueued_thumbnail_url TEXT;
ALTER TABLE playback_state ADD COLUMN enqueued_token TEXT;
ALTER TABLE playback_state ADD COLUMN last_error TEXT;
ALTER TABLE playback_state ADD COLUMN last_error_at TEXT;

import { AlertTriangle, ExternalLink, FastForward, Rewind, Send } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useI18n } from '../i18n';
import {
  clampProgressPercent,
  estimateCurrentOffsetMs,
  formatDurationMs,
  formatTimestamp,
  youtubeThumbnailUrl,
  youtubeWatchUrl,
} from '../lib/format';
import type { PlaybackState, Track } from '../types';

interface NowPlayingCardProps {
  state?: PlaybackState;
  whatsappConfigured: boolean;
  busy: boolean;
  onSeek: (deltaSecs: number) => void;
  onSendWhatsApp: (track: Track) => void;
}

const SEEK_STEPS = [-60, -30, -10, 10, 30, 60] as const;

export function NowPlayingCard({
  state,
  whatsappConfigured,
  busy,
  onSeek,
  onSendWhatsApp,
}: NowPlayingCardProps) {
  const { t, language } = useI18n();
  const track = state?.current_track ?? null;
  const [nowMs, setNowMs] = useState(() => Date.now());

  useEffect(() => {
    if (!state?.is_playing) return;
    setNowMs(Date.now());
    const timer = window.setInterval(() => setNowMs(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [state?.is_playing]);

  const statusPill = !track
    ? { cls: 'ui-pill', label: t('nowPlaying.idle') }
    : state?.is_playing
      ? { cls: 'ui-pill-ok', label: t('nowPlaying.playing') }
      : state?.last_error
        ? { cls: 'ui-pill-err', label: t('nowPlaying.error') }
        : { cls: 'ui-pill-warn', label: t('nowPlaying.paused') };

  const displayOffsetMs = estimateCurrentOffsetMs(state, nowMs);
  const durMs = (track?.duration_secs ?? 0) * 1000;
  const pct = track ? clampProgressPercent(displayOffsetMs, track.duration_secs) : 0;

  return (
    <section className="ui-card" aria-labelledby="now-playing-heading">
      <div className="ui-card-header">
        <h2 id="now-playing-heading">{t('nowPlaying.heading')}</h2>
        <span data-testid="playback-state-pill" className={statusPill.cls}>
          {statusPill.label}
        </span>
      </div>

      <div className="p-4 sm:p-5">
        {!track ? (
          <p className="text-sm text-slate-500 dark:text-slate-400">{t('nowPlaying.empty')}</p>
        ) : (
          <div className="flex flex-col sm:flex-row gap-4 items-start sm:items-center">
            <img
              src={youtubeThumbnailUrl(track)}
              alt={`${track.title} thumbnail`}
              width={176}
              height={99}
              loading="lazy"
              className="w-full sm:w-44 aspect-video object-cover rounded-lg border border-slate-200 dark:border-slate-800 bg-slate-100 dark:bg-slate-800 shrink-0"
            />

            <div className="flex-1 min-w-0 w-full space-y-2">
              <div>
                <a
                  href={youtubeWatchUrl(track.video_id)}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="text-lg font-bold text-slate-900 dark:text-slate-50 hover:text-blue-600 dark:hover:text-blue-400 inline-flex items-center gap-1.5 break-words"
                >
                  <span>{track.title}</span>
                  <ExternalLink className="h-4 w-4 shrink-0" aria-hidden="true" />
                </a>
                <p className="text-sm text-slate-600 dark:text-slate-400">{track.artist}</p>
              </div>

              <progress
                value={pct}
                max={100}
                aria-label="Playback progress"
                className="block h-2 w-full appearance-none overflow-hidden rounded-full bg-slate-200 dark:bg-slate-800 [&::-webkit-progress-bar]:bg-transparent [&::-webkit-progress-value]:bg-blue-600 dark:[&::-webkit-progress-value]:bg-blue-400 [&::-moz-progress-bar]:bg-blue-600 dark:[&::-moz-progress-bar]:bg-blue-400"
              />

              <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-xs text-slate-600 dark:text-slate-400">
                <span className="font-mono">
                  {durMs > 0
                    ? `${formatDurationMs(displayOffsetMs)} / ${formatDurationMs(durMs)}`
                    : formatDurationMs(displayOffsetMs)}
                </span>
                <span>
                  {t('nowPlaying.flags', {
                    loop: state?.loop_enabled ? t('nowPlaying.on') : t('nowPlaying.off'),
                    shuffle: state?.shuffle_enabled ? t('nowPlaying.on') : t('nowPlaying.off'),
                  })}
                </span>
                <a
                  href={youtubeWatchUrl(track.video_id)}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="text-blue-600 dark:text-blue-400 hover:underline font-mono"
                >
                  youtu.be/{track.video_id}
                </a>
              </div>

              <div className="flex flex-wrap items-center gap-1.5 pt-1">
                {SEEK_STEPS.map((delta) => (
                  <button
                    key={delta}
                    type="button"
                    disabled={busy}
                    onClick={() => onSeek(delta)}
                    className="ui-btn-ghost px-2.5 py-1.5 text-xs"
                  >
                    {delta < 0 ? (
                      <Rewind className="h-3 w-3" aria-hidden="true" />
                    ) : (
                      <FastForward className="h-3 w-3" aria-hidden="true" />
                    )}
                    {delta > 0 ? `+${delta}s` : `${delta}s`}
                  </button>
                ))}

                <button
                  type="button"
                  data-testid="send-current-whatsapp"
                  disabled={busy || !whatsappConfigured}
                  onClick={() => onSendWhatsApp(track)}
                  className="ui-btn-whatsapp"
                >
                  <Send className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>{t('nowPlaying.sendWhatsApp')}</span>
                </button>
              </div>

              {state?.enqueued_track && (
                <p className="text-xs text-slate-500 dark:text-slate-400 pt-1">
                  {t('nowPlaying.bufferedNext', {
                    title: state.enqueued_track.title,
                    artist: state.enqueued_track.artist,
                  })}
                </p>
              )}

              {state?.last_error && (
                <div
                  role="alert"
                  className="mt-2 rounded-lg border border-red-300 dark:border-red-800 bg-red-50 dark:bg-red-950/50 px-3 py-2 text-xs text-red-700 dark:text-red-300 flex items-start gap-2"
                >
                  <AlertTriangle className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                  <span>
                    {t('nowPlaying.lastError', {
                      time: formatTimestamp(state.last_error_at, language),
                      error: state.last_error,
                    })}
                  </span>
                </div>
              )}
            </div>
          </div>
        )}
      </div>
    </section>
  );
}

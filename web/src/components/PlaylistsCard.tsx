import { ExternalLink, Play, Send, Shuffle } from 'lucide-react';
import { useState } from 'react';
import { fetchPlaylistDetail } from '../api';
import { useI18n } from '../i18n';
import { youtubeWatchUrl } from '../lib/format';
import type { PlaylistSummary, PlaylistTrack, Track } from '../types';

interface PlaylistsCardProps {
  playlists: PlaylistSummary[];
  whatsappConfigured: boolean;
  busy: boolean;
  onPlayPlaylist: (name: string, mode: 'sequential' | 'random') => void;
  onPlayTrack: (track: Track) => void;
  onSendWhatsApp: (track: Track) => void;
}

export function PlaylistsCard({
  playlists,
  whatsappConfigured,
  busy,
  onPlayPlaylist,
  onPlayTrack,
  onSendWhatsApp,
}: PlaylistsCardProps) {
  const { t } = useI18n();
  const [tracksByName, setTracksByName] = useState<Record<string, PlaylistTrack[]>>({});

  const loadTracks = async (name: string) => {
    if (tracksByName[name]) return;
    try {
      const detail = await fetchPlaylistDetail(name);
      setTracksByName((prev) => ({ ...prev, [name]: detail.tracks }));
    } catch {
      // Errors are logged by fetchJson.
    }
  };

  return (
    <section className="ui-card flex flex-col" aria-labelledby="playlists-heading">
      <div className="ui-card-header">
        <h2 id="playlists-heading">
          {t('playlists.heading')} ({playlists.length})
        </h2>
      </div>
      <div className="p-3 sm:p-4 max-h-96 overflow-y-auto custom-scroll space-y-2">
        {playlists.length === 0 ? (
          <p className="text-sm text-slate-500 dark:text-slate-400 px-1 py-2">
            {t('playlists.empty')}
          </p>
        ) : (
          playlists.map((pl) => (
            <div
              key={pl.id}
              className="rounded-lg border border-slate-200 dark:border-slate-800 bg-slate-50 dark:bg-slate-950/60 p-3 space-y-2"
            >
              <div className="flex items-center justify-between gap-2">
                <details
                  className="flex-1 min-w-0"
                  onToggle={(e) => {
                    if (e.currentTarget.open) {
                      void loadTracks(pl.name);
                    }
                  }}
                >
                  <summary className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                    {pl.name}{' '}
                    <span className="font-normal text-xs text-slate-500 dark:text-slate-400">
                      ({t('playlists.tracksCount', { count: pl.track_count })})
                    </span>
                  </summary>
                  <div className="mt-2 space-y-1.5 pl-2 border-l-2 border-slate-200 dark:border-slate-700">
                    {(tracksByName[pl.name] ?? []).map((item) => (
                      <div
                        key={item.id}
                        className="flex items-center justify-between gap-2 text-xs"
                      >
                        <a
                          href={youtubeWatchUrl(item.track.video_id)}
                          target="_blank"
                          rel="noopener noreferrer"
                          className="truncate text-blue-600 dark:text-blue-400 hover:underline inline-flex items-center gap-1"
                        >
                          <span className="truncate">
                            {item.track.title} — {item.track.artist}
                          </span>
                          <ExternalLink className="h-3 w-3 shrink-0" aria-hidden="true" />
                        </a>
                        <div className="flex items-center gap-1 shrink-0">
                          <button
                            type="button"
                            disabled={busy}
                            onClick={() => onPlayTrack(item.track)}
                            className="ui-btn-ghost px-2 py-1 min-h-[28px] text-xs"
                            aria-label={`${t('action.play')} ${item.track.title}`}
                          >
                            <Play className="h-3 w-3" aria-hidden="true" />
                          </button>
                          <button
                            type="button"
                            disabled={busy || !whatsappConfigured}
                            onClick={() => onSendWhatsApp(item.track)}
                            className="ui-btn-whatsapp px-2 py-1 min-h-[28px] text-xs"
                            aria-label={`${t('action.whatsapp')} ${item.track.title}`}
                          >
                            <Send className="h-3 w-3" aria-hidden="true" />
                          </button>
                        </div>
                      </div>
                    ))}
                  </div>
                </details>

                <div className="flex items-center gap-1.5 shrink-0">
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => onPlayPlaylist(pl.name, 'sequential')}
                    className="ui-btn-ghost px-2.5 py-1.5 min-h-[34px] text-xs"
                  >
                    <Play className="h-3 w-3" aria-hidden="true" />
                    <span>{t('playlists.play')}</span>
                  </button>
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => onPlayPlaylist(pl.name, 'random')}
                    className="ui-btn-ghost px-2.5 py-1.5 min-h-[34px] text-xs"
                  >
                    <Shuffle className="h-3 w-3" aria-hidden="true" />
                    <span>{t('playlists.shuffle')}</span>
                  </button>
                </div>
              </div>
            </div>
          ))
        )}
      </div>
    </section>
  );
}

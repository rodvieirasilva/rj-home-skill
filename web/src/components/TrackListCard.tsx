import { ExternalLink, Play, Send, Trash2 } from 'lucide-react';
import { useI18n } from '../i18n';
import { youtubeWatchUrl } from '../lib/format';
import type { Track } from '../types';

export interface TrackRowItem {
  key: string;
  track: Track;
  meta?: string;
}

interface TrackListCardProps {
  id: string;
  heading: string;
  emptyText: string;
  items: TrackRowItem[];
  whatsappConfigured: boolean;
  busy: boolean;
  showPlayButton?: boolean;
  onPlayTrack?: (track: Track) => void;
  onSendWhatsApp: (track: Track) => void;
  onClear?: () => void;
  clearLabel?: string;
}

export function TrackListCard({
  id,
  heading,
  emptyText,
  items,
  whatsappConfigured,
  busy,
  showPlayButton = false,
  onPlayTrack,
  onSendWhatsApp,
  onClear,
  clearLabel,
}: TrackListCardProps) {
  const { t } = useI18n();

  return (
    <section className="ui-card flex flex-col" aria-labelledby={id}>
      <div className="ui-card-header">
        <h2 id={id}>
          {heading} ({items.length})
        </h2>
        {onClear && clearLabel && (
          <button
            type="button"
            disabled={busy || items.length === 0}
            onClick={onClear}
            className="ui-btn-ghost py-1 min-h-[30px] text-xs text-red-600 dark:text-red-400"
          >
            <Trash2 className="h-3 w-3" aria-hidden="true" />
            <span>{clearLabel}</span>
          </button>
        )}
      </div>

      <div className="p-3 sm:p-4 max-h-96 overflow-y-auto custom-scroll space-y-2">
        {items.length === 0 ? (
          <p className="text-sm text-slate-500 dark:text-slate-400 px-1 py-2">{emptyText}</p>
        ) : (
          items.map(({ key, track, meta }) => (
            <div
              key={key}
              className="flex items-center justify-between gap-3 rounded-lg border border-slate-200 dark:border-slate-800 bg-slate-50 dark:bg-slate-950/60 px-3 py-2"
            >
              <div className="min-w-0 flex-1">
                <a
                  href={youtubeWatchUrl(track.video_id)}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="block text-sm font-semibold truncate text-slate-900 dark:text-slate-100 hover:text-blue-600 dark:hover:text-blue-400"
                >
                  {track.title}
                </a>
                <div className="flex flex-wrap items-center gap-x-2 text-xs text-slate-500 dark:text-slate-400">
                  <span className="truncate">{track.artist}</span>
                  {meta && <span>· {meta}</span>}
                  <a
                    href={youtubeWatchUrl(track.video_id)}
                    target="_blank"
                    rel="noopener noreferrer"
                    className="inline-flex items-center gap-0.5 text-blue-600 dark:text-blue-400 hover:underline"
                  >
                    <span>{t('action.youtube')}</span>
                    <ExternalLink className="h-3 w-3" aria-hidden="true" />
                  </a>
                </div>
              </div>

              <div className="flex items-center gap-1.5 shrink-0">
                {showPlayButton && onPlayTrack && (
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => onPlayTrack(track)}
                    className="ui-btn-ghost px-2.5 py-1.5 min-h-[34px] text-xs"
                    aria-label={`${t('action.play')} ${track.title}`}
                  >
                    <Play className="h-3 w-3" aria-hidden="true" />
                    <span className="hidden sm:inline">{t('action.play')}</span>
                  </button>
                )}
                <button
                  type="button"
                  disabled={busy || !whatsappConfigured}
                  onClick={() => onSendWhatsApp(track)}
                  className="ui-btn-whatsapp px-2.5 py-1.5 min-h-[34px] text-xs"
                  aria-label={`${t('action.whatsapp')} ${track.title}`}
                >
                  <Send className="h-3 w-3" aria-hidden="true" />
                  <span className="hidden sm:inline">{t('action.whatsapp')}</span>
                </button>
              </div>
            </div>
          ))
        )}
      </div>
    </section>
  );
}

import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { useCallback, useEffect, useMemo, useState } from 'react';
import {
  addToQueue,
  clearQueue,
  fetchAudits,
  fetchPlaylists,
  fetchReady,
  fetchScopes,
  fetchStatus,
  playPlaylist,
  playTrack,
  seekPlayback,
  sendToWhatsApp,
} from './api';
import { AuditsTableCard } from './components/AuditsTableCard';
import { ErrorBoundary } from './components/ErrorBoundary';
import { Footer } from './components/Footer';
import { Header } from './components/Header';
import { NowPlayingCard } from './components/NowPlayingCard';
import { PlaylistsCard } from './components/PlaylistsCard';
import { QuickPlayBar } from './components/QuickPlayBar';
import { TrackListCard } from './components/TrackListCard';
import { I18nProvider, useI18n } from './i18n';
import { formatDurationMs, formatTimestamp, pickDefaultScope, youtubeWatchUrl } from './lib/format';
import { setCorrelationContext } from './lib/logger';
import { type ThemeMode, initTheme, toggleTheme } from './theme';
import type { Track } from './types';

function readUrlScope(): string | null {
  if (typeof window === 'undefined') return null;
  return new URLSearchParams(window.location.search).get('scope');
}

function writeUrlScope(scope: string): void {
  if (typeof window === 'undefined' || !window.history?.replaceState) return;
  const url = new URL(window.location.href);
  url.searchParams.set('scope', scope);
  window.history.replaceState(null, '', url.toString());
}

interface ToastState {
  message: string;
  isError: boolean;
}

export function DashboardApp() {
  const { t, language } = useI18n();
  const queryClient = useQueryClient();
  const [theme, setTheme] = useState<ThemeMode>(() => initTheme());
  const [autoRefresh, setAutoRefresh] = useState(true);
  const [manualScope, setManualScope] = useState<string | null>(() => readUrlScope());
  const [toast, setToast] = useState<ToastState | null>(null);

  const showToast = useCallback((message: string, isError = false) => {
    setToast({ message, isError });
  }, []);

  useEffect(() => {
    if (!toast) return;
    const timer = setTimeout(() => setToast(null), 4000);
    return () => clearTimeout(timer);
  }, [toast]);

  const refetchMs = autoRefresh ? 5_000 : false;

  const readyQuery = useQuery({
    queryKey: ['ready'],
    queryFn: ({ signal }) => fetchReady(signal),
    refetchInterval: refetchMs ? 15_000 : false,
  });

  const scopesQuery = useQuery({
    queryKey: ['scopes'],
    queryFn: ({ signal }) => fetchScopes(signal),
    refetchInterval: refetchMs,
  });

  const selectedScope = useMemo(
    () => pickDefaultScope(scopesQuery.data?.scopes ?? [], manualScope),
    [scopesQuery.data?.scopes, manualScope],
  );

  useEffect(() => {
    setCorrelationContext({ scope: selectedScope });
  }, [selectedScope]);

  const handleSelectScope = (scope: string) => {
    setManualScope(scope);
    writeUrlScope(scope);
  };

  const statusQuery = useQuery({
    queryKey: ['status', selectedScope],
    queryFn: ({ signal }) => fetchStatus(selectedScope, 30, signal),
    refetchInterval: refetchMs,
  });

  const playlistsQuery = useQuery({
    queryKey: ['playlists'],
    queryFn: ({ signal }) => fetchPlaylists(signal),
    refetchInterval: refetchMs ? 15_000 : false,
  });

  const auditsQuery = useQuery({
    queryKey: ['audits'],
    queryFn: ({ signal }) => fetchAudits(25, signal),
    refetchInterval: refetchMs,
  });

  const refreshAll = useCallback(() => {
    void queryClient.invalidateQueries();
  }, [queryClient]);

  const playMutation = useMutation({
    mutationFn: ({ query, mode }: { query: string; mode: 'next' | 'replace' | 'queue' }) =>
      mode === 'queue'
        ? addToQueue(query, selectedScope)
        : playTrack(query, selectedScope, mode === 'replace'),
    onSuccess: (_data, vars) => {
      showToast(
        vars.mode === 'queue'
          ? t('toast.addedQueue', { query: vars.query })
          : t('toast.queuedNext', { query: vars.query }),
      );
      refreshAll();
    },
    onError: (err: Error) => showToast(t('error.generic', { message: err.message }), true),
  });

  const seekMutation = useMutation({
    mutationFn: (deltaSecs: number) => seekPlayback(selectedScope, deltaSecs),
    onSuccess: (res) => {
      showToast(t('toast.seekSaved', { pos: formatDurationMs(res.offset_ms) }));
      refreshAll();
    },
    onError: (err: Error) => showToast(t('error.generic', { message: err.message }), true),
  });

  const whatsappMutation = useMutation({
    mutationFn: (track: Track) => sendToWhatsApp(selectedScope, track, language),
    onSuccess: (res) => showToast(t('toast.sentWhatsApp', { to: res.to })),
    onError: (err: Error) => showToast(t('error.generic', { message: err.message }), true),
  });

  const clearQueueMutation = useMutation({
    mutationFn: () => clearQueue(selectedScope),
    onSuccess: () => {
      showToast(t('toast.queueCleared'));
      refreshAll();
    },
    onError: (err: Error) => showToast(t('error.generic', { message: err.message }), true),
  });

  const playlistMutation = useMutation({
    mutationFn: ({ name, mode }: { name: string; mode: 'sequential' | 'random' }) =>
      playPlaylist(name, mode, selectedScope),
    onSuccess: (_data, vars) => {
      showToast(t('toast.playlistLoaded', { name: vars.name, mode: vars.mode }));
      refreshAll();
    },
    onError: (err: Error) => showToast(t('error.generic', { message: err.message }), true),
  });

  const busy =
    playMutation.isPending ||
    seekMutation.isPending ||
    whatsappMutation.isPending ||
    clearQueueMutation.isPending ||
    playlistMutation.isPending;

  const whatsappConfigured = Boolean(scopesQuery.data?.whatsapp_configured);
  const snapshot = statusQuery.data?.snapshot;

  const queueItems = (snapshot?.queue ?? []).map((item, idx) => ({
    key: String(item.id),
    track: item.track,
    meta: item.requested_by ? `#${idx + 1} · ${item.requested_by}` : `#${idx + 1}`,
  }));

  const historyItems = (snapshot?.recent_history ?? []).map((entry) => ({
    key: String(entry.id),
    track: entry.track,
    meta: formatTimestamp(entry.played_at, language),
  }));

  return (
    <div className="min-h-dvh flex flex-col bg-slate-50 dark:bg-slate-950 text-slate-900 dark:text-slate-100">
      <Header
        ready={readyQuery.data}
        readyError={readyQuery.isError}
        whatsappConfigured={whatsappConfigured}
        scopes={scopesQuery.data?.scopes ?? []}
        selectedScope={selectedScope}
        onSelectScope={handleSelectScope}
        autoRefresh={autoRefresh}
        onToggleAutoRefresh={setAutoRefresh}
        onRefresh={refreshAll}
        isFetching={statusQuery.isFetching}
        theme={theme}
        onToggleTheme={() => setTheme(toggleTheme())}
      />

      <main className="flex-1 w-full max-w-6xl mx-auto px-4 py-5 space-y-4">
        <ErrorBoundary fallbackTitle={t('error.boundaryTitle')} retryLabel={t('error.retry')}>
          <NowPlayingCard
            state={snapshot?.state}
            whatsappConfigured={whatsappConfigured}
            busy={busy}
            onSeek={(delta) => seekMutation.mutate(delta)}
            onSendWhatsApp={(track) => whatsappMutation.mutate(track)}
          />

          <QuickPlayBar
            busy={busy}
            onSubmit={(query, mode) => playMutation.mutate({ query, mode })}
          />

          <div className="grid grid-cols-1 lg:grid-cols-2 gap-4">
            <TrackListCard
              id="queue-heading"
              heading={t('queue.heading')}
              emptyText={t('queue.empty')}
              items={queueItems}
              whatsappConfigured={whatsappConfigured}
              busy={busy}
              onSendWhatsApp={(track) => whatsappMutation.mutate(track)}
              onClear={() => clearQueueMutation.mutate()}
              clearLabel={t('queue.clear')}
            />

            <TrackListCard
              id="history-heading"
              heading={t('history.heading')}
              emptyText={t('history.empty')}
              items={historyItems}
              whatsappConfigured={whatsappConfigured}
              busy={busy}
              showPlayButton
              onPlayTrack={(track) =>
                playMutation.mutate({ query: youtubeWatchUrl(track.video_id), mode: 'next' })
              }
              onSendWhatsApp={(track) => whatsappMutation.mutate(track)}
            />
          </div>

          <div className="grid grid-cols-1 lg:grid-cols-2 gap-4">
            <PlaylistsCard
              playlists={playlistsQuery.data ?? []}
              whatsappConfigured={whatsappConfigured}
              busy={busy}
              onPlayPlaylist={(name, mode) => playlistMutation.mutate({ name, mode })}
              onPlayTrack={(track) =>
                playMutation.mutate({ query: youtubeWatchUrl(track.video_id), mode: 'next' })
              }
              onSendWhatsApp={(track) => whatsappMutation.mutate(track)}
            />

            <AuditsTableCard audits={auditsQuery.data ?? []} />
          </div>
        </ErrorBoundary>
      </main>

      <Footer />

      {toast && (
        <output
          aria-live="polite"
          data-testid="toast-banner"
          className={`fixed bottom-4 right-4 z-50 max-w-sm rounded-xl border px-4 py-3 text-sm shadow-lg ${
            toast.isError
              ? 'bg-red-50 dark:bg-red-950 border-red-400 text-red-800 dark:text-red-200'
              : 'bg-white dark:bg-slate-900 border-emerald-500 text-slate-900 dark:text-slate-100'
          }`}
        >
          {toast.message}
        </output>
      )}
    </div>
  );
}

export function App() {
  return (
    <I18nProvider>
      <DashboardApp />
    </I18nProvider>
  );
}

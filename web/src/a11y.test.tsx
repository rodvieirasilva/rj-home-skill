import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import axe from 'axe-core';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { App } from './App';
import { ErrorBoundary } from './components/ErrorBoundary';
import { setLogLevel } from './lib/logger';
import type { PlaylistDetail, ReadyResponse, ScopesResponse, StatusResponse, Track } from './types';

vi.mock('./api', async () => {
  const actual = await vi.importActual<typeof import('./api')>('./api');
  return {
    ...actual,
    fetchReady: vi.fn(),
    fetchScopes: vi.fn(),
    fetchStatus: vi.fn(),
    fetchPlaylists: vi.fn(),
    fetchPlaylistDetail: vi.fn(),
    fetchAudits: vi.fn(),
    playTrack: vi.fn(),
    addToQueue: vi.fn(),
    clearQueue: vi.fn(),
    seekPlayback: vi.fn(),
    sendToWhatsApp: vi.fn(),
    playPlaylist: vi.fn(),
  };
});

import * as api from './api';

const sampleTrack: Track = {
  video_id: 'fJ9rUzIMcZQ',
  title: 'Bohemian Rhapsody',
  artist: 'Queen',
  duration_secs: 354,
};

const queuedTrack: Track = {
  video_id: 'hTWKbfoikeg',
  title: 'Smells Like Teen Spirit',
  artist: 'Nirvana',
  duration_secs: 301,
};

const sampleReady: ReadyResponse = {
  status: 'ready',
  checks: { sqlite: 'ok', yt_dlp: '2026.03.17', alexa_skill_id: 'configured', waxum: 'configured' },
  modules: ['music'],
};

const sampleScopes: ScopesResponse = {
  scopes: [
    {
      scope_id: 'device:amzn1.ask.device.ECHO1234',
      is_playing: true,
      current_title: sampleTrack.title,
      current_artist: sampleTrack.artist,
      updated_at: '2026-04-12T15:00:00Z',
    },
  ],
  whatsapp_configured: true,
};

const sampleState: StatusResponse['snapshot']['state'] = {
  scope_id: 'device:amzn1.ask.device.ECHO1234',
  current_track: sampleTrack,
  current_token: 'tok-1',
  enqueued_track: queuedTrack,
  enqueued_token: 'tok-2',
  offset_ms: 90_000,
  is_playing: true,
  loop_enabled: false,
  shuffle_enabled: true,
  consecutive_failures: 0,
  last_error: 'Temporary stream hiccup',
  last_error_at: '2026-04-12T14:55:00Z',
  updated_at: '2026-04-12T15:00:00Z',
};

const sampleStatus: StatusResponse = {
  modules: ['music'],
  public_base_url: 'https://alexa.example.test',
  snapshot: {
    state: sampleState,
    queue: [
      {
        id: 1,
        position: 0,
        track: queuedTrack,
        requested_by: 'alexa',
        created_at: '2026-04-12T15:01:00Z',
      },
    ],
    recent_history: [
      {
        id: 10,
        track: sampleTrack,
        played_at: '2026-04-12T14:50:00Z',
      },
    ],
  },
};

const samplePlaylistDetail: PlaylistDetail = {
  summary: {
    id: 1,
    name: 'Rock Classics',
    track_count: 1,
    created_at: '2026-04-01T10:00:00Z',
    updated_at: '2026-04-12T10:00:00Z',
  },
  tracks: [
    {
      id: 101,
      position: 0,
      track: sampleTrack,
      added_at: '2026-04-01T10:00:00Z',
    },
  ],
};

function makeQueryClient() {
  return new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
}

function setupDefaultMocks() {
  vi.mocked(api.fetchReady).mockResolvedValue(sampleReady);
  vi.mocked(api.fetchScopes).mockResolvedValue(sampleScopes);
  vi.mocked(api.fetchStatus).mockResolvedValue(sampleStatus);
  vi.mocked(api.fetchPlaylists).mockResolvedValue([samplePlaylistDetail.summary]);
  vi.mocked(api.fetchPlaylistDetail).mockResolvedValue(samplePlaylistDetail);
  vi.mocked(api.fetchAudits).mockResolvedValue([
    {
      id: 1,
      source: 'alexa',
      scope_id: 'device:amzn1.ask.device.ECHO1234',
      raw_query: 'tocar queen',
      normalized_query: 'queen',
      chosen_video_id: 'fJ9rUzIMcZQ',
      chosen_title: 'Bohemian Rhapsody',
      outcome: 'played',
      duration_ms: 420,
      created_at: '2026-04-12T14:59:00Z',
    },
    {
      id: 2,
      source: 'alexa',
      scope_id: 'device:amzn1.ask.device.ECHO1234',
      raw_query: 'nonexistent',
      normalized_query: 'nonexistent',
      outcome: 'no_results',
      error_message: 'No YouTube results',
      duration_ms: 310,
      created_at: '2026-04-12T14:58:00Z',
    },
  ]);
  vi.mocked(api.playTrack).mockResolvedValue({ ok: true });
  vi.mocked(api.addToQueue).mockResolvedValue({ ok: true });
  vi.mocked(api.clearQueue).mockResolvedValue({ ok: true });
  vi.mocked(api.seekPlayback).mockResolvedValue({
    scope_id: 'device:amzn1.ask.device.ECHO1234',
    offset_ms: 120_000,
    state: sampleState,
  });
  vi.mocked(api.sendToWhatsApp).mockResolvedValue({
    to: '5511999999999@s.whatsapp.net',
    video_id: sampleTrack.video_id,
    watch_url: 'https://www.youtube.com/watch?v=fJ9rUzIMcZQ',
    text: 'Bohemian Rhapsody',
  });
  vi.mocked(api.playPlaylist).mockResolvedValue({ ok: true });
}

async function expectNoA11yViolations(container: HTMLElement) {
  const results = await axe.run(container, {
    rules: {
      // jsdom does not compute layout/CSS color contrast; verify structural & ARIA WCAG rules.
      'color-contrast': { enabled: false },
    },
  });
  expect(results.violations).toEqual([]);
}

afterEach(() => {
  cleanup();
  localStorage.clear();
  window.history.replaceState(null, '', '/');
  setLogLevel('warn');
  vi.clearAllMocks();
});

describe('RJ Home Web UI integration & WCAG accessibility', () => {
  it('renders full dashboard with zero axe violations and supports user actions', async () => {
    setupDefaultMocks();
    const qc = makeQueryClient();
    const { container } = render(
      <QueryClientProvider client={qc}>
        <App />
      </QueryClientProvider>,
    );

    expect(await screen.findByText('Bohemian Rhapsody')).toBeTruthy();
    expect(screen.getByTestId('server-health-pill').textContent).toContain('2026.03.17');
    expect(screen.getByTestId('whatsapp-status-pill').textContent).toBeTruthy();
    expect(screen.getByText(/Temporary stream hiccup/)).toBeTruthy();

    await expectNoA11yViolations(container);

    // Seek forward +30s
    fireEvent.click(screen.getByRole('button', { name: '+30s' }));
    await waitFor(() => {
      expect(api.seekPlayback).toHaveBeenCalledWith('device:amzn1.ask.device.ECHO1234', 30);
    });
    expect(await screen.findByTestId('toast-banner')).toBeTruthy();

    // Send current track to WhatsApp
    fireEvent.click(screen.getByTestId('send-current-whatsapp'));
    await waitFor(() => {
      expect(api.sendToWhatsApp).toHaveBeenCalledWith(
        'device:amzn1.ask.device.ECHO1234',
        sampleTrack,
        expect.any(String),
      );
    });

    // Quick play validation & submission
    const playNextBtn = screen.getByRole('button', { name: /Play next|Tocar a seguir/i });
    fireEvent.click(playNextBtn);
    expect(screen.getByText(/Enter a song|Digite uma/i)).toBeTruthy();

    const searchInput = screen.getByRole('searchbox');
    fireEvent.change(searchInput, { target: { value: 'Pink Floyd Time' } });
    fireEvent.click(screen.getByRole('button', { name: /Add to queue|Adicionar à fila/i }));
    await waitFor(() => {
      expect(api.addToQueue).toHaveBeenCalledWith(
        'Pink Floyd Time',
        'device:amzn1.ask.device.ECHO1234',
      );
    });

    fireEvent.change(searchInput, { target: { value: 'Daft Punk' } });
    fireEvent.click(screen.getByRole('button', { name: /Replace queue|Substituir fila/i }));
    await waitFor(() => {
      expect(api.playTrack).toHaveBeenCalledWith(
        'Daft Punk',
        'device:amzn1.ask.device.ECHO1234',
        true,
      );
    });

    // Clear queue
    fireEvent.click(screen.getByRole('button', { name: /Clear|Limpar/i }));
    await waitFor(() => {
      expect(api.clearQueue).toHaveBeenCalledWith('device:amzn1.ask.device.ECHO1234');
    });

    // Play playlist & expand playlist tracks
    fireEvent.click(screen.getByRole('button', { name: /Shuffle|Aleatório/i }));
    await waitFor(() => {
      expect(api.playPlaylist).toHaveBeenCalledWith(
        'Rock Classics',
        'random',
        'device:amzn1.ask.device.ECHO1234',
      );
    });

    const detailsEl = container.querySelector('details') as HTMLDetailsElement;
    detailsEl.open = true;
    fireEvent(detailsEl, new Event('toggle'));
    await waitFor(() => {
      expect(api.fetchPlaylistDetail).toHaveBeenCalledWith('Rock Classics');
    });

    // Switch language & toggle theme & change device scope
    fireEvent.click(screen.getByRole('button', { name: /Switch language/i }));
    fireEvent.click(screen.getByRole('button', { name: /theme|tema/i }));
    fireEvent.change(screen.getByRole('combobox'), { target: { value: 'default' } });
    expect(window.location.search).toContain('scope=default');
  });

  it('renders empty/idle states and error boundary cleanly with zero axe violations', async () => {
    vi.mocked(api.fetchReady).mockRejectedValue(new Error('offline'));
    vi.mocked(api.fetchScopes).mockResolvedValue({ scopes: [], whatsapp_configured: false });
    vi.mocked(api.fetchStatus).mockResolvedValue({
      modules: ['music'],
      public_base_url: 'https://alexa.example.test',
      snapshot: {
        state: {
          scope_id: 'default',
          current_track: null,
          current_token: null,
          offset_ms: 0,
          is_playing: false,
          loop_enabled: false,
          shuffle_enabled: false,
          consecutive_failures: 0,
          updated_at: '2026-04-12T15:00:00Z',
        },
        queue: [],
        recent_history: [],
      },
    });
    vi.mocked(api.fetchPlaylists).mockResolvedValue([]);
    vi.mocked(api.fetchAudits).mockResolvedValue([]);

    const qc = makeQueryClient();
    const { container } = render(
      <QueryClientProvider client={qc}>
        <App />
      </QueryClientProvider>,
    );

    expect(await screen.findByTestId('playback-state-pill')).toBeTruthy();
    await expectNoA11yViolations(container);

    // Verify ErrorBoundary fallback & recovery
    setLogLevel('silent');
    const errSpy = vi.spyOn(console, 'error').mockImplementation(() => {});
    let shouldThrow = true;
    function FlakyChild() {
      if (shouldThrow) throw new Error('Simulated crash');
      return <p>Recovered child</p>;
    }

    const { container: ebContainer } = render(
      <ErrorBoundary fallbackTitle="Something broke" retryLabel="Retry now">
        <FlakyChild />
      </ErrorBoundary>,
    );
    expect(screen.getByText('Something broke')).toBeTruthy();
    expect(screen.getByText('Simulated crash')).toBeTruthy();
    await expectNoA11yViolations(ebContainer);

    shouldThrow = false;
    fireEvent.click(screen.getByRole('button', { name: 'Retry now' }));
    expect(screen.getByText('Recovered child')).toBeTruthy();
    errSpy.mockRestore();
  });
});

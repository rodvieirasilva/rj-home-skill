import { ExternalLink, Moon, Music2, RefreshCw, Sun } from 'lucide-react';
import { type Language, useI18n } from '../i18n';
import { isSyntheticScope, shortScopeLabel } from '../lib/format';
import type { ThemeMode } from '../theme';
import type { ReadyResponse, ScopeSummary } from '../types';

interface HeaderProps {
  ready?: ReadyResponse;
  readyError?: boolean;
  whatsappConfigured: boolean;
  scopes: ScopeSummary[];
  selectedScope: string;
  onSelectScope: (scope: string) => void;
  autoRefresh: boolean;
  onToggleAutoRefresh: (enabled: boolean) => void;
  onRefresh: () => void;
  isFetching: boolean;
  theme: ThemeMode;
  onToggleTheme: () => void;
}

export function Header({
  ready,
  readyError,
  whatsappConfigured,
  scopes,
  selectedScope,
  onSelectScope,
  autoRefresh,
  onToggleAutoRefresh,
  onRefresh,
  isFetching,
  theme,
  onToggleTheme,
}: HeaderProps) {
  const { t, language, setLanguage } = useI18n();
  const visibleScopes = scopes.filter((s) => !isSyntheticScope(s.scope_id));
  const scopeList = visibleScopes.some((s) => s.scope_id === 'default')
    ? visibleScopes
    : [
        ...visibleScopes,
        { scope_id: 'default', is_playing: false, updated_at: '' } satisfies ScopeSummary,
      ];

  const nextLang: Language = language === 'pt-BR' ? 'en' : 'pt-BR';

  return (
    <header className="sticky top-0 z-20 border-b border-slate-200 dark:border-slate-800 bg-white/95 dark:bg-slate-900/95 backdrop-blur">
      <div className="max-w-6xl mx-auto px-4 py-3 flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap items-center gap-2.5">
          <div className="flex items-center gap-2">
            <span className="inline-flex h-8 w-8 items-center justify-center rounded-lg bg-blue-600 text-white">
              <Music2 className="h-4 w-4" aria-hidden="true" />
            </span>
            <h1 className="text-base sm:text-lg font-bold tracking-tight">
              {t('app.title')}{' '}
              <span className="font-normal text-slate-500 dark:text-slate-400">
                · {t('app.subtitle')}
              </span>
            </h1>
          </div>

          <span
            data-testid="server-health-pill"
            className={
              readyError ? 'ui-pill-err' : ready?.status === 'ready' ? 'ui-pill-ok' : 'ui-pill-warn'
            }
          >
            {ready?.status === 'ready'
              ? t('status.ready', { version: ready.checks.yt_dlp })
              : t('status.degraded')}
          </span>

          <span
            data-testid="whatsapp-status-pill"
            className={whatsappConfigured ? 'ui-pill-ok' : 'ui-pill-warn'}
          >
            {whatsappConfigured ? t('status.whatsappReady') : t('status.whatsappOff')}
          </span>
        </div>

        <nav aria-label="Dashboard controls" className="flex flex-wrap items-center gap-2">
          <label className="inline-flex items-center gap-1.5 text-xs text-slate-600 dark:text-slate-400">
            <span>{t('nav.device')}</span>
            <select
              aria-label={t('nav.device')}
              value={selectedScope}
              onChange={(e) => onSelectScope(e.target.value)}
              className="rounded-lg border border-slate-300 dark:border-slate-700 bg-slate-100 dark:bg-slate-800 px-2.5 py-1.5 min-h-[38px] text-xs font-medium text-slate-900 dark:text-slate-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-blue-500"
            >
              {scopeList.map((s) => (
                <option key={s.scope_id} value={s.scope_id}>
                  {shortScopeLabel(s.scope_id)}
                  {s.is_playing ? ' ●' : ''}
                </option>
              ))}
            </select>
          </label>

          <label className="inline-flex items-center gap-1.5 text-xs text-slate-600 dark:text-slate-400 px-1.5">
            <input
              type="checkbox"
              checked={autoRefresh}
              onChange={(e) => onToggleAutoRefresh(e.target.checked)}
              className="rounded border-slate-400"
            />
            <span>{t('nav.autoRefresh')}</span>
          </label>

          <button
            type="button"
            className="ui-btn-ghost"
            onClick={onRefresh}
            aria-label={t('nav.refresh')}
          >
            <RefreshCw
              className={`h-3.5 w-3.5 ${isFetching ? 'animate-spin' : ''}`}
              aria-hidden="true"
            />
            <span className="hidden sm:inline">{t('nav.refresh')}</span>
          </button>

          <button
            type="button"
            className="ui-btn-ghost"
            onClick={() => setLanguage(nextLang)}
            aria-label={`Switch language to ${nextLang}`}
          >
            {language === 'pt-BR' ? 'PT' : 'EN'}
          </button>

          <button
            type="button"
            className="ui-btn-ghost"
            onClick={onToggleTheme}
            aria-label={theme === 'dark' ? t('nav.themeLight') : t('nav.themeDark')}
          >
            {theme === 'dark' ? (
              <Sun className="h-4 w-4" aria-hidden="true" />
            ) : (
              <Moon className="h-4 w-4" aria-hidden="true" />
            )}
          </button>

          <a href="/docs" className="ui-btn-ghost" rel="noopener noreferrer">
            <ExternalLink className="h-3.5 w-3.5" aria-hidden="true" />
            <span className="hidden md:inline">{t('nav.docs')}</span>
          </a>
        </nav>
      </div>
    </header>
  );
}

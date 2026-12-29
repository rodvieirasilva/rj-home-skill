import { ListPlus, Play, Replace } from 'lucide-react';
import { type FormEvent, useState } from 'react';
import { useI18n } from '../i18n';

interface QuickPlayBarProps {
  busy: boolean;
  onSubmit: (query: string, mode: 'next' | 'replace' | 'queue') => void;
}

export function QuickPlayBar({ busy, onSubmit }: QuickPlayBarProps) {
  const { t } = useI18n();
  const [query, setQuery] = useState('');
  const [validationError, setValidationError] = useState('');

  const trigger = (mode: 'next' | 'replace' | 'queue') => {
    const trimmed = query.trim();
    if (!trimmed) {
      setValidationError(t('quickPlay.emptyError'));
      return;
    }
    setValidationError('');
    onSubmit(trimmed, mode);
    setQuery('');
  };

  const handleFormSubmit = (e: FormEvent) => {
    e.preventDefault();
    trigger('next');
  };

  return (
    <section className="ui-card" aria-labelledby="quick-play-heading">
      <div className="ui-card-header">
        <h2 id="quick-play-heading">{t('quickPlay.heading')}</h2>
      </div>
      <form onSubmit={handleFormSubmit} className="p-4 sm:p-5 space-y-2" noValidate>
        <div className="flex flex-col sm:flex-row gap-2">
          <input
            type="search"
            value={query}
            disabled={busy}
            onChange={(e) => {
              setQuery(e.target.value);
              if (validationError) setValidationError('');
            }}
            placeholder={t('quickPlay.placeholder')}
            aria-label={t('quickPlay.heading')}
            aria-invalid={Boolean(validationError)}
            aria-describedby={validationError ? 'quick-play-error' : undefined}
            className="ui-input flex-1"
          />
          <div className="flex flex-wrap gap-2">
            <button type="submit" disabled={busy} className="ui-btn-primary">
              <Play className="h-3.5 w-3.5" aria-hidden="true" />
              <span>{t('quickPlay.playNext')}</span>
            </button>
            <button
              type="button"
              disabled={busy}
              onClick={() => trigger('replace')}
              className="ui-btn-ghost"
            >
              <Replace className="h-3.5 w-3.5" aria-hidden="true" />
              <span>{t('quickPlay.replace')}</span>
            </button>
            <button
              type="button"
              disabled={busy}
              onClick={() => trigger('queue')}
              className="ui-btn-ghost"
            >
              <ListPlus className="h-3.5 w-3.5" aria-hidden="true" />
              <span>{t('quickPlay.addQueue')}</span>
            </button>
          </div>
        </div>
        {validationError && (
          <p id="quick-play-error" role="alert" className="text-xs text-red-600 dark:text-red-400">
            {validationError}
          </p>
        )}
      </form>
    </section>
  );
}

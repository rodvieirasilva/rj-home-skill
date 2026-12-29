import { ExternalLink } from 'lucide-react';
import { useI18n } from '../i18n';
import { formatTimestamp, youtubeWatchUrl } from '../lib/format';
import type { SearchAuditEntry } from '../types';

interface AuditsTableCardProps {
  audits: SearchAuditEntry[];
}

export function AuditsTableCard({ audits }: AuditsTableCardProps) {
  const { t, language } = useI18n();

  return (
    <section className="ui-card flex flex-col" aria-labelledby="audits-heading">
      <div className="ui-card-header">
        <h2 id="audits-heading">
          {t('audits.heading')} ({audits.length})
        </h2>
      </div>
      <div className="p-3 sm:p-4 max-h-96 overflow-auto custom-scroll">
        {audits.length === 0 ? (
          <p className="text-sm text-slate-500 dark:text-slate-400 px-1 py-2">
            {t('audits.empty')}
          </p>
        ) : (
          <table className="w-full text-left border-collapse text-xs">
            <thead>
              <tr className="border-b border-slate-200 dark:border-slate-800 text-slate-500 dark:text-slate-400 uppercase">
                <th className="py-2 pr-3 font-semibold">{t('audits.colTime')}</th>
                <th className="py-2 pr-3 font-semibold">{t('audits.colQuery')}</th>
                <th className="py-2 pr-3 font-semibold">{t('audits.colMatch')}</th>
                <th className="py-2 font-semibold">{t('audits.colOutcome')}</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-slate-200 dark:divide-slate-800">
              {audits.map((a) => (
                <tr key={a.id} className="align-top">
                  <td className="py-2 pr-3 whitespace-nowrap text-slate-500 dark:text-slate-400">
                    {formatTimestamp(a.created_at, language)}
                  </td>
                  <td className="py-2 pr-3 text-slate-800 dark:text-slate-200">
                    {a.raw_query === a.normalized_query
                      ? a.raw_query
                      : `${a.raw_query} → ${a.normalized_query}`}
                  </td>
                  <td className="py-2 pr-3">
                    {a.chosen_video_id ? (
                      <a
                        href={youtubeWatchUrl(a.chosen_video_id)}
                        target="_blank"
                        rel="noopener noreferrer"
                        className="text-blue-600 dark:text-blue-400 hover:underline inline-flex items-center gap-1"
                      >
                        <span>{a.chosen_title || a.chosen_video_id}</span>
                        <ExternalLink className="h-3 w-3 shrink-0" aria-hidden="true" />
                      </a>
                    ) : (
                      <span className="text-slate-500 dark:text-slate-400">
                        {a.error_message || '—'}
                      </span>
                    )}
                  </td>
                  <td className="py-2 whitespace-nowrap">
                    <span
                      className={
                        a.outcome === 'played' || a.outcome === 'queued'
                          ? 'ui-pill-ok'
                          : 'ui-pill-warn'
                      }
                    >
                      {a.outcome} · {a.duration_ms}ms
                    </span>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>
    </section>
  );
}

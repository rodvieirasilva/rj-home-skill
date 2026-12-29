export type LogLevel = 'silent' | 'error' | 'warn' | 'info' | 'debug';

const LEVEL_RANK: Record<LogLevel, number> = {
  silent: 0,
  error: 1,
  warn: 2,
  info: 3,
  debug: 4,
};

export interface CorrelationContext {
  requestId: string | null;
  scope: string;
}

const context: CorrelationContext = {
  requestId: null,
  scope: 'default',
};

let activeLevel: LogLevel = parseLogLevel(import.meta.env?.VITE_LOG_LEVEL || 'warn');

export function parseLogLevel(raw: string): LogLevel {
  const lower = raw.trim().toLowerCase();
  if (lower in LEVEL_RANK) {
    return lower as LogLevel;
  }
  return 'warn';
}

export function setLogLevel(level: LogLevel): void {
  activeLevel = level;
}

export function setCorrelationContext(patch: Partial<CorrelationContext>): void {
  if (patch.requestId !== undefined) context.requestId = patch.requestId;
  if (patch.scope !== undefined) context.scope = patch.scope;
}

export function getCorrelationContext(): Readonly<CorrelationContext> {
  return { ...context };
}

export function logEvent(
  level: Exclude<LogLevel, 'silent'>,
  action: string,
  meta?: Record<string, unknown>,
): void {
  if (LEVEL_RANK[level] > LEVEL_RANK[activeLevel]) {
    return;
  }
  const payload = {
    ts: new Date().toISOString(),
    level,
    action,
    request_id: context.requestId,
    scope: context.scope,
    ...meta,
  };
  if (level === 'error') {
    console.error('[rj-home]', payload);
  } else if (level === 'warn') {
    console.warn('[rj-home]', payload);
  } else {
    console.info('[rj-home]', payload);
  }
}

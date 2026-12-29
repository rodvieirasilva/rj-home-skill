import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  getCorrelationContext,
  logEvent,
  parseLogLevel,
  setCorrelationContext,
  setLogLevel,
} from './logger';

afterEach(() => {
  setLogLevel('warn');
  setCorrelationContext({ requestId: null, scope: 'default' });
  vi.restoreAllMocks();
});

describe('structured frontend logger', () => {
  it('parses known log levels and falls back to warn', () => {
    expect(parseLogLevel('debug')).toBe('debug');
    expect(parseLogLevel('SILENT')).toBe('silent');
    expect(parseLogLevel('bogus')).toBe('warn');
  });

  it('tracks correlation context and filters by active log level', () => {
    const errSpy = vi.spyOn(console, 'error').mockImplementation(() => {});
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});
    const infoSpy = vi.spyOn(console, 'info').mockImplementation(() => {});

    setCorrelationContext({ requestId: 'req-42', scope: 'device:echo-1' });
    expect(getCorrelationContext()).toEqual({ requestId: 'req-42', scope: 'device:echo-1' });

    setLogLevel('warn');
    logEvent('info', 'ignored_info');
    logEvent('warn', 'shown_warn', { extra: 1 });
    logEvent('error', 'shown_error');

    expect(infoSpy).not.toHaveBeenCalled();
    expect(warnSpy).toHaveBeenCalledTimes(1);
    expect(errSpy).toHaveBeenCalledTimes(1);

    setLogLevel('debug');
    logEvent('info', 'visible_info');
    expect(infoSpy).toHaveBeenCalledTimes(1);
  });
});

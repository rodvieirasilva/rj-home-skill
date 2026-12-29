import { logEvent, setCorrelationContext } from '../lib/logger';

export const API_BASE = import.meta.env?.VITE_API_BASE_URL || '/api/v1';

const DEFAULT_TIMEOUT_MS = 15_000;

export class ApiError extends Error {
  status: number;
  requestId?: string;
  constructor(status: number, message: string, requestId?: string) {
    super(message);
    this.status = status;
    this.requestId = requestId;
  }
}

function makeRequestId(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID();
  }
  return `web-${Date.now()}-${Math.random().toString(16).slice(2, 10)}`;
}

function withTimeout(init?: RequestInit): RequestInit {
  const reqId = makeRequestId();
  const headers = new Headers(init?.headers);
  if (!headers.has('x-request-id')) {
    headers.set('x-request-id', reqId);
  }
  if (init?.body && !headers.has('content-type')) {
    headers.set('content-type', 'application/json');
  }

  let signal = init?.signal;
  if (typeof AbortSignal !== 'undefined' && typeof AbortSignal.timeout === 'function') {
    const timeout = AbortSignal.timeout(DEFAULT_TIMEOUT_MS);
    signal =
      signal && typeof AbortSignal.any === 'function'
        ? AbortSignal.any([signal, timeout])
        : (signal ?? timeout);
  }
  return { ...init, headers, signal };
}

export async function fetchJson<T>(url: string, init?: RequestInit): Promise<T> {
  const res = await fetch(url, withTimeout(init));
  const responseReqId = res.headers?.get?.('x-request-id') ?? null;
  if (responseReqId) {
    setCorrelationContext({ requestId: responseReqId });
  }
  if (!res.ok) {
    let detail = '';
    try {
      const ct = res.headers?.get?.('content-type') ?? '';
      if (ct.includes('json')) {
        const body = (await res.json()) as { detail?: string; title?: string; request_id?: string };
        detail = body.detail || body.title || '';
      } else {
        detail = (await res.text()).trim();
      }
    } catch {
      // Fall back to HTTP status.
    }
    const msg = detail || `HTTP ${res.status}`;
    logEvent('error', 'api_request_failed', { url, status: res.status, message: msg });
    throw new ApiError(res.status, msg, responseReqId ?? undefined);
  }
  return res.json() as Promise<T>;
}

import {
  AUTH_FETCH_MAX_BYTES,
  AUTH_FETCH_TIMEOUT_MS,
  BRIDGE_PROTOCOL_VERSION,
  type AuthFetchPayload,
  type BridgeMessage,
} from '../../bridge/protocol';
import {
  MARKETPLACE_HOST_PATTERNS,
  isKnownLoginRedirectUrl,
  validateAuthFetchUrl,
} from './hosts';

export type AuthFetchResultMessage = Extract<
  BridgeMessage,
  { kind: 'auth_fetch_result' }
>;

export interface TabFetchFallbackResult {
  status: number;
  finalUrl: string;
  contentType?: string;
  body: string;
  retryAfterMs?: number;
}

export interface AuthFetchDeps {
  fetchImpl?: typeof fetch;
  hasPermission: (origins: string[]) => Promise<boolean>;
  /**
   * Optional browser-tab fallback invoked only when a service-worker `fetch`
   * hits a non-navigation challenge (e.g. Cloudflare `cf-mitigated` on Kafiil
   * because service workers lack `Sec-Fetch-Site: same-origin` / navigation
   * document headers). The returned HTML is still checked for login/challenge
   * pages and byte caps.
   */
  fetchViaTab?: (
    platform: AuthFetchPayload['platform'],
    url: string,
    timeoutMs: number,
    maxBytes: number,
    signal?: AbortSignal
  ) => Promise<TabFetchFallbackResult | null>;
  now?: () => number;
  sleep?: (ms: number) => Promise<void>;
  random?: () => number;
  maxBytes?: number;
  defaultTimeoutMs?: number;
  minHostIntervalMs?: number;
  maxJitterMs?: number;
}

const DEFAULT_MIN_HOST_INTERVAL_MS = 2_000;
const DEFAULT_MAX_JITTER_MS = 500;
const MAX_RETRY_AFTER_MS = 5 * 60 * 1000;

export function parseRetryAfterMs(
  headerValue: string | null | undefined,
  nowMs: number
): number | undefined {
  if (!headerValue) return undefined;
  const trimmed = headerValue.trim();
  if (!trimmed) return undefined;

  if (/^\d+$/.test(trimmed)) {
    const secs = Number.parseInt(trimmed, 10);
    if (Number.isFinite(secs) && secs >= 0) {
      return Math.min(secs * 1000, MAX_RETRY_AFTER_MS);
    }
  }

  const parsedDate = Date.parse(trimmed);
  if (Number.isFinite(parsedDate)) {
    return Math.min(Math.max(0, parsedDate - nowMs), MAX_RETRY_AFTER_MS);
  }
  return undefined;
}

export function detectChallengeResponse(
  status: number,
  headers: Headers,
  body: string
): boolean {
  if (
    headers.get('x-amzn-waf-action') ||
    headers.get('cf-mitigated') ||
    headers.get('cf-chl-bypass')
  ) {
    return true;
  }
  if (status === 202 && !body.trim()) {
    return true;
  }

  const lower = body.toLowerCase();
  // Note: Cloudflare injects passive invisible JS Detection beacons
  // (`/cdn-cgi/challenge-platform/scripts/jsd/main.js`) into normal HTTP 200 pages
  // (e.g., kafiil.com/project/my-bids). Only match the active interstitial path
  // (`/cdn-cgi/challenge-platform/h/`) or explicit challenge markers on HTTP 200.
  const hasChallengeMarker =
    lower.includes('challenges.cloudflare.com') ||
    lower.includes('cf-turnstile') ||
    lower.includes('just a moment...') ||
    lower.includes('checking your browser') ||
    lower.includes('verify you are human') ||
    lower.includes('aws-waf-token') ||
    lower.includes('/cdn-cgi/challenge-platform/h/') ||
    lower.includes('__cf_chl_opt');

  if (hasChallengeMarker) {
    return true;
  }
  if (status === 403 || status === 503) {
    return (
      lower.includes('challenge-platform') ||
      lower.includes('cloudflare') ||
      lower.includes('enable javascript') ||
      lower.includes('captcha') ||
      lower.includes('recaptcha') ||
      lower.includes('hcaptcha')
    );
  }
  return false;
}

export function detectLoginResponse(
  status: number,
  finalUrl: string,
  body: string
): boolean {
  if (status === 401) {
    return true;
  }
  if (isKnownLoginRedirectUrl(finalUrl)) {
    return true;
  }
  const lower = body.toLowerCase();
  if (
    lower.includes('type="password"') ||
    lower.includes("type='password'") ||
    /action=["'][^"']*(?:login|signin|accounts\.hsoub\.com)/i.test(body)
  ) {
    return true;
  }
  return false;
}

function makeResult(
  id: string,
  partial: Omit<AuthFetchResultMessage, 'kind' | 'id' | 'protocol_version'>
): AuthFetchResultMessage {
  return {
    kind: 'auth_fetch_result',
    id,
    protocol_version: BRIDGE_PROTOCOL_VERSION,
    ...partial,
  };
}

interface HostState {
  chain: Promise<void>;
  nextAllowedAt: number;
  rateLimitedUntil: number;
}

function raceWithAbort<T>(
  promise: Promise<T>,
  signal: AbortSignal
): Promise<T> {
  if (signal.aborted) {
    promise.catch(() => {});
    return Promise.reject(new DOMException('Aborted', 'AbortError'));
  }
  return new Promise<T>((resolve, reject) => {
    const onAbort = () => {
      promise.catch(() => {});
      reject(new DOMException('Aborted', 'AbortError'));
    };
    signal.addEventListener('abort', onAbort, { once: true });
    promise.then(
      (value) => {
        signal.removeEventListener('abort', onAbort);
        resolve(value);
      },
      (err) => {
        signal.removeEventListener('abort', onAbort);
        reject(err);
      }
    );
  });
}

/**
 * Thin, allowlisted, rate-limited HTTPS GET fetch proxy (`#14`).
 * Enforces per-host concurrency of 1, 2s+jitter spacing, `Retry-After` backoff,
 * streaming 2 MB byte cap via `getReader()`, 15s deadline budget, `redirect: "manual"`,
 * and returns raw HTML + detection flags to Rust (zero HTML marketplace parsing in TS).
 */
export function createAuthFetchProxy(deps: AuthFetchDeps) {
  const fetchImpl = deps.fetchImpl ?? globalThis.fetch.bind(globalThis);
  const now = deps.now ?? (() => Date.now());
  const sleep =
    deps.sleep ?? ((ms: number) => new Promise<void>((r) => setTimeout(r, ms)));
  const random = deps.random ?? (() => Math.random());
  const maxBytes = deps.maxBytes ?? AUTH_FETCH_MAX_BYTES;
  const defaultTimeoutMs = deps.defaultTimeoutMs ?? AUTH_FETCH_TIMEOUT_MS;
  const minHostIntervalMs = deps.minHostIntervalMs ?? DEFAULT_MIN_HOST_INTERVAL_MS;
  const maxJitterMs = deps.maxJitterMs ?? DEFAULT_MAX_JITTER_MS;

  const hostStates = new Map<string, HostState>();

  function getHostState(host: string): HostState {
    let state = hostStates.get(host);
    if (!state) {
      state = { chain: Promise.resolve(), nextAllowedAt: 0, rateLimitedUntil: 0 };
      hostStates.set(host, state);
    }
    return state;
  }

  function recordRetryAfter(host: string, retryAfterMs: number | undefined): void {
    if (retryAfterMs === undefined || retryAfterMs <= 0) return;
    const state = getHostState(host);
    const until = now() + retryAfterMs;
    if (until > state.nextAllowedAt) {
      state.nextAllowedAt = until;
    }
    if (until > state.rateLimitedUntil) {
      state.rateLimitedUntil = until;
    }
  }

  function makeBudgetRateLimited(
    id: string,
    targetUrl: string,
    waitMs: number,
    remainingMs: number
  ): AuthFetchResultMessage {
    return makeResult(id, {
      status: 'rate_limited',
      final_url: targetUrl,
      login_detected: false,
      challenge_detected: false,
      retry_after_ms: waitMs,
      error: `Rate limit backoff (${waitMs}ms) exceeds remaining timeout budget (${Math.max(0, remainingMs)}ms)`,
    });
  }

  function makeTimeoutResult(
    id: string,
    targetUrl: string,
    timeoutMs: number
  ): AuthFetchResultMessage {
    return makeResult(id, {
      status: 'timeout',
      final_url: targetUrl,
      login_detected: false,
      challenge_detected: false,
      error: `auth_fetch timed out after ${timeoutMs}ms`,
    });
  }

  async function runSerialized(
    id: string,
    host: string,
    targetUrl: string,
    timeoutMs: number,
    deadline: number,
    fn: (remainingBudgetMs: number) => Promise<AuthFetchResultMessage>
  ): Promise<AuthFetchResultMessage> {
    const state = getHostState(host);
    const preNow = now();
    const preRemaining = deadline - preNow;
    const preWaitMs = state.nextAllowedAt - preNow;
    if (preWaitMs > 0 && preWaitMs >= preRemaining) {
      return makeBudgetRateLimited(id, targetUrl, preWaitMs, preRemaining);
    }

    const prev = state.chain;
    let release!: () => void;
    state.chain = new Promise<void>((resolve) => {
      release = resolve;
    });

    await prev;
    let executedFetch = false;
    try {
      const currentNow = now();
      const remainingBeforeSleep = deadline - currentNow;
      const waitMs = state.nextAllowedAt - currentNow;

      if (remainingBeforeSleep <= 0) {
        if (state.rateLimitedUntil > currentNow) {
          const backoffMs = Math.max(waitMs, state.rateLimitedUntil - currentNow);
          return makeBudgetRateLimited(id, targetUrl, backoffMs, 0);
        }
        return makeTimeoutResult(id, targetUrl, timeoutMs);
      }

      if (waitMs > 0 && waitMs >= remainingBeforeSleep) {
        return makeBudgetRateLimited(id, targetUrl, waitMs, remainingBeforeSleep);
      }

      if (waitMs > 0) {
        await sleep(waitMs);
      }

      const remainingAfterSleep = deadline - now();
      if (remainingAfterSleep <= 0) {
        return makeTimeoutResult(id, targetUrl, timeoutMs);
      }

      executedFetch = true;
      return await fn(remainingAfterSleep);
    } finally {
      if (executedFetch) {
        const jitter = Math.floor(
          Math.max(0, Math.min(1, random())) * maxJitterMs
        );
        const spacingTarget = now() + minHostIntervalMs + jitter;
        if (spacingTarget > state.nextAllowedAt) {
          state.nextAllowedAt = spacingTarget;
        }
      }
      release();
    }
  }

  async function readBodyLimited(
    response: Response,
    signal: AbortSignal
  ): Promise<{ ok: true; text: string } | { ok: false; tooLarge: true }> {
    const contentLengthHeader = response.headers.get('content-length');
    if (contentLengthHeader) {
      const declared = Number.parseInt(contentLengthHeader, 10);
      if (Number.isFinite(declared) && declared > maxBytes) {
        try {
          await response.body?.cancel();
        } catch {
          // Ignore cancel errors.
        }
        return { ok: false, tooLarge: true };
      }
    }

    if (!response.body || typeof response.body.getReader !== 'function') {
      const buf = new Uint8Array(await response.arrayBuffer());
      if (buf.byteLength > maxBytes) {
        return { ok: false, tooLarge: true };
      }
      return { ok: true, text: new TextDecoder().decode(buf) };
    }

    const reader = response.body.getReader();
    const chunks: Uint8Array[] = [];
    let total = 0;

    try {
      while (true) {
        if (signal.aborted) {
          await reader.cancel().catch(() => {});
          throw new DOMException('Aborted', 'AbortError');
        }
        const { done, value } = await reader.read();
        if (done) break;
        if (value) {
          total += value.byteLength;
          if (total > maxBytes) {
            await reader.cancel().catch(() => {});
            return { ok: false, tooLarge: true };
          }
          chunks.push(value);
        }
      }
    } finally {
      reader.releaseLock();
    }

    const merged = new Uint8Array(total);
    let offset = 0;
    for (const chunk of chunks) {
      merged.set(chunk, offset);
      offset += chunk.byteLength;
    }
    return { ok: true, text: new TextDecoder().decode(merged) };
  }

  async function execute(
    id: string,
    payload: AuthFetchPayload,
    requestedTimeoutMs?: number
  ): Promise<AuthFetchResultMessage> {
    const validation = validateAuthFetchUrl(
      payload.platform,
      payload.url,
      payload.method ?? 'GET'
    );
    if (!validation.ok) {
      return makeResult(id, {
        status: 'forbidden_url',
        login_detected: false,
        challenge_detected: false,
        error: validation.error,
      });
    }

    const origins = [...MARKETPLACE_HOST_PATTERNS[payload.platform]];
    const granted = await deps.hasPermission(origins);
    if (!granted) {
      return makeResult(id, {
        status: 'permission_required',
        login_detected: false,
        challenge_detected: false,
        error: `Grant ${payload.platform} host permission in the Radar Companion popup`,
      });
    }

    const targetUrl = validation.url.toString();
    const host = validation.url.hostname.toLowerCase();
    const timeoutMs =
      typeof requestedTimeoutMs === 'number' && requestedTimeoutMs > 0
        ? Math.min(requestedTimeoutMs, defaultTimeoutMs)
        : defaultTimeoutMs;
    const deadline = now() + timeoutMs;

    return runSerialized(
      id,
      host,
      targetUrl,
      timeoutMs,
      deadline,
      async (remainingBudgetMs) => {
        const controller = new AbortController();
        let timedOut = false;
        const timer = setTimeout(() => {
          timedOut = true;
          controller.abort();
        }, remainingBudgetMs);

        try {
          const response = await fetchImpl(targetUrl, {
            method: 'GET',
            credentials: 'include',
            redirect: 'manual',
            headers: {
              Accept:
                'text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8',
            },
            signal: controller.signal,
          });

          // Opaque redirects (status 0) cannot expose Location; report redirect_blocked.
          if (response.type === 'opaqueredirect' || response.status === 0) {
            return makeResult(id, {
              status: 'redirect_blocked',
              http_status: response.status,
              final_url: response.url || targetUrl,
              login_detected: false,
              challenge_detected: false,
              error: 'Redirect blocked (opaqueredirect; session may require sign-in)',
            });
          }

          if (response.status >= 300 && response.status < 400) {
            const location = response.headers.get('location') ?? '';
            const isLogin = isKnownLoginRedirectUrl(location);
            return makeResult(id, {
              status: isLogin ? 'login_required' : 'redirect_blocked',
              http_status: response.status,
              final_url: location || response.url || targetUrl,
              login_detected: isLogin,
              challenge_detected: false,
              error: isLogin
                ? `Redirected to login (${location})`
                : `Redirect blocked (HTTP ${response.status})`,
            });
          }

          const contentType = response.headers.get('content-type') ?? undefined;
          const finalUrl = response.url || targetUrl;

          if (response.status === 429) {
            const retryAfterMs = parseRetryAfterMs(
              response.headers.get('retry-after'),
              now()
            );
            recordRetryAfter(host, retryAfterMs);
            return makeResult(id, {
              status: 'rate_limited',
              http_status: 429,
              content_type: contentType,
              final_url: finalUrl,
              login_detected: false,
              challenge_detected: false,
              ...(retryAfterMs !== undefined ? { retry_after_ms: retryAfterMs } : {}),
              error: 'Rate limited (HTTP 429)',
            });
          }

          const read = await readBodyLimited(response, controller.signal);
          if (!read.ok) {
            return makeResult(id, {
              status: 'too_large',
              http_status: response.status,
              content_type: contentType,
              final_url: finalUrl,
              login_detected: false,
              challenge_detected: false,
              error: `Response exceeded ${maxBytes} bytes limit`,
            });
          }

          const body = read.text;
          const challengeDetected = detectChallengeResponse(
            response.status,
            response.headers,
            body
          );
          const loginDetected = detectLoginResponse(
            response.status,
            finalUrl,
            body
          );

          if (challengeDetected) {
            // If the service-worker fetch lacked navigation/same-origin headers (e.g. Cloudflare
            // rejecting `Sec-Fetch-Dest: empty` on Kafiil), retry once using the user's real browser
            // tab context within the remaining deadline budget while still enforcing byte limits
            // and honest login/challenge/status detection.
            if (deps.fetchViaTab) {
              const tabBudgetMs = deadline - now();
              if (timedOut || controller.signal.aborted || tabBudgetMs <= 0) {
                return makeTimeoutResult(id, finalUrl, timeoutMs);
              }
              try {
                const tabResp = await raceWithAbort(
                  deps.fetchViaTab(
                    payload.platform,
                    targetUrl,
                    tabBudgetMs,
                    maxBytes,
                    controller.signal
                  ),
                  controller.signal
                );
                if (timedOut || controller.signal.aborted) {
                  return makeTimeoutResult(id, finalUrl, timeoutMs);
                }
                if (tabResp) {
                  if (tabResp.status === 0) {
                    return makeResult(id, {
                      status: 'redirect_blocked',
                      http_status: 0,
                      final_url: tabResp.finalUrl || targetUrl,
                      login_detected: false,
                      challenge_detected: false,
                      error:
                        'Redirect blocked (opaqueredirect; session may require sign-in)',
                    });
                  }
                  if (tabResp.status >= 300 && tabResp.status < 400) {
                    const isLogin = isKnownLoginRedirectUrl(tabResp.finalUrl);
                    return makeResult(id, {
                      status: isLogin ? 'login_required' : 'redirect_blocked',
                      http_status: tabResp.status,
                      final_url: tabResp.finalUrl || targetUrl,
                      login_detected: isLogin,
                      challenge_detected: false,
                      error: isLogin
                        ? `Redirected to login (${tabResp.finalUrl})`
                        : `Redirect blocked (HTTP ${tabResp.status})`,
                    });
                  }
                  if (tabResp.status === 429) {
                    recordRetryAfter(host, tabResp.retryAfterMs);
                    return makeResult(id, {
                      status: 'rate_limited',
                      http_status: 429,
                      content_type: tabResp.contentType,
                      final_url: tabResp.finalUrl,
                      login_detected: false,
                      challenge_detected: false,
                      ...(tabResp.retryAfterMs !== undefined
                        ? { retry_after_ms: tabResp.retryAfterMs }
                        : {}),
                      error: 'Rate limited (HTTP 429)',
                    });
                  }
                  const tabBytes = new TextEncoder().encode(tabResp.body).byteLength;
                  if (tabBytes > maxBytes) {
                    return makeResult(id, {
                      status: 'too_large',
                      http_status: tabResp.status,
                      content_type: tabResp.contentType,
                      final_url: tabResp.finalUrl,
                      login_detected: false,
                      challenge_detected: false,
                      error: `Response exceeded ${maxBytes} bytes limit`,
                    });
                  }
                  const tabChallenge = detectChallengeResponse(
                    tabResp.status,
                    new Headers(),
                    tabResp.body
                  );
                  const tabLogin = detectLoginResponse(
                    tabResp.status,
                    tabResp.finalUrl,
                    tabResp.body
                  );
                  if (tabChallenge) {
                    return makeResult(id, {
                      status: 'challenge_required',
                      http_status: tabResp.status,
                      content_type: tabResp.contentType,
                      final_url: tabResp.finalUrl,
                      body: tabResp.body,
                      login_detected: tabLogin,
                      challenge_detected: true,
                      error: 'Challenge / anti-bot page detected',
                    });
                  }
                  if (tabLogin) {
                    return makeResult(id, {
                      status: 'login_required',
                      http_status: tabResp.status,
                      content_type: tabResp.contentType,
                      final_url: tabResp.finalUrl,
                      body: tabResp.body,
                      login_detected: true,
                      challenge_detected: false,
                      error: `Please sign in to ${payload.platform}`,
                    });
                  }
                  if (tabResp.status >= 400) {
                    return makeResult(id, {
                      status: 'error',
                      http_status: tabResp.status,
                      content_type: tabResp.contentType,
                      final_url: tabResp.finalUrl,
                      body: tabResp.body,
                      login_detected: false,
                      challenge_detected: false,
                      error: `HTTP ${tabResp.status}`,
                    });
                  }
                  return makeResult(id, {
                    status: 'ok',
                    http_status: tabResp.status,
                    content_type: tabResp.contentType,
                    final_url: tabResp.finalUrl,
                    body: tabResp.body,
                    login_detected: false,
                    challenge_detected: false,
                  });
                }
              } catch (tabErr) {
                if (
                  timedOut ||
                  controller.signal.aborted ||
                  (tabErr instanceof Error && tabErr.name === 'AbortError')
                ) {
                  return makeTimeoutResult(id, finalUrl, timeoutMs);
                }
                // Fall through to reporting the original challenge_required result.
              }
            }
            return makeResult(id, {
              status: 'challenge_required',
              http_status: response.status,
              content_type: contentType,
              final_url: finalUrl,
              body,
              login_detected: loginDetected,
              challenge_detected: true,
              error: 'Challenge / anti-bot page detected',
            });
          }

          if (loginDetected) {
            return makeResult(id, {
              status: 'login_required',
              http_status: response.status,
              content_type: contentType,
              final_url: finalUrl,
              body,
              login_detected: true,
              challenge_detected: false,
              error: `Please sign in to ${payload.platform}`,
            });
          }

          if (response.status >= 400) {
            return makeResult(id, {
              status: 'error',
              http_status: response.status,
              content_type: contentType,
              final_url: finalUrl,
              body,
              login_detected: false,
              challenge_detected: false,
              error: `HTTP ${response.status}`,
            });
          }

          return makeResult(id, {
            status: 'ok',
            http_status: response.status,
            content_type: contentType,
            final_url: finalUrl,
            body,
            login_detected: false,
            challenge_detected: false,
          });
        } catch (err) {
          if (timedOut || (err instanceof Error && err.name === 'AbortError')) {
            return makeTimeoutResult(id, targetUrl, timeoutMs);
          }
          return makeResult(id, {
            status: 'error',
            login_detected: false,
            challenge_detected: false,
            error: err instanceof Error ? err.message : String(err),
          });
        } finally {
          clearTimeout(timer);
        }
      }
    );
  }

  return { execute };
}

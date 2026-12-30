import { describe, expect, it, vi } from 'vitest';
import {
  isKnownLoginRedirectUrl,
  validateAuthFetchUrl,
} from '../src/entities/marketplace/hosts';
import {
  createAuthFetchProxy,
  parseRetryAfterMs,
} from '../src/entities/marketplace/auth-fetch';
import {
  createBrowserTabFetcher,
  executeExistingTabFetch,
  executeTempTabNavigationRead,
  type InjectedTabFetchPayload,
} from '../src/entities/marketplace/tab-fetch';
import { createAutofillDispatcher } from '../src/entities/marketplace/autofill-dispatcher';
import {
  isSameProjectPage,
  pruneExpiredAutofill,
  shouldClearPendingAutofill,
  upsertPendingAutofill,
  type PendingAutofillDraft,
} from '../src/entities/marketplace/autofill-store';
import {
  runAutofillInDocument,
  type AutofillTaskOutcome,
} from '../src/autofill-bridge';
import { getMarketplacePlatformAdapter } from '../src/entities/marketplace/platform-registry';
import { AUTOFILL_TTL_MS } from '../src/bridge/protocol';
import { createRadarManifest } from '../wxt.config';

describe('auth_fetch allowlist and URL guards', () => {
  it('accepts only explicit per-platform HTTPS GET path prefixes', () => {
    expect(validateAuthFetchUrl('mostaql', 'https://mostaql.com/').ok).toBe(true);
    expect(
      validateAuthFetchUrl('mostaql', 'https://mostaql.com/dashboard/bids?page=2').ok
    ).toBe(true);
    expect(
      validateAuthFetchUrl('mostaql', 'https://mostaql.com/project/123-app').ok
    ).toBe(true);
    expect(
      validateAuthFetchUrl('mostaql', 'https://mostaql.com/projects').ok
    ).toBe(true);
    expect(
      validateAuthFetchUrl('mostaql', 'https://mostaql.com/projects/web').ok
    ).toBe(true);
    expect(
      validateAuthFetchUrl('mostaql', 'https://mostaql.com/u/alice').ok
    ).toBe(true);
    expect(
      validateAuthFetchUrl('khamsat', 'https://khamsat.com/user/alice').ok
    ).toBe(true);
    expect(
      validateAuthFetchUrl('khamsat', 'https://khamsat.com/requests').ok
    ).toBe(true);
    expect(
      validateAuthFetchUrl('khamsat', 'https://khamsat.com/requests/55').ok
    ).toBe(true);
    expect(
      validateAuthFetchUrl('khamsat', 'https://khamsat.com/notifications').ok
    ).toBe(true);
    expect(
      validateAuthFetchUrl('nafezly', 'https://nafezly.com/').ok
    ).toBe(true);
    expect(
      validateAuthFetchUrl('nafezly', 'https://nafezly.com/project/77').ok
    ).toBe(true);
    expect(
      validateAuthFetchUrl('nafezly', 'https://nafezly.com/projects').ok
    ).toBe(true);
    expect(
      validateAuthFetchUrl('nafezly', 'https://nafezly.com/u/alice').ok
    ).toBe(true);
    expect(
      validateAuthFetchUrl('nafezly', 'https://nafezly.com/my/projects/all').ok
    ).toBe(true);
    expect(
      validateAuthFetchUrl(
        'nafezly',
        'https://nafezly.com/deals/list?self=2&type=all'
      ).ok
    ).toBe(true);
    expect(validateAuthFetchUrl('kafiil', 'https://kafiil.com/u/bob').ok).toBe(true);
    expect(
      validateAuthFetchUrl('kafiil', 'https://kafiil.com/user/bob').ok
    ).toBe(true);
    expect(
      validateAuthFetchUrl('kafiil', 'https://kafiil.com/projects').ok
    ).toBe(true);

    // Exact "/" must NOT act as an open-ended wildcard, and sibling prefixes are rejected.
    expect(validateAuthFetchUrl('mostaql', 'https://mostaql.com/settings').ok).toBe(
      false
    );
    expect(
      validateAuthFetchUrl('mostaql', 'https://mostaql.com/dashboard/bids-extra').ok
    ).toBe(false);
    expect(
      validateAuthFetchUrl('mostaql', 'https://mostaql.com/projects-evil').ok
    ).toBe(false);
    expect(
      validateAuthFetchUrl('khamsat', 'https://khamsat.com/requests-evil').ok
    ).toBe(false);
    expect(
      validateAuthFetchUrl('khamsat', 'https://khamsat.com/notifications-evil').ok
    ).toBe(false);
    expect(
      validateAuthFetchUrl('nafezly', 'https://nafezly.com/projects-evil').ok
    ).toBe(false);
    expect(
      validateAuthFetchUrl('nafezly', 'https://nafezly.com/my-evil').ok
    ).toBe(false);
    expect(
      validateAuthFetchUrl('nafezly', 'https://nafezly.com/deals-evil').ok
    ).toBe(false);
    expect(
      validateAuthFetchUrl('kafiil', 'https://kafiil.com/projects-evil').ok
    ).toBe(false);
    // Reject non-GET, non-HTTPS, credentials, fragments (including bare #), explicit ports, traversal.
    expect(
      validateAuthFetchUrl('mostaql', 'https://mostaql.com/dashboard/bids', 'POST')
        .ok
    ).toBe(false);
    expect(
      validateAuthFetchUrl('mostaql', 'http://mostaql.com/dashboard/bids').ok
    ).toBe(false);
    expect(
      validateAuthFetchUrl(
        'mostaql',
        'https://user:pass@mostaql.com/dashboard/bids'
      ).ok
    ).toBe(false);
    expect(
      validateAuthFetchUrl('mostaql', 'https://mostaql.com/dashboard/bids#sec').ok
    ).toBe(false);
    expect(
      validateAuthFetchUrl('mostaql', 'https://mostaql.com/dashboard/bids#').ok
    ).toBe(false);
    expect(
      validateAuthFetchUrl('mostaql', 'https://mostaql.com:8443/dashboard/bids').ok
    ).toBe(false);
    expect(
      validateAuthFetchUrl('mostaql', 'https://sub.mostaql.com/project/1').ok
    ).toBe(false);
    expect(
      validateAuthFetchUrl('mostaql', 'https://mostaql.com/project/../account').ok
    ).toBe(false);
    expect(
      validateAuthFetchUrl('mostaql', 'https://mostaql.com/project/%2e%2e/account')
        .ok
    ).toBe(false);
  });

  it('rejects forbidden URLs and missing permissions before issuing fetch', async () => {
    let called = false;
    const proxy = createAuthFetchProxy({
      hasPermission: async () => false,
      fetchImpl: async () => {
        called = true;
        return new Response('ok');
      },
    });

    const forbidden = await proxy.execute('af-1', {
      platform: 'mostaql',
      url: 'https://mostaql.com/settings',
      method: 'GET',
    });
    expect(forbidden.status).toBe('forbidden_url');
    expect(called).toBe(false);

    const noPerm = await proxy.execute('af-2', {
      platform: 'mostaql',
      url: 'https://mostaql.com/dashboard/bids',
      method: 'GET',
    });
    expect(noPerm.status).toBe('permission_required');
    expect(called).toBe(false);
  });

  it('handles opaqueredirect, login redirects, challenges, streaming 2MB abort, and timeout', async () => {
    // 1. opaqueredirect
    const opaqueProxy = createAuthFetchProxy({
      hasPermission: async () => true,
      fetchImpl: async (_url, init) => {
        expect(init?.method).toBe('GET');
        expect(init?.credentials).toBe('include');
        expect(init?.redirect).toBe('manual');
        return {
          type: 'opaqueredirect',
          status: 0,
          headers: new Headers(),
          url: '',
        } as Response;
      },
    });
    const opaque = await opaqueProxy.execute('af-opaque', {
      platform: 'mostaql',
      url: 'https://mostaql.com/dashboard/bids',
    });
    expect(opaque.status).toBe('redirect_blocked');

    // 2. 302 to accounts.hsoub.com -> login_required
    const loginRedirectProxy = createAuthFetchProxy({
      hasPermission: async () => true,
      fetchImpl: async () =>
        new Response(null, {
          status: 302,
          headers: { location: 'https://accounts.hsoub.com/login' },
        }),
    });
    const loginRedirect = await loginRedirectProxy.execute('af-login-redir', {
      platform: 'mostaql',
      url: 'https://mostaql.com/dashboard/bids',
    });
    expect(loginRedirect.status).toBe('login_required');
    expect(loginRedirect.login_detected).toBe(true);

    // 3. AWS WAF / Cloudflare challenge
    const wafProxy = createAuthFetchProxy({
      hasPermission: async () => true,
      fetchImpl: async () =>
        new Response('', {
          status: 202,
          headers: { 'x-amzn-waf-action': 'challenge' },
        }),
    });
    const waf = await wafProxy.execute('af-waf', {
      platform: 'khamsat',
      url: 'https://khamsat.com/requests/1',
    });
    expect(waf.status).toBe('challenge_required');
    expect(waf.challenge_detected).toBe(true);

    // 4. Streaming 2MB abort via getReader()
    let cancelled = false;
    const chunk = new Uint8Array(64);
    let reads = 0;
    const stream = new ReadableStream<Uint8Array>({
      pull(controller) {
        reads += 1;
        controller.enqueue(chunk);
        if (reads > 5) controller.close();
      },
      cancel() {
        cancelled = true;
      },
    });
    const bigProxy = createAuthFetchProxy({
      hasPermission: async () => true,
      maxBytes: 100,
      fetchImpl: async () => new Response(stream, { status: 200 }),
    });
    const big = await bigProxy.execute('af-big', {
      platform: 'mostaql',
      url: 'https://mostaql.com/project/1',
    });
    expect(big.status).toBe('too_large');
    expect(cancelled).toBe(true);

    // 5. Timeout
    const timeoutProxy = createAuthFetchProxy({
      hasPermission: async () => true,
      defaultTimeoutMs: 25,
      fetchImpl: async (_url, init) =>
        new Promise<Response>((_resolve, reject) => {
          init?.signal?.addEventListener('abort', () => {
            reject(new DOMException('Aborted', 'AbortError'));
          });
        }),
    });
    const timedOut = await timeoutProxy.execute('af-to', {
      platform: 'nafezly',
      url: 'https://nafezly.com/project/1',
    });
    expect(timedOut.status).toBe('timeout');
  });

  it('uses fetchViaTab fallback when service-worker fetch hits a non-navigation challenge and still reports real challenges', async () => {
    let fallbackCalls = 0;
    const recoveredProxy = createAuthFetchProxy({
      hasPermission: async () => true,
      fetchImpl: async () =>
        new Response('<html>Just a moment...</html>', {
          status: 403,
          headers: { 'cf-mitigated': 'challenge' },
        }),
      fetchViaTab: async (platform, url) => {
        fallbackCalls += 1;
        expect(platform).toBe('kafiil');
        expect(url).toBe('https://kafiil.com/project/my-bids');
        return {
          status: 200,
          finalUrl: url,
          contentType: 'text/html',
          body: '<html><title>عروضي</title><div id="projects"></div></html>',
        };
      },
    });
    const ok = await recoveredProxy.execute('af-kafiil-tab', {
      platform: 'kafiil',
      url: 'https://kafiil.com/project/my-bids',
    });
    expect(fallbackCalls).toBe(1);
    expect(ok.status).toBe('ok');
    expect(ok.body).toContain('عروضي');

    // If the real tab STILL renders a challenge page, report challenge_required honestly.
    const stillChallenged = createAuthFetchProxy({
      hasPermission: async () => true,
      fetchImpl: async () =>
        new Response('<html>Just a moment...</html>', {
          status: 403,
          headers: { 'cf-mitigated': 'challenge' },
        }),
      fetchViaTab: async (_platform, url) => ({
        status: 200,
        finalUrl: url,
        contentType: 'text/html',
        body: '<html><body><div class="cf-turnstile">Verify you are human</div></body></html>',
      }),
    });
    const ch = await stillChallenged.execute('af-kafiil-still-ch', {
      platform: 'kafiil',
      url: 'https://kafiil.com/project/my-bids',
    });
    expect(ch.status).toBe('challenge_required');
    expect(ch.challenge_detected).toBe(true);

    // Passive Cloudflare JS Detection beacon (`/cdn-cgi/challenge-platform/scripts/jsd/main.js`)
    // injected into normal HTTP 200 Kafiil pages must NOT false-positive as a challenge.
    const passiveBeaconProxy = createAuthFetchProxy({
      hasPermission: async () => true,
      fetchImpl: async () =>
        new Response(
          "<html><head><title>عروضي</title></head><body><script>var u='/cdn-cgi/challenge-platform/scripts/jsd/main.js?ray=abc';</script><div id='projects'></div></body></html>",
          { status: 200 }
        ),
    });
    const passiveOk = await passiveBeaconProxy.execute('af-kafiil-jsd', {
      platform: 'kafiil',
      url: 'https://kafiil.com/project/my-bids',
    });
    expect(passiveOk.status).toBe('ok');
    expect(passiveOk.challenge_detected).toBe(false);
  });

  it('enforces per-host concurrency 1, 2s+jitter spacing, and Retry-After on HTTP 429', async () => {
    let clock = 10_000;
    const sleeps: number[] = [];
    let inFlight = 0;
    let maxInFlight = 0;
    let calls = 0;

    const proxy = createAuthFetchProxy({
      hasPermission: async () => true,
      now: () => clock,
      random: () => 0.5, // +250ms jitter on 500ms max
      sleep: async (ms) => {
        sleeps.push(ms);
        clock += ms;
      },
      fetchImpl: async () => {
        calls += 1;
        inFlight += 1;
        maxInFlight = Math.max(maxInFlight, inFlight);
        await Promise.resolve();
        inFlight -= 1;
        if (calls === 2) {
          return new Response('slow down', {
            status: 429,
            headers: { 'retry-after': '5' },
          });
        }
        return new Response('<html>ok</html>', { status: 200 });
      },
    });

    const [r1, r2, r3] = await Promise.all([
      proxy.execute('c-1', {
        platform: 'mostaql',
        url: 'https://mostaql.com/dashboard/bids',
      }),
      proxy.execute('c-2', {
        platform: 'mostaql',
        url: 'https://mostaql.com/project/1',
      }),
      proxy.execute('c-3', {
        platform: 'mostaql',
        url: 'https://mostaql.com/project/2',
      }),
    ]);

    expect(maxInFlight).toBe(1);
    expect(r1.status).toBe('ok');
    expect(r1.body).toBe('<html>ok</html>');
    expect(r2.status).toBe('rate_limited');
    expect(r2.retry_after_ms).toBe(5_000);
    expect(r3.status).toBe('ok');
    expect(sleeps[0]).toBe(2_250);
    expect(sleeps[1]).toBe(5_000);

    expect(parseRetryAfterMs('12', 1_000)).toBe(12_000);
    expect(
      parseRetryAfterMs(new Date(20_000).toUTCString(), 15_000)
    ).toBe(5_000);
  });

  it('fails fast with rate_limited when Retry-After backoff exceeds remaining deadline budget without sleeping or firing stale fetches', async () => {
    let clock = 50_000;
    const sleeps: number[] = [];
    let fetchCalls = 0;

    const proxy = createAuthFetchProxy({
      hasPermission: async () => true,
      defaultTimeoutMs: 15_000,
      now: () => clock,
      random: () => 0,
      sleep: async (ms) => {
        sleeps.push(ms);
        clock += ms;
      },
      fetchImpl: async () => {
        fetchCalls += 1;
        if (fetchCalls === 1) {
          return new Response('Too Many Requests', {
            status: 429,
            headers: { 'retry-after': '120' },
          });
        }
        return new Response('<html>stale fetch should never run</html>', {
          status: 200,
        });
      },
    });

    // Queue two requests concurrently: first triggers 120s 429 backoff; second MUST fail fast.
    const [r1, r2] = await Promise.all([
      proxy.execute('rl-1', {
        platform: 'mostaql',
        url: 'https://mostaql.com/dashboard/bids',
      }),
      proxy.execute('rl-2', {
        platform: 'mostaql',
        url: 'https://mostaql.com/project/1',
      }),
    ]);

    expect(r1.status).toBe('rate_limited');
    expect(r1.http_status).toBe(429);
    expect(r1.retry_after_ms).toBe(120_000);

    expect(r2.status).toBe('rate_limited');
    expect(r2.retry_after_ms).toBe(120_000);
    expect(sleeps).toEqual([]);
    expect(fetchCalls).toBe(1);

    // Subsequent request arriving 1s later during the same 120s backoff also fails fast immediately.
    clock += 1_000;
    const r3 = await proxy.execute('rl-3', {
      platform: 'mostaql',
      url: 'https://mostaql.com/project/2',
    });
    expect(r3.status).toBe('rate_limited');
    expect(r3.retry_after_ms).toBe(119_000);
    expect(sleeps).toEqual([]);
    expect(fetchCalls).toBe(1);
  });

  it('passes remaining deadline budget and AbortSignal into fetchViaTab and maps 429/0/404/401 accurately', async () => {
    let clock = 100_000;
    const seenBudgets: number[] = [];

    const proxy = createAuthFetchProxy({
      hasPermission: async () => true,
      defaultTimeoutMs: 10_000,
      minHostIntervalMs: 0,
      maxJitterMs: 0,
      now: () => clock,
      fetchImpl: async () => {
        // Simulate service-worker fetch consuming 3.5s before returning a Cloudflare challenge.
        clock += 3_500;
        return new Response('<html>Just a moment...</html>', {
          status: 403,
          headers: { 'cf-mitigated': 'challenge' },
        });
      },
      fetchViaTab: async (_platform, url, remainingBudgetMs, _maxBytes, signal) => {
        seenBudgets.push(remainingBudgetMs);
        expect(signal).toBeDefined();
        if (url.endsWith('/429')) {
          return {
            status: 429,
            finalUrl: url,
            contentType: 'text/html',
            body: 'Too many requests',
            retryAfterMs: 60_000,
          };
        }
        if (url.endsWith('/404')) {
          return {
            status: 404,
            finalUrl: url,
            contentType: 'text/html',
            body: '<html>Not Found</html>',
          };
        }
        if (url.endsWith('/opaque')) {
          return {
            status: 0,
            finalUrl: url,
            contentType: '',
            body: '',
          };
        }
        return {
          status: 401,
          finalUrl: url,
          contentType: 'text/html',
          body: 'Unauthorized',
        };
      },
    });

    const r404 = await proxy.execute('tab-404', {
      platform: 'kafiil',
      url: 'https://kafiil.com/project/404',
    });
    expect(seenBudgets[0]).toBe(6_500);
    expect(r404.status).toBe('error');
    expect(r404.http_status).toBe(404);

    const rOpaque = await proxy.execute('tab-opaque', {
      platform: 'kafiil',
      url: 'https://kafiil.com/project/opaque',
    });
    expect(rOpaque.status).toBe('redirect_blocked');
    expect(rOpaque.http_status).toBe(0);

    const r401 = await proxy.execute('tab-401', {
      platform: 'kafiil',
      url: 'https://kafiil.com/project/401',
    });
    expect(r401.status).toBe('login_required');
    expect(r401.http_status).toBe(401);

    const r429 = await proxy.execute('tab-429', {
      platform: 'kafiil',
      url: 'https://kafiil.com/project/429',
    });
    expect(r429.status).toBe('rate_limited');
    expect(r429.http_status).toBe(429);
    expect(r429.retry_after_ms).toBe(60_000);

    // 429 retryAfterMs from fetchViaTab also protects the host from stale retries.
    const rAfter429 = await proxy.execute('tab-after-429', {
      platform: 'kafiil',
      url: 'https://kafiil.com/project/after',
    });
    expect(rAfter429.status).toBe('rate_limited');
    expect(rAfter429.retry_after_ms).toBe(60_000);
  });

  it('aborts hanging fetchViaTab at the remaining deadline budget and returns timeout', async () => {
    let sawAbort = false;
    const proxy = createAuthFetchProxy({
      hasPermission: async () => true,
      defaultTimeoutMs: 40,
      minHostIntervalMs: 0,
      maxJitterMs: 0,
      fetchImpl: async () =>
        new Response('<html>Just a moment...</html>', {
          status: 403,
          headers: { 'cf-mitigated': 'challenge' },
        }),
      fetchViaTab: async (_platform, _url, _budget, _maxBytes, signal) =>
        new Promise((_resolve, reject) => {
          signal?.addEventListener('abort', () => {
            sawAbort = true;
            reject(new DOMException('Aborted', 'AbortError'));
          });
        }),
    });

    const res = await proxy.execute('tab-hang', {
      platform: 'kafiil',
      url: 'https://kafiil.com/project/my-bids',
    });
    expect(sawAbort).toBe(true);
    expect(res.status).toBe('timeout');
  });
});

describe('fetchViaBrowserTab status fidelity, no double-fetch, and bounded in-tab AbortController', () => {
  it('returns definite non-challenge responses (401, 404, 429, 0) from existing tab without opening tempTab', async () => {
    for (const status of [401, 404, 429, 0] as const) {
      let createdTabs = 0;
      const fetcher = createBrowserTabFetcher({
        queryTabs: async () => [
          { id: 10, url: 'https://kafiil.com/projects', status: 'complete' },
        ],
        createTab: async () => {
          createdTabs += 1;
          return { id: 99 };
        },
        getTab: async () => ({ id: 99, url: 'https://kafiil.com/project/my-bids' }),
        removeTab: async () => {},
        waitForTabComplete: async () => {},
        executeScript: async () =>
          ({
            status,
            finalUrl: 'https://kafiil.com/project/my-bids',
            contentType: status === 0 ? '' : 'text/html',
            body: status === 0 ? '' : `<html>HTTP ${status}</html>`,
            ...(status === 429 ? { retryAfter: '45' } : {}),
          }) as InjectedTabFetchPayload as any,
      });

      const res = await fetcher(
        'kafiil',
        'https://kafiil.com/project/my-bids',
        10_000,
        1024 * 1024
      );
      expect(createdTabs).toBe(0);
      expect(res?.status).toBe(status);
      if (status === 429) {
        expect(res?.retryAfterMs).toBe(45_000);
      }
    }
  });

  it('falls back to tempTab on existing-tab challenge, reports real navigation HTTP status, and closes tempTab', async () => {
    for (const navStatus of [200, 403, 404, 429] as const) {
      let createdTabs = 0;
      let removedTabs: number[] = [];
      let executeCalls = 0;

      const fetcher = createBrowserTabFetcher({
        queryTabs: async () => [
          { id: 10, url: 'https://kafiil.com/projects', status: 'complete' },
        ],
        createTab: async () => {
          createdTabs += 1;
          return { id: 77 };
        },
        getTab: async (tabId) => ({
          id: tabId,
          url: 'https://kafiil.com/project/my-bids',
          status: 'complete',
        }),
        removeTab: async (tabId) => {
          removedTabs.push(tabId);
        },
        waitForTabComplete: async () => {},
        executeScript: async ({ tabId }) => {
          executeCalls += 1;
          if (tabId === 10) {
            return {
              status: 403,
              finalUrl: 'https://kafiil.com/project/my-bids',
              contentType: 'text/html',
              body: '<html>Just a moment...</html>',
              challengeHeader: true,
            } as any;
          }
          return {
            status: navStatus,
            finalUrl: 'https://kafiil.com/project/my-bids',
            contentType: 'text/html',
            body: `<html>Page ${navStatus}</html>`,
          } as any;
        },
      });

      const res = await fetcher(
        'kafiil',
        'https://kafiil.com/project/my-bids',
        10_000,
        1024 * 1024
      );
      expect(createdTabs).toBe(1);
      expect(executeCalls).toBe(2);
      expect(removedTabs).toEqual([77]);
      expect(res?.status).toBe(navStatus);
      expect(res?.body).toContain(`Page ${navStatus}`);
    }
  });

  it('executeTempTabNavigationRead uses PerformanceNavigationTiming.responseStatus and only falls back to bounded in-tab fetch when 0/unavailable', async () => {
    const prevPerf = (globalThis as any).performance;
    const prevDoc = (globalThis as any).document;
    const prevLoc = (globalThis as any).location;
    const prevFetch = globalThis.fetch;

    try {
      let fetchCalls = 0;
      (globalThis as any).document = {
        documentElement: { outerHTML: '<html><body>Rate limited</body></html>' },
        contentType: 'text/html',
      };
      (globalThis as any).location = {
        href: 'https://kafiil.com/project/my-bids',
      };
      globalThis.fetch = (async () => {
        fetchCalls += 1;
        return new Response('<html>from fetch</html>', { status: 404 });
      }) as typeof fetch;

      // 1. responseStatus present (e.g. 429): returns 429 directly with zero extra fetch.
      (globalThis as any).performance = {
        getEntriesByType: (type: string) =>
          type === 'navigation' ? [{ responseStatus: 429 }] : [],
      };
      const direct429 = await executeTempTabNavigationRead(
        'https://kafiil.com/project/my-bids',
        1024 * 1024,
        5_000
      );
      expect(direct429?.status).toBe(429);
      expect(direct429?.body).toContain('Rate limited');
      expect(fetchCalls).toBe(0);

      // 2. responseStatus === 0: falls back to bounded in-tab fetch and reports real 404 (never hardcoded 200).
      (globalThis as any).performance = {
        getEntriesByType: (type: string) =>
          type === 'navigation' ? [{ responseStatus: 0 }] : [],
      };
      const fallback404 = await executeTempTabNavigationRead(
        'https://kafiil.com/project/my-bids',
        1024 * 1024,
        5_000
      );
      expect(fetchCalls).toBe(1);
      expect(fallback404?.status).toBe(404);
      expect(fallback404?.body).toContain('from fetch');

      // 3. executeExistingTabFetch aborts hung in-tab fetch via AbortController.
      let abortedInTab = false;
      globalThis.fetch = ((_url: any, init?: RequestInit) =>
        new Promise<Response>((_resolve, reject) => {
          init?.signal?.addEventListener('abort', () => {
            abortedInTab = true;
            reject(new DOMException('Aborted', 'AbortError'));
          });
        })) as typeof fetch;
      const timedOut = await executeExistingTabFetch(
        'https://kafiil.com/project/my-bids',
        1024 * 1024,
        25
      );
      expect(abortedInTab).toBe(true);
      expect(timedOut?.timedOut).toBe(true);
    } finally {
      (globalThis as any).performance = prevPerf;
      (globalThis as any).document = prevDoc;
      (globalThis as any).location = prevLoc;
      globalThis.fetch = prevFetch;
    }

    // Zero new manifest permissions added (no webRequest).
    expect(createRadarManifest('chrome').permissions).toEqual([
      'storage',
      'scripting',
      'alarms',
    ]);
    expect(createRadarManifest('firefox').permissions).toEqual([
      'storage',
      'scripting',
      'alarms',
    ]);
  });
});

class FakeInput {
  value: string;
  hidden = false;
  disabled = false;
  readOnly = false;
  isConnected = true;
  isContentEditable = false;
  style: Record<string, string> = {};
  events: string[] = [];
  scrolled = false;
  constructor(
    initialValue = '',
    public attrs: Record<string, string> = {}
  ) {
    this.value = initialValue;
  }
  hasAttribute(k: string) {
    return k in this.attrs;
  }
  getAttribute(k: string) {
    return this.attrs[k] ?? null;
  }
  dispatchEvent(ev: Event) {
    this.events.push(ev.type);
    return true;
  }
  scrollIntoView() {
    this.scrolled = true;
  }
  closest() {
    return null;
  }
}

describe('autofill_proposal adapters and pending store', () => {
  it('autofills verified Nafezly form#offer-form fields', () => {
    const prevHtmlEl = (globalThis as any).HTMLElement;
    const prevTextArea = (globalThis as any).HTMLTextAreaElement;
    const prevInput = (globalThis as any).HTMLInputElement;
    (globalThis as any).HTMLElement = FakeInput;
    (globalThis as any).HTMLTextAreaElement = FakeInput;
    (globalThis as any).HTMLInputElement = FakeInput;
    try {
      const descField = new FakeInput('');
      const costField = new FakeInput('');
      const periodField = new FakeInput('');
      const fakeDoc = {
        location: {
          hostname: 'nafezly.com',
          href: 'https://nafezly.com/project/60652',
        },
        querySelector: () => null,
        querySelectorAll(sel: string) {
          if (sel === '#offer_description') return [descField];
          if (sel === '#cost') return [costField];
          if (sel === '#period') return [periodField];
          return [];
        },
        body: { textContent: '' },
      } as unknown as Document;

      const applied = runAutofillInDocument(
        {
          id: 'auto-nafezly',
          payload: {
            platform: 'nafezly',
            project_url: 'https://nafezly.com/project/60652',
            body: 'Nafezly offer details',
            bid_usd: 120,
            delivery_days: 4,
            force_overwrite: false,
          },
        },
        fakeDoc
      );
      expect(applied.status).toBe('applied');
      expect(descField.value).toBe('Nafezly offer details');
      expect(costField.value).toBe('120');
      expect(periodField.value).toBe('4');
      expect(descField.events).toEqual(['input', 'change']);
    } finally {
      (globalThis as any).HTMLElement = prevHtmlEl;
      (globalThis as any).HTMLTextAreaElement = prevTextArea;
      (globalThis as any).HTMLInputElement = prevInput;
    }
  });

  it('autofills verified Kafiil form fields including select[name="duration"]', () => {
    class FakeSelect extends FakeInput {
      options: Array<{ value: string }>;
      constructor(values: string[], initialValue = '') {
        super(initialValue);
        this.options = values.map((value) => ({ value }));
      }
    }

    const prevHtmlEl = (globalThis as any).HTMLElement;
    const prevTextArea = (globalThis as any).HTMLTextAreaElement;
    const prevInput = (globalThis as any).HTMLInputElement;
    const prevSelect = (globalThis as any).HTMLSelectElement;
    (globalThis as any).HTMLElement = FakeInput;
    (globalThis as any).HTMLTextAreaElement = FakeInput;
    (globalThis as any).HTMLInputElement = FakeInput;
    (globalThis as any).HTMLSelectElement = FakeSelect;
    try {
      const descField = new FakeInput('');
      const priceField = new FakeInput('');
      const durationField = new FakeSelect(['', '1', '5', '10'], '');
      const fakeDoc = {
        location: {
          hostname: 'kafiil.com',
          href: 'https://kafiil.com/project/26974',
        },
        querySelector: () => null,
        querySelectorAll(sel: string) {
          if (sel === 'form[action*="/projectBid"] textarea[name="description"]') {
            return [descField];
          }
          if (sel === 'form[action*="/projectBid"] input[name="price"]') {
            return [priceField];
          }
          if (sel === 'form[action*="/projectBid"] select[name="duration"]') {
            return [durationField];
          }
          return [];
        },
        body: { textContent: '' },
      } as unknown as Document;

      const applied = runAutofillInDocument(
        {
          id: 'auto-kafiil',
          payload: {
            platform: 'kafiil',
            project_url: 'https://kafiil.com/project/26974',
            body: 'Proposal details',
            bid_usd: 150,
            delivery_days: 5,
            force_overwrite: false,
          },
        },
        fakeDoc
      );
      expect(applied.status).toBe('applied');
      expect(descField.value).toBe('Proposal details');
      expect(priceField.value).toBe('150');
      expect(durationField.value).toBe('5');
      expect(durationField.events).toEqual(['input', 'change']);

      // Out-of-range duration clamps to the select's valid numeric range (e.g. Kafiil 1..90).
      const clampedHigh = runAutofillInDocument(
        {
          id: 'auto-kafiil-high-days',
          payload: {
            platform: 'kafiil',
            project_url: 'https://kafiil.com/project/26974',
            body: 'Proposal details',
            bid_usd: 150,
            delivery_days: 120,
            force_overwrite: true,
          },
        },
        fakeDoc
      );
      expect(clampedHigh.status).toBe('applied');
      expect(durationField.value).toBe('10');

      const clampedLow = runAutofillInDocument(
        {
          id: 'auto-kafiil-low-days',
          payload: {
            platform: 'kafiil',
            project_url: 'https://kafiil.com/project/26974',
            body: 'Proposal details',
            bid_usd: 150,
            delivery_days: 0,
            force_overwrite: true,
          },
        },
        fakeDoc
      );
      expect(clampedLow.status).toBe('applied');
      expect(durationField.value).toBe('1');

      // Select with no integer options safely leaves duration untouched and reports missing.
      const nonNumericSelect = new FakeSelect(['', 'week', 'month'], '');
      const nonNumericDoc = {
        location: {
          hostname: 'kafiil.com',
          href: 'https://kafiil.com/project/26974',
        },
        querySelector: () => null,
        querySelectorAll(sel: string) {
          if (sel === 'form[action*="/projectBid"] textarea[name="description"]') {
            return [descField];
          }
          if (sel === 'form[action*="/projectBid"] input[name="price"]') {
            return [priceField];
          }
          if (sel === 'form[action*="/projectBid"] select[name="duration"]') {
            return [nonNumericSelect];
          }
          return [];
        },
        body: { textContent: '' },
      } as unknown as Document;
      const partial = runAutofillInDocument(
        {
          id: 'auto-kafiil-non-numeric-select',
          payload: {
            platform: 'kafiil',
            project_url: 'https://kafiil.com/project/26974',
            body: 'Proposal details',
            bid_usd: 150,
            delivery_days: 5,
            force_overwrite: true,
          },
        },
        nonNumericDoc
      );
      expect(partial.status).toBe('partial');
      expect(partial.fields).toEqual([
        { field: 'body', outcome: 'filled' },
        { field: 'bid_usd', outcome: 'filled' },
        { field: 'delivery_days', outcome: 'missing' },
      ]);
      expect(nonNumericSelect.value).toBe('');
    } finally {
      (globalThis as any).HTMLElement = prevHtmlEl;
      (globalThis as any).HTMLTextAreaElement = prevTextArea;
      (globalThis as any).HTMLInputElement = prevInput;
      (globalThis as any).HTMLSelectElement = prevSelect;
    }
  });

  it('clamps bid_usd and delivery_days to live DOM min/max attributes and skips invalid ranges', () => {
    const prevHtmlEl = (globalThis as any).HTMLElement;
    const prevTextArea = (globalThis as any).HTMLTextAreaElement;
    const prevInput = (globalThis as any).HTMLInputElement;
    (globalThis as any).HTMLElement = FakeInput;
    (globalThis as any).HTMLTextAreaElement = FakeInput;
    (globalThis as any).HTMLInputElement = FakeInput;
    try {
      // Nafezly live bounds: #cost min=10 max=100, #period min=1 max=90.
      const descField = new FakeInput('');
      const costField = new FakeInput('', { min: '10', max: '100' });
      const periodField = new FakeInput('', { min: '1', max: '90' });
      const nafezlyDoc = {
        location: {
          hostname: 'nafezly.com',
          href: 'https://nafezly.com/project/60655',
        },
        querySelector: () => null,
        querySelectorAll(sel: string) {
          if (sel === '#offer_description') return [descField];
          if (sel === '#cost') return [costField];
          if (sel === '#period') return [periodField];
          return [];
        },
        body: { textContent: '' },
      } as unknown as Document;

      const high = runAutofillInDocument(
        {
          id: 'auto-nafezly-clamp-high',
          payload: {
            platform: 'nafezly',
            project_url: 'https://nafezly.com/project/60655',
            body: 'Proposal',
            bid_usd: 250,
            delivery_days: 95,
            force_overwrite: true,
          },
        },
        nafezlyDoc
      );
      expect(high.status).toBe('applied');
      expect(costField.value).toBe('100');
      expect(periodField.value).toBe('90');

      const low = runAutofillInDocument(
        {
          id: 'auto-nafezly-clamp-low',
          payload: {
            platform: 'nafezly',
            project_url: 'https://nafezly.com/project/60655',
            body: 'Proposal',
            bid_usd: 5,
            delivery_days: 0,
            force_overwrite: true,
          },
        },
        nafezlyDoc
      );
      expect(low.status).toBe('applied');
      expect(costField.value).toBe('10');
      expect(periodField.value).toBe('1');

      // Mostaql data-min="25" with no max.
      const mBody = new FakeInput('');
      const mCost = new FakeInput('', { 'data-min': '25' });
      const mDays = new FakeInput('', { min: '1' });
      const mostaqlDoc = {
        location: {
          hostname: 'mostaql.com',
          href: 'https://mostaql.com/project/1300847',
        },
        querySelector: () => null,
        querySelectorAll(sel: string) {
          if (sel === '#bid__details') return [mBody];
          if (sel === '#bid__cost') return [mCost];
          if (sel === '#bid__period') return [mDays];
          return [];
        },
        body: { textContent: '' },
      } as unknown as Document;

      const mostaqlRes = runAutofillInDocument(
        {
          id: 'auto-mostaql-min',
          payload: {
            platform: 'mostaql',
            project_url: 'https://mostaql.com/project/1300847',
            body: 'Proposal',
            bid_usd: 15,
            delivery_days: 0,
            force_overwrite: true,
          },
        },
        mostaqlDoc
      );
      expect(mostaqlRes.status).toBe('applied');
      expect(mCost.value).toBe('25');
      expect(mDays.value).toBe('1');

      // Invalid DOM range (min > max) skips filling instead of writing invalid values.
      const badCost = new FakeInput('', { min: '200', max: '100' });
      const badDays = new FakeInput('', { min: '30', max: '10' });
      const badDoc = {
        location: {
          hostname: 'nafezly.com',
          href: 'https://nafezly.com/project/999',
        },
        querySelector: () => null,
        querySelectorAll(sel: string) {
          if (sel === '#offer_description') return [new FakeInput('')];
          if (sel === '#cost') return [badCost];
          if (sel === '#period') return [badDays];
          return [];
        },
        body: { textContent: '' },
      } as unknown as Document;

      const badRes = runAutofillInDocument(
        {
          id: 'auto-invalid-range',
          payload: {
            platform: 'nafezly',
            project_url: 'https://nafezly.com/project/999',
            body: 'Proposal',
            bid_usd: 150,
            delivery_days: 20,
            force_overwrite: true,
          },
        },
        badDoc
      );
      expect(badRes.status).toBe('partial');
      expect(badCost.value).toBe('');
      expect(badDays.value).toBe('');
      expect(badRes.fields).toEqual([
        { field: 'body', outcome: 'filled' },
        { field: 'bid_usd', outcome: 'missing' },
        { field: 'delivery_days', outcome: 'missing' },
      ]);
    } finally {
      (globalThis as any).HTMLElement = prevHtmlEl;
      (globalThis as any).HTMLTextAreaElement = prevTextArea;
      (globalThis as any).HTMLInputElement = prevInput;
    }
  });

  it('respects force_overwrite, dispatches input/change events, and never submits when submit is false', () => {
    const prevHtmlEl = (globalThis as any).HTMLElement;
    const prevTextArea = (globalThis as any).HTMLTextAreaElement;
    const prevInput = (globalThis as any).HTMLInputElement;
    (globalThis as any).HTMLElement = FakeInput;
    (globalThis as any).HTMLTextAreaElement = FakeInput;
    (globalThis as any).HTMLInputElement = FakeInput;
    try {
      const bodyField = new FakeInput('');
      const bidField = new FakeInput('999');
      const daysField = new FakeInput('');
      const fakeDoc = {
        location: {
          hostname: 'mostaql.com',
          href: 'https://mostaql.com/project/123',
        },
        querySelector: () => null,
        querySelectorAll(sel: string) {
          if (sel === '#bid__details') return [bodyField];
          if (sel === '#bid__cost') return [bidField];
          if (sel === '#bid__period') return [daysField];
          return [];
        },
        body: { textContent: '' },
      } as unknown as Document;

      // force_overwrite: false skips non-empty bid field -> partial
      const partial = runAutofillInDocument(
        {
          id: 'auto-1',
          payload: {
            platform: 'mostaql',
            project_url: 'https://mostaql.com/project/123',
            body: 'New proposal text',
            bid_usd: 200,
            delivery_days: 7,
            force_overwrite: false,
          },
        },
        fakeDoc
      );
      expect(partial.status).toBe('partial');
      expect(bodyField.value).toBe('New proposal text');
      expect(bodyField.events).toEqual(['input', 'change']);
      expect(bidField.value).toBe('999');
      expect(daysField.value).toBe('7');
      expect(daysField.events).toEqual(['input', 'change']);
      expect(partial.fields).toEqual([
        { field: 'body', outcome: 'filled' },
        { field: 'bid_usd', outcome: 'skipped_non_empty' },
        { field: 'delivery_days', outcome: 'filled' },
      ]);

      // force_overwrite: true overwrites bid field -> applied
      const applied = runAutofillInDocument(
        {
          id: 'auto-2',
          payload: {
            platform: 'mostaql',
            project_url: 'https://mostaql.com/project/123',
            body: 'Updated proposal text',
            bid_usd: 250,
            delivery_days: 5,
            force_overwrite: true,
          },
        },
        fakeDoc
      );
      expect(applied.status).toBe('applied');
      expect(bidField.value).toBe('250');
    } finally {
      (globalThis as any).HTMLElement = prevHtmlEl;
      (globalThis as any).HTMLTextAreaElement = prevTextArea;
      (globalThis as any).HTMLInputElement = prevInput;
    }
  });

  it('detects login_required, already_bid, form_not_found, and cross-host login redirects', () => {
    const prevHtmlEl = (globalThis as any).HTMLElement;
    (globalThis as any).HTMLElement = FakeInput;
    try {
      expect(
        isKnownLoginRedirectUrl('https://accounts.hsoub.com/login?next=/foo')
      ).toBe(true);
      expect(isKnownLoginRedirectUrl('https://mostaql.com/project/1')).toBe(false);

      const loginDoc = {
        location: {
          hostname: 'mostaql.com',
          href: 'https://accounts.hsoub.com/login',
        },
        querySelector: () => null,
        querySelectorAll: () => [],
        body: { textContent: '' },
      } as unknown as Document;
      expect(
        runAutofillInDocument(
          {
            id: 'a-login',
            payload: {
              platform: 'mostaql',
              project_url: 'https://mostaql.com/project/1',
              body: 'Hi',
              force_overwrite: false,
            },
          },
          loginDoc
        ).status
      ).toBe('login_required');

      const alreadyBidMarker = new FakeInput('');
      const bidDoc = {
        location: {
          hostname: 'mostaql.com',
          href: 'https://mostaql.com/project/1',
        },
        querySelector: (sel: string) =>
          sel === '.already-bid' ? alreadyBidMarker : null,
        querySelectorAll: () => [],
        body: { textContent: '' },
      } as unknown as Document;
      expect(
        runAutofillInDocument(
          {
            id: 'a-bid',
            payload: {
              platform: 'mostaql',
              project_url: 'https://mostaql.com/project/1',
              body: 'Hi',
              force_overwrite: false,
            },
          },
          bidDoc
        ).status
      ).toBe('already_bid');

      const emptyDoc = {
        location: {
          hostname: 'nafezly.com',
          href: 'https://nafezly.com/project/1',
        },
        querySelector: () => null,
        querySelectorAll: () => [],
        body: { textContent: 'Project details' },
      } as unknown as Document;
      expect(
        runAutofillInDocument(
          {
            id: 'a-empty',
            payload: {
              platform: 'nafezly',
              project_url: 'https://nafezly.com/project/1',
              body: 'Hi',
              force_overwrite: false,
            },
          },
          emptyDoc
        ).status
      ).toBe('form_not_found');

      // Logged-out Nafezly project page renders `<a href="/login">` with "تسجيل دخول"
      // (without definite article) and no offer form -> must report login_required, not form_not_found.
      const loginLinkEl = new FakeInput('');
      const nafezlyLoggedOutDoc = {
        location: {
          hostname: 'nafezly.com',
          href: 'https://nafezly.com/project/60736',
        },
        querySelector: (sel: string) =>
          sel.includes('a[href="/login"]') ? loginLinkEl : null,
        querySelectorAll: () => [],
        body: { textContent: 'تفاصيل المشروع تسجيل دخول' },
      } as unknown as Document;
      expect(
        runAutofillInDocument(
          {
            id: 'a-nafezly-logged-out',
            payload: {
              platform: 'nafezly',
              project_url: 'https://nafezly.com/project/60736',
              body: 'Hi',
              force_overwrite: false,
            },
          },
          nafezlyLoggedOutDoc
        ).status
      ).toBe('login_required');

      // Logged-in Nafezly page where user already bid and project mentions "تسجيل دخول"
      // must NOT false-positive as login_required.
      const nafezlyAlreadyBidDoc = {
        location: {
          hostname: 'nafezly.com',
          href: 'https://nafezly.com/project/60737',
        },
        querySelector: (sel: string) =>
          sel === '.offer-submitted' ? alreadyBidMarker : null,
        querySelectorAll: () => [],
        body: { textContent: 'مطلوب نظام تسجيل دخول للتطبيق' },
      } as unknown as Document;
      expect(
        runAutofillInDocument(
          {
            id: 'a-nafezly-already-bid',
            payload: {
              platform: 'nafezly',
              project_url: 'https://nafezly.com/project/60737',
              body: 'Hi',
              force_overwrite: false,
            },
          },
          nafezlyAlreadyBidDoc
        ).status
      ).toBe('already_bid');
    } finally {
      (globalThis as any).HTMLElement = prevHtmlEl;
    }
  });

  it('deduplicates pending drafts by id, enforces 5-min TTL, and retains on login_required', () => {
    const payload = {
      platform: 'mostaql' as const,
      project_url: 'https://mostaql.com/project/42',
      body: 'Draft',
      force_overwrite: false,
    };
    const first = upsertPendingAutofill([], 'req-1', payload, 1_000);
    expect(first.duplicate).toBe(false);
    expect(first.active).toHaveLength(1);
    expect(first.entry.expiresAt).toBe(1_000 + AUTOFILL_TTL_MS);

    const dup = upsertPendingAutofill(first.active, 'req-1', payload, 2_000);
    expect(dup.duplicate).toBe(true);
    expect(dup.active).toHaveLength(1);

    const pruned = pruneExpiredAutofill(first.active, 1_000 + AUTOFILL_TTL_MS);
    expect(pruned.active).toHaveLength(0);
    expect(pruned.expired).toHaveLength(1);

    expect(shouldClearPendingAutofill('applied')).toBe(true);
    expect(shouldClearPendingAutofill('already_bid')).toBe(true);
    expect(shouldClearPendingAutofill('login_required')).toBe(false);
    expect(shouldClearPendingAutofill('form_not_found')).toBe(false);
    expect(shouldClearPendingAutofill('permission_required')).toBe(false);

    expect(
      isSameProjectPage(
        'https://mostaql.com/project/42/?ref=notif',
        'https://mostaql.com/project/42'
      )
    ).toBe(true);
    expect(
      isSameProjectPage(
        'https://mostaql.com/project/99',
        'https://mostaql.com/project/42'
      )
    ).toBe(false);
  });

  it('deduplicates concurrent waitForTabComplete and tabs.onUpdated autofill dispatch until sendAutofillResult clears storage', async () => {
    const prevHtmlEl = (globalThis as any).HTMLElement;
    const prevTextArea = (globalThis as any).HTMLTextAreaElement;
    const prevInput = (globalThis as any).HTMLInputElement;
    (globalThis as any).HTMLElement = FakeInput;
    (globalThis as any).HTMLTextAreaElement = FakeInput;
    (globalThis as any).HTMLInputElement = FakeInput;

    try {
      const bodyField = new FakeInput('');
      const bidField = new FakeInput('');
      const daysField = new FakeInput('');
      const fakeDoc = {
        location: {
          hostname: 'mostaql.com',
          href: 'https://mostaql.com/project/123',
        },
        querySelector: () => null,
        querySelectorAll(sel: string) {
          if (sel === '#bid__details') return [bodyField];
          if (sel === '#bid__cost') return [bidField];
          if (sel === '#bid__period') return [daysField];
          return [];
        },
        body: { textContent: '' },
      } as unknown as Document;

      const entry: PendingAutofillDraft = {
        id: 'auto-race-1',
        tabId: 5,
        createdAt: 1_000,
        expiresAt: 1_000 + AUTOFILL_TTL_MS,
        payload: {
          platform: 'mostaql',
          project_url: 'https://mostaql.com/project/123',
          body: 'Proposal body',
          bid_usd: 200,
          delivery_days: 5,
          force_overwrite: false,
        },
      };

      let pending: PendingAutofillDraft[] = [entry];
      let injectCalls = 0;
      let sendTaskCalls = 0;
      const sentOutcomes: AutofillTaskOutcome[] = [];
      let releaseBridgeSend!: () => void;
      const bridgeSendGate = new Promise<void>((r) => {
        releaseBridgeSend = r;
      });
      let pendingResultPromise: Promise<void> | null = null;

      const dispatcher = createAutofillDispatcher({
        loadPendingAutofill: async () => [...pending],
        savePendingAutofill: async (items) => {
          pending = [...items];
        },
        pruneAndExpireAutofill: async () => [...pending],
        getTab: async () => ({ url: 'https://mostaql.com/project/123' }),
        hasPermission: async () => true,
        injectScript: async () => {
          injectCalls += 1;
        },
        sendAutofillTask: async (_tabId, task) => {
          sendTaskCalls += 1;
          // Mirror real autofill-bridge: runs synchronously in tab and posts async result message.
          const outcome = runAutofillInDocument(task, fakeDoc);
          pendingResultPromise = dispatcher.sendAutofillResult(outcome);
        },
        sendBridgeResult: async (outcome) => {
          await bridgeSendGate;
          sentOutcomes.push(outcome);
        },
        now: () => 2_000,
      });

      // 1. First invocation (e.g. handleAutofillProposal after waitForTabComplete) dispatches.
      await dispatcher.injectAndDispatchAutofill(entry, 5);
      // Lock MUST STILL be held while async sendAutofillResult has not yet cleared storage.
      expect(dispatcher.isLocked(entry.id)).toBe(true);
      expect(pending).toHaveLength(1);

      // 2. Concurrent second invocation (e.g. tabs.onUpdated) MUST NOT re-run autofill.
      await dispatcher.injectAndDispatchAutofill(entry, 5);
      expect(injectCalls).toBe(1);
      expect(sendTaskCalls).toBe(1);

      // 3. Complete async sendAutofillResult -> clears storage and releases lock.
      releaseBridgeSend();
      await pendingResultPromise;
      expect(dispatcher.isLocked(entry.id)).toBe(false);
      expect(pending).toHaveLength(0);
      expect(sentOutcomes).toHaveLength(1);
      expect(sentOutcomes[0].status).toBe('applied');

      // 4. Even a stale tabs.onUpdated holding the old `entry` object after lock release must not re-run.
      await dispatcher.injectAndDispatchAutofill(entry, 5);
      expect(injectCalls).toBe(1);
      expect(sendTaskCalls).toBe(1);
      expect(sentOutcomes).toHaveLength(1);
    } finally {
      (globalThis as any).HTMLElement = prevHtmlEl;
      (globalThis as any).HTMLTextAreaElement = prevTextArea;
      (globalThis as any).HTMLInputElement = prevInput;
    }
  });

  it('releases autofill lock on login_required, timeout, and tab close so post-login resumption keeps working', async () => {
    vi.useFakeTimers();
    try {
      const entry: PendingAutofillDraft = {
        id: 'auto-resume-1',
        tabId: 11,
        createdAt: 1_000,
        expiresAt: 1_000 + AUTOFILL_TTL_MS,
        payload: {
          platform: 'mostaql',
          project_url: 'https://mostaql.com/project/77',
          body: 'Proposal body',
          force_overwrite: false,
        },
      };

      let pending: PendingAutofillDraft[] = [entry];
      let currentUrl = 'https://accounts.hsoub.com/login?next=/project/77';
      let sendTaskCalls = 0;
      const sentOutcomes: AutofillTaskOutcome[] = [];

      const dispatcher = createAutofillDispatcher({
        loadPendingAutofill: async () => [...pending],
        savePendingAutofill: async (items) => {
          pending = [...items];
        },
        pruneAndExpireAutofill: async () => [...pending],
        getTab: async () => ({ url: currentUrl }),
        hasPermission: async () => true,
        injectScript: async () => {},
        sendAutofillTask: async () => {
          sendTaskCalls += 1;
        },
        sendBridgeResult: async (outcome) => {
          sentOutcomes.push(outcome);
        },
        now: () => 2_000,
        lockTimeoutMs: 500,
      });

      // 1. Cross-host login redirect reports login_required, preserves pending draft, and releases lock.
      await dispatcher.injectAndDispatchAutofill(entry, 11);
      expect(sentOutcomes.map((o) => o.status)).toEqual(['login_required']);
      expect(pending).toHaveLength(1);
      expect(dispatcher.isLocked(entry.id)).toBe(false);

      // 2. Post-login return to project URL dispatches and holds lock until result or tab close.
      currentUrl = 'https://mostaql.com/project/77';
      await dispatcher.injectAndDispatchAutofill(entry, 11);
      expect(sendTaskCalls).toBe(1);
      expect(dispatcher.isLocked(entry.id)).toBe(true);

      // 3. Tab close releases lock immediately.
      dispatcher.onTabRemoved(11);
      expect(dispatcher.isLocked(entry.id)).toBe(false);

      // 4. Next dispatch holds lock, and timeout releases it if content script never responds.
      await dispatcher.injectAndDispatchAutofill(entry, 12);
      expect(sendTaskCalls).toBe(2);
      expect(dispatcher.isLocked(entry.id)).toBe(true);
      vi.advanceTimersByTime(500);
      expect(dispatcher.isLocked(entry.id)).toBe(false);

      // 5. Final dispatch succeeds after timeout release.
      await dispatcher.injectAndDispatchAutofill(entry, 12);
      expect(sendTaskCalls).toBe(3);
      await dispatcher.sendAutofillResult({
        id: entry.id,
        status: 'applied',
        fields: [{ field: 'body', outcome: 'filled' }],
        tabUrl: currentUrl,
      });
      expect(pending).toHaveLength(0);
      expect(dispatcher.isLocked(entry.id)).toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });

  it('enforces step, textarea maxLength, checkValidity(), and atomic rollback across all written fields', () => {
    class ValidatedFakeInput extends FakeInput {
      valid = true;
      validationMessage = '';
      rejectWrites = false;
      checkValidity() {
        return this.valid;
      }
    }
    class ValidatedFakeSelect extends ValidatedFakeInput {
      options: Array<{ value: string; disabled?: boolean }>;
      selectedIndex = 0;
      constructor(
        opts: Array<{ value: string; disabled?: boolean }>,
        initialValue = '',
        initialIndex = 0
      ) {
        super(initialValue);
        this.options = opts;
        this.selectedIndex = initialIndex;
      }
    }

    const prevHtmlEl = (globalThis as any).HTMLElement;
    const prevTextArea = (globalThis as any).HTMLTextAreaElement;
    const prevInput = (globalThis as any).HTMLInputElement;
    const prevSelect = (globalThis as any).HTMLSelectElement;
    (globalThis as any).HTMLElement = ValidatedFakeInput;
    (globalThis as any).HTMLTextAreaElement = ValidatedFakeInput;
    (globalThis as any).HTMLInputElement = ValidatedFakeInput;
    (globalThis as any).HTMLSelectElement = ValidatedFakeSelect;

    try {
      // 1. Step snapping + live formLimits reporting on Nafezly.
      const bodyEl = new ValidatedFakeInput('', { maxlength: '5000' });
      const costEl = new ValidatedFakeInput('', {
        min: '10',
        max: '100',
        step: '5',
      });
      const periodEl = new ValidatedFakeInput('', {
        min: '1',
        max: '90',
        step: '2',
      });
      const nafezlyDoc = {
        location: {
          hostname: 'nafezly.com',
          href: 'https://nafezly.com/project/60803',
        },
        querySelector: () => null,
        querySelectorAll(sel: string) {
          if (sel === '#offer_description') return [bodyEl];
          if (sel === '#cost') return [costEl];
          if (sel === '#period') return [periodEl];
          return [];
        },
        body: { textContent: '' },
      } as unknown as Document;

      const ok = runAutofillInDocument(
        {
          id: 'auto-step-ok',
          payload: {
            platform: 'nafezly',
            project_url: 'https://nafezly.com/project/60803',
            body: 'Short valid proposal',
            bid_usd: 53,
            delivery_days: 6,
            force_overwrite: true,
          },
        },
        nafezlyDoc
      );
      expect(ok.status).toBe('applied');
      expect(costEl.value).toBe('55');
      expect(periodEl.value).toBe('7');
      expect(ok.formLimits).toEqual({
        body_max_length: 5000,
        bid_min: 10,
        bid_max: 100,
        bid_step: 5,
        days_min: 1,
        days_max: 90,
        days_step: 2,
      });

      // 2. Textarea maxLength exceeded fails validation without writing or truncating.
      const strictBody = new ValidatedFakeInput('initial', { maxlength: '10' });
      const strictCost = new ValidatedFakeInput('50', { min: '10', max: '100' });
      const strictDoc = {
        location: {
          hostname: 'nafezly.com',
          href: 'https://nafezly.com/project/60803',
        },
        querySelector: () => null,
        querySelectorAll(sel: string) {
          if (sel === '#offer_description') return [strictBody];
          if (sel === '#cost') return [strictCost];
          return [];
        },
        body: { textContent: '' },
      } as unknown as Document;

      const tooLong = runAutofillInDocument(
        {
          id: 'auto-maxlen-fail',
          payload: {
            platform: 'nafezly',
            project_url: 'https://nafezly.com/project/60803',
            body: 'This proposal text is definitely longer than ten chars',
            bid_usd: 80,
            force_overwrite: true,
          },
        },
        strictDoc
      );
      expect(tooLong.status).toBe('form_not_found');
      expect(tooLong.error).toContain('maxlength (10)');
      expect(strictBody.value).toBe('initial');
      expect(strictCost.value).toBe('50');
      expect(tooLong.formLimits?.body_max_length).toBe(10);

      // 3. checkValidity() failure on a later field rolls back ALL earlier writes atomically.
      const rbBody = new ValidatedFakeInput('orig-body');
      const rbCost = new ValidatedFakeInput('orig-cost', { min: '25' });
      const rbDays = new ValidatedFakeInput('orig-days', { min: '1', max: '90' });
      rbDays.valid = false;
      rbDays.validationMessage = 'Value must match custom constraint';
      const rbDoc = {
        location: {
          hostname: 'mostaql.com',
          href: 'https://mostaql.com/project/1301610',
        },
        querySelector: () => null,
        querySelectorAll(sel: string) {
          if (sel === '#bid__details') return [rbBody];
          if (sel === '#bid__cost') return [rbCost];
          if (sel === '#bid__period') return [rbDays];
          return [];
        },
        body: { textContent: '' },
      } as unknown as Document;

      const rolledBack = runAutofillInDocument(
        {
          id: 'auto-rollback-validity',
          payload: {
            platform: 'mostaql',
            project_url: 'https://mostaql.com/project/1301610',
            body: 'New body written first',
            bid_usd: 150,
            delivery_days: 10,
            force_overwrite: true,
          },
        },
        rbDoc
      );
      expect(rolledBack.status).toBe('form_not_found');
      expect(rolledBack.error).toContain('Value must match custom constraint');
      expect(rbBody.value).toBe('orig-body');
      expect(rbCost.value).toBe('orig-cost');
      expect(rbDays.value).toBe('orig-days');

      // 4. Kafiil <select> reports days_min/days_max/days_step and rolls back selectedIndex on failure.
      const kBody = new ValidatedFakeInput('');
      const kPrice = new ValidatedFakeInput('', { min: '25' });
      const kSelect = new ValidatedFakeSelect(
        [
          { value: '', disabled: true },
          { value: '1' },
          { value: '2' },
          { value: '3' },
        ],
        '',
        0
      );
      kSelect.valid = false;
      const kDoc = {
        location: {
          hostname: 'kafiil.com',
          href: 'https://kafiil.com/project/27022',
        },
        querySelector: () => null,
        querySelectorAll(sel: string) {
          if (sel === 'form[action*="/projectBid"] textarea[name="description"]')
            return [kBody];
          if (sel === 'form[action*="/projectBid"] input[name="price"]')
            return [kPrice];
          if (sel === 'form[action*="/projectBid"] select[name="duration"]')
            return [kSelect];
          return [];
        },
        body: { textContent: '' },
      } as unknown as Document;

      const kFail = runAutofillInDocument(
        {
          id: 'auto-kafiil-rollback',
          payload: {
            platform: 'kafiil',
            project_url: 'https://kafiil.com/project/27022',
            body: 'Kafiil body',
            bid_usd: 100,
            delivery_days: 2,
            force_overwrite: true,
          },
        },
        kDoc
      );
      expect(kFail.status).toBe('form_not_found');
      expect(kBody.value).toBe('');
      expect(kPrice.value).toBe('');
      expect(kSelect.value).toBe('');
      expect(kSelect.selectedIndex).toBe(0);
      expect(kFail.formLimits).toEqual({
        bid_min: 25,
        days_min: 1,
        days_max: 3,
        days_step: 1,
      });
    } finally {
      (globalThis as any).HTMLElement = prevHtmlEl;
      (globalThis as any).HTMLTextAreaElement = prevTextArea;
      (globalThis as any).HTMLInputElement = prevInput;
      (globalThis as any).HTMLSelectElement = prevSelect;
    }
  });

  it('detects live Mostaql recurring-contract forms and skips delivery_days cleanly', () => {
    const prevHtmlEl = (globalThis as any).HTMLElement;
    const prevTextArea = (globalThis as any).HTMLTextAreaElement;
    const prevInput = (globalThis as any).HTMLInputElement;
    (globalThis as any).HTMLElement = FakeInput;
    (globalThis as any).HTMLTextAreaElement = FakeInput;
    (globalThis as any).HTMLInputElement = FakeInput;

    try {
      // Mirrors live Mostaql recurring project 1301615:
      // `<input class="form-control" type="text" id="bid__period" value="شهر" readonly="">`
      const mBody = new FakeInput('');
      const mCost = new FakeInput('', { min: '25', 'data-min': '25' });
      const mPeriodReadonly = new FakeInput('شهر', {
        type: 'text',
        readonly: '',
      });
      mPeriodReadonly.readOnly = true;

      const recurringDoc = {
        location: {
          hostname: 'mostaql.com',
          href: 'https://mostaql.com/project/1301615',
        },
        querySelector(sel: string) {
          if (sel === '#bid__period') return mPeriodReadonly;
          if (sel === 'label[for="bid__period"]')
            return { textContent: 'يتجدد تلقائيا كل' };
          return null;
        },
        querySelectorAll(sel: string) {
          if (sel === '#bid__details') return [mBody];
          if (sel === '#bid__cost') return [mCost];
          if (sel === '#bid__period') return [mPeriodReadonly];
          return [];
        },
        body: { textContent: 'عقد متجدد يتجدد كل شهر' },
      } as unknown as Document;

      const res = runAutofillInDocument(
        {
          id: 'auto-mostaql-recurring',
          payload: {
            platform: 'mostaql',
            project_url: 'https://mostaql.com/project/1301615',
            body: 'Monthly proposal text',
            bid_usd: 250,
            delivery_days: 30,
            force_overwrite: true,
          },
        },
        recurringDoc
      );

      expect(res.status).toBe('applied');
      expect(res.fields).toEqual([
        { field: 'body', outcome: 'filled' },
        { field: 'bid_usd', outcome: 'filled' },
      ]);
      expect(mBody.value).toBe('Monthly proposal text');
      expect(mCost.value).toBe('250');
      expect(mPeriodReadonly.value).toBe('شهر');
      expect(res.formLimits).toEqual({ bid_min: 25 });
    } finally {
      (globalThis as any).HTMLElement = prevHtmlEl;
      (globalThis as any).HTMLTextAreaElement = prevTextArea;
      (globalThis as any).HTMLInputElement = prevInput;
    }
  });
});

describe('guarded auto-submit (#166)', () => {
  class SubmittableButton {
    disabled = false;
    hidden = false;
    isConnected = true;
    style: Record<string, string> = {};
    clicks = 0;
    tagName: string;
    constructor(
      tagName: string,
      public attrs: Record<string, string> = {}
    ) {
      this.tagName = tagName;
    }
    hasAttribute(k: string) {
      return k in this.attrs;
    }
    getAttribute(k: string) {
      return this.attrs[k] ?? null;
    }
    click() {
      this.clicks += 1;
    }
  }

  class TaggedInput extends FakeInput {
    constructor(
      public tagName: string,
      initialValue = '',
      attrs: Record<string, string> = {}
    ) {
      super(initialValue, attrs);
    }
  }

  function makeFormDoc(opts: {
    hostname: string;
    href: string;
    bodyField: FakeInput | null;
    bidField: FakeInput | null;
    daysField: FakeInput | null;
    bodySel: string;
    bidSel: string;
    daysSel: string;
    containerSel: string;
    submitSel: string;
    submitBtn: SubmittableButton | null;
    formValid?: boolean;
    formCaptcha?: unknown;
    pageCaptchas?: unknown[];
    bodyText?: string;
    isRecurring?: boolean;
  }): Document {
    const container = Object.assign(Object.create((globalThis as any).HTMLElement.prototype), {
      hidden: false,
      isConnected: true,
      style: {},
      hasAttribute: () => false,
      getAttribute: () => null,
      checkValidity: () => opts.formValid ?? true,
      querySelector: (sel: string) =>
        sel.includes('captcha') || sel.includes('turnstile')
          ? (opts.formCaptcha ?? null)
          : null,
      querySelectorAll: (sel: string) =>
        sel === opts.submitSel && opts.submitBtn ? [opts.submitBtn] : [],
    });
    return {
      location: { hostname: opts.hostname, href: opts.href },
      querySelector: (sel: string) => {
        if (opts.isRecurring && sel === '#bid__period') return opts.daysField;
        if (opts.isRecurring && sel === 'label[for="bid__period"]') {
          return { textContent: 'يتجدد تلقائيا كل' };
        }
        return null;
      },
      querySelectorAll: (sel: string) => {
        if (sel === opts.bodySel) return opts.bodyField ? [opts.bodyField] : [];
        if (sel === opts.bidSel) return opts.bidField ? [opts.bidField] : [];
        if (sel === opts.daysSel) return opts.daysField ? [opts.daysField] : [];
        if (sel === opts.containerSel) return [container];
        if (sel.includes('challenges.cloudflare.com')) {
          return opts.pageCaptchas ?? [];
        }
        return [];
      },
      body: { textContent: opts.bodyText ?? '' },
    } as unknown as Document;
  }

  it('clicks verified submit buttons for Mostaql (ignoring hidden Stripe iframe), Nafezly (with keyup on #cost), and Kafiil; never submits when submit=false', () => {
    const prevHtmlEl = (globalThis as any).HTMLElement;
    const prevTextArea = (globalThis as any).HTMLTextAreaElement;
    const prevInput = (globalThis as any).HTMLInputElement;
    (globalThis as any).HTMLElement = Object;
    (globalThis as any).HTMLTextAreaElement = TaggedInput;
    (globalThis as any).HTMLInputElement = TaggedInput;
    // Allow FakeInput and SubmittableButton to satisfy `instanceof HTMLElement`.
    (globalThis as any).HTMLElement = class {};
    Object.setPrototypeOf(FakeInput.prototype, (globalThis as any).HTMLElement.prototype);
    Object.setPrototypeOf(
      SubmittableButton.prototype,
      (globalThis as any).HTMLElement.prototype
    );

    try {
      // 1. Mostaql: hidden 1x1 js.stripe.com iframe outside form container must NOT block auto-submit.
      const mBody = new TaggedInput('TEXTAREA', '');
      const mBid = new TaggedInput('INPUT', '', { min: '25' });
      const mDays = new TaggedInput('INPUT', '', { min: '1' });
      const mBtn = new SubmittableButton('BUTTON', { type: 'submit', id: 'bid__submit' });
      const hiddenStripe = {
        tagName: 'IFRAME',
        hidden: false,
        isConnected: true,
        style: { visibility: 'hidden', pointerEvents: 'none' },
        getAttribute: (k: string) =>
          k === 'src'
            ? 'https://js.stripe.com/v3/hcaptcha-invisible-abc.html'
            : k === 'style'
              ? 'visibility: hidden; width: 1px; height: 1px; pointer-events: none;'
              : null,
        getBoundingClientRect: () => ({ width: 1, height: 1 }),
      };
      const mDoc = makeFormDoc({
        hostname: 'mostaql.com',
        href: 'https://mostaql.com/project/1301637',
        bodyField: mBody,
        bidField: mBid,
        daysField: mDays,
        bodySel: '#bid__details',
        bidSel: '#bid__cost',
        daysSel: '#bid__period',
        containerSel: 'form#project__bid',
        submitSel: 'button#bid__submit[type="submit"]',
        submitBtn: mBtn,
        pageCaptchas: [hiddenStripe],
      });

      const noSubmit = runAutofillInDocument(
        {
          id: 'ms-no-submit',
          payload: {
            platform: 'mostaql',
            project_url: 'https://mostaql.com/project/1301637',
            body: 'Proposal text',
            bid_usd: 150,
            delivery_days: 5,
            force_overwrite: true,
            submit: false,
          },
        },
        mDoc
      );
      expect(noSubmit.status).toBe('applied');
      expect(mBtn.clicks).toBe(0);

      const mSubmitted = runAutofillInDocument(
        {
          id: 'ms-submit',
          payload: {
            platform: 'mostaql',
            project_url: 'https://mostaql.com/project/1301637',
            body: 'Proposal text',
            bid_usd: 150,
            delivery_days: 5,
            force_overwrite: true,
            submit: true,
          },
        },
        mDoc
      );
      expect(mSubmitted.status).toBe('submitted');
      expect(mBtn.clicks).toBe(1);

      // 2. Mostaql recurring contract succeeds without delivery_days.
      const rPeriod = new TaggedInput('INPUT', 'شهر', { type: 'text', readonly: '' });
      rPeriod.readOnly = true;
      const rBtn = new SubmittableButton('BUTTON', { type: 'submit', id: 'bid__submit' });
      const rDoc = makeFormDoc({
        hostname: 'mostaql.com',
        href: 'https://mostaql.com/project/1301615',
        bodyField: new TaggedInput('TEXTAREA', ''),
        bidField: new TaggedInput('INPUT', '', { min: '25' }),
        daysField: rPeriod,
        bodySel: '#bid__details',
        bidSel: '#bid__cost',
        daysSel: '#bid__period',
        containerSel: 'form#project__bid',
        submitSel: 'button#bid__submit[type="submit"]',
        submitBtn: rBtn,
        isRecurring: true,
      });
      expect(
        runAutofillInDocument(
          {
            id: 'ms-rec-submit',
            payload: {
              platform: 'mostaql',
              project_url: 'https://mostaql.com/project/1301615',
              body: 'Monthly proposal',
              bid_usd: 300,
              force_overwrite: true,
              submit: true,
            },
          },
          rDoc
        ).status
      ).toBe('submitted');
      expect(rBtn.clicks).toBe(1);

      // 3. Nafezly clicks #make-offer and dispatches keyup on #cost (not on textarea).
      const nBody = new TaggedInput('TEXTAREA', '');
      const nCost = new TaggedInput('INPUT', '', {
        min: '10',
        max: '100',
        onkeyup: "$('#gain_value').val(...)",
      });
      const nDays = new TaggedInput('INPUT', '', { min: '1', max: '90' });
      const nBtn = new SubmittableButton('BUTTON', { id: 'make-offer' });
      const nDoc = makeFormDoc({
        hostname: 'nafezly.com',
        href: 'https://nafezly.com/project/60814',
        bodyField: nBody,
        bidField: nCost,
        daysField: nDays,
        bodySel: '#offer_description',
        bidSel: '#cost',
        daysSel: '#period',
        containerSel: 'form#offer-form',
        submitSel: 'button#make-offer',
        submitBtn: nBtn,
      });
      const nRes = runAutofillInDocument(
        {
          id: 'nf-submit',
          payload: {
            platform: 'nafezly',
            project_url: 'https://nafezly.com/project/60814',
            body: 'Nafezly proposal',
            bid_usd: 60,
            delivery_days: 4,
            force_overwrite: true,
            submit: true,
          },
        },
        nDoc
      );
      expect(nRes.status).toBe('submitted');
      expect(nBtn.clicks).toBe(1);
      expect(nBody.events).toEqual(['input', 'change']);
      expect(nCost.events).toEqual(['input', 'change', 'keyup']);

      // 4. Kafiil clicks input[type="submit"].
      const kBtn = new SubmittableButton('INPUT', { type: 'submit' });
      const kDoc = makeFormDoc({
        hostname: 'kafiil.com',
        href: 'https://kafiil.com/project/27022',
        bodyField: new TaggedInput('TEXTAREA', ''),
        bidField: new TaggedInput('INPUT', '', { min: '25' }),
        daysField: new TaggedInput('INPUT', '', { min: '1' }),
        bodySel: 'form[action*="/projectBid"] textarea[name="description"]',
        bidSel: 'form[action*="/projectBid"] input[name="price"]',
        daysSel: 'form[action*="/projectBid"] select[name="duration"]',
        containerSel: 'form[action*="/projectBid"]',
        submitSel: 'input[type="submit"]',
        submitBtn: kBtn,
      });
      expect(
        runAutofillInDocument(
          {
            id: 'kf-submit',
            payload: {
              platform: 'kafiil',
              project_url: 'https://kafiil.com/project/27022',
              body: 'Kafiil proposal',
              bid_usd: 80,
              delivery_days: 3,
              force_overwrite: true,
              submit: true,
            },
          },
          kDoc
        ).status
      ).toBe('submitted');
      expect(kBtn.clicks).toBe(1);
    } finally {
      Object.setPrototypeOf(FakeInput.prototype, Object.prototype);
      (globalThis as any).HTMLElement = prevHtmlEl;
      (globalThis as any).HTMLTextAreaElement = prevTextArea;
      (globalThis as any).HTMLInputElement = prevInput;
    }
  });

  it('blocks auto-submit fail-closed on CAPTCHA, Khamsat, skipped/missing fields, invalid form, and missing/disabled button', () => {
    const prevHtmlEl = (globalThis as any).HTMLElement;
    const prevTextArea = (globalThis as any).HTMLTextAreaElement;
    const prevInput = (globalThis as any).HTMLInputElement;
    (globalThis as any).HTMLElement = class {};
    (globalThis as any).HTMLTextAreaElement = TaggedInput;
    (globalThis as any).HTMLInputElement = TaggedInput;
    Object.setPrototypeOf(FakeInput.prototype, (globalThis as any).HTMLElement.prototype);
    Object.setPrototypeOf(
      SubmittableButton.prototype,
      (globalThis as any).HTMLElement.prototype
    );

    try {
      // Khamsat submit selectors remain strictly unverified (#48).
      const khamsat = getMarketplacePlatformAdapter('khamsat');
      expect(khamsat.submitSelectorsVerified).toBe(false);
      expect(khamsat.submitSelectors).toEqual([]);
      expect(khamsat.findSubmitButton({} as Document, {} as HTMLElement)).toBeNull();

      const cases: Array<{
        name: string;
        docOpts?: Partial<Parameters<typeof makeFormDoc>[0]>;
        bidField?: FakeInput | null;
        daysField?: FakeInput | null;
        bid_usd?: number;
        delivery_days?: number;
        force_overwrite?: boolean;
        expected: string;
      }> = [
        {
          name: 'form-level captcha input',
          docOpts: { formCaptcha: { tagName: 'INPUT', name: 'cf-turnstile-response' } },
          expected: 'captcha_detected',
        },
        {
          name: 'visible page challenge iframe',
          docOpts: {
            pageCaptchas: [
              Object.assign(
                Object.create((globalThis as any).HTMLElement.prototype),
                {
                  tagName: 'IFRAME',
                  hidden: false,
                  isConnected: true,
                  style: {},
                  hasAttribute: () => false,
                  getAttribute: (k: string) =>
                    k === 'src'
                      ? 'https://challenges.cloudflare.com/cdn-cgi/turnstile'
                      : null,
                }
              ),
            ],
          },
          expected: 'captcha_detected',
        },
        {
          name: 'skipped non-empty bid',
          bidField: new TaggedInput('INPUT', '999', { min: '25' }),
          force_overwrite: false,
          expected: 'field_skipped_non_empty',
        },
        {
          name: 'missing bid field',
          bid_usd: undefined,
          expected: 'missing_required_field',
        },
        {
          name: 'missing delivery_days on non-recurring form',
          delivery_days: undefined,
          expected: 'missing_required_field',
        },
        {
          name: 'form checkValidity failure',
          docOpts: { formValid: false },
          expected: 'form_validation_failed',
        },
        {
          name: 'missing submit button',
          docOpts: { submitBtn: null },
          expected: 'submit_button_not_found',
        },
        {
          name: 'disabled submit button',
          docOpts: {
            submitBtn: new SubmittableButton('BUTTON', {
              type: 'submit',
              id: 'bid__submit',
              disabled: '',
            }),
          },
          expected: 'submit_button_disabled',
        },
      ];

      for (const tc of cases) {
        const btn =
          tc.docOpts && 'submitBtn' in tc.docOpts
            ? (tc.docOpts.submitBtn ?? null)
            : new SubmittableButton('BUTTON', { type: 'submit', id: 'bid__submit' });
        const body = new TaggedInput('TEXTAREA', '');
        const bid =
          tc.bidField !== undefined
            ? tc.bidField
            : new TaggedInput('INPUT', '', { min: '25' });
        const days =
          tc.daysField !== undefined
            ? tc.daysField
            : new TaggedInput('INPUT', '', { min: '1' });
        const doc = makeFormDoc({
          hostname: 'mostaql.com',
          href: 'https://mostaql.com/project/1301637',
          bodyField: body,
          bidField: bid,
          daysField: days,
          bodySel: '#bid__details',
          bidSel: '#bid__cost',
          daysSel: '#bid__period',
          containerSel: 'form#project__bid',
          submitSel: 'button#bid__submit[type="submit"]',
          ...tc.docOpts,
          submitBtn: btn,
        });
        const res = runAutofillInDocument(
          {
            id: `block-${tc.name}`,
            payload: {
              platform: 'mostaql',
              project_url: 'https://mostaql.com/project/1301637',
              body: 'Blocked proposal text',
              ...(tc.bid_usd === undefined && 'bid_usd' in tc
                ? {}
                : { bid_usd: tc.bid_usd ?? 150 }),
              ...(tc.delivery_days === undefined && 'delivery_days' in tc
                ? {}
                : { delivery_days: tc.delivery_days ?? 5 }),
              force_overwrite: tc.force_overwrite ?? true,
              submit: true,
            },
          },
          doc
        );
        expect(res.status, tc.name).toBe('submit_blocked');
        expect(res.submitBlockReason, tc.name).toBe(tc.expected);
        expect(body.value, `${tc.name} leaves body prefilled`).toBe('Blocked proposal text');
        if (btn) expect(btn.clicks, `${tc.name} never clicks`).toBe(0);
      }
    } finally {
      Object.setPrototypeOf(FakeInput.prototype, Object.prototype);
      (globalThis as any).HTMLElement = prevHtmlEl;
      (globalThis as any).HTMLTextAreaElement = prevTextArea;
      (globalThis as any).HTMLInputElement = prevInput;
    }
  });

  it('always clears submit=true pending entries, consumes before dispatch, dedupes sendResponse, and swallows post-send navigation errors', async () => {
    for (const status of [
      'applied',
      'partial',
      'submitted',
      'submit_blocked',
      'login_required',
      'form_not_found',
      'permission_required',
      'expired',
    ] as const) {
      expect(shouldClearPendingAutofill(status, true), status).toBe(true);
    }

    // Consume-before-dispatch + dedupe sendResponse vs runtime.onMessage.
    const entry: PendingAutofillDraft = {
      id: 'sub-once-1',
      tabId: 7,
      createdAt: 1_000,
      expiresAt: 1_000 + AUTOFILL_TTL_MS,
      payload: {
        platform: 'mostaql',
        project_url: 'https://mostaql.com/project/1301637',
        body: 'Auto submit body',
        bid_usd: 150,
        delivery_days: 5,
        force_overwrite: true,
        submit: true,
      },
    };
    let pending: PendingAutofillDraft[] = [entry];
    let pendingLenAtDispatch = -1;
    const sentOutcomes: AutofillTaskOutcome[] = [];
    const dispatcher = createAutofillDispatcher({
      loadPendingAutofill: async () => [...pending],
      savePendingAutofill: async (items) => {
        pending = [...items];
      },
      pruneAndExpireAutofill: async () => [...pending],
      getTab: async () => ({ url: entry.payload.project_url }),
      hasPermission: async () => true,
      injectScript: async () => {},
      sendAutofillTask: async () => {
        pendingLenAtDispatch = pending.length;
        return {
          id: entry.id,
          status: 'submitted',
          fields: [{ field: 'body', outcome: 'filled' }],
          tabUrl: entry.payload.project_url,
        };
      },
      sendBridgeResult: async (outcome) => {
        sentOutcomes.push(outcome);
      },
      now: () => 2_000,
    });

    await dispatcher.injectAndDispatchAutofill(entry, 7);
    expect(pendingLenAtDispatch).toBe(0);
    expect(pending).toHaveLength(0);
    expect(sentOutcomes).toHaveLength(1);
    expect(sentOutcomes[0].status).toBe('submitted');

    // Duplicate runtime.onMessage outcome for the same ID is dropped.
    await dispatcher.sendAutofillResult(
      {
        id: entry.id,
        status: 'submitted',
        fields: [{ field: 'body', outcome: 'filled' }],
        tabUrl: entry.payload.project_url,
      },
      true
    );
    expect(sentOutcomes).toHaveLength(1);

    // Post-send port-closed error (from synchronous POST navigation) is swallowed without bogus retry/failure.
    const entryNav: PendingAutofillDraft = { ...entry, id: 'sub-nav-2' };
    let pendingNav: PendingAutofillDraft[] = [entryNav];
    const navOutcomes: AutofillTaskOutcome[] = [];
    const navDispatcher = createAutofillDispatcher({
      loadPendingAutofill: async () => [...pendingNav],
      savePendingAutofill: async (items) => {
        pendingNav = [...items];
      },
      pruneAndExpireAutofill: async () => [...pendingNav],
      getTab: async () => ({ url: entryNav.payload.project_url }),
      hasPermission: async () => true,
      injectScript: async () => {},
      sendAutofillTask: async () => {
        throw new Error('The message port closed before a response was received.');
      },
      sendBridgeResult: async (outcome) => {
        navOutcomes.push(outcome);
      },
      now: () => 2_000,
    });
    await expect(
      navDispatcher.injectAndDispatchAutofill(entryNav, 8)
    ).resolves.toBeUndefined();
    expect(pendingNav).toHaveLength(0);
    expect(navOutcomes).toHaveLength(0);
  });
});

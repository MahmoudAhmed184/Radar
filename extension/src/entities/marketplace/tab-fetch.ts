import type { MarketplacePlatform } from '../../bridge/protocol';
import {
  detectChallengeResponse,
  parseRetryAfterMs,
  type TabFetchFallbackResult,
} from './auth-fetch';
import { MARKETPLACE_HOSTS, isKnownLoginRedirectUrl } from './hosts';

export interface InjectedTabFetchPayload {
  status: number;
  finalUrl: string;
  contentType: string;
  body: string;
  retryAfter?: string;
  challengeHeader?: boolean;
  timedOut?: boolean;
}

export interface BrowserTabInfo {
  id?: number;
  url?: string;
  pendingUrl?: string;
  status?: string;
}

export interface TabFetcherDeps {
  queryTabs: () => Promise<BrowserTabInfo[]>;
  createTab: (opts: { url: string; active: boolean }) => Promise<BrowserTabInfo>;
  getTab: (tabId: number) => Promise<BrowserTabInfo>;
  removeTab: (tabId: number) => Promise<void>;
  waitForTabComplete: (
    tabId: number,
    timeoutMs: number,
    expectedHost?: string,
    signal?: AbortSignal
  ) => Promise<void>;
  executeScript: <Args extends unknown[], Result>(opts: {
    tabId: number;
    func: (...args: Args) => Promise<Result> | Result;
    args: Args;
  }) => Promise<Result | undefined>;
  now?: () => number;
}

const MAX_EXISTING_TAB_WAIT_MS = 8_000;
const MAX_TEMP_TAB_WAIT_MS = 12_000;

export function urlHostMatches(
  rawUrl: string | undefined,
  expectedHost: string
): boolean {
  if (!rawUrl) return false;
  try {
    return new URL(rawUrl).hostname.toLowerCase() === expectedHost.toLowerCase();
  } catch {
    return false;
  }
}

/**
 * Self-contained page function injected into an existing same-origin tab via
 * `browser.scripting.executeScript`. Must NOT reference outer module symbols.
 */
export async function executeExistingTabFetch(
  fetchUrl: string,
  byteLimit: number,
  fetchTimeoutMs: number
): Promise<InjectedTabFetchPayload | null> {
  if (!Number.isFinite(fetchTimeoutMs) || fetchTimeoutMs <= 0) {
    return {
      status: 0,
      finalUrl: fetchUrl,
      contentType: '',
      body: '',
      timedOut: true,
    };
  }

  const controller = new AbortController();
  let timedOut = false;
  const timer = setTimeout(() => {
    timedOut = true;
    controller.abort();
  }, fetchTimeoutMs);

  try {
    const resp = await fetch(fetchUrl, {
      method: 'GET',
      credentials: 'include',
      redirect: 'manual',
      signal: controller.signal,
    });

    if (resp.type === 'opaqueredirect' || resp.status === 0) {
      return {
        status: 0,
        finalUrl: resp.url || fetchUrl,
        contentType: '',
        body: '',
      };
    }

    const retryAfter = resp.headers.get('retry-after') || undefined;
    const contentType = resp.headers.get('content-type') || 'text/html';
    const challengeHeader = Boolean(
      resp.headers.get('x-amzn-waf-action') ||
        resp.headers.get('cf-mitigated') ||
        resp.headers.get('cf-chl-bypass')
    );

    const contentLengthHeader = resp.headers.get('content-length');
    if (contentLengthHeader) {
      const declared = Number.parseInt(contentLengthHeader, 10);
      if (Number.isFinite(declared) && declared > byteLimit) {
        try {
          await resp.body?.cancel();
        } catch {
          // Ignore cancel errors.
        }
        return {
          status: resp.status,
          finalUrl: resp.url || fetchUrl,
          contentType,
          body: 'x'.repeat(byteLimit + 1),
          retryAfter,
          challengeHeader,
        };
      }
    }

    const body = await resp.text();
    const encodedLen = new TextEncoder().encode(body).byteLength;
    return {
      status: resp.status,
      finalUrl: resp.url || fetchUrl,
      contentType,
      body: encodedLen > byteLimit ? body.slice(0, byteLimit + 1024) : body,
      retryAfter,
      challengeHeader,
    };
  } catch (err) {
    if (timedOut || (err instanceof Error && err.name === 'AbortError')) {
      return {
        status: 0,
        finalUrl: fetchUrl,
        contentType: '',
        body: '',
        timedOut: true,
      };
    }
    throw err;
  } finally {
    clearTimeout(timer);
  }
}

/**
 * Self-contained page function injected into a temporary navigation tab via
 * `browser.scripting.executeScript`. Reads the real navigation HTTP status from
 * `PerformanceNavigationTiming.responseStatus` (Chrome 109+ / Firefox 129+, zero
 * extra manifest permissions) and falls back to a bounded in-tab `fetch` only
 * when `responseStatus` is `0` or unavailable. Must NOT reference outer symbols.
 */
export async function executeTempTabNavigationRead(
  fetchUrl: string,
  byteLimit: number,
  fetchTimeoutMs: number
): Promise<InjectedTabFetchPayload | null> {
  const navEntries =
    typeof performance !== 'undefined' &&
    typeof performance.getEntriesByType === 'function'
      ? performance.getEntriesByType('navigation')
      : [];
  const navEntry = navEntries[0] as
    | (PerformanceNavigationTiming & { responseStatus?: number })
    | undefined;
  const navStatus =
    typeof navEntry?.responseStatus === 'number' &&
    Number.isFinite(navEntry.responseStatus) &&
    navEntry.responseStatus > 0
      ? navEntry.responseStatus
      : 0;
  const html = document.documentElement?.outerHTML ?? '';
  const currentUrl =
    (typeof location !== 'undefined' && location.href) || fetchUrl;

  if (navStatus > 0) {
    if (navStatus >= 200 && navStatus < 300 && !html) {
      return null;
    }
    return {
      status: navStatus,
      finalUrl: currentUrl,
      contentType:
        (typeof document !== 'undefined' && document.contentType) || 'text/html',
      body: html,
    };
  }

  if (!Number.isFinite(fetchTimeoutMs) || fetchTimeoutMs <= 0) {
    return {
      status: 0,
      finalUrl: currentUrl,
      contentType: '',
      body: '',
      timedOut: true,
    };
  }

  const controller = new AbortController();
  let timedOut = false;
  const timer = setTimeout(() => {
    timedOut = true;
    controller.abort();
  }, fetchTimeoutMs);

  try {
    const resp = await fetch(currentUrl, {
      method: 'GET',
      credentials: 'include',
      redirect: 'manual',
      signal: controller.signal,
    });

    if (resp.type === 'opaqueredirect' || resp.status === 0) {
      return {
        status: 0,
        finalUrl: resp.url || currentUrl,
        contentType: '',
        body: '',
      };
    }

    const retryAfter = resp.headers.get('retry-after') || undefined;
    const contentType = resp.headers.get('content-type') || 'text/html';
    const contentLengthHeader = resp.headers.get('content-length');
    if (contentLengthHeader) {
      const declared = Number.parseInt(contentLengthHeader, 10);
      if (Number.isFinite(declared) && declared > byteLimit) {
        try {
          await resp.body?.cancel();
        } catch {
          // Ignore cancel errors.
        }
        return {
          status: resp.status,
          finalUrl: resp.url || currentUrl,
          contentType,
          body: 'x'.repeat(byteLimit + 1),
          retryAfter,
        };
      }
    }

    const body = await resp.text();
    const encodedLen = new TextEncoder().encode(body).byteLength;
    return {
      status: resp.status,
      finalUrl: resp.url || currentUrl,
      contentType,
      body: encodedLen > byteLimit ? body.slice(0, byteLimit + 1024) : body,
      retryAfter,
    };
  } catch (err) {
    if (timedOut || (err instanceof Error && err.name === 'AbortError')) {
      return {
        status: 0,
        finalUrl: currentUrl,
        contentType: '',
        body: '',
        timedOut: true,
      };
    }
    throw err;
  } finally {
    clearTimeout(timer);
  }
}

function isExistingTabChallenge(res: InjectedTabFetchPayload): boolean {
  if (res.challengeHeader) {
    return true;
  }
  if (
    res.status === 0 ||
    res.status === 401 ||
    res.status === 404 ||
    res.status === 429
  ) {
    return false;
  }
  return detectChallengeResponse(res.status, new Headers(), res.body);
}

function toTabFetchResult(
  payload: InjectedTabFetchPayload,
  nowMs: number
): TabFetchFallbackResult {
  const retryAfterMs = parseRetryAfterMs(payload.retryAfter, nowMs);
  return {
    status: payload.status,
    finalUrl: payload.finalUrl,
    contentType: payload.contentType,
    body: payload.body,
    ...(retryAfterMs !== undefined ? { retryAfterMs } : {}),
  };
}

function throwAbortError(): never {
  throw new DOMException('Aborted', 'AbortError');
}

/**
 * Fetches an allowlisted marketplace URL inside a real browser tab context when
 * the MV3 service worker's direct `fetch` hits a non-navigation WAF/Cloudflare
 * challenge. Respects the remaining deadline budget across existing-tab and
 * temporary-tab steps, returns definite non-challenge responses (`401`, `404`,
 * `429`, `0`, `200`, etc.) from an existing tab without opening a duplicate
 * temporary tab, and reports the real HTTP status from temporary navigations.
 */
export function createBrowserTabFetcher(deps: TabFetcherDeps) {
  const now = deps.now ?? (() => Date.now());

  return async function fetchViaBrowserTab(
    platform: MarketplacePlatform,
    targetUrl: string,
    timeoutMs: number,
    maxBytes: number,
    signal?: AbortSignal
  ): Promise<TabFetchFallbackResult | null> {
    const deadline = now() + Math.max(0, timeoutMs);
    const remainingMs = () => Math.max(0, deadline - now());

    if (signal?.aborted || remainingMs() <= 0) {
      throwAbortError();
    }

    const expectedHost = MARKETPLACE_HOSTS[platform];
    const openTabs = await deps.queryTabs();
    const existingTab = openTabs.find(
      (t) =>
        typeof t.id === 'number' &&
        urlHostMatches(t.url || t.pendingUrl, expectedHost) &&
        !isKnownLoginRedirectUrl(t.url || t.pendingUrl)
    );

    if (existingTab?.id !== undefined) {
      const waitBudget = Math.min(remainingMs(), MAX_EXISTING_TAB_WAIT_MS);
      if (signal?.aborted || waitBudget <= 0) {
        throwAbortError();
      }
      try {
        await deps.waitForTabComplete(
          existingTab.id,
          waitBudget,
          undefined,
          signal
        );
        const fetchBudget = remainingMs();
        if (signal?.aborted || fetchBudget <= 0) {
          throwAbortError();
        }
        const res = await deps.executeScript({
          tabId: existingTab.id,
          func: executeExistingTabFetch,
          args: [targetUrl, maxBytes, fetchBudget],
        });
        if (res?.timedOut || signal?.aborted) {
          throwAbortError();
        }
        if (res) {
          const isEmptyOk = res.status >= 200 && res.status < 300 && !res.body;
          if (!isEmptyOk && !isExistingTabChallenge(res)) {
            return toTabFetchResult(res, now());
          }
        }
      } catch (err) {
        if (
          signal?.aborted ||
          remainingMs() <= 0 ||
          (err instanceof Error && err.name === 'AbortError')
        ) {
          throwAbortError();
        }
        // Non-timeout script/tab error: fall through to temporary inactive tab.
      }
    }

    if (signal?.aborted || remainingMs() <= 0) {
      throwAbortError();
    }

    let tempTabId: number | undefined;
    try {
      const tempTab = await deps.createTab({ url: targetUrl, active: false });
      if (tempTab.id === undefined) return null;
      tempTabId = tempTab.id;

      const navWaitBudget = Math.min(remainingMs(), MAX_TEMP_TAB_WAIT_MS);
      if (signal?.aborted || navWaitBudget <= 0) {
        throwAbortError();
      }

      await deps.waitForTabComplete(
        tempTabId,
        navWaitBudget,
        expectedHost,
        signal
      );

      if (signal?.aborted || remainingMs() <= 0) {
        throwAbortError();
      }

      const loaded = await deps.getTab(tempTabId);
      const finalUrl = loaded.url || targetUrl;
      if (isKnownLoginRedirectUrl(finalUrl)) {
        return { status: 401, finalUrl, contentType: 'text/html', body: '' };
      }
      if (!urlHostMatches(finalUrl, expectedHost)) {
        return null;
      }

      const readBudget = remainingMs();
      if (signal?.aborted || readBudget <= 0) {
        throwAbortError();
      }

      const res = await deps.executeScript({
        tabId: tempTabId,
        func: executeTempTabNavigationRead,
        args: [finalUrl, maxBytes, readBudget],
      });
      if (res?.timedOut || signal?.aborted) {
        throwAbortError();
      }
      if (!res) return null;
      return toTabFetchResult(res, now());
    } finally {
      if (tempTabId !== undefined) {
        try {
          await deps.removeTab(tempTabId);
        } catch {
          // Tab may already be closed.
        }
      }
    }
  };
}

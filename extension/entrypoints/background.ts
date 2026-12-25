import { defineBackground } from 'wxt/utils/define-background';
import { browser } from 'wxt/browser';
import {
  AI_HOST_PATTERNS,
  getFreshChatUrl,
  normalizeAiChatUrl,
  waitForLaunchedFreshChatTab,
  type BridgeAiProvider,
} from '../src/entities/ai/chat-url';
import { RadarBridgeClient, type BufferedResult } from '../src/bridge/client';
import {
  BRIDGE_DEFAULT_PORT,
  BRIDGE_PROMPT_MAX_CHARS,
  BRIDGE_PROTOCOL_VERSION,
  type BridgeConfig,
  type BridgeConnectionState,
  type BridgeMessage,
} from '../src/bridge/protocol';
import type { AiTaskOutcome } from '../src/ai-bridge';
import type { AutofillTaskOutcome } from '../src/autofill-bridge';
import {
  createAuthFetchProxy,
  type TabFetchFallbackResult,
} from '../src/entities/marketplace/auth-fetch';
import type { MarketplacePlatform } from '../src/bridge/protocol';
import {
  MARKETPLACE_HOSTS,
  MARKETPLACE_HOST_PATTERNS,
  isKnownLoginRedirectUrl,
} from '../src/entities/marketplace/hosts';
import { getMarketplacePlatformAdapter } from '../src/entities/marketplace/platform-registry';
import {
  isSameProjectPage,
  pruneExpiredAutofill,
  shouldClearPendingAutofill,
  upsertPendingAutofill,
  type PendingAutofillDraft,
} from '../src/entities/marketplace/autofill-store';

const STORAGE_CONFIG = 'radar_bridge_config';
const STORAGE_BUFFERED = 'radar_buffered_results';
const STORAGE_INFLIGHT = 'radar_inflight_tasks';
const STORAGE_PENDING_AUTOFILL = 'radar_pending_autofill';

interface PersistedInFlight {
  id: string;
  tabId: number;
  provider: BridgeAiProvider;
  startedAt: number;
  state: 'sent_generate';
}

interface InFlightTask {
  id: string;
  tabId: number;
  provider: BridgeAiProvider;
  prompt: string;
  autoClick: boolean;
  timeoutMs: number;
  startedAt: number;
  state: 'launching' | 'injected' | 'clicked';
}

let bridgeState: BridgeConnectionState = 'disconnected';
let lastError = '';
let client: RadarBridgeClient | null = null;
const activeTabs = new Map<string, number>();
const activeTasks = new Map<string, InFlightTask>();
const injectingIds = new Set<string>();
const injectingAutofillIds = new Set<string>();

const authFetchProxy = createAuthFetchProxy({
  hasPermission: (origins) => browser.permissions.contains({ origins }),
  fetchViaTab: fetchViaBrowserTab,
});

function urlHostMatches(rawUrl: string | undefined, expectedHost: string): boolean {
  if (!rawUrl) return false;
  try {
    return new URL(rawUrl).hostname.toLowerCase() === expectedHost.toLowerCase();
  } catch {
    return false;
  }
}

/**
 * Fetches an allowlisted marketplace URL inside a real browser tab context when the
 * MV3 service worker's direct `fetch` hits a non-navigation WAF/Cloudflare challenge.
 * Reuses an open same-origin tab if available; otherwise opens an inactive temporary
 * tab, reads its DOM once loaded, and always closes the temporary tab immediately.
 */
async function fetchViaBrowserTab(
  platform: MarketplacePlatform,
  targetUrl: string,
  timeoutMs: number,
  maxBytes: number
): Promise<TabFetchFallbackResult | null> {
  const expectedHost = MARKETPLACE_HOSTS[platform];
  const openTabs = await browser.tabs.query({});
  const existingTab = openTabs.find(
    (t) =>
      typeof t.id === 'number' &&
      urlHostMatches(t.url || t.pendingUrl, expectedHost) &&
      !isKnownLoginRedirectUrl(t.url || t.pendingUrl)
  );

  if (existingTab?.id !== undefined) {
    try {
      await waitForTabComplete(existingTab.id, Math.min(timeoutMs, 8_000));
      const injected = await browser.scripting.executeScript({
        target: { tabId: existingTab.id },
        func: async (fetchUrl: string, byteLimit: number) => {
          const resp = await fetch(fetchUrl, {
            method: 'GET',
            credentials: 'include',
            redirect: 'manual',
          });
          if (resp.type === 'opaqueredirect' || resp.status === 0) {
            return {
              status: 0,
              finalUrl: resp.url || fetchUrl,
              contentType: '',
              body: '',
            };
          }
          const body = await resp.text();
          if (new TextEncoder().encode(body).byteLength > byteLimit) {
            return {
              status: resp.status,
              finalUrl: resp.url || fetchUrl,
              contentType: resp.headers.get('content-type') || '',
              body: body.slice(0, byteLimit + 1024),
            };
          }
          return {
            status: resp.status,
            finalUrl: resp.url || fetchUrl,
            contentType: resp.headers.get('content-type') || 'text/html',
            body,
          };
        },
        args: [targetUrl, maxBytes],
      });
      const res = injected?.[0]?.result as TabFetchFallbackResult | undefined;
      if (res && res.status === 200 && res.body) {
        return res;
      }
    } catch {
      // Fall through to temporary inactive navigation tab.
    }
  }

  let tempTabId: number | undefined;
  try {
    const tempTab = await browser.tabs.create({ url: targetUrl, active: false });
    if (tempTab.id === undefined) return null;
    tempTabId = tempTab.id;
    await waitForTabComplete(tempTabId, Math.min(timeoutMs, 12_000), expectedHost);
    const loaded = await browser.tabs.get(tempTabId);
    const finalUrl = loaded.url || targetUrl;
    if (isKnownLoginRedirectUrl(finalUrl)) {
      return { status: 401, finalUrl, contentType: 'text/html', body: '' };
    }
    if (!urlHostMatches(finalUrl, expectedHost)) {
      return null;
    }
    const injected = await browser.scripting.executeScript({
      target: { tabId: tempTabId },
      func: () => document.documentElement?.outerHTML ?? '',
    });
    const html = typeof injected?.[0]?.result === 'string' ? injected[0].result : '';
    if (!html) return null;
    return {
      status: 200,
      finalUrl,
      contentType: 'text/html',
      body: html,
    };
  } finally {
    if (tempTabId !== undefined) {
      try {
        await browser.tabs.remove(tempTabId);
      } catch {
        // Tab may already be closed.
      }
    }
  }
}

async function handleCloseLaunchedTab(rawUrl: string): Promise<void> {
  let target: URL;
  try {
    target = new URL(rawUrl);
  } catch {
    return;
  }
  const tabs = await browser.tabs.query({});
  const match = tabs.find((t) => {
    const candidate = t.url || t.pendingUrl;
    if (!candidate || t.id === undefined) return false;
    try {
      const parsed = new URL(candidate);
      return (
        parsed.origin.toLowerCase() === target.origin.toLowerCase() &&
        parsed.pathname === target.pathname
      );
    } catch {
      return false;
    }
  });
  if (match?.id !== undefined) {
    try {
      await browser.tabs.remove(match.id);
    } catch {
      // Tab may already be closed.
    }
  }
}

async function loadConfig(): Promise<BridgeConfig> {
  const data = await browser.storage.local.get(STORAGE_CONFIG);
  const raw = data[STORAGE_CONFIG] as Partial<BridgeConfig> | undefined;
  return {
    port:
      typeof raw?.port === 'number' && raw.port > 0
        ? raw.port
        : BRIDGE_DEFAULT_PORT,
    token: typeof raw?.token === 'string' ? raw.token : '',
  };
}

async function saveConfig(cfg: BridgeConfig): Promise<void> {
  await browser.storage.local.set({ [STORAGE_CONFIG]: cfg });
}

async function loadBuffered(): Promise<BufferedResult[]> {
  const data = await browser.storage.local.get(STORAGE_BUFFERED);
  return Array.isArray(data[STORAGE_BUFFERED])
    ? (data[STORAGE_BUFFERED] as BufferedResult[])
    : [];
}

async function saveBuffered(items: BufferedResult[]): Promise<void> {
  await browser.storage.local.set({ [STORAGE_BUFFERED]: items });
}

async function loadInFlight(): Promise<PersistedInFlight[]> {
  const data = await browser.storage.local.get(STORAGE_INFLIGHT);
  return Array.isArray(data[STORAGE_INFLIGHT])
    ? (data[STORAGE_INFLIGHT] as PersistedInFlight[])
    : [];
}

async function saveInFlight(items: PersistedInFlight[]): Promise<void> {
  await browser.storage.local.set({ [STORAGE_INFLIGHT]: items });
}

async function loadPendingAutofill(): Promise<PendingAutofillDraft[]> {
  const data = await browser.storage.local.get(STORAGE_PENDING_AUTOFILL);
  return Array.isArray(data[STORAGE_PENDING_AUTOFILL])
    ? (data[STORAGE_PENDING_AUTOFILL] as PendingAutofillDraft[])
    : [];
}

async function savePendingAutofill(
  items: PendingAutofillDraft[]
): Promise<void> {
  await browser.storage.local.set({ [STORAGE_PENDING_AUTOFILL]: items });
}

async function sendAutofillResult(outcome: AutofillTaskOutcome): Promise<void> {
  const msg: Extract<BridgeMessage, { kind: 'autofill_proposal_result' }> = {
    kind: 'autofill_proposal_result',
    id: outcome.id,
    protocol_version: BRIDGE_PROTOCOL_VERSION,
    status: outcome.status,
    ...(outcome.fields.length > 0 ? { fields: outcome.fields } : {}),
    ...(outcome.tabUrl !== undefined ? { tab_url: outcome.tabUrl } : {}),
    ...(outcome.error !== undefined ? { error: outcome.error } : {}),
  };
  await client?.sendResult(msg);

  if (shouldClearPendingAutofill(outcome.status)) {
    const remaining = (await loadPendingAutofill()).filter(
      (item) => item.id !== outcome.id
    );
    await savePendingAutofill(remaining);
  }
}

async function pruneAndExpireAutofill(): Promise<PendingAutofillDraft[]> {
  const items = await loadPendingAutofill();
  const { active, expired } = pruneExpiredAutofill(items, Date.now());
  if (expired.length > 0) {
    await savePendingAutofill(active);
    for (const item of expired) {
      await client?.sendResult({
        kind: 'autofill_proposal_result',
        id: item.id,
        protocol_version: BRIDGE_PROTOCOL_VERSION,
        status: 'expired',
        tab_url: item.payload.project_url,
        error: 'Pending autofill draft expired after 5 minutes',
      });
    }
  }
  return active;
}

async function handleAuthFetch(
  cmd: Extract<BridgeMessage, { kind: 'command' }>
): Promise<void> {
  if (!cmd.auth_fetch) {
    await client?.sendResult({
      kind: 'auth_fetch_result',
      id: cmd.id,
      protocol_version: BRIDGE_PROTOCOL_VERSION,
      status: 'error',
      login_detected: false,
      challenge_detected: false,
      error: 'Missing auth_fetch payload',
    });
    return;
  }
  const result = await authFetchProxy.execute(
    cmd.id,
    cmd.auth_fetch,
    cmd.timeout_ms
  );
  await client?.sendResult(result);
}

async function injectAndDispatchAutofill(
  entry: PendingAutofillDraft,
  tabId: number
): Promise<void> {
  if (injectingAutofillIds.has(entry.id)) return;
  injectingAutofillIds.add(entry.id);
  try {
    let tabUrl: string | undefined;
    try {
      const tab = await browser.tabs.get(tabId);
      tabUrl = tab.url || tab.pendingUrl;
    } catch {
      return;
    }

    // Check cross-host login redirects (e.g. accounts.hsoub.com) BEFORE executeScript
    // so login redirects return `login_required` without throwing a host-permission error.
    // Keep the pending draft stored so signing in triggers autofill on return.
    if (isKnownLoginRedirectUrl(tabUrl)) {
      await sendAutofillResult({
        id: entry.id,
        status: 'login_required',
        fields: [],
        tabUrl,
        error: `Please sign in to ${entry.payload.platform}`,
      });
      return;
    }

    if (Date.now() >= entry.expiresAt) {
      await pruneAndExpireAutofill();
      return;
    }

    const origins = [...MARKETPLACE_HOST_PATTERNS[entry.payload.platform]];
    const hasPermission = await browser.permissions.contains({ origins });
    if (!hasPermission) {
      await sendAutofillResult({
        id: entry.id,
        status: 'permission_required',
        fields: [],
        tabUrl,
        error: `Grant ${entry.payload.platform} host permission in the Radar Companion popup`,
      });
      return;
    }

    await browser.scripting.executeScript({
      target: { tabId },
      files: ['autofill-bridge.js'],
    });
    await browser.tabs.sendMessage(tabId, {
      type: 'radar:run_autofill_task',
      task: {
        id: entry.id,
        payload: entry.payload,
      },
    });
  } catch (err) {
    await sendAutofillResult({
      id: entry.id,
      status: 'form_not_found',
      fields: [],
      tabUrl: entry.payload.project_url,
      error: err instanceof Error ? err.message : String(err),
    });
  } finally {
    injectingAutofillIds.delete(entry.id);
  }
}

function validateAutofillProjectUrl(
  platform: keyof typeof MARKETPLACE_HOSTS,
  rawUrl: string
): boolean {
  if (!rawUrl || !rawUrl.trim() || rawUrl.includes('#')) return false;
  try {
    const parsed = new URL(rawUrl.trim());
    return (
      parsed.protocol === 'https:' &&
      !parsed.username &&
      !parsed.password &&
      parsed.port === '' &&
      parsed.hostname.toLowerCase() === MARKETPLACE_HOSTS[platform]
    );
  } catch {
    return false;
  }
}

async function handleAutofillProposal(
  cmd: Extract<BridgeMessage, { kind: 'command' }>
): Promise<void> {
  const payload = cmd.autofill_proposal;
  if (!payload) {
    await sendAutofillResult({
      id: cmd.id,
      status: 'form_not_found',
      fields: [],
      error: 'Missing autofill_proposal payload',
    });
    return;
  }

  const adapter = getMarketplacePlatformAdapter(payload.platform);
  if (!adapter.selectorsVerified) {
    await sendAutofillResult({
      id: cmd.id,
      status: 'unsupported',
      fields: [{ field: 'body', outcome: 'unsupported' }],
      tabUrl: payload.project_url,
      error: `${payload.platform} selectors are not yet verified against a live logged-in session`,
    });
    return;
  }

  if (!validateAutofillProjectUrl(payload.platform, payload.project_url)) {
    await sendAutofillResult({
      id: cmd.id,
      status: 'unsupported',
      fields: [],
      tabUrl: payload.project_url,
      error: `Invalid project URL for ${payload.platform}`,
    });
    return;
  }

  const origins = [...MARKETPLACE_HOST_PATTERNS[payload.platform]];
  const hasPermission = await browser.permissions.contains({ origins });
  if (!hasPermission) {
    await sendAutofillResult({
      id: cmd.id,
      status: 'permission_required',
      fields: [],
      tabUrl: payload.project_url,
      error: `Grant ${payload.platform} host permission in the Radar Companion popup`,
    });
    return;
  }

  const existing = await pruneAndExpireAutofill();
  const upserted = upsertPendingAutofill(
    existing,
    cmd.id,
    payload,
    Date.now()
  );
  if (upserted.duplicate) {
    return;
  }
  await savePendingAutofill(upserted.active);

  const openTabs = await browser.tabs.query({});
  const existingTab = openTabs.find(
    (t) =>
      typeof t.id === 'number' &&
      isSameProjectPage(t.url || t.pendingUrl, payload.project_url)
  );
  const tab = existingTab?.id
    ? await browser.tabs.update(existingTab.id, { active: true })
    : await browser.tabs.create({ url: payload.project_url, active: true });
  if (!tab?.id) {
    await sendAutofillResult({
      id: cmd.id,
      status: 'form_not_found',
      fields: [],
      tabUrl: payload.project_url,
      error: 'Browser did not return a tab ID',
    });
    return;
  }

  const updated = upserted.active.map((item) =>
    item.id === cmd.id ? { ...item, tabId: tab.id } : item
  );
  await savePendingAutofill(updated);

  await waitForTabComplete(tab.id);
  const liveEntry = (await loadPendingAutofill()).find(
    (item) => item.id === cmd.id
  );
  if (!liveEntry) return;
  await injectAndDispatchAutofill(liveEntry, tab.id);
}

async function sendAiResult(
  outcome: AiTaskOutcome,
  senderTabId?: number
): Promise<void> {
  const msg: Extract<BridgeMessage, { kind: 'ai_generate_result' }> = {
    kind: 'ai_generate_result',
    id: outcome.id,
    protocol_version: BRIDGE_PROTOCOL_VERSION,
    status: outcome.status,
    ...(outcome.output !== undefined ? { output: outcome.output } : {}),
    ...(outcome.tabUrl !== undefined ? { tab_url: outcome.tabUrl } : {}),
    ...(outcome.error !== undefined ? { error: outcome.error } : {}),
  };
  await client?.sendResult(msg);

  const tracked = activeTasks.get(outcome.id);
  if (tracked) {
    if (outcome.status === 'injected') tracked.state = 'injected';
    else if (outcome.status === 'clicked') tracked.state = 'clicked';
  }

  if (
    outcome.status !== 'injected' &&
    outcome.status !== 'clicked'
  ) {
    const tabId = activeTabs.get(outcome.id) ?? senderTabId;
    activeTabs.delete(outcome.id);
    activeTasks.delete(outcome.id);
    const remaining = (await loadInFlight()).filter((t) => t.id !== outcome.id);
    await saveInFlight(remaining);

    // Close the temporary AI chat tab automatically once the completed reply is delivered.
    if (outcome.status === 'completed' && tabId !== undefined) {
      try {
        await browser.tabs.remove(tabId);
      } catch {
        // Tab may already be closed by the user.
      }
    }
  }
}

async function waitForTabComplete(
  tabId: number,
  timeoutMs = 15_000,
  expectedHost?: string
): Promise<void> {
  const isReady = (tab: { status?: string; url?: string }) => {
    if (tab.status !== 'complete') return false;
    if (!expectedHost) return true;
    return urlHostMatches(tab.url, expectedHost) || isKnownLoginRedirectUrl(tab.url);
  };

  try {
    const existing = await browser.tabs.get(tabId);
    if (isReady(existing)) return;
  } catch {
    return;
  }

  await new Promise<void>((resolve) => {
    let settled = false;
    const finish = () => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      browser.tabs.onUpdated.removeListener(onUpdated);
      resolve();
    };
    const onUpdated = (
      id: number,
      info: { status?: string; url?: string },
      tab?: { status?: string; url?: string }
    ) => {
      if (id !== tabId) return;
      const status = info.status ?? tab?.status;
      const url = info.url ?? tab?.url;
      if (isReady({ status, url })) {
        finish();
      }
    };
    browser.tabs.onUpdated.addListener(onUpdated);
    const timer = setTimeout(finish, timeoutMs);
  });
}

async function injectAndDispatch(task: InFlightTask): Promise<void> {
  if (injectingIds.has(task.id)) return;
  injectingIds.add(task.id);
  const maxAttempts = 5;
  let lastErr: unknown;
  try {
    for (let attempt = 0; attempt < maxAttempts; attempt++) {
      // Stop retrying if task was cancelled or already progressed past launching.
      const live = activeTasks.get(task.id);
      if (!live || live.state !== 'launching') return;
      try {
        await browser.scripting.executeScript({
          target: { tabId: task.tabId },
          files: ['ai-bridge.js'],
        });
        await browser.tabs.sendMessage(task.tabId, {
          type: 'radar:run_ai_task',
          task: {
            id: task.id,
            provider: task.provider,
            prompt: task.prompt,
            autoClick: task.autoClick,
            timeoutMs: task.timeoutMs,
          },
        });
        return;
      } catch (err) {
        lastErr = err;
        await new Promise((r) => setTimeout(r, 250 * (attempt + 1)));
      }
    }
    const live = activeTasks.get(task.id);
    if (live && live.state === 'launching') {
      await sendAiResult({
        id: task.id,
        status: 'selector_failed',
        error: lastErr instanceof Error ? lastErr.message : String(lastErr),
      });
    }
  } finally {
    injectingIds.delete(task.id);
  }
}

async function findLaunchedFreshChatTab(provider: BridgeAiProvider) {
  const claimed = new Set(activeTabs.values());
  return waitForLaunchedFreshChatTab(
    {
      // Query all windows: `{ currentWindow: true }` can return [] in MV3
      // service workers during cold launch, and `{ url }` ignores `pendingUrl`.
      queryAll: () => browser.tabs.query({}),
      subscribe: (onChange) => {
        const onCreated = () => onChange();
        const onUpdated = () => onChange();
        browser.tabs.onCreated?.addListener(onCreated);
        browser.tabs.onUpdated?.addListener(onUpdated);
        return () => {
          browser.tabs.onCreated?.removeListener(onCreated);
          browser.tabs.onUpdated?.removeListener(onUpdated);
        };
      },
    },
    provider,
    claimed
  );
}

async function handleAiGenerate(
  cmd: Extract<BridgeMessage, { kind: 'command' }>
): Promise<void> {
  const payload = cmd.ai_generate;
  if (!payload) {
    await sendAiResult({
      id: cmd.id,
      status: 'extraction_failed',
      error: 'Missing ai_generate payload',
    });
    return;
  }

  const provider = payload.provider;
  const prompt =
    payload.prompt.length > BRIDGE_PROMPT_MAX_CHARS
      ? payload.prompt.slice(0, BRIDGE_PROMPT_MAX_CHARS)
      : payload.prompt;

  const origins = [...AI_HOST_PATTERNS[provider]];
  const hasPermission = await browser.permissions.contains({ origins });
  if (!hasPermission) {
    await sendAiResult({
      id: cmd.id,
      status: 'permission_required',
      error: `Grant ${provider} host permission in the Radar Companion popup`,
    });
    return;
  }

  const chatUrl = normalizeAiChatUrl(
    payload.chat_url || getFreshChatUrl(provider),
    provider
  );

  // Only search/wait for an existing fresh chat tab when Radar desktop just
  // launched the browser straight to chatUrl. On warm connections, create a
  // fresh tab immediately (0ms) so user tabs are never touched or delayed.
  const tab =
    (payload.launched_tab ? await findLaunchedFreshChatTab(provider) : null) ??
    (await browser.tabs.create({ url: chatUrl, active: true }));
  if (!tab.id) {
    await sendAiResult({
      id: cmd.id,
      status: 'extraction_failed',
      error: 'Browser did not return a tab ID',
    });
    return;
  }
  const tabId = tab.id;
  activeTabs.set(cmd.id, tabId);

  const task: InFlightTask = {
    id: cmd.id,
    tabId,
    provider,
    prompt,
    autoClick: payload.auto_click,
    timeoutMs: cmd.timeout_ms,
    startedAt: Date.now(),
    state: 'launching',
  };
  activeTasks.set(cmd.id, task);

  // Persist lightweight metadata only (never store prompt text) so restarts drop orphaned tabs.
  const inFlight = await loadInFlight();
  inFlight.push({
    id: cmd.id,
    tabId,
    provider,
    startedAt: task.startedAt,
    state: 'sent_generate',
  });
  await saveInFlight(inFlight);

  await waitForTabComplete(tabId);
  await injectAndDispatch(task);
}

export default defineBackground(() => {
  void (async () => {
    const cfg = await loadConfig();
    client = new RadarBridgeClient(cfg, {
      onStateChange(state, err) {
        bridgeState = state;
        lastError = err ?? '';
      },
      async onCommand(cmd) {
        if (cmd.command === 'ai_generate') {
          await handleAiGenerate(cmd);
        } else if (cmd.command === 'auth_fetch') {
          await handleAuthFetch(cmd);
        } else if (cmd.command === 'autofill_proposal') {
          await handleAutofillProposal(cmd);
        }
      },
      async onCancel(id) {
        const pendingAutofill = await loadPendingAutofill();
        const filteredAutofill = pendingAutofill.filter((item) => item.id !== id);
        if (filteredAutofill.length !== pendingAutofill.length) {
          await savePendingAutofill(filteredAutofill);
        }
        const tabId = activeTabs.get(id);
        if (tabId !== undefined) {
          try {
            await browser.tabs.sendMessage(tabId, { type: 'radar:cancel_ai_task' });
          } catch {
            // Tab may already be closed.
          }
          await sendAiResult({ id, status: 'cancelled' });
        }
      },
      async onCloseLaunchedTab(url) {
        await handleCloseLaunchedTab(url);
      },
      loadBufferedResults: loadBuffered,
      saveBufferedResults: saveBuffered,
    });
    client.connect();

    // Never replay sent_generate after MV3 service worker restart: drop orphaned entries on boot.
    const orphaned = await loadInFlight();
    if (orphaned.length > 0) {
      await saveInFlight([]);
    }
    await pruneAndExpireAutofill();

    // Wake and reconnect automatically after browser launch or MV3 worker suspension.
    try {
      await browser.alarms.create('radar-bridge-keepalive', {
        periodInMinutes: 0.5,
      });
    } catch {
      // Ignore alarm creation errors on restricted test environments.
    }
    browser.alarms?.onAlarm?.addListener((alarm) => {
      if (alarm.name === 'radar-bridge-keepalive') {
        client?.ensureConnected();
        void pruneAndExpireAutofill();
      }
    });
    browser.runtime.onStartup?.addListener(() => {
      client?.ensureConnected();
    });

    // If an AI page redirects/reloads before the prompt was injected, re-inject automatically.
    // Also resume pending autofill drafts when a user finishes signing in and returns to the project page.
    browser.tabs.onUpdated.addListener((tabId, info, tab) => {
      if (info.status !== 'complete') return;
      for (const task of activeTasks.values()) {
        if (task.tabId === tabId && task.state === 'launching') {
          void injectAndDispatch(task);
        }
      }
      const tabUrl = tab?.url ?? info.url;
      if (tabUrl && !isKnownLoginRedirectUrl(tabUrl)) {
        void (async () => {
          const pending = await pruneAndExpireAutofill();
          for (const entry of pending) {
            if (isSameProjectPage(tabUrl, entry.payload.project_url)) {
              await injectAndDispatchAutofill(entry, tabId);
            }
          }
        })();
      }
    });

    browser.tabs.onRemoved.addListener((removedTabId) => {
      for (const [reqId, tabId] of activeTabs.entries()) {
        if (tabId === removedTabId) {
          void sendAiResult({ id: reqId, status: 'cancelled' });
        }
      }
    });
  })();

  browser.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
    if (msg?.type === 'radar:ai_task_result' && msg.outcome) {
      void sendAiResult(msg.outcome as AiTaskOutcome, _sender?.tab?.id);
      sendResponse({ ok: true });
      return false;
    }

    if (msg?.type === 'radar:autofill_task_result' && msg.outcome) {
      void sendAutofillResult(msg.outcome as AutofillTaskOutcome);
      sendResponse({ ok: true });
      return false;
    }

    if (msg?.type === 'radar:popup_status') {
      void (async () => {
        const cfg = await loadConfig();
        const pendingAutofill = await loadPendingAutofill();
        sendResponse({
          state: bridgeState,
          lastError,
          pendingTasks: activeTabs.size + pendingAutofill.length,
          port: cfg.port,
          token: cfg.token,
        });
      })();
      return true;
    }

    if (msg?.type === 'radar:popup_save_config') {
      void (async () => {
        const cfg: BridgeConfig = {
          port: Number(msg.port) || BRIDGE_DEFAULT_PORT,
          token: String(msg.token ?? '').trim(),
        };
        await saveConfig(cfg);
        client?.updateConfig(cfg);
        client?.connect();
        sendResponse({ ok: true });
      })();
      return true;
    }

    if (msg?.type === 'radar:popup_retry') {
      client?.connect();
      sendResponse({ ok: true });
      return false;
    }

    return false;
  });
});

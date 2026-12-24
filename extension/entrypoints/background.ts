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

const STORAGE_CONFIG = 'radar_bridge_config';
const STORAGE_BUFFERED = 'radar_buffered_results';
const STORAGE_INFLIGHT = 'radar_inflight_tasks';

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

async function waitForTabComplete(tabId: number, timeoutMs = 15_000): Promise<void> {
  try {
    const existing = await browser.tabs.get(tabId);
    if (existing.status === 'complete') return;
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
    const onUpdated = (id: number, info: { status?: string }) => {
      if (id === tabId && info.status === 'complete') {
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
        }
      },
      async onCancel(id) {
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
      loadBufferedResults: loadBuffered,
      saveBufferedResults: saveBuffered,
    });
    client.connect();

    // Never replay sent_generate after MV3 service worker restart: drop orphaned entries on boot.
    const orphaned = await loadInFlight();
    if (orphaned.length > 0) {
      await saveInFlight([]);
    }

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
      }
    });
    browser.runtime.onStartup?.addListener(() => {
      client?.ensureConnected();
    });

    // If an AI page redirects/reloads before the prompt was injected, re-inject automatically.
    browser.tabs.onUpdated.addListener((tabId, info) => {
      if (info.status !== 'complete') return;
      for (const task of activeTasks.values()) {
        if (task.tabId === tabId && task.state === 'launching') {
          void injectAndDispatch(task);
        }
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

    if (msg?.type === 'radar:popup_status') {
      void (async () => {
        const cfg = await loadConfig();
        sendResponse({
          state: bridgeState,
          lastError,
          pendingTasks: activeTabs.size,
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

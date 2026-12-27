import { browser } from 'wxt/browser';
import {
  resolveProviderFromHostname,
  type BridgeAiProvider,
} from '../entities/ai/chat-url';
import { getAiProviderAdapter } from '../entities/ai/provider-registry';
import type { AiGenerateStatus } from '../bridge/protocol';

export interface ActiveAiTask {
  id: string;
  provider: BridgeAiProvider;
  prompt: string;
  autoClick: boolean;
  timeoutMs?: number;
}

export interface AiTaskOutcome {
  id: string;
  status: AiGenerateStatus;
  output?: string;
  tabUrl?: string;
  error?: string;
}

const INPUT_WAIT_TIMEOUT_MS = 25_000;
const SEND_BUTTON_WAIT_TIMEOUT_MS = 5_000;
const ENTER_FALLBACK_WAIT_MS = 2_000;
const RESPONSE_TIMEOUT_MS = 120_000;
const SETTLE_AFTER_STREAM_MS = 500;
const SETTLE_NO_STOP_BTN_MS = 1_500;
const POLL_INTERVAL_MS = 120;

function readEditorText(element: HTMLElement): string {
  if (
    (typeof HTMLTextAreaElement !== 'undefined' &&
      element instanceof HTMLTextAreaElement) ||
    (typeof HTMLInputElement !== 'undefined' &&
      element instanceof HTMLInputElement)
  ) {
    return element.value;
  }
  return element.innerText || element.textContent || '';
}

function applyPromptToInput(input: HTMLElement, prompt: string): void {
  try {
    input.focus();
  } catch {
    // Ignore focus failures in headless/mock DOMs.
  }

  if (
    (typeof HTMLTextAreaElement !== 'undefined' &&
      input instanceof HTMLTextAreaElement) ||
    (typeof HTMLInputElement !== 'undefined' &&
      input instanceof HTMLInputElement)
  ) {
    const proto =
      input instanceof HTMLTextAreaElement
        ? HTMLTextAreaElement.prototype
        : HTMLInputElement.prototype;
    const setter = Object.getOwnPropertyDescriptor(proto, 'value')?.set;
    if (setter) {
      setter.call(input, prompt);
    } else {
      input.value = prompt;
    }
    input.dispatchEvent(new Event('input', { bubbles: true }));
    input.dispatchEvent(new Event('change', { bubbles: true }));
    return;
  }

  let inserted = false;
  try {
    if (typeof document.execCommand === 'function') {
      const sel = window.getSelection?.();
      if (sel && typeof document.createRange === 'function') {
        const range = document.createRange();
        range.selectNodeContents(input);
        sel.removeAllRanges();
        sel.addRange(range);
      }
      inserted = document.execCommand('insertText', false, prompt);
    }
  } catch {
    inserted = false;
  }

  if (!inserted || !readEditorText(input).trim()) {
    input.textContent = prompt;
    input.dispatchEvent(new Event('input', { bubbles: true }));
    input.dispatchEvent(new Event('change', { bubbles: true }));
  }
}

function promptPresentInInput(input: HTMLElement, prompt: string): boolean {
  const actual = readEditorText(input).replace(/\s+/g, ' ').trim();
  const needle = prompt.replace(/\s+/g, ' ').trim().slice(0, 64);
  return needle.length > 0 && actual.includes(needle);
}

export function waitForSendButton(
  doc: Document,
  findSendButton: () => HTMLElement | null,
  timeoutMs = SEND_BUTTON_WAIT_TIMEOUT_MS
): Promise<HTMLElement | null> {
  return waitForElement(doc, findSendButton, timeoutMs);
}

function waitForElement(
  doc: Document,
  find: () => HTMLElement | null,
  timeoutMs: number
): Promise<HTMLElement | null> {
  const immediate = find();
  if (immediate) return Promise.resolve(immediate);

  return new Promise((resolve) => {
    let settled = false;
    let observer: MutationObserver | null = null;

    const finish = (el: HTMLElement | null) => {
      if (settled) return;
      settled = true;
      clearTimeout(timeoutId);
      clearInterval(pollId);
      observer?.disconnect();
      resolve(el);
    };

    const timeoutId = setTimeout(() => finish(null), timeoutMs);
    const pollId = setInterval(() => {
      const found = find();
      if (found) finish(found);
    }, 150);

    if (typeof MutationObserver === 'function' && doc.documentElement) {
      observer = new MutationObserver(() => {
        const found = find();
        if (found) finish(found);
      });
      observer.observe(doc.documentElement, {
        childList: true,
        subtree: true,
        attributes: true,
      });
    }
  });
}

function dispatchEnterSubmit(input: HTMLElement): void {
  try {
    input.focus();
  } catch {
    // Ignore focus failures in headless/mock DOMs.
  }
  const init: KeyboardEventInit = {
    key: 'Enter',
    code: 'Enter',
    keyCode: 13,
    which: 13,
    bubbles: true,
    cancelable: true,
  };
  input.dispatchEvent(new KeyboardEvent('keydown', init));
  input.dispatchEvent(new KeyboardEvent('keypress', init));
  input.dispatchEvent(new KeyboardEvent('keyup', init));
}

async function confirmSubmissionStarted(
  input: HTMLElement,
  priorReply: string,
  hasStopButton: () => boolean,
  getReply: () => string
): Promise<boolean> {
  const deadline = Date.now() + ENTER_FALLBACK_WAIT_MS;
  while (Date.now() < deadline) {
    if (hasStopButton()) return true;
    const reply = getReply();
    if (reply && reply !== priorReply) return true;
    if (!readEditorText(input).trim()) return true;
    await new Promise((r) => setTimeout(r, 150));
  }
  return false;
}

export async function runAiTaskInDocument(
  task: ActiveAiTask,
  doc: Document,
  onProgress: (outcome: AiTaskOutcome) => void,
  signal?: AbortSignal
): Promise<AiTaskOutcome> {
  const provider =
    resolveProviderFromHostname(doc.location?.hostname ?? '') ?? task.provider;
  const adapter = getAiProviderAdapter(provider);
  const tabUrl = doc.location?.href;

  if (adapter.detectCaptcha(doc)) {
    return {
      id: task.id,
      status: 'captcha_required',
      tabUrl,
      error: 'CAPTCHA challenge detected on AI page',
    };
  }
  if (adapter.detectLogin(doc)) {
    return {
      id: task.id,
      status: 'login_required',
      tabUrl,
      error: `Please sign in to ${provider}`,
    };
  }
  if (adapter.detectRateLimit(doc)) {
    return {
      id: task.id,
      status: 'rate_limited',
      tabUrl,
      error: `${provider} reported a rate limit`,
    };
  }

  const input = await waitForElement(
    doc,
    () => adapter.findInput(doc),
    INPUT_WAIT_TIMEOUT_MS
  );
  if (!input) {
    return {
      id: task.id,
      status: 'selector_failed',
      tabUrl,
      error: `Could not locate prompt editor on ${provider}`,
    };
  }

  applyPromptToInput(input, task.prompt);
  // Brief hydration check: if a cold-started SPA re-renders and clears the editor, re-insert once.
  await new Promise((r) => setTimeout(r, 150));
  if (!promptPresentInInput(input, task.prompt)) {
    const refetched = adapter.findInput(doc) ?? input;
    applyPromptToInput(refetched, task.prompt);
    if (!promptPresentInInput(refetched, task.prompt)) {
      return {
        id: task.id,
        status: 'selector_failed',
        tabUrl,
        error: `Prompt insertion did not stick on ${provider}`,
      };
    }
  }

  onProgress({ id: task.id, status: 'injected', tabUrl });

  if (!task.autoClick) {
    return { id: task.id, status: 'injected', tabUrl };
  }

  const priorReply = adapter.extractLatestReply(doc);
  const normalizedPriorReply = priorReply.trim();
  const sendBtn = await waitForSendButton(
    doc,
    () => adapter.findSendButton(doc),
    SEND_BUTTON_WAIT_TIMEOUT_MS
  );
  if (sendBtn) {
    sendBtn.click();
  } else {
    dispatchEnterSubmit(input);
    const started = await confirmSubmissionStarted(
      input,
      priorReply,
      () => Boolean(adapter.findStopButton(doc)),
      () => adapter.extractLatestReply(doc)
    );
    if (!started) {
      return {
        id: task.id,
        status: 'selector_failed',
        tabUrl,
        error: `Prompt inserted, but Send button was not found on ${provider}`,
      };
    }
  }
  onProgress({ id: task.id, status: 'clicked', tabUrl });

  // Wait up to 120s for assistant reply to settle inside the content script.
  // Once we observed a streaming Stop button disappear, a short 500ms settle
  // window feels immediate without cutting off final rendered text; if no Stop
  // button was ever matched, keep a safer 1.5s quiet window.
  const deadline = Date.now() + (task.timeoutMs ?? RESPONSE_TIMEOUT_MS);
  let lastText = '';
  let lastChangeAt = Date.now();
  let sawStreaming = false;

  return new Promise<AiTaskOutcome>((resolve) => {
    const finish = (outcome: AiTaskOutcome) => {
      clearInterval(timer);
      signal?.removeEventListener('abort', onAbort);
      resolve(outcome);
    };

    const onAbort = () => {
      adapter.findStopButton(doc)?.click();
      finish({ id: task.id, status: 'cancelled', tabUrl });
    };
    signal?.addEventListener('abort', onAbort, { once: true });

    const timer = setInterval(() => {
      if (adapter.detectRateLimit(doc)) {
        finish({
          id: task.id,
          status: 'rate_limited',
          tabUrl,
          error: `${provider} reported a rate limit`,
        });
        return;
      }

      const stopBtn = adapter.findStopButton(doc);
      if (stopBtn) {
        sawStreaming = true;
      }
      const current = adapter.extractLatestReply(doc);
      const isStalePriorReply =
        normalizedPriorReply.length > 0 &&
        current.trim() === normalizedPriorReply;
      if (current && !isStalePriorReply && current !== lastText) {
        lastText = current;
        lastChangeAt = Date.now();
      }

      const settleWindowMs = sawStreaming
        ? SETTLE_AFTER_STREAM_MS
        : SETTLE_NO_STOP_BTN_MS;
      if (
        lastText.trim().length > 0 &&
        !stopBtn &&
        Date.now() - lastChangeAt >= settleWindowMs
      ) {
        finish({
          id: task.id,
          status: 'completed',
          output: lastText.trim(),
          tabUrl,
        });
        return;
      }

      if (Date.now() >= deadline) {
        finish({
          id: task.id,
          status: lastText.trim() ? 'extraction_failed' : 'timeout',
          output: lastText.trim() || undefined,
          tabUrl,
          error: lastText.trim()
            ? `Timed out waiting for ${provider} reply to finish streaming`
            : `Timed out waiting for reply on ${provider} (no assistant prose matched)`,
        });
      }
    }, POLL_INTERVAL_MS);
  });
}

let activeAbort: AbortController | null = null;
const INIT_FLAG = '__radarAiBridgeInitialized';

export function initAiBridgeContentScript(): void {
  if (typeof browser === 'undefined' || !browser.runtime?.onMessage) {
    return;
  }
  const g = globalThis as Record<string, unknown>;
  if (g[INIT_FLAG]) {
    return;
  }
  g[INIT_FLAG] = true;

  browser.runtime.onMessage.addListener((message, _sender, sendResponse) => {
    if (message?.type === 'radar:run_ai_task' && message.task) {
      activeAbort?.abort();
      activeAbort = new AbortController();
      void runAiTaskInDocument(
        message.task as ActiveAiTask,
        document,
        (progress) => {
          void browser.runtime.sendMessage({
            type: 'radar:ai_task_result',
            outcome: progress,
          });
        },
        activeAbort.signal
      ).then((finalOutcome) => {
        void browser.runtime.sendMessage({
          type: 'radar:ai_task_result',
          outcome: finalOutcome,
        });
        sendResponse({ ok: true });
      });
      return true;
    }

    if (message?.type === 'radar:cancel_ai_task') {
      activeAbort?.abort();
      activeAbort = null;
      sendResponse({ ok: true });
    }
    return false;
  });
}

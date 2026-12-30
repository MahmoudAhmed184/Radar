import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it, vi } from 'vitest';
import {
  getFreshChatUrl,
  isAllowedAiChatHost,
  isFreshChatUrl,
  isTabFreshChatUrl,
  normalizeAiChatUrl,
  pickReusableFreshChatTab,
  resolveProviderFromHostname,
  waitForLaunchedFreshChatTab,
  type TabLike,
} from '../src/entities/ai/chat-url';
import {
  BRIDGE_CLOSE_AUTH_FAILED,
  BRIDGE_CLOSE_DISPLACED,
  BRIDGE_KEEPALIVE_MS,
  BRIDGE_PROTOCOL_VERSION,
  type BridgeMessage,
} from '../src/bridge/protocol';
import { RadarBridgeClient, type BufferedResult } from '../src/bridge/client';
import { extractTextExcludingNodes } from '../src/entities/ai/provider-adapter';
import { getAiProviderAdapter } from '../src/entities/ai/provider-registry';
import { runAiTaskInDocument, waitForSendButton } from '../src/ai-bridge';

describe('golden bridge JSON parity', () => {
  it('round-trips fixtures/bridge/messages.json cleanly', () => {
    const raw = readFileSync(
      resolve(__dirname, '../../fixtures/bridge/messages.json'),
      'utf8'
    );
    const parsed = JSON.parse(raw) as BridgeMessage[];
    expect(parsed.length).toBeGreaterThanOrEqual(8);
    expect(JSON.parse(JSON.stringify(parsed))).toEqual(parsed);
    for (const msg of parsed) {
      expect(msg.protocol_version).toBe(BRIDGE_PROTOCOL_VERSION);
    }
  });
});

describe('chat-url helpers', () => {
  it('returns canonical fresh-chat URLs and rejects disallowed hosts', () => {
    expect(getFreshChatUrl('claude')).toBe('https://claude.ai/new');
    expect(getFreshChatUrl('chatgpt')).toBe('https://chatgpt.com/');
    expect(getFreshChatUrl('gemini')).toBe('https://gemini.google.com/app');

    expect(isAllowedAiChatHost('claude.ai')).toBe(true);
    expect(isAllowedAiChatHost('chatgpt.com')).toBe(true);
    expect(isAllowedAiChatHost('chat.openai.com')).toBe(true);
    expect(isAllowedAiChatHost('gemini.google.com')).toBe(true);
    expect(isAllowedAiChatHost('evil.example')).toBe(false);

    expect(resolveProviderFromHostname('chat.openai.com')).toBe('chatgpt');
    expect(normalizeAiChatUrl('https://evil.example/foo', 'claude')).toBe(
      'https://claude.ai/new'
    );

    expect(isFreshChatUrl('https://claude.ai/new', 'claude')).toBe(true);
    expect(isFreshChatUrl('https://claude.ai/', 'claude')).toBe(true);
    expect(isFreshChatUrl('https://claude.ai/chat/abc-123', 'claude')).toBe(false);
    expect(isFreshChatUrl('https://chatgpt.com/', 'chatgpt')).toBe(true);
    expect(isFreshChatUrl('https://chatgpt.com/c/abc-123', 'chatgpt')).toBe(false);
    expect(isFreshChatUrl('https://gemini.google.com/app', 'gemini')).toBe(true);
    expect(isFreshChatUrl('https://gemini.google.com/u/0/app', 'gemini')).toBe(true);
    expect(isFreshChatUrl('https://gemini.google.com/u/1', 'gemini')).toBe(true);
    expect(isFreshChatUrl('https://gemini.google.com/app/abc123', 'gemini')).toBe(false);
    expect(isFreshChatUrl('https://gemini.google.com/u/0/app/abc123', 'gemini')).toBe(false);
    expect(isFreshChatUrl('https://evil.example/new', 'claude')).toBe(false);
  });

  it('reuses a cold-launched tab with empty url and matching pendingUrl without hijacking conversations', () => {
    expect(
      isTabFreshChatUrl(
        { id: 1, url: '', pendingUrl: 'https://gemini.google.com/app' },
        'gemini'
      )
    ).toBe(true);
    expect(
      isTabFreshChatUrl(
        { id: 2, url: 'https://claude.ai/new', pendingUrl: '' },
        'claude'
      )
    ).toBe(true);
    expect(
      isTabFreshChatUrl(
        {
          id: 3,
          url: 'https://chatgpt.com/',
          pendingUrl: 'https://chatgpt.com/c/existing',
        },
        'chatgpt'
      )
    ).toBe(false);

    const tabs = [
      { id: 10, url: '', pendingUrl: 'https://claude.ai/chat/123', active: true },
      { id: 11, url: '', pendingUrl: 'https://claude.ai/new', active: false },
      { id: 12, url: 'https://claude.ai/new', active: true },
    ];
    expect(pickReusableFreshChatTab(tabs, 'claude', new Set())).toEqual(tabs[2]);
    expect(pickReusableFreshChatTab(tabs, 'claude', new Set([12]))).toEqual(tabs[1]);
    expect(pickReusableFreshChatTab(tabs, 'claude', new Set([11, 12]))).toBeNull();
  });

  it('waits reactively for a launched fresh chat tab even when initial status is complete and empty', async () => {
    let tabs: TabLike[] = [{ id: 1, url: '', pendingUrl: '', status: 'complete' }];
    let listener: (() => void) | null = null;
    let unsubscribed = false;

    const promise = waitForLaunchedFreshChatTab(
      {
        queryAll: async () => tabs,
        subscribe(onChange) {
          listener = onChange;
          return () => {
            unsubscribed = true;
            listener = null;
          };
        },
      },
      'gemini',
      new Set(),
      1_000,
      500
    );

    // Yield one tick so subscribe() runs before Chromium attaches pendingUrl.
    await new Promise((r) => setTimeout(r, 10));
    tabs = [
      {
        id: 1,
        url: '',
        pendingUrl: 'https://gemini.google.com/app',
        status: 'loading',
        active: true,
      },
    ];
    listener?.();

    const matched = await promise;
    expect(matched?.id).toBe(1);
    expect(unsubscribed).toBe(true);
  });
});

class FakeWebSocket {
  static instances: FakeWebSocket[] = [];
  readyState = 0;
  sent: string[] = [];
  closeCalls: Array<{ code: number; reason: string }> = [];
  private listeners = new Map<string, Array<(ev: any) => void>>();

  constructor(
    public readonly url: string,
    private readonly deferCloseEvent = false
  ) {
    FakeWebSocket.instances.push(this);
  }

  addEventListener(type: string, cb: (ev: any) => void) {
    const arr = this.listeners.get(type) ?? [];
    arr.push(cb);
    this.listeners.set(type, arr);
  }

  send(data: string) {
    this.sent.push(data);
  }

  close(code = 1000, reason = '') {
    this.closeCalls.push({ code, reason });
    this.readyState = 3;
    if (!this.deferCloseEvent) {
      this.emit('close', { code, reason });
    }
  }

  emit(type: string, ev: any) {
    if (type === 'open') this.readyState = 1;
    for (const cb of this.listeners.get(type) ?? []) cb(ev);
  }
}

describe('RadarBridgeClient', () => {
  it('sends auth first frame, handles auth_ok, flushes buffered results, and stops on 4001/4002', async () => {
    FakeWebSocket.instances = [];
    let buffer: BufferedResult[] = [
      {
        storedAt: Date.now(),
        message: {
          kind: 'ai_generate_result',
          id: 'buf-1',
          protocol_version: BRIDGE_PROTOCOL_VERSION,
          status: 'completed',
          output: 'Saved offline draft',
        },
      },
    ];

    const errors: Array<string | undefined> = [];
    const client = new RadarBridgeClient(
      { port: 8788, token: 'tok-abc' },
      {
        onStateChange(_state, err) {
          errors.push(err);
        },
        loadBufferedResults: async () => buffer,
        saveBufferedResults: async (items) => {
          buffer = items;
        },
      },
      (url) => new FakeWebSocket(url) as unknown as WebSocket
    );

    client.connect();
    const ws = FakeWebSocket.instances[0];
    expect(ws.url).toBe('ws://127.0.0.1:8788/');
    ws.emit('open', {});
    expect(JSON.parse(ws.sent[0])).toEqual({
      kind: 'auth',
      protocol_version: BRIDGE_PROTOCOL_VERSION,
      token: 'tok-abc',
    });

    ws.emit('message', {
      data: JSON.stringify({ kind: 'auth_ok', protocol_version: BRIDGE_PROTOCOL_VERSION }),
    });
    await new Promise((r) => setTimeout(r, 10));
    expect(client.getState()).toBe('connected');
    expect(errors[errors.length - 1]).toBeUndefined();
    expect(buffer).toHaveLength(0);
    expect(JSON.parse(ws.sent[1]).id).toBe('buf-1');

    // Close 4002 must stop auto-reconnect and transition to auth_failed.
    ws.emit('close', { code: BRIDGE_CLOSE_AUTH_FAILED, reason: 'Rotated' });
    expect(client.getState()).toBe('auth_failed');
    expect(FakeWebSocket.instances).toHaveLength(1);

    // Close 4001 must stop auto-reconnect and transition to displaced.
    client.connect();
    const ws2 = FakeWebSocket.instances[1];
    ws2.emit('close', { code: BRIDGE_CLOSE_DISPLACED, reason: 'Displaced' });
    expect(client.getState()).toBe('displaced');
    expect(FakeWebSocket.instances).toHaveLength(2);
    // ensureConnected must NOT override terminal displaced state.
    client.ensureConnected();
    expect(FakeWebSocket.instances).toHaveLength(2);
    client.disconnect();
  });

  it('reconnecting (Retry) while connected closes prior socket and ignores stale 4001/events without stopping keepalive', () => {
    vi.useFakeTimers();
    try {
      FakeWebSocket.instances = [];
      const states: Array<{ state: string; error?: string }> = [];
      const client = new RadarBridgeClient(
        { port: 8788, token: 'tok-abc' },
        {
          onStateChange(state, error) {
            states.push({ state, error });
          },
        },
        (url) => new FakeWebSocket(url, true) as unknown as WebSocket
      );

      client.connect();
      const ws1 = FakeWebSocket.instances[0];
      ws1.emit('open', {});
      ws1.emit('message', {
        data: JSON.stringify({ kind: 'auth_ok', protocol_version: BRIDGE_PROTOCOL_VERSION }),
      });
      expect(client.getState()).toBe('connected');

      // Clicking Retry while connected must cleanly close ws1 and open ws2.
      client.connect();
      expect(ws1.closeCalls).toHaveLength(1);
      expect(ws1.closeCalls[0].code).toBe(1000);
      expect(FakeWebSocket.instances).toHaveLength(2);

      const ws2 = FakeWebSocket.instances[1];
      ws2.emit('open', {});
      ws2.emit('message', {
        data: JSON.stringify({ kind: 'auth_ok', protocol_version: BRIDGE_PROTOCOL_VERSION }),
      });
      expect(client.getState()).toBe('connected');

      // Simulate delayed events from stale ws1 (including BridgeServer 4001 displacement).
      const ws1SentBefore = ws1.sent.length;
      ws1.emit('open', {});
      ws1.emit('error', {});
      ws1.emit('message', {
        data: JSON.stringify({
          kind: 'auth_error',
          protocol_version: BRIDGE_PROTOCOL_VERSION,
          code: BRIDGE_CLOSE_AUTH_FAILED,
          message: 'stale error',
        }),
      });
      ws1.emit('close', {
        code: BRIDGE_CLOSE_DISPLACED,
        reason: 'Displaced by newer extension connection',
      });

      expect(ws1.sent.length).toBe(ws1SentBefore);
      expect(client.getState()).toBe('connected');
      expect(states.some((s) => s.state === 'displaced')).toBe(false);
      expect(states.some((s) => s.state === 'auth_failed')).toBe(false);

      // Keepalive must still be active on ws2 after stale ws1 closes.
      const ws2SentBefore = ws2.sent.length;
      vi.advanceTimersByTime(BRIDGE_KEEPALIVE_MS);
      expect(ws2.sent.length).toBe(ws2SentBefore + 1);
      expect(JSON.parse(ws2.sent[ws2.sent.length - 1]).kind).toBe('ping');

      client.disconnect();
    } finally {
      vi.useRealTimers();
    }
  });

  it('saving config while connected replaces socket cleanly even with synchronous close handlers', () => {
    vi.useFakeTimers();
    try {
      FakeWebSocket.instances = [];
      const states: string[] = [];
      const client = new RadarBridgeClient(
        { port: 8788, token: 'tok-v1' },
        {
          onStateChange(state) {
            states.push(state);
          },
        },
        (url) => new FakeWebSocket(url, false) as unknown as WebSocket
      );

      client.connect();
      const ws1 = FakeWebSocket.instances[0];
      ws1.emit('open', {});
      ws1.emit('message', {
        data: JSON.stringify({ kind: 'auth_ok', protocol_version: BRIDGE_PROTOCOL_VERSION }),
      });
      expect(client.getState()).toBe('connected');

      // Clicking Save in popup calls updateConfig() then connect().
      client.updateConfig({ port: 8790, token: 'tok-v2' });
      client.connect();

      expect(ws1.closeCalls).toHaveLength(1);
      expect(ws1.closeCalls[0].code).toBe(1000);
      expect(FakeWebSocket.instances).toHaveLength(2);
      const ws2 = FakeWebSocket.instances[1];
      expect(ws2.url).toBe('ws://127.0.0.1:8790/');
      expect(client.getState()).toBe('connecting');

      ws2.emit('open', {});
      expect(JSON.parse(ws2.sent[0])).toEqual({
        kind: 'auth',
        protocol_version: BRIDGE_PROTOCOL_VERSION,
        token: 'tok-v2',
      });
      ws2.emit('message', {
        data: JSON.stringify({ kind: 'auth_ok', protocol_version: BRIDGE_PROTOCOL_VERSION }),
      });
      expect(client.getState()).toBe('connected');
      expect(states).not.toContain('displaced');

      // Keepalive fires on ws2 and never on ws1.
      const ws1Count = ws1.sent.length;
      const ws2Count = ws2.sent.length;
      vi.advanceTimersByTime(BRIDGE_KEEPALIVE_MS);
      expect(ws1.sent.length).toBe(ws1Count);
      expect(ws2.sent.length).toBe(ws2Count + 1);
      expect(JSON.parse(ws2.sent[ws2.sent.length - 1]).kind).toBe('ping');

      // Clearing token and saving while connected closes active socket and stays auth_failed.
      client.updateConfig({ port: 8790, token: '' });
      client.connect();
      expect(ws2.closeCalls).toHaveLength(1);
      expect(client.getState()).toBe('auth_failed');

      client.disconnect();
    } finally {
      vi.useRealTimers();
    }
  });
});

class MiniNode {
  parentElement: MiniElement | null = null;
  constructor(
    public readonly nodeType: number,
    public nodeValue: string | null
  ) {}
  cloneNode(): MiniNode {
    return new MiniNode(this.nodeType, this.nodeValue);
  }
}

class MiniElement extends MiniNode {
  childNodes: MiniNode[] = [];
  constructor(
    public readonly tagName: string,
    public readonly attrs: Record<string, string> = {},
    children: MiniNode[] = []
  ) {
    super(1, null);
    for (const c of children) this.append(c);
  }
  get children(): MiniElement[] {
    return this.childNodes.filter((n): n is MiniElement => n instanceof MiniElement);
  }
  append(...nodes: MiniNode[]) {
    for (const n of nodes) {
      n.parentElement = this;
      this.childNodes.push(n);
    }
  }
  remove() {
    if (!this.parentElement) return;
    this.parentElement.childNodes = this.parentElement.childNodes.filter(
      (c) => c !== this
    );
    this.parentElement = null;
  }
  matchesSelector(sel: string): boolean {
    const s = sel.trim();
    const tag = this.tagName.toLowerCase();
    if (s === tag) return true;
    if (s.startsWith('.') && (this.attrs.class ?? '').split(/\s+/).includes(s.slice(1))) {
      return true;
    }
    const attrContains = s.match(/^\[([a-z0-9-]+)\*="([^"]+)"\]$/i);
    if (attrContains) {
      const [, name, needle] = attrContains;
      return (this.attrs[name] ?? '').toLowerCase().includes(needle.toLowerCase());
    }
    const attrExact = s.match(/^\[([a-z0-9-]+)="([^"]+)"\]$/i);
    if (attrExact) {
      const [, name, val] = attrExact;
      return (this.attrs[name] ?? '') === val;
    }
    return false;
  }
  closest(selector: string): MiniElement | null {
    let cur: MiniElement | null = this;
    while (cur) {
      if (selector.split(',').some((part) => cur!.matchesSelector(part))) {
        return cur;
      }
      cur = cur.parentElement;
    }
    return null;
  }
  getAttribute(name: string): string | null {
    return this.attrs[name] ?? null;
  }
  querySelector(selector: string): MiniElement | null {
    return this.querySelectorAll(selector)[0] ?? null;
  }
  querySelectorAll(selector: string): MiniElement[] {
    const out: MiniElement[] = [];
    const parts = selector.split(',').map((p) => p.trim());
    const walk = (el: MiniElement) => {
      for (const child of el.children) {
        if (parts.some((p) => child.matchesSelector(p))) out.push(child);
        walk(child);
      }
    };
    walk(this);
    return out;
  }
  override cloneNode(deep = false): MiniElement {
    const cloned = new MiniElement(this.tagName, { ...this.attrs });
    if (deep) {
      for (const c of this.childNodes) {
        cloned.append(c instanceof MiniElement ? c.cloneNode(true) : c.cloneNode());
      }
    }
    return cloned;
  }
}

describe('reply extraction and async send button wait', () => {
  it('strips UI chrome, thinking text, timestamps, and tofu glyphs while preserving Arabic paragraphs', () => {
    const txt = (v: string) => new MiniNode(3, v);
    const el = (tag: string, attrs: Record<string, string>, ...kids: MiniNode[]) =>
      new MiniElement(tag, attrs, kids);

    const turn = el(
      'div',
      { 'data-testid': 'assistant-message' },
      el('span', { class: 'sr-only' }, txt('Claude responded:')),
      el(
        'details',
        { class: 'thinking-block' },
        el('div', { class: 'standard-markdown' }, txt('سأكتب لك العرض بالعربية ليطابق لغة الإعلان.'))
      ),
      el('div', { 'data-testid': 'skill-card' }, txt('Read writing guidance SKILL.md')),
      el(
        'div',
        { class: 'standard-markdown' },
        el('p', {}, txt('أستطيع أن أكون نقطة التواصل اليومية.')),
        el('p', {}, txt('هكذا سأدير العمل:')),
        el('ul', {}, el('li', {}, txt('العملاء: أرد بسرعة.')), el('li', {}, txt('المستندات: أنسقها.'))),
        el('button', {}, txt('\uE001')),
        el('time', {}, txt('just now 8:23 PM'))
      )
    );

    const adapter = getAiProviderAdapter('claude');
    const extracted = extractTextExcludingNodes(
      turn as unknown as Element,
      adapter.thinkingNodeSelectors
    );
    expect(extracted).toBe(
      'أستطيع أن أكون نقطة التواصل اليومية.\n\nهكذا سأدير العمل:\n\n- العملاء: أرد بسرعة.\n\n- المستندات: أنسقها.'
    );
    expect(extracted).not.toContain('Claude responded');
    expect(extracted).not.toContain('SKILL.md');
    expect(extracted).not.toContain('سأكتب لك العرض');
    expect(extracted).not.toContain('8:23 PM');
    expect(extracted).not.toContain('\uE001');

    // Adapter skips the .standard-markdown inside <details> and returns the prose one.
    const fakeDoc = {
      querySelectorAll(sel: string) {
        if (sel === '.standard-markdown') {
          return turn.querySelectorAll('.standard-markdown');
        }
        return [];
      },
    } as unknown as Document;
    expect(adapter.extractLatestReply(fakeDoc)).toContain('أستطيع أن أكون');
    expect(adapter.extractLatestReply(fakeDoc)).not.toContain('سأكتب لك العرض');
  });

  it('waits asynchronously for the Send button to become enabled', async () => {
    let calls = 0;
    const fakeBtn = { click() {} } as unknown as HTMLElement;
    const fakeDoc = {} as Document;
    const found = await waitForSendButton(
      fakeDoc,
      () => {
        calls += 1;
        return calls >= 3 ? fakeBtn : null;
      },
      2_000
    );
    expect(found).toBe(fakeBtn);
    expect(calls).toBeGreaterThanOrEqual(3);
  });

  it('excludes voice/dictate/mic buttons from ChatGPT and Gemini send selectors', () => {
    const gpt = getAiProviderAdapter('chatgpt').sendButtonSelectors.join(' ');
    const gem = getAiProviderAdapter('gemini').sendButtonSelectors.join(' ');
    expect(gpt).toContain('voice');
    expect(gpt).toContain('dictat');
    expect(gem).toContain('voice');
    expect(gem).toContain('mic');
  });

  it('extracts ChatGPT Writing card replies and skips user prompt turns', () => {
    const txt = (v: string) => new MiniNode(3, v);
    const el = (tag: string, attrs: Record<string, string>, ...kids: MiniNode[]) =>
      new MiniElement(tag, attrs, kids);

    const userTurn = el(
      'article',
      { 'data-testid': 'conversation-turn-1', 'data-turn': 'user' },
      el('div', { 'data-message-author-role': 'user' }, txt('Write a focused proposal'))
    );
    const writingCard = el(
      'div',
      { 'data-testid': 'writing-block-card', role: 'status' },
      el('div', {}, txt('Writing')),
      el('button', {}, txt('Copy')),
      el(
        'div',
        { class: 'markdown' },
        el('p', {}, txt('قرأت تفاصيل مشروع ARKAN بعناية.')),
        el('ul', {}, el('li', {}, txt('Frontend: Next.js')))
      )
    );
    const assistantWrap = el(
      'div',
      { 'data-testid': 'conversation-turn-2' },
      el('div', {}, txt('Worked for 38s')),
      writingCard
    );

    const gpt = getAiProviderAdapter('chatgpt');
    const fakeDoc = {
      querySelectorAll(sel: string) {
        if (sel === '[data-testid*="writing"] .markdown') {
          return assistantWrap.querySelectorAll('.markdown');
        }
        if (sel === 'article[data-testid^="conversation-turn-"]') {
          return [userTurn];
        }
        return [];
      },
    } as unknown as Document;

    const reply = gpt.extractLatestReply(fakeDoc);
    expect(reply).toContain('قرأت تفاصيل مشروع ARKAN بعناية.');
    expect(reply).toContain('- Frontend: Next.js');
    expect(reply).not.toContain('Worked for 38s');
    expect(reply).not.toContain('Write a focused proposal');

    // Also verify the generic turn fallback skips user-only turns.
    const userOnlyDoc = {
      querySelectorAll(sel: string) {
        if (sel === 'article[data-testid^="conversation-turn-"]') {
          return [userTurn];
        }
        return [];
      },
    } as unknown as Document;
    expect(gpt.extractLatestReply(userOnlyDoc)).toBe('');
  });

  it('does not false-positive login detection when chat sidebar contains Arabic login words', () => {
    const gpt = getAiProviderAdapter('chatgpt');
    const prevHtmlEl = (globalThis as any).HTMLElement;
    class FakeEl {
      hidden = false;
      style = { display: '', visibility: '' };
      isConnected = true;
      isContentEditable = true;
      classList = { contains: (c: string) => c === 'ProseMirror' };
      constructor(public attrs: Record<string, string> = {}) {}
      hasAttribute(k: string) {
        return k in this.attrs;
      }
      getAttribute(k: string) {
        return this.attrs[k] ?? null;
      }
    }
    (globalThis as any).HTMLElement = FakeEl;
    try {
      const editor = new FakeEl({ id: 'prompt-textarea', contenteditable: 'true' });
      const disabledBtn = new FakeEl({ disabled: '' });
      const enabledBtn = new FakeEl({});
      const doc = {
        body: { textContent: 'نظام تسجيل الدخول للمنصة' },
        querySelector: () => null,
        querySelectorAll(sel: string) {
          if (sel === '#prompt-textarea[contenteditable="true"]') return [editor];
          if (sel === 'button[data-testid="send-button"]') return [disabledBtn];
          if (sel === 'button[data-testid="composer-submit-button"]') return [enabledBtn];
          return [];
        },
      } as unknown as Document;

      expect(gpt.detectLogin(doc)).toBe(false);
      expect(gpt.findSendButton(doc)).toBe(enabledBtn as unknown as HTMLElement);
    } finally {
      (globalThis as any).HTMLElement = prevHtmlEl;
    }
  });

  it('ignores pre-existing assistant/welcome blocks (priorReply) until new reply text appears', async () => {
    vi.useFakeTimers();
    const prevHtmlEl = (globalThis as any).HTMLElement;
    const prevTextArea = (globalThis as any).HTMLTextAreaElement;
    const prevInput = (globalThis as any).HTMLInputElement;

    class FakeDomEl {
      hidden = false;
      disabled = false;
      readOnly = false;
      isConnected = true;
      isContentEditable = true;
      style = { display: '', visibility: '' };
      textContent = '';
      innerText = '';
      clicked = 0;
      classList = { contains: (c: string) => c === 'ProseMirror' };
      constructor(public attrs: Record<string, string> = {}) {}
      hasAttribute(k: string) {
        return k in this.attrs;
      }
      getAttribute(k: string) {
        return this.attrs[k] ?? null;
      }
      focus() {}
      click() {
        this.clicked += 1;
      }
      dispatchEvent() {
        return true;
      }
    }

    (globalThis as any).HTMLElement = FakeDomEl;
    (globalThis as any).HTMLTextAreaElement = undefined;
    (globalThis as any).HTMLInputElement = undefined;

    try {
      const txt = (v: string) => new MiniNode(3, v);
      const el = (
        tag: string,
        attrs: Record<string, string>,
        ...kids: MiniNode[]
      ) => new MiniElement(tag, attrs, kids);

      const editor = new FakeDomEl({ contenteditable: 'true' });
      const sendBtn = new FakeDomEl({ 'aria-label': 'Send message' });
      const stopBtn = new FakeDomEl({ 'aria-label': 'Stop response' });
      let showStop = false;

      const welcomeBlock = el(
        'div',
        { class: 'standard-markdown' },
        el('p', {}, txt('Welcome! How can I help you today?'))
      );
      const replyBlocks: MiniElement[] = [welcomeBlock];

      const doc = {
        location: { hostname: 'claude.ai', href: 'https://claude.ai/new' },
        body: { textContent: '' },
        querySelector: () => null,
        querySelectorAll(sel: string) {
          if (sel === 'div.ProseMirror[contenteditable="true"]') return [editor];
          if (sel === 'button[aria-label="Send message"]') return [sendBtn];
          if (sel === 'button[aria-label="Stop response"]') {
            return showStop ? [stopBtn] : [];
          }
          if (sel === '.standard-markdown') return replyBlocks;
          return [];
        },
      } as unknown as Document;

      const progressStatuses: string[] = [];
      const taskPromise = runAiTaskInDocument(
        {
          id: 'ai-prior-1',
          provider: 'claude',
          prompt: 'Draft a proposal for a Rust project',
          autoClick: true,
          timeoutMs: 10_000,
        },
        doc,
        (p) => progressStatuses.push(p.status)
      );

      // Advance past the 150ms hydration check and wait 3s (> 1.5s SETTLE_NO_STOP_BTN_MS).
      // Also flicker stop button briefly while only welcomeBlock is in DOM.
      await vi.advanceTimersByTimeAsync(200);
      expect(sendBtn.clicked).toBe(1);
      expect(progressStatuses).toEqual(['injected', 'clicked']);

      showStop = true;
      await vi.advanceTimersByTimeAsync(400);
      showStop = false;
      await vi.advanceTimersByTimeAsync(2_500);

      let settledEarly = false;
      void taskPromise.then(() => {
        settledEarly = true;
      });
      await Promise.resolve();
      expect(settledEarly).toBe(false);

      // Now mount the real new assistant reply and verify it settles on the new text.
      replyBlocks.push(
        el(
          'div',
          { class: 'standard-markdown' },
          el('p', {}, txt('Here is your tailored Rust proposal.'))
        )
      );
      await vi.advanceTimersByTimeAsync(1_000);

      const outcome = await taskPromise;
      expect(outcome.status).toBe('completed');
      expect(outcome.output).toBe('Here is your tailored Rust proposal.');
    } finally {
      (globalThis as any).HTMLElement = prevHtmlEl;
      (globalThis as any).HTMLTextAreaElement = prevTextArea;
      (globalThis as any).HTMLInputElement = prevInput;
      vi.useRealTimers();
    }
  });

  it('times out cleanly instead of completing with priorReply when no new assistant reply ever appears', async () => {
    vi.useFakeTimers();
    const prevHtmlEl = (globalThis as any).HTMLElement;
    const prevTextArea = (globalThis as any).HTMLTextAreaElement;
    const prevInput = (globalThis as any).HTMLInputElement;

    class FakeDomEl {
      hidden = false;
      disabled = false;
      readOnly = false;
      isConnected = true;
      isContentEditable = true;
      style = { display: '', visibility: '' };
      textContent = '';
      innerText = '';
      classList = { contains: (c: string) => c === 'ProseMirror' };
      constructor(public attrs: Record<string, string> = {}) {}
      hasAttribute(k: string) {
        return k in this.attrs;
      }
      getAttribute(k: string) {
        return this.attrs[k] ?? null;
      }
      focus() {}
      click() {}
      dispatchEvent() {
        return true;
      }
    }

    (globalThis as any).HTMLElement = FakeDomEl;
    (globalThis as any).HTMLTextAreaElement = undefined;
    (globalThis as any).HTMLInputElement = undefined;

    try {
      const txt = (v: string) => new MiniNode(3, v);
      const el = (
        tag: string,
        attrs: Record<string, string>,
        ...kids: MiniNode[]
      ) => new MiniElement(tag, attrs, kids);

      const editor = new FakeDomEl({ contenteditable: 'true' });
      const sendBtn = new FakeDomEl({ 'aria-label': 'Send message' });
      const welcomeBlock = el(
        'div',
        { class: 'standard-markdown' },
        el('p', {}, txt('Pre-existing welcome card'))
      );

      const doc = {
        location: { hostname: 'claude.ai', href: 'https://claude.ai/new' },
        body: { textContent: '' },
        querySelector: () => null,
        querySelectorAll(sel: string) {
          if (sel === 'div.ProseMirror[contenteditable="true"]') return [editor];
          if (sel === 'button[aria-label="Send message"]') return [sendBtn];
          if (sel === '.standard-markdown') return [welcomeBlock];
          return [];
        },
      } as unknown as Document;

      const taskPromise = runAiTaskInDocument(
        {
          id: 'ai-prior-timeout',
          provider: 'claude',
          prompt: 'Draft a proposal',
          autoClick: true,
          timeoutMs: 3_000,
        },
        doc,
        () => {}
      );

      await vi.advanceTimersByTimeAsync(3_500);
      const outcome = await taskPromise;
      expect(outcome.status).toBe('timeout');
      expect(outcome.output).toBeUndefined();
    } finally {
      (globalThis as any).HTMLElement = prevHtmlEl;
      (globalThis as any).HTMLTextAreaElement = prevTextArea;
      (globalThis as any).HTMLInputElement = prevInput;
      vi.useRealTimers();
    }
  });
});

import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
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
  BRIDGE_PROTOCOL_VERSION,
  type BridgeMessage,
} from '../src/bridge/protocol';
import { RadarBridgeClient, type BufferedResult } from '../src/bridge/client';
import { extractTextExcludingNodes } from '../src/entities/ai/provider-adapter';
import { getAiProviderAdapter } from '../src/entities/ai/provider-registry';
import { waitForSendButton } from '../src/ai-bridge';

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
  private listeners = new Map<string, Array<(ev: any) => void>>();

  constructor(public readonly url: string) {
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
    this.readyState = 3;
    this.emit('close', { code, reason });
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
          protocol_version: 1,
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
      protocol_version: 1,
      token: 'tok-abc',
    });

    ws.emit('message', {
      data: JSON.stringify({ kind: 'auth_ok', protocol_version: 1 }),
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
});

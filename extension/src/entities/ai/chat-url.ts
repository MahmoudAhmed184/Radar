export type BridgeAiProvider = 'claude' | 'chatgpt' | 'gemini';

const FRESH_CHAT_URLS: Record<BridgeAiProvider, string> = {
  claude: 'https://claude.ai/new',
  chatgpt: 'https://chatgpt.com/',
  gemini: 'https://gemini.google.com/app',
};

const AI_CHAT_HOSTS = [
  'claude.ai',
  'chatgpt.com',
  'chat.openai.com',
  'gemini.google.com',
] as const;

export const AI_HOST_PATTERNS: Record<BridgeAiProvider, readonly string[]> = {
  claude: ['https://claude.ai/*'],
  chatgpt: ['https://chatgpt.com/*', 'https://chat.openai.com/*'],
  gemini: ['https://gemini.google.com/*'],
};

export function isAllowedAiChatHost(hostname: string): boolean {
  const normalized = hostname.trim().toLowerCase();
  return AI_CHAT_HOSTS.some((host) => normalized === host);
}

export function getFreshChatUrl(provider: BridgeAiProvider): string {
  return FRESH_CHAT_URLS[provider];
}

export function resolveProviderFromHostname(
  hostname: string
): BridgeAiProvider | null {
  const host = hostname.trim().toLowerCase();
  if (host === 'claude.ai') return 'claude';
  if (host === 'chatgpt.com' || host === 'chat.openai.com') return 'chatgpt';
  if (host === 'gemini.google.com') return 'gemini';
  return null;
}

export interface TabLike {
  id?: number;
  url?: string;
  pendingUrl?: string;
  active?: boolean;
  status?: string;
}

export function isFreshChatUrl(
  rawUrl: unknown,
  provider: BridgeAiProvider
): boolean {
  if (typeof rawUrl !== 'string' || !rawUrl.trim()) {
    return false;
  }
  try {
    const url = new URL(rawUrl.trim());
    if (url.protocol !== 'https:') return false;
    if (resolveProviderFromHostname(url.hostname) !== provider) return false;
    const path = url.pathname.replace(/\/+$/, '') || '/';
    switch (provider) {
      case 'claude':
        return path === '/' || path === '/new';
      case 'chatgpt':
        return path === '/';
      case 'gemini':
        return (
          path === '/' ||
          path === '/app' ||
          /^\/u\/\d+(?:\/app)?$/.test(path)
        );
    }
  } catch {
    return false;
  }
}

export function isTabFreshChatUrl(
  tab: TabLike,
  provider: BridgeAiProvider
): boolean {
  const pending = typeof tab.pendingUrl === 'string' ? tab.pendingUrl.trim() : '';
  if (pending) {
    return isFreshChatUrl(pending, provider);
  }
  return isFreshChatUrl(tab.url, provider);
}

export function pickReusableFreshChatTab<T extends TabLike>(
  tabs: readonly T[],
  provider: BridgeAiProvider,
  claimedTabIds: ReadonlySet<number>
): T | null {
  let fallback: T | null = null;
  for (const tab of tabs) {
    if (!tab.id || claimedTabIds.has(tab.id)) continue;
    if (!isTabFreshChatUrl(tab, provider)) continue;
    if (tab.active) return tab;
    if (!fallback) fallback = tab;
  }
  return fallback;
}

export interface TabWaitSource<T extends TabLike> {
  queryAll(): Promise<readonly T[]>;
  subscribe(onChange: () => void): () => void;
}

/**
 * Finds the fresh chat tab Radar desktop just launched: checks immediately (0ms),
 * then reacts instantaneously to tab creation/update events with a short safety
 * poll so Chromium cold-start latency never spawns a duplicate leftover tab.
 */
export async function waitForLaunchedFreshChatTab<T extends TabLike>(
  source: TabWaitSource<T>,
  provider: BridgeAiProvider,
  claimedTabIds: ReadonlySet<number>,
  timeoutMs = 3_000,
  safetyPollMs = 100
): Promise<T | null> {
  const check = async (): Promise<T | null> => {
    try {
      const tabs = await source.queryAll();
      return pickReusableFreshChatTab(tabs, provider, claimedTabIds);
    } catch {
      return null;
    }
  };

  const immediate = await check();
  if (immediate) return immediate;

  return new Promise<T | null>((resolve) => {
    let settled = false;
    let checking = false;
    let pendingRecheck = false;

    const finish = (tab: T | null) => {
      if (settled) return;
      settled = true;
      clearTimeout(timeoutId);
      clearInterval(pollId);
      unsubscribe();
      resolve(tab);
    };

    const runCheck = () => {
      if (settled) return;
      if (checking) {
        pendingRecheck = true;
        return;
      }
      checking = true;
      void check().then((match) => {
        checking = false;
        if (match) {
          finish(match);
          return;
        }
        if (pendingRecheck && !settled) {
          pendingRecheck = false;
          runCheck();
        }
      });
    };

    const unsubscribe = source.subscribe(runCheck);
    const pollId = setInterval(runCheck, safetyPollMs);
    const timeoutId = setTimeout(() => finish(null), timeoutMs);
  });
}

export function normalizeAiChatUrl(
  value: unknown,
  fallbackProvider: BridgeAiProvider = 'claude'
): string {
  const fallback = FRESH_CHAT_URLS[fallbackProvider];
  if (typeof value !== 'string' || !value.trim()) {
    return fallback;
  }
  try {
    const url = new URL(value.trim());
    if (url.protocol !== 'https:' || !isAllowedAiChatHost(url.hostname)) {
      return fallback;
    }
    url.username = '';
    url.password = '';
    url.hash = '';
    return url.href;
  } catch {
    return fallback;
  }
}

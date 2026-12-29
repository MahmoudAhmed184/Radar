import type { MarketplacePlatform } from '../../bridge/protocol';

export const MARKETPLACE_HOSTS: Record<MarketplacePlatform, string> = {
  mostaql: 'mostaql.com',
  khamsat: 'khamsat.com',
  nafezly: 'nafezly.com',
  kafiil: 'kafiil.com',
};

export const MARKETPLACE_HOST_PATTERNS: Record<
  MarketplacePlatform,
  readonly string[]
> = {
  mostaql: ['https://mostaql.com/*'],
  khamsat: ['https://khamsat.com/*'],
  nafezly: ['https://nafezly.com/*'],
  kafiil: ['https://kafiil.com/*'],
};

export const ALL_MARKETPLACE_PLATFORMS: readonly MarketplacePlatform[] = [
  'mostaql',
  'khamsat',
  'nafezly',
  'kafiil',
];

/**
 * Canonical per-platform read-only HTTPS GET path prefixes for `#14` `auth_fetch`.
 * Note: `"/"` matches the exact root path only, never as a wildcard.
 */
export const AUTH_FETCH_ALLOWED_PREFIXES: Record<
  MarketplacePlatform,
  readonly string[]
> = {
  mostaql: ['/', '/dashboard/bids', '/project/', '/projects', '/u/'],
  khamsat: ['/user/', '/requests', '/notifications'],
  nafezly: ['/', '/project/', '/projects', '/u/', '/my/', '/deals/'],
  kafiil: ['/u/', '/user/', '/project/', '/projects'],
};

/**
 * Known cross-host SSO / login redirect hosts checked before `scripting.executeScript`
 * so login redirects return `login_required` without triggering host-permission errors.
 */
export const KNOWN_LOGIN_HOSTS = ['accounts.hsoub.com'] as const;

export function resolveMarketplaceFromHostname(
  hostname: string
): MarketplacePlatform | null {
  const host = hostname.trim().toLowerCase();
  for (const platform of ALL_MARKETPLACE_PLATFORMS) {
    if (host === MARKETPLACE_HOSTS[platform]) {
      return platform;
    }
  }
  return null;
}

export function isKnownLoginRedirectUrl(rawUrl: string | undefined): boolean {
  if (!rawUrl || !rawUrl.trim()) return false;
  try {
    const url = new URL(rawUrl.trim());
    const host = url.hostname.toLowerCase();
    if (KNOWN_LOGIN_HOSTS.some((loginHost) => host === loginHost)) {
      return true;
    }
    const path = url.pathname.toLowerCase();
    return (
      path === '/login' ||
      path.startsWith('/login/') ||
      path === '/signin' ||
      path.startsWith('/signin/') ||
      path === '/auth/login' ||
      path.startsWith('/auth/login/')
    );
  } catch {
    return false;
  }
}

export function validateAuthFetchUrl(
  platform: MarketplacePlatform,
  rawUrl: string,
  method = 'GET'
): { ok: true; url: URL } | { ok: false; error: string } {
  if (method.trim().toUpperCase() !== 'GET') {
    return { ok: false, error: `Only GET method is allowed (got ${method})` };
  }
  const trimmed = rawUrl.trim();
  if (!trimmed) {
    return { ok: false, error: 'URL is empty' };
  }
  if (trimmed.includes('#')) {
    return { ok: false, error: 'URL fragments are forbidden' };
  }

  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return { ok: false, error: 'Invalid URL' };
  }

  if (parsed.protocol !== 'https:') {
    return { ok: false, error: 'Only HTTPS URLs are allowed' };
  }
  if (parsed.username || parsed.password) {
    return { ok: false, error: 'Embedded URL credentials are forbidden' };
  }
  if (parsed.port !== '') {
    return { ok: false, error: 'Explicit URL ports are forbidden' };
  }
  if (parsed.hash !== '') {
    return { ok: false, error: 'URL fragments are forbidden' };
  }

  const expectedHost = MARKETPLACE_HOSTS[platform];
  if (parsed.hostname.toLowerCase() !== expectedHost) {
    return {
      ok: false,
      error: `Host ${parsed.hostname} is not allowed for ${platform}`,
    };
  }

  const afterScheme = trimmed.includes('://') ? trimmed.split('://')[1] : '';
  const slashIdx = afterScheme.indexOf('/');
  const rawPath =
    slashIdx === -1 ? '' : afterScheme.slice(slashIdx).split('?')[0];
  const rawPathLower = rawPath.toLowerCase();
  if (
    rawPathLower.includes('..') ||
    rawPathLower.includes('\\') ||
    rawPathLower.includes('//') ||
    rawPathLower.includes('%2e') ||
    rawPathLower.includes('%2f') ||
    rawPathLower.includes('%5c')
  ) {
    return { ok: false, error: 'Disallowed path sequence in URL' };
  }

  const prefixes = AUTH_FETCH_ALLOWED_PREFIXES[platform];
  const allowed = prefixes.some((prefix) => {
    if (prefix === '/') {
      return parsed.pathname === '/';
    }
    if (prefix.endsWith('/')) {
      return parsed.pathname.startsWith(prefix);
    }
    return (
      parsed.pathname === prefix || parsed.pathname.startsWith(`${prefix}/`)
    );
  });

  if (!allowed) {
    return {
      ok: false,
      error: `Path ${parsed.pathname} is not allowlisted for ${platform}`,
    };
  }

  return { ok: true, url: parsed };
}

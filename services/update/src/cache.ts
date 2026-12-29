import type { ReleaseChannel } from "./types.ts";

export interface CachedManifest {
  channel: ReleaseChannel;
  body: string;
  etag: string;
  contentLength: number;
  expiresAtMs: number;
}

/**
 * Short-TTL in-memory read cache for rendered `schema: 1` manifest responses per
 * `(channel, target, arch)` key (#107). Bounded to prevent unbounded memory growth and
 * invalidated immediately on `/api/publish` and `/admin/*` mutations.
 */
export class ManifestReadCache {
  private readonly entries = new Map<string, CachedManifest>();
  private readonly maxEntries: number;
  private readonly nowMs: () => number;

  constructor(options?: { maxEntries?: number; nowMs?: () => number }) {
    this.maxEntries = options?.maxEntries ?? 64;
    this.nowMs = options?.nowMs ?? (() => Date.now());
  }

  get(key: string): CachedManifest | null {
    const entry = this.entries.get(key);
    if (!entry) {
      return null;
    }
    if (this.nowMs() >= entry.expiresAtMs) {
      this.entries.delete(key);
      return null;
    }
    return entry;
  }

  set(key: string, value: Omit<CachedManifest, "expiresAtMs">, ttlSeconds: number): CachedManifest {
    const ttlMs = Math.max(1, ttlSeconds) * 1000;
    const entry: CachedManifest = {
      ...value,
      expiresAtMs: this.nowMs() + ttlMs,
    };
    if (this.entries.size >= this.maxEntries && !this.entries.has(key)) {
      const oldestKey = this.entries.keys().next().value;
      if (oldestKey !== undefined) {
        this.entries.delete(oldestKey);
      }
    }
    this.entries.set(key, entry);
    return entry;
  }

  invalidateChannel(channel: ReleaseChannel): void {
    for (const [key, value] of this.entries.entries()) {
      if (value.channel === channel) {
        this.entries.delete(key);
      }
    }
  }

  clear(): void {
    this.entries.clear();
  }

  size(): number {
    return this.entries.size;
  }
}

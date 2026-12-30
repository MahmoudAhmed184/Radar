import { ManifestReadCache } from "./cache.ts";
import {
  compareSemver,
  constantTimeEqual,
  decodeEd25519Key32,
  importEd25519PublicKey,
  isValidSha256Hex,
  parseSemver,
  patchSigningMessage,
  sha256Hex,
  targetSigningMessage,
  verifyEd25519Base64,
} from "./crypto.ts";
import { GitHubOidcVerifier, OidcAuthError } from "./oidc.ts";
import {
  D1UpdateStorage,
  StorageNotFoundError,
  StorageUnavailableError,
  type UpdateStorage,
} from "./storage.ts";
import { createPrivacySafeLogger } from "./telemetry.ts";
import type {
  AdminActivateInput,
  AdminMinimumInput,
  AdminRolloutInput,
  Env,
  PrivacySafeLogger,
  PublishReleaseInput,
  ReleaseChannel,
  RuneUpdateManifestV1,
  SignedPatchDescriptor,
  SignedTargetDescriptor,
} from "./types.ts";

export interface UpdateServiceDeps {
  storage?: UpdateStorage;
  cache?: ManifestReadCache;
  oidcVerifier?: GitHubOidcVerifier;
  logger?: PrivacySafeLogger;
  fetchFn?: typeof fetch;
  nowSeconds?: () => number;
}

const VALID_CHANNELS = new Set<ReleaseChannel>(["stable", "beta"]);
const MAX_JSON_BODY_BYTES = 256 * 1024;

function parseChannel(raw: string): ReleaseChannel | null {
  const lower = raw.trim().toLowerCase();
  return VALID_CHANNELS.has(lower as ReleaseChannel) ? (lower as ReleaseChannel) : null;
}

function normalizeTargetOs(raw: string): "linux" | "macos" | "windows" | null {
  switch (raw.trim().toLowerCase()) {
    case "linux":
      return "linux";
    case "macos":
    case "darwin":
      return "macos";
    case "windows":
    case "win32":
      return "windows";
    default:
      return null;
  }
}

function normalizeArch(raw: string): "x86_64" | "aarch64" | null {
  switch (raw.trim().toLowerCase()) {
    case "x86_64":
    case "x64":
    case "amd64":
      return "x86_64";
    case "aarch64":
    case "arm64":
      return "aarch64";
    default:
      return null;
  }
}

/**
 * Selects target keys from `allTargets` belonging to `(targetOs, arch)`.
 * Supports both canonical short aliases (`linux-x64-zst`, `macos-arm64-zst`, `windows-x64-zst`),
 * long arch aliases (`linux-x86_64-zst`, `macos-aarch64`, `windows-x86_64`), and `rune-update`'s
 * `darwin-*` aliases (`darwin-aarch64`, `darwin-aarch64-dmg`, `darwin-x86_64`) for macOS.
 */
export function filterTargetsForPlatform(
  allTargets: Record<string, SignedTargetDescriptor>,
  targetOs: "linux" | "macos" | "windows",
  arch: "x86_64" | "aarch64",
): Record<string, SignedTargetDescriptor> {
  const archTokens = arch === "x86_64" ? ["x64", "x86_64"] : ["arm64", "aarch64"];
  const osTokens = targetOs === "macos" ? ["macos", "darwin"] : [targetOs];
  const prefixes = osTokens.flatMap((os) => archTokens.map((a) => `${os}-${a}`));
  const filtered: Record<string, SignedTargetDescriptor> = {};
  for (const [key, descriptor] of Object.entries(allTargets)) {
    const lower = key.toLowerCase();
    if (prefixes.some((p) => lower === p || lower.startsWith(`${p}-`))) {
      filtered[key] = descriptor;
    }
  }
  return filtered;
}

function isAllowedAssetUrl(raw: string): boolean {
  try {
    const parsed = new URL(raw);
    const isLoopback =
      parsed.hostname === "localhost" ||
      parsed.hostname === "127.0.0.1" ||
      parsed.hostname === "::1" ||
      parsed.hostname === "[::1]";
    return parsed.protocol === "https:" || (parsed.protocol === "http:" && isLoopback);
  } catch {
    return false;
  }
}

function parseIntEnv(raw: string | undefined, fallback: number, min: number, max: number): number {
  if (!raw) return fallback;
  const n = Number.parseInt(raw, 10);
  if (!Number.isFinite(n)) return fallback;
  return Math.max(min, Math.min(max, n));
}

async function readJsonBody<T>(request: Request): Promise<T> {
  const text = await request.text();
  if (new TextEncoder().encode(text).byteLength > MAX_JSON_BODY_BYTES) {
    throw new Error("Request body exceeds 256 KiB limit");
  }
  return JSON.parse(text) as T;
}

function jsonResponse(
  status: number,
  body: unknown,
  extraHeaders?: Record<string, string>,
): Response {
  const payload = JSON.stringify(body);
  return new Response(payload, {
    status,
    headers: {
      "Content-Type": "application/json; charset=utf-8",
      "Cache-Control": "no-store",
      ...extraHeaders,
    },
  });
}

function validatePublishPayload(raw: unknown): PublishReleaseInput {
  if (!raw || typeof raw !== "object") {
    throw new Error("Publish payload must be a JSON object");
  }
  const obj = raw as Record<string, unknown>;
  const channel = typeof obj.channel === "string" ? parseChannel(obj.channel) : null;
  if (!channel) {
    throw new Error("Publish payload requires channel 'stable' or 'beta'");
  }
  if (typeof obj.version !== "string" || !parseSemver(obj.version)) {
    throw new Error("Publish payload requires a valid SemVer version");
  }
  if (
    typeof obj.sequence !== "number" ||
    !Number.isSafeInteger(obj.sequence) ||
    obj.sequence < 1
  ) {
    throw new Error("Publish payload requires a positive integer sequence");
  }
  if (!obj.targets || typeof obj.targets !== "object" || Array.isArray(obj.targets)) {
    throw new Error("Publish payload requires a non-empty targets map");
  }
  const rawTargets = obj.targets as Record<string, unknown>;
  const targetEntries = Object.entries(rawTargets);
  if (targetEntries.length === 0) {
    throw new Error("Publish payload targets map must not be empty");
  }

  const targets: Record<string, SignedTargetDescriptor> = {};
  for (const [key, val] of targetEntries) {
    if (!key.trim() || !val || typeof val !== "object" || Array.isArray(val)) {
      throw new Error(`Invalid target descriptor for '${key}'`);
    }
    const t = val as Record<string, unknown>;
    if (typeof t.url !== "string" || !isAllowedAssetUrl(t.url)) {
      throw new Error(`Target '${key}' must carry an https:// URL`);
    }
    if (typeof t.size !== "number" || !Number.isSafeInteger(t.size) || t.size <= 0) {
      throw new Error(`Target '${key}' must carry a positive integer size`);
    }
    if (typeof t.sha256 !== "string" || !isValidSha256Hex(t.sha256)) {
      throw new Error(`Target '${key}' must carry a 64-char hex sha256`);
    }
    if (typeof t.signature !== "string" || t.signature.trim().length === 0) {
      throw new Error(`Target '${key}' must carry a non-empty Ed25519 signature`);
    }
    const descriptor: SignedTargetDescriptor = {
      url: t.url,
      size: t.size,
      sha256: t.sha256.toLowerCase(),
      signature: t.signature.trim(),
    };
    if (t.patches !== undefined) {
      if (!Array.isArray(t.patches)) {
        throw new Error(`Target '${key}' patches must be an array`);
      }
      const patches: SignedPatchDescriptor[] = [];
      for (const rawPatch of t.patches) {
        if (!rawPatch || typeof rawPatch !== "object" || Array.isArray(rawPatch)) {
          throw new Error(`Invalid patch entry on target '${key}'`);
        }
        const p = rawPatch as Record<string, unknown>;
        if (p.format !== "rnpatch-v1" && p.format !== "ocpatch-v1") {
          throw new Error(`Unsupported patch format on target '${key}'`);
        }
        if (typeof p.url !== "string" || !isAllowedAssetUrl(p.url)) {
          throw new Error(`Patch on target '${key}' must carry an https:// URL`);
        }
        if (typeof p.size !== "number" || !Number.isSafeInteger(p.size) || p.size <= 0) {
          throw new Error(`Patch on target '${key}' must carry a positive integer size`);
        }
        if (
          typeof p.sha256 !== "string" ||
          !isValidSha256Hex(p.sha256) ||
          typeof p.from_sha256 !== "string" ||
          !isValidSha256Hex(p.from_sha256)
        ) {
          throw new Error(`Patch on target '${key}' must carry valid sha256 and from_sha256`);
        }
        if (typeof p.signature !== "string" || p.signature.trim().length === 0) {
          throw new Error(`Patch on target '${key}' must carry a non-empty Ed25519 signature`);
        }
        const patchDesc: SignedPatchDescriptor = {
          format: p.format,
          url: p.url,
          size: p.size,
          sha256: p.sha256.toLowerCase(),
          from_sha256: p.from_sha256.toLowerCase(),
          signature: p.signature.trim(),
        };
        if (typeof p.from_version === "string" && p.from_version.trim()) {
          patchDesc.from_version = p.from_version.trim();
        }
        patches.push(patchDesc);
      }
      if (patches.length > 0) {
        descriptor.patches = patches;
      }
    }
    targets[key] = descriptor;
  }

  let rolloutPercent: number | undefined;
  if (obj.rollout_percent !== undefined) {
    if (
      typeof obj.rollout_percent !== "number" ||
      !Number.isSafeInteger(obj.rollout_percent) ||
      obj.rollout_percent < 0 ||
      obj.rollout_percent > 100
    ) {
      throw new Error("rollout_percent must be an integer in 0..=100");
    }
    rolloutPercent = obj.rollout_percent;
  }

  return {
    channel,
    version: obj.version.trim(),
    sequence: obj.sequence,
    notes: typeof obj.notes === "string" ? obj.notes : undefined,
    targets,
    activate: obj.activate === undefined ? true : Boolean(obj.activate),
    rollout_percent: rolloutPercent,
  };
}

async function verifyPublishedSignaturesIfConfigured(
  input: PublishReleaseInput,
  env: Env,
): Promise<void> {
  const rawKeys = env.ED25519_PUBLIC_KEYS?.trim();
  if (!rawKeys) {
    return;
  }
  const app = (env.APP_ID ?? "radar-desktop").trim();
  const artifact = (env.ARTIFACT_ID ?? "radar-desktop").trim();
  const keyStrings = rawKeys
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
  const cryptoKeys: CryptoKey[] = [];
  for (const ks of keyStrings) {
    const rawVal = ks.includes("=") ? ks.slice(ks.indexOf("=") + 1).trim() : ks;
    cryptoKeys.push(await importEd25519PublicKey(decodeEd25519Key32(rawVal)));
  }
  if (cryptoKeys.length === 0) {
    return;
  }

  for (const [targetKey, desc] of Object.entries(input.targets)) {
    const msg = targetSigningMessage({
      app,
      artifact,
      channel: input.channel,
      sequence: input.sequence,
      version: input.version,
      targetKey,
      size: desc.size,
      sha256Hex: desc.sha256,
    });
    const ok = await verifyEd25519Base64(cryptoKeys, msg, desc.signature);
    if (!ok) {
      throw new Error(`Ed25519 signature verification failed for target '${targetKey}'`);
    }
    if (desc.patches) {
      for (const patch of desc.patches) {
        const patchMsg = patchSigningMessage({
          app,
          artifact,
          channel: input.channel,
          sequence: input.sequence,
          version: input.version,
          targetKey,
          patchFormat: patch.format,
          fromSha256Hex: patch.from_sha256,
          targetSha256Hex: desc.sha256,
          patchSize: patch.size,
          patchSha256Hex: patch.sha256,
        });
        const patchOk = await verifyEd25519Base64(cryptoKeys, patchMsg, patch.signature);
        if (!patchOk) {
          throw new Error(
            `Ed25519 signature verification failed for delta patch on target '${targetKey}'`,
          );
        }
      }
    }
  }
}

function checkAdminAuth(request: Request, env: Env): { ok: true } | { ok: false; status: number; code: string } {
  const expected = env.ADMIN_TOKEN?.trim();
  if (!expected) {
    return { ok: false, status: 503, code: "admin_unconfigured" };
  }
  const auth = request.headers.get("Authorization");
  if (!auth) {
    return { ok: false, status: 401, code: "missing_admin_token" };
  }
  const match = /^Bearer\s+([^\s]+)$/i.exec(auth.trim());
  if (!match || !match[1]) {
    return { ok: false, status: 401, code: "invalid_admin_scheme" };
  }
  if (!constantTimeEqual(match[1], expected)) {
    return { ok: false, status: 403, code: "invalid_admin_token" };
  }
  return { ok: true };
}

interface ParsedManifestRoute {
  channel: ReleaseChannel;
  targetOs?: "linux" | "macos" | "windows";
  arch?: "x86_64" | "aarch64";
  cacheKey: string;
}

function parseManifestRoute(pathname: string): ParsedManifestRoute | null {
  const clean = pathname.replace(/\/+$/, "") || "/";
  if (clean === "/latest.json") {
    return { channel: "stable", cacheKey: "stable:all:all" };
  }
  const segs = clean.split("/").filter(Boolean);
  // /v1/:channel/latest.json
  if (segs.length === 3 && segs[0] === "v1" && segs[2] === "latest.json") {
    const channel = parseChannel(segs[1]!);
    if (!channel) return null;
    return { channel, cacheKey: `${channel}:all:all` };
  }
  // /v1/:channel/:target/:arch or /v1/:channel/:target/:arch/latest.json
  if (
    (segs.length === 4 || (segs.length === 5 && segs[4] === "latest.json")) &&
    segs[0] === "v1"
  ) {
    const channel = parseChannel(segs[1]!);
    const targetOs = normalizeTargetOs(segs[2]!);
    const arch = normalizeArch(segs[3]!);
    if (!channel || !targetOs || !arch) return null;
    return {
      channel,
      targetOs,
      arch,
      cacheKey: `${channel}:${targetOs}:${arch}`,
    };
  }
  return null;
}

function matchesIfNoneMatch(header: string | undefined, currentEtag: string): boolean {
  if (!header) {
    return false;
  }
  const normalize = (tag: string) => tag.trim().replace(/^W\//i, "");
  const expected = normalize(currentEtag);
  for (const part of header.split(",")) {
    const trimmed = part.trim();
    if (trimmed === "*" || normalize(trimmed) === expected) {
      return true;
    }
  }
  return false;
}

function storageUnavailableResponse(env: Env): Response {
  const retryAfter = parseIntEnv(env.RETRY_AFTER_SECONDS, 30, 1, 3600);
  return jsonResponse(
    503,
    { error: "Update metadata storage temporarily unavailable" },
    { "Retry-After": String(retryAfter) },
  );
}

/**
 * Creates a testable Cloudflare Worker `fetch` handler for Radar's update metadata service (#107).
 *
 * Strictly enforces zero user-identifying telemetry: public manifest handlers inspect only
 * `request.method`, `url.pathname`, and `If-None-Match`.
 */
export function createUpdateServiceHandler(deps: UpdateServiceDeps = {}) {
  const cache = deps.cache ?? new ManifestReadCache();
  const oidcVerifier = deps.oidcVerifier ?? new GitHubOidcVerifier();
  const logger = deps.logger ?? createPrivacySafeLogger();

  const resolveStorage = (env: Env): UpdateStorage => {
    if (deps.storage) {
      return deps.storage;
    }
    if (!env.DB) {
      throw new StorageUnavailableError("D1 binding DB is not configured");
    }
    return new D1UpdateStorage(env.DB);
  };

  return {
    async fetch(request: Request, env: Env): Promise<Response> {
      const url = new URL(request.url);
      const pathname = url.pathname;
      const method = request.method.toUpperCase();

      if (pathname === "/health" && (method === "GET" || method === "HEAD")) {
        const body = JSON.stringify({ ok: true, service: "radar-update" });
        return new Response(method === "HEAD" ? null : body, {
          status: 200,
          headers: {
            "Content-Type": "application/json; charset=utf-8",
            "Content-Length": String(new TextEncoder().encode(body).byteLength),
            "Cache-Control": "no-store",
          },
        });
      }

      if (method === "GET" || method === "HEAD") {
        const route = parseManifestRoute(pathname);
        if (!route) {
          return jsonResponse(404, { error: "Not found" });
        }
        return handleManifestRead(request, method, route, env, resolveStorage, cache, logger);
      }

      if (method === "POST" && pathname === "/api/publish") {
        return handlePublish(request, env, resolveStorage, cache, oidcVerifier, logger, deps);
      }

      if (method === "POST" && pathname.startsWith("/admin/")) {
        return handleAdmin(request, pathname, env, resolveStorage, cache, logger);
      }

      return jsonResponse(405, { error: "Method not allowed" });
    },
  };
}

async function handleManifestRead(
  request: Request,
  method: "GET" | "HEAD",
  route: ParsedManifestRoute,
  env: Env,
  resolveStorage: (env: Env) => UpdateStorage,
  cache: ManifestReadCache,
  logger: PrivacySafeLogger,
): Promise<Response> {
  const ttlSeconds = parseIntEnv(env.CACHE_TTL_SECONDS, 60, 1, 300);
  const ifNoneMatch = request.headers.get("If-None-Match")?.trim();

  let cached = cache.get(route.cacheKey);
  let cacheStatus: "hit" | "miss" = "hit";

  if (!cached) {
    cacheStatus = "miss";
    let storage: UpdateStorage;
    try {
      storage = resolveStorage(env);
    } catch {
      logger.log({
        event: "storage_error",
        route: "/v1/manifest",
        channel: route.channel,
        target: route.targetOs,
        arch: route.arch,
        status: 503,
        error_code: "storage_unconfigured",
      });
      return storageUnavailableResponse(env);
    }

    let active;
    try {
      active = await storage.getActiveRelease(route.channel);
    } catch (err) {
      if (err instanceof StorageUnavailableError) {
        logger.log({
          event: "storage_error",
          route: "/v1/manifest",
          channel: route.channel,
          target: route.targetOs,
          arch: route.arch,
          status: 503,
          error_code: "d1_unavailable",
        });
        return storageUnavailableResponse(env);
      }
      logger.log({
        event: "storage_error",
        route: "/v1/manifest",
        channel: route.channel,
        target: route.targetOs,
        arch: route.arch,
        status: 503,
        error_code: "storage_exception",
      });
      return storageUnavailableResponse(env);
    }

    if (!active.release) {
      logger.log({
        event: "manifest_not_found",
        route: "/v1/manifest",
        channel: route.channel,
        target: route.targetOs,
        arch: route.arch,
        status: 404,
        cache: "miss",
      });
      return jsonResponse(404, { error: `No active release for channel '${route.channel}'` });
    }

    const targets =
      route.targetOs && route.arch
        ? filterTargetsForPlatform(active.release.targets, route.targetOs, route.arch)
        : active.release.targets;

    if (Object.keys(targets).length === 0) {
      logger.log({
        event: "manifest_not_found",
        route: "/v1/manifest",
        channel: route.channel,
        target: route.targetOs,
        arch: route.arch,
        status: 404,
        cache: "miss",
      });
      return jsonResponse(404, {
        error: `No target available for ${route.channel}/${route.targetOs ?? "all"}/${route.arch ?? "all"}`,
      });
    }

    const app = (env.APP_ID ?? "radar-desktop").trim();
    const artifact = (env.ARTIFACT_ID ?? "radar-desktop").trim();
    const minVer = active.state.minimum_version;
    const required = Boolean(
      minVer && (compareSemver(active.release.version, minVer) ?? -1) >= 0,
    );

    const manifest: RuneUpdateManifestV1 = {
      schema: 1,
      app,
      artifact,
      channel: route.channel,
      sequence: active.release.sequence,
      release: {
        version: active.release.version,
        rollout_percent: active.state.rollout_percent,
        required,
        ...(minVer ? { minimum_version: minVer } : {}),
        ...(active.release.notes ? { notes: active.release.notes } : {}),
        targets,
      },
    };

    const body = `${JSON.stringify(manifest, null, 2)}\n`;
    const contentLength = new TextEncoder().encode(body).byteLength;
    const etag = `"${(await sha256Hex(body)).slice(0, 32)}"`;

    cached = cache.set(
      route.cacheKey,
      { channel: route.channel, body, etag, contentLength },
      ttlSeconds,
    );
  }

  const baseHeaders: Record<string, string> = {
    "Content-Type": "application/json; charset=utf-8",
    ETag: cached.etag,
    "Cache-Control": `public, max-age=${ttlSeconds}`,
    "X-Content-Type-Options": "nosniff",
  };

  if (matchesIfNoneMatch(ifNoneMatch, cached.etag)) {
    logger.log({
      event: "manifest_not_modified",
      route: "/v1/manifest",
      channel: route.channel,
      target: route.targetOs,
      arch: route.arch,
      status: 304,
      cache: cacheStatus,
    });
    return new Response(null, { status: 304, headers: baseHeaders });
  }

  logger.log({
    event: "manifest_served",
    route: "/v1/manifest",
    channel: route.channel,
    target: route.targetOs,
    arch: route.arch,
    status: 200,
    cache: cacheStatus,
  });

  return new Response(method === "HEAD" ? null : cached.body, {
    status: 200,
    headers: {
      ...baseHeaders,
      "Content-Length": String(cached.contentLength),
    },
  });
}

async function handlePublish(
  request: Request,
  env: Env,
  resolveStorage: (env: Env) => UpdateStorage,
  cache: ManifestReadCache,
  oidcVerifier: GitHubOidcVerifier,
  logger: PrivacySafeLogger,
  deps: UpdateServiceDeps,
): Promise<Response> {
  const expectedRepository = (env.GITHUB_REPOSITORY ?? "MahmoudAhmed184/Radar").trim();
  const expectedAudience = (env.OIDC_AUDIENCE ?? "https://updates.radar.dev").trim();
  const allowedRefPrefix = (env.ALLOWED_GITHUB_REF_PREFIX ?? "refs/tags/v").trim();
  const allowedBetaRefs = (env.ALLOWED_GITHUB_BETA_REFS ?? "")
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
  const allowedWorkflowRefPrefix = env.ALLOWED_GITHUB_WORKFLOW_REF?.trim() || undefined;

  let claims;
  try {
    claims = await oidcVerifier.verifyBearerToken(request.headers.get("Authorization"), {
      expectedRepository,
      expectedAudience,
      jwksUrl: env.OIDC_JWKS_URL,
      allowedRefPrefix,
      allowedBetaRefs,
      allowedWorkflowRefPrefix,
      fetchFn: deps.fetchFn,
      nowSeconds: deps.nowSeconds,
    });
  } catch (err) {
    const code = err instanceof OidcAuthError ? err.code : "oidc_error";
    const status = code === "jwks_fetch_failed" ? 503 : 401;
    logger.log({
      event: "publish_rejected",
      route: "/api/publish",
      status,
      error_code: code,
    });
    return jsonResponse(
      status,
      { error: err instanceof Error ? err.message : "OIDC authentication failed" },
      status === 503
        ? { "Retry-After": String(parseIntEnv(env.RETRY_AFTER_SECONDS, 30, 1, 3600)) }
        : undefined,
    );
  }

  let input: PublishReleaseInput;
  try {
    const raw = await readJsonBody<unknown>(request);
    input = validatePublishPayload(raw);
  } catch (err) {
    logger.log({
      event: "publish_rejected",
      route: "/api/publish",
      status: 400,
      error_code: "invalid_payload",
    });
    return jsonResponse(400, {
      error: err instanceof Error ? err.message : "Invalid publish payload",
    });
  }

  if (!claims.ref.startsWith(allowedRefPrefix) && input.channel !== "beta") {
    logger.log({
      event: "publish_rejected",
      route: "/api/publish",
      channel: input.channel,
      status: 403,
      error_code: "ref_channel_mismatch",
    });
    return jsonResponse(403, {
      error: `OIDC ref '${claims.ref}' is only authorized to publish 'beta' channel releases`,
    });
  }

  try {
    await verifyPublishedSignaturesIfConfigured(input, env);
  } catch (err) {
    logger.log({
      event: "publish_rejected",
      route: "/api/publish",
      status: 400,
      error_code: "invalid_payload",
    });
    return jsonResponse(400, {
      error: err instanceof Error ? err.message : "Invalid publish payload",
    });
  }

  try {
    const storage = resolveStorage(env);
    const result = await storage.publishRelease(input, claims.run_id);
    cache.invalidateChannel(input.channel);
    logger.log({
      event: "publish_succeeded",
      route: "/api/publish",
      channel: input.channel,
      status: 201,
    });
    return jsonResponse(201, {
      ok: true,
      release_id: result.release.id,
      channel: result.release.channel,
      version: result.release.version,
      sequence: result.release.sequence,
      active_release_id: result.state.active_release_id,
      rollout_percent: result.state.rollout_percent,
    });
  } catch {
    logger.log({
      event: "storage_error",
      route: "/api/publish",
      channel: input.channel,
      status: 503,
      error_code: "d1_unavailable",
    });
    return storageUnavailableResponse(env);
  }
}

async function handleAdmin(
  request: Request,
  pathname: string,
  env: Env,
  resolveStorage: (env: Env) => UpdateStorage,
  cache: ManifestReadCache,
  logger: PrivacySafeLogger,
): Promise<Response> {
  const auth = checkAdminAuth(request, env);
  if (!auth.ok) {
    logger.log({
      event: "admin_rejected",
      route: pathname,
      status: auth.status,
      error_code: auth.code,
    });
    return jsonResponse(auth.status, { error: "Unauthorized" });
  }

  let storage: UpdateStorage;
  try {
    storage = resolveStorage(env);
  } catch {
    logger.log({
      event: "storage_error",
      route: pathname,
      status: 503,
      error_code: "storage_unconfigured",
    });
    return storageUnavailableResponse(env);
  }

  if (pathname === "/admin/activate") {
    let body: AdminActivateInput;
    try {
      body = await readJsonBody<AdminActivateInput>(request);
    } catch {
      return jsonResponse(400, { error: "Invalid JSON body" });
    }
    const channel = typeof body.channel === "string" ? parseChannel(body.channel) : null;
    if (!channel) {
      return jsonResponse(400, { error: "channel must be 'stable' or 'beta'" });
    }
    if (body.release_id === undefined && (!body.version || !body.version.trim())) {
      return jsonResponse(400, { error: "Provide release_id or version to activate" });
    }
    try {
      const { release, state } = await storage.activateRelease({
        channel,
        releaseId: body.release_id,
        version: body.version?.trim(),
        sequence: body.sequence,
      });
      cache.invalidateChannel(channel);
      logger.log({ event: "admin_updated", route: "/admin/activate", channel, status: 200 });
      return jsonResponse(200, { ok: true, release: { id: release.id, version: release.version, sequence: release.sequence }, state });
    } catch (err) {
      if (err instanceof StorageNotFoundError) {
        return jsonResponse(404, { error: err.message });
      }
      logger.log({ event: "storage_error", route: "/admin/activate", channel, status: 503, error_code: "d1_unavailable" });
      return storageUnavailableResponse(env);
    }
  }

  if (pathname === "/admin/minimum") {
    let body: AdminMinimumInput;
    try {
      body = await readJsonBody<AdminMinimumInput>(request);
    } catch {
      return jsonResponse(400, { error: "Invalid JSON body" });
    }
    const channel = typeof body.channel === "string" ? parseChannel(body.channel) : null;
    if (!channel) {
      return jsonResponse(400, { error: "channel must be 'stable' or 'beta'" });
    }
    let minVer: string | null = null;
    if (body.minimum_version !== null && body.minimum_version !== undefined) {
      if (typeof body.minimum_version !== "string" || !parseSemver(body.minimum_version)) {
        return jsonResponse(400, { error: "minimum_version must be a valid SemVer string or null" });
      }
      minVer = body.minimum_version.trim();
    }
    try {
      const state = await storage.setMinimumVersion(channel, minVer);
      cache.invalidateChannel(channel);
      logger.log({ event: "admin_updated", route: "/admin/minimum", channel, status: 200 });
      return jsonResponse(200, { ok: true, state });
    } catch {
      logger.log({ event: "storage_error", route: "/admin/minimum", channel, status: 503, error_code: "d1_unavailable" });
      return storageUnavailableResponse(env);
    }
  }

  if (pathname === "/admin/rollout") {
    let body: AdminRolloutInput;
    try {
      body = await readJsonBody<AdminRolloutInput>(request);
    } catch {
      return jsonResponse(400, { error: "Invalid JSON body" });
    }
    const channel = typeof body.channel === "string" ? parseChannel(body.channel) : null;
    if (!channel) {
      return jsonResponse(400, { error: "channel must be 'stable' or 'beta'" });
    }
    if (
      typeof body.rollout_percent !== "number" ||
      !Number.isSafeInteger(body.rollout_percent) ||
      body.rollout_percent < 0 ||
      body.rollout_percent > 100
    ) {
      return jsonResponse(400, { error: "rollout_percent must be an integer in 0..=100" });
    }
    try {
      const state = await storage.setRolloutPercent(channel, body.rollout_percent);
      cache.invalidateChannel(channel);
      logger.log({ event: "admin_updated", route: "/admin/rollout", channel, status: 200 });
      return jsonResponse(200, { ok: true, state });
    } catch {
      logger.log({ event: "storage_error", route: "/admin/rollout", channel, status: 503, error_code: "d1_unavailable" });
      return storageUnavailableResponse(env);
    }
  }

  return jsonResponse(404, { error: "Unknown admin endpoint" });
}

const defaultApp = createUpdateServiceHandler();

export default {
  fetch(request: Request, env: Env): Promise<Response> {
    return defaultApp.fetch(request, env);
  },
};

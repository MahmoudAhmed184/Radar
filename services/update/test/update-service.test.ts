import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { ManifestReadCache } from "../src/cache.ts";
import {
  bytesToBase64,
  bytesToHex,
  importEd25519PublicKey,
  patchSigningMessage,
  targetSigningMessage,
  verifyEd25519Base64,
} from "../src/crypto.ts";
import { buildSignedStaticManifest } from "../src/manifest-generator.ts";
import { GITHUB_OIDC_ISSUER, GitHubOidcVerifier } from "../src/oidc.ts";
import { MemoryUpdateStorage } from "../src/storage.ts";
import { createPrivacySafeLogger } from "../src/telemetry.ts";
import type { Env, RuneUpdateManifestV1 } from "../src/types.ts";
import { createUpdateServiceHandler } from "../src/worker.ts";

function base64Url(input: Buffer | string): string {
  const buf = typeof input === "string" ? Buffer.from(input, "utf8") : input;
  return buf.toString("base64").replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/g, "");
}

function generateEd25519TestKey(): { seedHex: string; pubHex: string; pubBytes: Uint8Array } {
  const { publicKey, privateKey } = crypto.generateKeyPairSync("ed25519");
  const pkcs8 = privateKey.export({ type: "pkcs8", format: "der" }) as Buffer;
  const spki = publicKey.export({ type: "spki", format: "der" }) as Buffer;
  const seed = pkcs8.subarray(pkcs8.length - 32);
  const pub = spki.subarray(spki.length - 32);
  return {
    seedHex: seed.toString("hex"),
    pubHex: pub.toString("hex"),
    pubBytes: new Uint8Array(pub),
  };
}

function generateRsaOidcKey(kid: string): {
  kid: string;
  privateKey: crypto.KeyObject;
  jwk: JsonWebKey & { kid: string; use: string; alg: string };
} {
  const { publicKey, privateKey } = crypto.generateKeyPairSync("rsa", { modulusLength: 2048 });
  const jwk = publicKey.export({ format: "jwk" }) as JsonWebKey;
  return {
    kid,
    privateKey,
    jwk: {
      ...jwk,
      kid,
      use: "sig",
      alg: "RS256",
    },
  };
}

function signOidcJwt(
  privateKey: crypto.KeyObject,
  header: Record<string, unknown>,
  payload: Record<string, unknown>,
): string {
  const h = base64Url(JSON.stringify(header));
  const p = base64Url(JSON.stringify(payload));
  const signingInput = `${h}.${p}`;
  const sig = crypto.sign("RSA-SHA256", Buffer.from(signingInput, "utf8"), privateKey);
  return `${signingInput}.${base64Url(sig)}`;
}

async function buildFixtureManifest(
  seedHex: string,
  version: string,
  sequence: number,
  channel: "stable" | "beta" = "stable",
  notes = "Signed release notes",
): Promise<RuneUpdateManifestV1> {
  const linuxSha = "11".repeat(32);
  const oldLinuxSha = "22".repeat(32);
  const patchSha = "33".repeat(32);
  const winSha = "44".repeat(32);
  const macSha = "55".repeat(32);
  return buildSignedStaticManifest(
    {
      channel,
      version,
      sequence,
      notes,
      targets: [
        {
          target_key: "linux-x64-zst",
          url: `https://github.com/MahmoudAhmed184/Radar/releases/download/v${version}/radar-desktop-v${version}-linux-x64.tar.zst`,
          size: 12_500_000,
          sha256: linuxSha,
          patches: [
            {
              format: "rnpatch-v1",
              url: `https://github.com/MahmoudAhmed184/Radar/releases/download/v${version}/radar-desktop-v${version}-linux-x64.rnpatch`,
              size: 420_000,
              sha256: patchSha,
              from_sha256: oldLinuxSha,
              from_version: "0.6.1",
            },
          ],
        },
        {
          target_key: "windows-x64",
          url: `https://github.com/MahmoudAhmed184/Radar/releases/download/v${version}/radar-desktop-v${version}-windows-x64.tar.zst`,
          size: 14_200_000,
          sha256: winSha,
        },
        {
          target_key: "macos-arm64",
          url: `https://github.com/MahmoudAhmed184/Radar/releases/download/v${version}/radar-desktop-v${version}-macos-arm64.tar.zst`,
          size: 13_800_000,
          sha256: macSha,
        },
      ],
    },
    seedHex,
  );
}

describe("services/update Cloudflare Worker + D1 update service", () => {
  it("serves GET and HEAD signed schema:1 manifests per (channel, target, arch) with caching, ETag 304, and 503 Retry-After on outages", async () => {
    const key = generateEd25519TestKey();
    const storage = new MemoryUpdateStorage();
    let clockMs = 1_700_000_000_000;
    const cache = new ManifestReadCache({ nowMs: () => clockMs });
    const logs: string[] = [];
    const app = createUpdateServiceHandler({
      storage,
      cache,
      logger: createPrivacySafeLogger((line) => logs.push(line)),
    });

    const manifest = await buildFixtureManifest(key.seedHex, "0.7.0", 1, "stable", "Initial signed release");
    await storage.publishRelease({
      channel: "stable",
      version: "0.7.0",
      sequence: 1,
      notes: manifest.release.notes,
      targets: manifest.release.targets,
      activate: true,
    });

    const env: Env = {
      APP_ID: "radar-desktop",
      ARTIFACT_ID: "radar-desktop",
      CACHE_TTL_SECONDS: "30",
      RETRY_AFTER_SECONDS: "45",
    };

    // 1. First GET misses cache and reads storage once, filtering strictly to linux/x86_64.
    const getRes = await app.fetch(
      new Request("https://updates.radar.dev/v1/stable/linux/x86_64/latest.json"),
      env,
    );
    expect(getRes.status).toBe(200);
    expect(storage.readCount).toBe(1);
    const etag = getRes.headers.get("ETag");
    expect(etag).toBeTruthy();
    const contentLength = Number(getRes.headers.get("Content-Length"));
    const bodyText = await getRes.text();
    expect(new TextEncoder().encode(bodyText).byteLength).toBe(contentLength);

    const parsed = JSON.parse(bodyText) as RuneUpdateManifestV1;
    expect(parsed.schema).toBe(1);
    expect(parsed.app).toBe("radar-desktop");
    expect(parsed.artifact).toBe("radar-desktop");
    expect(parsed.channel).toBe("stable");
    expect(parsed.sequence).toBe(1);
    expect(parsed.release.version).toBe("0.7.0");
    expect(Object.keys(parsed.release.targets)).toEqual(["linux-x64-zst"]);

    // Verify Ed25519 target and delta patch signatures directly.
    const pubKey = await importEd25519PublicKey(key.pubBytes);
    const linuxTarget = parsed.release.targets["linux-x64-zst"]!;
    const okTarget = await verifyEd25519Base64(
      [pubKey],
      targetSigningMessage({
        app: parsed.app,
        artifact: parsed.artifact,
        channel: parsed.channel,
        sequence: parsed.sequence,
        version: parsed.release.version,
        targetKey: "linux-x64-zst",
        size: linuxTarget.size,
        sha256Hex: linuxTarget.sha256,
      }),
      linuxTarget.signature,
    );
    expect(okTarget).toBe(true);
    const patch = linuxTarget.patches![0]!;
    const okPatch = await verifyEd25519Base64(
      [pubKey],
      patchSigningMessage({
        app: parsed.app,
        artifact: parsed.artifact,
        channel: parsed.channel,
        sequence: parsed.sequence,
        version: parsed.release.version,
        targetKey: "linux-x64-zst",
        patchFormat: patch.format,
        fromSha256Hex: patch.from_sha256,
        targetSha256Hex: linuxTarget.sha256,
        patchSize: patch.size,
        patchSha256Hex: patch.sha256,
      }),
      patch.signature,
    );
    expect(okPatch).toBe(true);

    // 2. Second request within TTL hits in-memory cache (zero extra storage reads).
    const headRes = await app.fetch(
      new Request("https://updates.radar.dev/v1/stable/linux/x86_64/latest.json", {
        method: "HEAD",
      }),
      env,
    );
    expect(headRes.status).toBe(200);
    expect(headRes.headers.get("ETag")).toBe(etag);
    expect(Number(headRes.headers.get("Content-Length"))).toBe(contentLength);
    expect(await headRes.text()).toBe("");
    expect(storage.readCount).toBe(1);

    // 3. Matching If-None-Match (strong, Cloudflare weak W/, and comma-separated list) returns 304.
    for (const candidate of [etag!, `W/${etag!}`, `"stale-tag", W/${etag!}`]) {
      const notModRes = await app.fetch(
        new Request("https://updates.radar.dev/v1/stable/linux/x86_64/latest.json", {
          headers: { "If-None-Match": candidate },
        }),
        env,
      );
      expect(notModRes.status).toBe(304);
      expect(storage.readCount).toBe(1);
    }

    // 4. macOS aarch64 and Windows x64 return their respective filtered targets.
    const macRes = await app.fetch(
      new Request("https://updates.radar.dev/v1/stable/macos/aarch64/latest.json"),
      env,
    );
    expect(macRes.status).toBe(200);
    const macManifest = (await macRes.json()) as RuneUpdateManifestV1;
    expect(Object.keys(macManifest.release.targets)).toEqual(["macos-arm64"]);

    const winRes = await app.fetch(
      new Request("https://updates.radar.dev/v1/stable/windows/x86_64/latest.json"),
      env,
    );
    expect(winRes.status).toBe(200);
    const winManifest = (await winRes.json()) as RuneUpdateManifestV1;
    expect(Object.keys(winManifest.release.targets)).toEqual(["windows-x64"]);

    // 5. After TTL expires + D1 outage, service returns retryable 503 with Retry-After.
    clockMs += 31_000;
    storage.simulateOutage = true;
    const errRes = await app.fetch(
      new Request("https://updates.radar.dev/v1/stable/linux/x86_64/latest.json"),
      env,
    );
    expect(errRes.status).toBe(503);
    expect(errRes.headers.get("Retry-After")).toBe("45");
    expect(errRes.headers.get("Cache-Control")).toBe("no-store");
    expect(logs.some((l) => l.includes('"storage_error"'))).toBe(true);
  });

  it("authenticates POST /api/publish via GitHub Actions OIDC RS256 JWKS and rejects forged or unauthorized tokens", async () => {
    const edKey = generateEd25519TestKey();
    const rsaKey1 = generateRsaOidcKey("gh-kid-1");
    const rsaKey2 = generateRsaOidcKey("gh-kid-2");
    let activeJwksKeys = [rsaKey1.jwk];
    let jwksFetchCount = 0;

    const mockFetch: typeof fetch = async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url === "https://token.actions.githubusercontent.com/.well-known/jwks") {
        jwksFetchCount += 1;
        return new Response(JSON.stringify({ keys: activeJwksKeys }), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        });
      }
      return new Response("not found", { status: 404 });
    };

    const nowSec = 1_750_000_000;
    const storage = new MemoryUpdateStorage();
    const app = createUpdateServiceHandler({
      storage,
      oidcVerifier: new GitHubOidcVerifier(),
      fetchFn: mockFetch,
      nowSeconds: () => nowSec,
      logger: createPrivacySafeLogger(() => {}),
    });

    const env: Env = {
      GITHUB_REPOSITORY: "MahmoudAhmed184/Radar",
      OIDC_AUDIENCE: "https://updates.radar.dev",
      ALLOWED_GITHUB_REF_PREFIX: "refs/tags/v",
      ALLOWED_GITHUB_WORKFLOW_REF: "MahmoudAhmed184/Radar/.github/workflows/release.yml@",
      ED25519_PUBLIC_KEYS: edKey.pubHex,
    };

    const manifest = await buildFixtureManifest(edKey.seedHex, "0.7.0", 1, "stable");
    const publishBody = JSON.stringify({
      channel: "stable",
      version: "0.7.0",
      sequence: 1,
      notes: manifest.release.notes,
      targets: manifest.release.targets,
      activate: true,
    });

    // Missing Authorization header -> 401
    const noAuth = await app.fetch(
      new Request("https://updates.radar.dev/api/publish", { method: "POST", body: publishBody }),
      env,
    );
    expect(noAuth.status).toBe(401);

    // Wrong repository claim -> 401
    const wrongRepoJwt = signOidcJwt(
      rsaKey1.privateKey,
      { alg: "RS256", kid: rsaKey1.kid, typ: "JWT" },
      {
        iss: GITHUB_OIDC_ISSUER,
        aud: "https://updates.radar.dev",
        sub: "repo:evil/fork:ref:refs/tags/v0.7.0",
        repository: "evil/fork",
        ref: "refs/tags/v0.7.0",
        job_workflow_ref: "MahmoudAhmed184/Radar/.github/workflows/release.yml@refs/tags/v0.7.0",
        exp: nowSec + 300,
        iat: nowSec - 10,
      },
    );
    const wrongRepoRes = await app.fetch(
      new Request("https://updates.radar.dev/api/publish", {
        method: "POST",
        headers: { Authorization: `Bearer ${wrongRepoJwt}` },
        body: publishBody,
      }),
      env,
    );
    expect(wrongRepoRes.status).toBe(401);

    // Expired token -> 401
    const expiredJwt = signOidcJwt(
      rsaKey1.privateKey,
      { alg: "RS256", kid: rsaKey1.kid, typ: "JWT" },
      {
        iss: GITHUB_OIDC_ISSUER,
        aud: "https://updates.radar.dev",
        sub: "repo:MahmoudAhmed184/Radar:ref:refs/tags/v0.7.0",
        repository: "MahmoudAhmed184/Radar",
        ref: "refs/tags/v0.7.0",
        job_workflow_ref: "MahmoudAhmed184/Radar/.github/workflows/release.yml@refs/tags/v0.7.0",
        exp: nowSec - 120,
        iat: nowSec - 300,
      },
    );
    const expiredRes = await app.fetch(
      new Request("https://updates.radar.dev/api/publish", {
        method: "POST",
        headers: { Authorization: `Bearer ${expiredJwt}` },
        body: publishBody,
      }),
      env,
    );
    expect(expiredRes.status).toBe(401);

    // Valid GitHub Actions OIDC JWT -> 201 Created
    const validJwt1 = signOidcJwt(
      rsaKey1.privateKey,
      { alg: "RS256", kid: rsaKey1.kid, typ: "JWT" },
      {
        iss: GITHUB_OIDC_ISSUER,
        aud: "https://updates.radar.dev",
        sub: "repo:MahmoudAhmed184/Radar:ref:refs/tags/v0.7.0",
        repository: "MahmoudAhmed184/Radar",
        ref: "refs/tags/v0.7.0",
        run_id: "99887766",
        job_workflow_ref: "MahmoudAhmed184/Radar/.github/workflows/release.yml@refs/tags/v0.7.0",
        exp: nowSec + 300,
        iat: nowSec - 10,
      },
    );
    const okRes = await app.fetch(
      new Request("https://updates.radar.dev/api/publish", {
        method: "POST",
        headers: { Authorization: `Bearer ${validJwt1}` },
        body: publishBody,
      }),
      env,
    );
    expect(okRes.status).toBe(201);
    expect(jwksFetchCount).toBe(1);

    // Tampered Ed25519 target signature rejected with 400 when ED25519_PUBLIC_KEYS is configured.
    const badSigTargets = structuredClone(manifest.release.targets);
    badSigTargets["linux-x64-zst"]!.signature = bytesToBase64(new Uint8Array(64));
    const badSigRes = await app.fetch(
      new Request("https://updates.radar.dev/api/publish", {
        method: "POST",
        headers: { Authorization: `Bearer ${validJwt1}` },
        body: JSON.stringify({
          channel: "stable",
          version: "0.7.1",
          sequence: 2,
          targets: badSigTargets,
        }),
      }),
      env,
    );
    expect(badSigRes.status).toBe(400);

    // JWKS key rotation: publish signed by rsaKey2 triggers single refresh and succeeds.
    activeJwksKeys = [rsaKey2.jwk];
    const manifest2 = await buildFixtureManifest(edKey.seedHex, "0.7.1", 2, "stable");
    const validJwt2 = signOidcJwt(
      rsaKey2.privateKey,
      { alg: "RS256", kid: rsaKey2.kid, typ: "JWT" },
      {
        iss: GITHUB_OIDC_ISSUER,
        aud: "https://updates.radar.dev",
        sub: "repo:MahmoudAhmed184/Radar:ref:refs/tags/v0.7.1",
        repository: "MahmoudAhmed184/Radar",
        ref: "refs/tags/v0.7.1",
        job_workflow_ref: "MahmoudAhmed184/Radar/.github/workflows/release.yml@refs/tags/v0.7.1",
        exp: nowSec + 300,
        iat: nowSec - 5,
      },
    );
    const rotatedRes = await app.fetch(
      new Request("https://updates.radar.dev/api/publish", {
        method: "POST",
        headers: { Authorization: `Bearer ${validJwt2}` },
        body: JSON.stringify({
          channel: "stable",
          version: "0.7.1",
          sequence: 2,
          targets: manifest2.release.targets,
        }),
      }),
      env,
    );
    expect(rotatedRes.status).toBe(201);
    expect(jwksFetchCount).toBe(2);

    // Nightly/scheduled publish from refs/heads/main is allowed ONLY for beta when configured.
    const betaEnv: Env = {
      ...env,
      ALLOWED_GITHUB_BETA_REFS: "refs/heads/main",
    };
    const mainJwt = signOidcJwt(
      rsaKey2.privateKey,
      { alg: "RS256", kid: rsaKey2.kid, typ: "JWT" },
      {
        iss: GITHUB_OIDC_ISSUER,
        aud: "https://updates.radar.dev",
        sub: "repo:MahmoudAhmed184/Radar:ref:refs/heads/main",
        repository: "MahmoudAhmed184/Radar",
        ref: "refs/heads/main",
        run_id: "99887799",
        job_workflow_ref: "MahmoudAhmed184/Radar/.github/workflows/release.yml@refs/heads/main",
        exp: nowSec + 300,
        iat: nowSec - 5,
      },
    );
    const nightlyManifest = await buildFixtureManifest(
      edKey.seedHex,
      "0.8.0-nightly.20261230",
      3,
      "beta",
    );
    const mainBetaRes = await app.fetch(
      new Request("https://updates.radar.dev/api/publish", {
        method: "POST",
        headers: { Authorization: `Bearer ${mainJwt}` },
        body: JSON.stringify({
          channel: "beta",
          version: "0.8.0-nightly.20261230",
          sequence: 3,
          notes: nightlyManifest.release.notes,
          targets: nightlyManifest.release.targets,
          activate: true,
        }),
      }),
      betaEnv,
    );
    expect(mainBetaRes.status).toBe(201);

    // refs/heads/main MUST NOT publish to stable channel -> 403 Forbidden.
    const mainStableRes = await app.fetch(
      new Request("https://updates.radar.dev/api/publish", {
        method: "POST",
        headers: { Authorization: `Bearer ${mainJwt}` },
        body: JSON.stringify({
          channel: "stable",
          version: "0.8.0",
          sequence: 4,
          notes: manifest2.release.notes,
          targets: manifest2.release.targets,
          activate: true,
        }),
      }),
      betaEnv,
    );
    expect(mainStableRes.status).toBe(403);

    // Non-allowlisted branch ref is rejected even for beta -> 401 Unauthorized.
    const featureJwt = signOidcJwt(
      rsaKey2.privateKey,
      { alg: "RS256", kid: rsaKey2.kid, typ: "JWT" },
      {
        iss: GITHUB_OIDC_ISSUER,
        aud: "https://updates.radar.dev",
        sub: "repo:MahmoudAhmed184/Radar:ref:refs/heads/feature",
        repository: "MahmoudAhmed184/Radar",
        ref: "refs/heads/feature",
        job_workflow_ref: "MahmoudAhmed184/Radar/.github/workflows/release.yml@refs/heads/feature",
        exp: nowSec + 300,
        iat: nowSec - 5,
      },
    );
    const featureBetaRes = await app.fetch(
      new Request("https://updates.radar.dev/api/publish", {
        method: "POST",
        headers: { Authorization: `Bearer ${featureJwt}` },
        body: JSON.stringify({
          channel: "beta",
          version: "0.8.0-nightly.20261230",
          sequence: 5,
          targets: nightlyManifest.release.targets,
        }),
      }),
      betaEnv,
    );
    expect(featureBetaRes.status).toBe(401);

    // Non-release workflow on refs/heads/main is rejected -> 401 Unauthorized.
    const wrongWfJwt = signOidcJwt(
      rsaKey2.privateKey,
      { alg: "RS256", kid: rsaKey2.kid, typ: "JWT" },
      {
        iss: GITHUB_OIDC_ISSUER,
        aud: "https://updates.radar.dev",
        sub: "repo:MahmoudAhmed184/Radar:ref:refs/heads/main",
        repository: "MahmoudAhmed184/Radar",
        ref: "refs/heads/main",
        job_workflow_ref: "MahmoudAhmed184/Radar/.github/workflows/ci.yml@refs/heads/main",
        exp: nowSec + 300,
        iat: nowSec - 5,
      },
    );
    const wrongWfRes = await app.fetch(
      new Request("https://updates.radar.dev/api/publish", {
        method: "POST",
        headers: { Authorization: `Bearer ${wrongWfJwt}` },
        body: JSON.stringify({
          channel: "beta",
          version: "0.8.0-nightly.20261230",
          sequence: 6,
          targets: nightlyManifest.release.targets,
        }),
      }),
      betaEnv,
    );
    expect(wrongWfRes.status).toBe(401);
  });

  it("exposes protected /admin/{activate,minimum,rollout} endpoints supporting instant rollout, minimum enforcement, and rollback", async () => {
    const edKey = generateEd25519TestKey();
    const storage = new MemoryUpdateStorage();
    const cache = new ManifestReadCache();
    const app = createUpdateServiceHandler({
      storage,
      cache,
      logger: createPrivacySafeLogger(() => {}),
    });

    const m1 = await buildFixtureManifest(edKey.seedHex, "0.7.0", 1, "stable", "v0.7.0");
    const m2 = await buildFixtureManifest(edKey.seedHex, "0.7.1", 2, "stable", "v0.7.1");
    await storage.publishRelease({
      channel: "stable",
      version: "0.7.0",
      sequence: 1,
      notes: "v0.7.0",
      targets: m1.release.targets,
      activate: true,
    });
    await storage.publishRelease({
      channel: "stable",
      version: "0.7.1",
      sequence: 2,
      notes: "v0.7.1",
      targets: m2.release.targets,
      activate: false,
    });

    const env: Env = { ADMIN_TOKEN: "super-secret-admin-token" };

    // Missing ADMIN_TOKEN configured fails closed (503).
    const unconfigured = await app.fetch(
      new Request("https://updates.radar.dev/admin/rollout", {
        method: "POST",
        headers: { Authorization: "Bearer anything" },
        body: JSON.stringify({ channel: "stable", rollout_percent: 25 }),
      }),
      {},
    );
    expect(unconfigured.status).toBe(503);

    // Wrong token fails with 403.
    const wrongTok = await app.fetch(
      new Request("https://updates.radar.dev/admin/rollout", {
        method: "POST",
        headers: { Authorization: "Bearer wrong-token" },
        body: JSON.stringify({ channel: "stable", rollout_percent: 25 }),
      }),
      env,
    );
    expect(wrongTok.status).toBe(403);

    // Prime cache with v0.7.0.
    const initial = (await (
      await app.fetch(new Request("https://updates.radar.dev/v1/stable/latest.json"), env)
    ).json()) as RuneUpdateManifestV1;
    expect(initial.release.version).toBe("0.7.0");
    expect(initial.release.rollout_percent).toBe(100);
    expect(initial.release.required).toBe(false);

    // Activate v0.7.1 instantly and set 20% phased rollout.
    const actRes = await app.fetch(
      new Request("https://updates.radar.dev/admin/activate", {
        method: "POST",
        headers: { Authorization: "Bearer super-secret-admin-token" },
        body: JSON.stringify({ channel: "stable", version: "0.7.1" }),
      }),
      env,
    );
    expect(actRes.status).toBe(200);

    const rolloutRes = await app.fetch(
      new Request("https://updates.radar.dev/admin/rollout", {
        method: "POST",
        headers: { Authorization: "Bearer super-secret-admin-token" },
        body: JSON.stringify({ channel: "stable", rollout_percent: 20 }),
      }),
      env,
    );
    expect(rolloutRes.status).toBe(200);

    const afterRollout = (await (
      await app.fetch(new Request("https://updates.radar.dev/v1/stable/latest.json"), env)
    ).json()) as RuneUpdateManifestV1;
    expect(afterRollout.release.version).toBe("0.7.1");
    expect(afterRollout.release.rollout_percent).toBe(20);
    expect(afterRollout.release.required).toBe(false);

    // Enforce minimum_version 0.7.1 -> sets minimum_version and required: true.
    const minRes = await app.fetch(
      new Request("https://updates.radar.dev/admin/minimum", {
        method: "POST",
        headers: { Authorization: "Bearer super-secret-admin-token" },
        body: JSON.stringify({ channel: "stable", minimum_version: "0.7.1" }),
      }),
      env,
    );
    expect(minRes.status).toBe(200);

    const afterMin = (await (
      await app.fetch(new Request("https://updates.radar.dev/v1/stable/latest.json"), env)
    ).json()) as RuneUpdateManifestV1;
    expect(afterMin.release.minimum_version).toBe("0.7.1");
    expect(afterMin.release.required).toBe(true);

    // Rollback to v0.7.0 without rebuilding binaries and clear minimum version.
    await app.fetch(
      new Request("https://updates.radar.dev/admin/minimum", {
        method: "POST",
        headers: { Authorization: "Bearer super-secret-admin-token" },
        body: JSON.stringify({ channel: "stable", minimum_version: null }),
      }),
      env,
    );
    const rollbackRes = await app.fetch(
      new Request("https://updates.radar.dev/admin/activate", {
        method: "POST",
        headers: { Authorization: "Bearer super-secret-admin-token" },
        body: JSON.stringify({ channel: "stable", version: "0.7.0", sequence: 1 }),
      }),
      env,
    );
    expect(rollbackRes.status).toBe(200);

    const afterRollback = (await (
      await app.fetch(new Request("https://updates.radar.dev/v1/stable/latest.json"), env)
    ).json()) as RuneUpdateManifestV1;
    expect(afterRollback.release.version).toBe("0.7.0");
    expect(afterRollback.sequence).toBe(1);
    expect(afterRollback.release.required).toBe(false);
    expect(afterRollback.release.minimum_version).toBeUndefined();
  });

  it("enforces zero user-identifying telemetry across logs and responses", async () => {
    const key = generateEd25519TestKey();
    const storage = new MemoryUpdateStorage();
    const logs: string[] = [];
    const app = createUpdateServiceHandler({
      storage,
      logger: createPrivacySafeLogger((line) => logs.push(line)),
    });

    const m = await buildFixtureManifest(key.seedHex, "0.7.0", 1, "stable");
    await storage.publishRelease({
      channel: "stable",
      version: "0.7.0",
      sequence: 1,
      targets: m.release.targets,
    });

    const piiMarkers = [
      "203.0.113.42",
      "198.51.100.7",
      "RadarDesktop-SecretUA/0.6.1",
      "device-fingerprint-9999",
      "session_cookie=supersecret",
    ];

    const res = await app.fetch(
      new Request("https://updates.radar.dev/v1/stable/linux/x86_64/latest.json", {
        headers: {
          "CF-Connecting-IP": piiMarkers[0]!,
          "X-Forwarded-For": piiMarkers[1]!,
          "X-Real-IP": piiMarkers[0]!,
          "User-Agent": piiMarkers[2]!,
          "X-Device-Id": piiMarkers[3]!,
          Cookie: piiMarkers[4]!,
        },
      }),
      {},
    );
    expect(res.status).toBe(200);
    expect(logs.length).toBe(1);
    const combinedLogs = logs.join("\n");
    for (const marker of piiMarkers) {
      expect(combinedLogs).not.toContain(marker);
    }
    const parsedLog = JSON.parse(logs[0]!) as Record<string, unknown>;
    expect(Object.keys(parsedLog).sort()).toEqual([
      "arch",
      "cache",
      "channel",
      "event",
      "route",
      "status",
      "target",
    ]);
  });

  it("generates deterministic Ed25519-signed static manifests via CLI script", async () => {
    const key = generateEd25519TestKey();
    const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "radar-update-cli-"));
    try {
      const specPath = path.join(tmpDir, "spec.json");
      const outPath = path.join(tmpDir, "latest.json");
      fs.writeFileSync(
        specPath,
        JSON.stringify({
          channel: "stable",
          version: "0.8.0",
          sequence: 5,
          notes: "Static GitHub Releases fallback manifest",
          targets: [
            {
              target_key: "linux-x64-zst",
              url: "https://github.com/MahmoudAhmed184/Radar/releases/download/v0.8.0/radar-desktop-v0.8.0-linux-x64.tar.zst",
              size: 9_876_543,
              sha256: bytesToHex(new Uint8Array(32).fill(0xab)),
            },
          ],
        }),
        "utf8",
      );

      execFileSync(
        process.execPath,
        [
          path.resolve("scripts/generate-manifest.mjs"),
          "--input",
          specPath,
          "--output",
          outPath,
        ],
        {
          env: {
            ...process.env,
            RADAR_UPDATE_SIGNING_SEED: key.seedHex,
          },
          stdio: "pipe",
        },
      );

      const generated = JSON.parse(fs.readFileSync(outPath, "utf8")) as RuneUpdateManifestV1;
      expect(generated.schema).toBe(1);
      expect(generated.sequence).toBe(5);
      expect(generated.release.version).toBe("0.8.0");
      const pubKey = await importEd25519PublicKey(key.pubBytes);
      const t = generated.release.targets["linux-x64-zst"]!;
      const verified = await verifyEd25519Base64(
        [pubKey],
        targetSigningMessage({
          app: generated.app,
          artifact: generated.artifact,
          channel: generated.channel,
          sequence: generated.sequence,
          version: generated.release.version,
          targetKey: "linux-x64-zst",
          size: t.size,
          sha256Hex: t.sha256,
        }),
        t.signature,
      );
      expect(verified).toBe(true);
    } finally {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  });

  it("executes migrations/0001_init.sql and D1UpdateStorage SQL queries against real SQLite", async () => {
    const { DatabaseSync } = await import("node:sqlite");
    const { D1UpdateStorage } = await import("../src/storage.ts");

    const sqlite = new DatabaseSync(":memory:");
    const migrationSql = fs.readFileSync(path.resolve("migrations/0001_init.sql"), "utf8");
    sqlite.exec(migrationSql);

    // Thin Cloudflare D1Database adapter backed by Node's built-in SQLite engine.
    const d1Adapter = {
      prepare(sql: string) {
        let bound: unknown[] = [];
        return {
          bind(...values: unknown[]) {
            bound = values;
            return this;
          },
          async first<T>() {
            const stmt = sqlite.prepare(sql);
            const row = stmt.get(...(bound as never[]));
            return (row ?? null) as T | null;
          },
          async run() {
            const stmt = sqlite.prepare(sql);
            stmt.run(...(bound as never[]));
            return { success: true };
          },
        };
      },
    } as unknown as D1Database;

    const storage = new D1UpdateStorage(d1Adapter);
    const key = generateEd25519TestKey();
    const m1 = await buildFixtureManifest(key.seedHex, "0.7.0", 1, "stable", "D1 v0.7.0");
    const m2 = await buildFixtureManifest(key.seedHex, "0.7.1", 2, "stable", "D1 v0.7.1");

    const pub1 = await storage.publishRelease(
      {
        channel: "stable",
        version: "0.7.0",
        sequence: 1,
        notes: "D1 v0.7.0",
        targets: m1.release.targets,
        activate: true,
        rollout_percent: 50,
      },
      "gh-run-1001",
    );
    expect(pub1.release.version).toBe("0.7.0");
    expect(pub1.state.active_release_id).toBe(pub1.release.id);
    expect(pub1.state.rollout_percent).toBe(50);

    await storage.publishRelease({
      channel: "stable",
      version: "0.7.1",
      sequence: 2,
      notes: "D1 v0.7.1",
      targets: m2.release.targets,
      activate: false,
    });
    await storage.activateRelease({ channel: "stable", version: "0.7.1" });
    await storage.setMinimumVersion("stable", "0.7.0");
    await storage.setRolloutPercent("stable", 100);

    const active = await storage.getActiveRelease("stable");
    expect(active.release?.version).toBe("0.7.1");
    expect(active.release?.sequence).toBe(2);
    expect(active.state.minimum_version).toBe("0.7.0");
    expect(active.state.rollout_percent).toBe(100);

    // Roll back to v0.7.0 cleanly.
    await storage.activateRelease({ channel: "stable", version: "0.7.0", sequence: 1 });
    const rolled = await storage.getActiveRelease("stable");
    expect(rolled.release?.version).toBe("0.7.0");
    sqlite.close();
  });

  it("matches both macos-* and darwin-* target keys on macOS manifest endpoints", async () => {
    const { filterTargetsForPlatform } = await import("../src/worker.ts");
    const dummy = {
      url: "https://github.com/MahmoudAhmed184/Radar/releases/download/v0.7.0/test",
      size: 1234,
      sha256: "aa".repeat(32),
      signature: "sig",
    };
    const all = {
      "macos-arm64-zst": dummy,
      "macos-arm64-dmg": dummy,
      "darwin-aarch64": dummy,
      "darwin-aarch64-dmg": dummy,
      "macos-x64-zst": dummy,
      "darwin-x86_64": dummy,
      "linux-arm64-zst": dummy,
      "windows-arm64-zst": dummy,
    };

    expect(Object.keys(filterTargetsForPlatform(all, "macos", "aarch64")).sort()).toEqual([
      "darwin-aarch64",
      "darwin-aarch64-dmg",
      "macos-arm64-dmg",
      "macos-arm64-zst",
    ]);
    expect(Object.keys(filterTargetsForPlatform(all, "macos", "x86_64")).sort()).toEqual([
      "darwin-x86_64",
      "macos-x64-zst",
    ]);
  });
});

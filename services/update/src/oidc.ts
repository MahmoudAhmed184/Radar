import { base64UrlToBytes } from "./crypto.ts";

export const GITHUB_OIDC_ISSUER = "https://token.actions.githubusercontent.com";
export const GITHUB_OIDC_JWKS_URL = "https://token.actions.githubusercontent.com/.well-known/jwks";

export interface GitHubOidcConfig {
  expectedRepository: string;
  expectedAudience: string;
  jwksUrl?: string;
  allowedRefPrefix?: string;
  allowedBetaRefs?: string[];
  allowedWorkflowRefPrefix?: string;
  clockSkewSeconds?: number;
  nowSeconds?: () => number;
  fetchFn?: typeof fetch;
}

export interface VerifiedGitHubOidcClaims {
  sub: string;
  iss: string;
  aud: string | string[];
  repository: string;
  ref: string;
  sha?: string;
  run_id?: string;
  job_workflow_ref?: string;
  exp: number;
  iat?: number;
  nbf?: number;
}

interface JwkRsaKey extends JsonWebKey {
  kid?: string;
  kty?: string;
  alg?: string;
  use?: string;
}

interface JwksDocument {
  keys?: JwkRsaKey[];
}

interface CachedJwks {
  keys: Map<string, CryptoKey>;
  fetchedAtMs: number;
}

export class OidcAuthError extends Error {
  readonly code: string;

  constructor(code: string, message: string) {
    super(message);
    this.name = "OidcAuthError";
    this.code = code;
  }
}

const JWKS_TTL_MS = 5 * 60 * 1000;

export class GitHubOidcVerifier {
  private cachedJwks: CachedJwks | null = null;

  async verifyBearerToken(
    authHeader: string | null,
    config: GitHubOidcConfig,
  ): Promise<VerifiedGitHubOidcClaims> {
    if (!authHeader) {
      throw new OidcAuthError("missing_auth", "Missing Authorization header");
    }
    const match = /^Bearer\s+([^\s]+)$/i.exec(authHeader.trim());
    if (!match || !match[1]) {
      throw new OidcAuthError("invalid_auth_scheme", "Expected Bearer OIDC JWT");
    }
    return this.verifyJwt(match[1], config);
  }

  async verifyJwt(token: string, config: GitHubOidcConfig): Promise<VerifiedGitHubOidcClaims> {
    const parts = token.split(".");
    if (parts.length !== 3) {
      throw new OidcAuthError("malformed_jwt", "OIDC token must have 3 dot-separated segments");
    }
    const [headerB64, payloadB64, sigB64] = parts as [string, string, string];
    if (!headerB64 || !payloadB64 || !sigB64) {
      throw new OidcAuthError("malformed_jwt", "OIDC token contains empty segment");
    }

    let header: { alg?: unknown; kid?: unknown; typ?: unknown };
    let payload: Record<string, unknown>;
    try {
      const decoder = new TextDecoder();
      header = JSON.parse(decoder.decode(base64UrlToBytes(headerB64))) as typeof header;
      payload = JSON.parse(decoder.decode(base64UrlToBytes(payloadB64))) as Record<string, unknown>;
    } catch {
      throw new OidcAuthError("malformed_jwt", "OIDC token header or payload is not valid JSON");
    }

    if (header.alg !== "RS256") {
      throw new OidcAuthError("unsupported_alg", `Unsupported JWT algorithm: ${String(header.alg)}`);
    }
    if (typeof header.kid !== "string" || header.kid.trim().length === 0) {
      throw new OidcAuthError("missing_kid", "OIDC JWT header missing kid");
    }

    const jwksUrl = (config.jwksUrl ?? GITHUB_OIDC_JWKS_URL).trim();
    const key = await this.resolveSigningKey(header.kid, jwksUrl, config.fetchFn ?? fetch);

    const signingInput = new TextEncoder().encode(`${headerB64}.${payloadB64}`);
    let sigBytes: Uint8Array;
    try {
      sigBytes = base64UrlToBytes(sigB64);
    } catch {
      throw new OidcAuthError("invalid_signature", "OIDC JWT signature is not valid base64url");
    }
    const sigCopy = new Uint8Array(sigBytes);
    const verified = await crypto.subtle.verify(
      { name: "RSASSA-PKCS1-v1_5" },
      key,
      sigCopy,
      signingInput,
    );
    if (!verified) {
      throw new OidcAuthError("invalid_signature", "OIDC JWT cryptographic verification failed");
    }

    return validateClaims(payload, config);
  }

  private async resolveSigningKey(
    kid: string,
    jwksUrl: string,
    fetchFn: typeof fetch,
  ): Promise<CryptoKey> {
    const now = Date.now();
    if (this.cachedJwks && now - this.cachedJwks.fetchedAtMs < JWKS_TTL_MS) {
      const cached = this.cachedJwks.keys.get(kid);
      if (cached) {
        return cached;
      }
    }
    // Cache miss or unknown kid: refresh JWKS once to handle GitHub key rotation.
    const fresh = await fetchJwks(jwksUrl, fetchFn);
    this.cachedJwks = { keys: fresh, fetchedAtMs: now };
    const found = fresh.get(kid);
    if (!found) {
      throw new OidcAuthError("unknown_kid", `Signing key '${kid}' not found in GitHub JWKS`);
    }
    return found;
  }
}

async function fetchJwks(
  jwksUrl: string,
  fetchFn: typeof fetch,
): Promise<Map<string, CryptoKey>> {
  let parsed: URL;
  try {
    parsed = new URL(jwksUrl);
  } catch {
    throw new OidcAuthError("invalid_jwks_url", "Invalid JWKS URL");
  }
  const isLoopback =
    parsed.hostname === "localhost" ||
    parsed.hostname === "127.0.0.1" ||
    parsed.hostname === "::1" ||
    parsed.hostname === "[::1]";
  if (parsed.protocol !== "https:" && !(parsed.protocol === "http:" && isLoopback)) {
    throw new OidcAuthError("insecure_jwks_url", "OIDC JWKS URL must use https://");
  }

  const res = await fetchFn(jwksUrl, {
    method: "GET",
    headers: { Accept: "application/json" },
  });
  if (!res.ok) {
    throw new OidcAuthError("jwks_fetch_failed", `JWKS fetch failed with HTTP ${res.status}`);
  }
  const doc = (await res.json()) as JwksDocument;
  if (!Array.isArray(doc.keys)) {
    throw new OidcAuthError("invalid_jwks", "JWKS document missing keys array");
  }
  const keys = new Map<string, CryptoKey>();
  for (const jwk of doc.keys) {
    if (
      typeof jwk.kid !== "string" ||
      jwk.kid.length === 0 ||
      jwk.kty !== "RSA" ||
      (jwk.use !== undefined && jwk.use !== "sig")
    ) {
      continue;
    }
    try {
      const cryptoKey = await crypto.subtle.importKey(
        "jwk",
        jwk,
        { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" },
        false,
        ["verify"],
      );
      keys.set(jwk.kid, cryptoKey);
    } catch {
      // Skip malformed/non-RS256 entries.
    }
  }
  return keys;
}

function validateClaims(
  payload: Record<string, unknown>,
  config: GitHubOidcConfig,
): VerifiedGitHubOidcClaims {
  const now = config.nowSeconds ? config.nowSeconds() : Math.floor(Date.now() / 1000);
  const skew = config.clockSkewSeconds ?? 60;

  if (payload.iss !== GITHUB_OIDC_ISSUER) {
    throw new OidcAuthError("invalid_issuer", `Unexpected OIDC issuer: ${String(payload.iss)}`);
  }

  const aud = payload.aud;
  const audMatches =
    (typeof aud === "string" && aud === config.expectedAudience) ||
    (Array.isArray(aud) && aud.some((entry) => entry === config.expectedAudience));
  if (!audMatches) {
    throw new OidcAuthError("invalid_audience", "OIDC audience does not match this update service");
  }

  const exp = payload.exp;
  if (typeof exp !== "number" || !Number.isFinite(exp) || now >= exp + skew) {
    throw new OidcAuthError("token_expired", "OIDC token has expired");
  }

  const nbf = payload.nbf;
  if (nbf !== undefined && (typeof nbf !== "number" || now + skew < nbf)) {
    throw new OidcAuthError("token_not_yet_valid", "OIDC token is not yet valid");
  }

  const iat = payload.iat;
  if (iat !== undefined && (typeof iat !== "number" || now + skew < iat)) {
    throw new OidcAuthError("token_iat_future", "OIDC token issued-at timestamp is in the future");
  }

  const repository = payload.repository;
  if (typeof repository !== "string" || repository !== config.expectedRepository) {
    throw new OidcAuthError(
      "repository_mismatch",
      `OIDC repository '${String(repository)}' is not authorized to publish`,
    );
  }

  const ref = payload.ref;
  const allowedRefPrefix = config.allowedRefPrefix ?? "refs/tags/v";
  const allowedBetaRefs = config.allowedBetaRefs ?? [];
  const refAllowed =
    typeof ref === "string" &&
    (ref.startsWith(allowedRefPrefix) || allowedBetaRefs.includes(ref));
  if (!refAllowed) {
    throw new OidcAuthError(
      "ref_not_allowed",
      `OIDC ref '${String(ref)}' does not match required prefix '${allowedRefPrefix}'`,
    );
  }

  const jobWorkflowRef =
    typeof payload.job_workflow_ref === "string" ? payload.job_workflow_ref : undefined;
  if (config.allowedWorkflowRefPrefix) {
    if (!jobWorkflowRef || !jobWorkflowRef.startsWith(config.allowedWorkflowRefPrefix)) {
      throw new OidcAuthError(
        "workflow_not_allowed",
        "OIDC job_workflow_ref is not authorized to publish",
      );
    }
  }

  const sub = typeof payload.sub === "string" ? payload.sub : "";
  if (!sub) {
    throw new OidcAuthError("missing_sub", "OIDC token missing sub claim");
  }

  return {
    sub,
    iss: payload.iss,
    aud: aud as string | string[],
    repository,
    ref,
    sha: typeof payload.sha === "string" ? payload.sha : undefined,
    run_id: typeof payload.run_id === "string" ? payload.run_id : undefined,
    job_workflow_ref: jobWorkflowRef,
    exp,
    iat: typeof iat === "number" ? iat : undefined,
    nbf: typeof nbf === "number" ? nbf : undefined,
  };
}

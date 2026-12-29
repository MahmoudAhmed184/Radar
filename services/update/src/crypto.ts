/**
 * Cryptographic helpers matching `rune-update/src/trust.rs` byte-for-byte:
 * - Canonical 10-field NUL-delimited target signing tuple (`rune-update-v1\0target\0...`)
 * - Canonical 11-field NUL-delimited patch signing tuple (`rune-update-v1\0patch\0...`)
 * - Web Crypto Ed25519 signing/verification & SHA-256 ETag/content hashing
 * - Constant-time secret comparison and SemVer 2.0.0 ordering
 */

export const SIGNING_DOMAIN = "rune-update-v1";

const encoder = new TextEncoder();

export interface TargetSigningMeta {
  app: string;
  artifact: string;
  channel: string;
  sequence: number;
  version: string;
  targetKey: string;
  size: number;
  sha256Hex: string;
}

export interface PatchSigningMeta {
  app: string;
  artifact: string;
  channel: string;
  sequence: number;
  version: string;
  targetKey: string;
  patchFormat: "rnpatch-v1" | "ocpatch-v1";
  fromSha256Hex: string;
  targetSha256Hex: string;
  patchSize: number;
  patchSha256Hex: string;
}

function assertCleanTupleField(label: string, value: string): void {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i);
    if (code < 0x20 || code === 0x7f) {
      throw new Error(`signing tuple field '${label}' contains NUL or control character`);
    }
  }
}

export function isValidSha256Hex(raw: string): boolean {
  return /^[0-9a-fA-F]{64}$/.test(raw);
}

function encodeNullDelimitedTuple(fields: Array<[string, string]>): Uint8Array {
  const chunks: Uint8Array[] = [];
  let total = 0;
  for (const [label, value] of fields) {
    assertCleanTupleField(label, value);
    const bytes = encoder.encode(value);
    chunks.push(bytes);
    total += bytes.length + 1;
  }
  const out = new Uint8Array(total);
  let offset = 0;
  for (const bytes of chunks) {
    out.set(bytes, offset);
    offset += bytes.length;
    out[offset] = 0;
    offset += 1;
  }
  return out;
}

/**
 * Builds the exact canonical 10-field NUL-delimited target signing payload expected by
 * `rune_update::trust::target_signing_message`:
 * `rune-update-v1\0target\0{app}\0{artifact}\0{channel}\0{sequence_dec}\0{version}\0{target_key}\0{size_dec}\0sha256:{lower_hex}\0`
 */
export function targetSigningMessage(meta: TargetSigningMeta): Uint8Array {
  if (!Number.isSafeInteger(meta.sequence) || meta.sequence < 0) {
    throw new Error("sequence must be a non-negative integer");
  }
  if (!Number.isSafeInteger(meta.size) || meta.size <= 0) {
    throw new Error("target size must be a positive integer");
  }
  if (!isValidSha256Hex(meta.sha256Hex)) {
    throw new Error("target sha256 must be 64 hex characters");
  }
  const digest = `sha256:${meta.sha256Hex.toLowerCase()}`;
  return encodeNullDelimitedTuple([
    ["domain", SIGNING_DOMAIN],
    ["kind", "target"],
    ["app", meta.app],
    ["artifact", meta.artifact],
    ["channel", meta.channel],
    ["sequence", String(meta.sequence)],
    ["version", meta.version],
    ["target_key", meta.targetKey],
    ["size", String(meta.size)],
    ["digest", digest],
  ]);
}

/**
 * Builds the exact canonical 11-field NUL-delimited patch signing payload expected by
 * `rune_update::trust::patch_signing_message`:
 * `rune-update-v1\0patch\0{app}\0{artifact}\0{channel}\0{sequence_dec}\0{version}\0{target_key}\0{patch_format}\0sha256:{from_hex}->sha256:{target_hex}\0{patch_size_dec}:sha256:{lower_hex}\0`
 */
export function patchSigningMessage(meta: PatchSigningMeta): Uint8Array {
  if (!Number.isSafeInteger(meta.sequence) || meta.sequence < 0) {
    throw new Error("sequence must be a non-negative integer");
  }
  if (!Number.isSafeInteger(meta.patchSize) || meta.patchSize <= 0) {
    throw new Error("patch size must be a positive integer");
  }
  if (
    !isValidSha256Hex(meta.fromSha256Hex) ||
    !isValidSha256Hex(meta.targetSha256Hex) ||
    !isValidSha256Hex(meta.patchSha256Hex)
  ) {
    throw new Error("patch sha256 fields must be 64 hex characters");
  }
  const edge = `sha256:${meta.fromSha256Hex.toLowerCase()}->sha256:${meta.targetSha256Hex.toLowerCase()}`;
  const patchSpec = `${meta.patchSize}:sha256:${meta.patchSha256Hex.toLowerCase()}`;
  return encodeNullDelimitedTuple([
    ["domain", SIGNING_DOMAIN],
    ["kind", "patch"],
    ["app", meta.app],
    ["artifact", meta.artifact],
    ["channel", meta.channel],
    ["sequence", String(meta.sequence)],
    ["version", meta.version],
    ["target_key", meta.targetKey],
    ["patch_format", meta.patchFormat],
    ["edge", edge],
    ["patch_spec", patchSpec],
  ]);
}

// ASN.1 PKCS#8 prefix for a raw 32-byte Ed25519 private seed (RFC 8410).
const ED25519_PKCS8_PREFIX = new Uint8Array([
  0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
]);

export function bytesToBase64(bytes: Uint8Array): string {
  let binary = "";
  for (let i = 0; i < bytes.length; i++) {
    binary += String.fromCharCode(bytes[i]!);
  }
  return btoa(binary);
}

export function base64ToBytes(raw: string): Uint8Array {
  const clean = raw.trim();
  const binary = atob(clean);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}

export function base64UrlToBytes(raw: string): Uint8Array {
  const padded = raw.replace(/-/g, "+").replace(/_/g, "/") + "=".repeat((4 - (raw.length % 4)) % 4);
  return base64ToBytes(padded);
}

export function bytesToHex(bytes: Uint8Array): string {
  let out = "";
  for (let i = 0; i < bytes.length; i++) {
    out += bytes[i]!.toString(16).padStart(2, "0");
  }
  return out;
}

export function hexToBytes(hex: string): Uint8Array {
  const clean = hex.trim();
  if (clean.length % 2 !== 0 || !/^[0-9a-fA-F]+$/.test(clean)) {
    throw new Error("invalid hex string");
  }
  const out = new Uint8Array(clean.length / 2);
  for (let i = 0; i < out.length; i++) {
    out[i] = Number.parseInt(clean.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

export function decodeEd25519Key32(raw: string): Uint8Array {
  const trimmed = raw.trim();
  if (/^[0-9a-fA-F]{64}$/.test(trimmed)) {
    return hexToBytes(trimmed);
  }
  const decoded = base64ToBytes(trimmed);
  if (decoded.length !== 32) {
    throw new Error(`expected 32-byte Ed25519 key, got ${decoded.length} bytes`);
  }
  return decoded;
}

export async function importEd25519PrivateSeed(seed32: Uint8Array): Promise<CryptoKey> {
  if (seed32.length !== 32) {
    throw new Error(`Ed25519 private seed must be 32 bytes, got ${seed32.length}`);
  }
  const pkcs8 = new Uint8Array(ED25519_PKCS8_PREFIX.length + 32);
  pkcs8.set(ED25519_PKCS8_PREFIX, 0);
  pkcs8.set(seed32, ED25519_PKCS8_PREFIX.length);
  return crypto.subtle.importKey("pkcs8", pkcs8, { name: "Ed25519" }, false, ["sign"]);
}

export async function importEd25519PublicKey(publicKey32: Uint8Array): Promise<CryptoKey> {
  if (publicKey32.length !== 32) {
    throw new Error(`Ed25519 public key must be 32 bytes, got ${publicKey32.length}`);
  }
  const copy = new Uint8Array(publicKey32);
  return crypto.subtle.importKey("raw", copy, { name: "Ed25519" }, false, ["verify"]);
}

export async function signEd25519Base64(
  privateKey: CryptoKey,
  message: Uint8Array,
): Promise<string> {
  const copy = new Uint8Array(message);
  const sigBuf = await crypto.subtle.sign({ name: "Ed25519" }, privateKey, copy);
  return bytesToBase64(new Uint8Array(sigBuf));
}

export async function verifyEd25519Base64(
  publicKeys: readonly CryptoKey[],
  message: Uint8Array,
  signatureBase64: string,
): Promise<boolean> {
  let sigBytes: Uint8Array;
  try {
    sigBytes = base64ToBytes(signatureBase64);
  } catch {
    return false;
  }
  if (sigBytes.length !== 64) {
    return false;
  }
  const msgCopy = new Uint8Array(message);
  const sigCopy = new Uint8Array(sigBytes);
  for (const key of publicKeys) {
    try {
      const ok = await crypto.subtle.verify({ name: "Ed25519" }, key, sigCopy, msgCopy);
      if (ok) {
        return true;
      }
    } catch {
      // Try remaining rotated keys.
    }
  }
  return false;
}

export async function sha256Hex(data: Uint8Array | string): Promise<string> {
  const bytes = typeof data === "string" ? encoder.encode(data) : new Uint8Array(data);
  const digest = await crypto.subtle.digest("SHA-256", bytes);
  return bytesToHex(new Uint8Array(digest));
}

/**
 * Constant-time UTF-8 string comparison for bearer secrets.
 */
export function constantTimeEqual(a: string, b: string): boolean {
  const aBytes = encoder.encode(a);
  const bBytes = encoder.encode(b);
  const maxLen = Math.max(aBytes.length, bBytes.length);
  let diff = aBytes.length ^ bBytes.length;
  for (let i = 0; i < maxLen; i++) {
    diff |= (aBytes[i] ?? 0) ^ (bBytes[i] ?? 0);
  }
  return diff === 0;
}

export interface ParsedSemver {
  major: number;
  minor: number;
  patch: number;
  prerelease: string[];
}

const SEMVER_RE =
  /^(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+[0-9A-Za-z.-]+)?$/;

export function parseSemver(raw: string): ParsedSemver | null {
  const trimmed = raw.trim().replace(/^v/, "");
  const m = SEMVER_RE.exec(trimmed);
  if (!m) {
    return null;
  }
  const major = Number.parseInt(m[1]!, 10);
  const minor = Number.parseInt(m[2]!, 10);
  const patch = Number.parseInt(m[3]!, 10);
  if (!Number.isSafeInteger(major) || !Number.isSafeInteger(minor) || !Number.isSafeInteger(patch)) {
    return null;
  }
  const prerelease = m[4] ? m[4].split(".") : [];
  return { major, minor, patch, prerelease };
}

export function compareSemver(aRaw: string, bRaw: string): number | null {
  const a = parseSemver(aRaw);
  const b = parseSemver(bRaw);
  if (!a || !b) {
    return null;
  }
  if (a.major !== b.major) return a.major < b.major ? -1 : 1;
  if (a.minor !== b.minor) return a.minor < b.minor ? -1 : 1;
  if (a.patch !== b.patch) return a.patch < b.patch ? -1 : 1;
  if (a.prerelease.length === 0 && b.prerelease.length === 0) return 0;
  if (a.prerelease.length === 0) return 1;
  if (b.prerelease.length === 0) return -1;
  const len = Math.max(a.prerelease.length, b.prerelease.length);
  for (let i = 0; i < len; i++) {
    const ai = a.prerelease[i];
    const bi = b.prerelease[i];
    if (ai === undefined) return -1;
    if (bi === undefined) return 1;
    const aNum = /^\d+$/.test(ai);
    const bNum = /^\d+$/.test(bi);
    if (aNum && bNum) {
      const an = Number.parseInt(ai, 10);
      const bn = Number.parseInt(bi, 10);
      if (an !== bn) return an < bn ? -1 : 1;
    } else if (aNum !== bNum) {
      return aNum ? -1 : 1;
    } else if (ai !== bi) {
      return ai < bi ? -1 : 1;
    }
  }
  return 0;
}

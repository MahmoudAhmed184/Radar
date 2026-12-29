import {
  decodeEd25519Key32,
  importEd25519PrivateSeed,
  isValidSha256Hex,
  patchSigningMessage,
  signEd25519Base64,
  targetSigningMessage,
} from "./crypto.ts";
import type {
  ReleaseChannel,
  RuneUpdateManifestV1,
  SignedPatchDescriptor,
  SignedTargetDescriptor,
} from "./types.ts";

export interface UnsignedPatchInput {
  format: "rnpatch-v1" | "ocpatch-v1";
  url: string;
  size: number;
  sha256: string;
  from_sha256: string;
  from_version?: string;
}

export interface UnsignedTargetInput {
  target_key: string;
  url: string;
  size: number;
  sha256: string;
  patches?: UnsignedPatchInput[];
}

export interface StaticManifestBuildInput {
  app?: string;
  artifact?: string;
  channel: ReleaseChannel;
  sequence: number;
  version: string;
  rollout_percent?: number;
  required?: boolean;
  minimum_version?: string;
  notes?: string;
  targets: UnsignedTargetInput[];
}

/**
 * Generates and Ed25519-signs a deterministic `rune-update` `schema: 1` manifest JSON document
 * suitable for GitHub Releases fallback (`releases/latest/download/latest.json`) and for
 * publishing to `POST /api/publish` on Radar's update metadata service (#107).
 */
export async function buildSignedStaticManifest(
  input: StaticManifestBuildInput,
  signingSeedHexOrBase64: string,
): Promise<RuneUpdateManifestV1> {
  const app = (input.app ?? "radar-desktop").trim();
  const artifact = (input.artifact ?? "radar-desktop").trim();
  if (!app || !artifact) {
    throw new Error("app and artifact must be non-empty");
  }
  if (input.channel !== "stable" && input.channel !== "beta") {
    throw new Error(`invalid channel '${String(input.channel)}'`);
  }
  if (!Number.isSafeInteger(input.sequence) || input.sequence < 1) {
    throw new Error("sequence must be a positive integer");
  }
  if (!input.version.trim()) {
    throw new Error("version must be non-empty");
  }
  const rolloutPercent = input.rollout_percent ?? 100;
  if (!Number.isSafeInteger(rolloutPercent) || rolloutPercent < 0 || rolloutPercent > 100) {
    throw new Error("rollout_percent must be an integer in 0..=100");
  }
  if (!Array.isArray(input.targets) || input.targets.length === 0) {
    throw new Error("at least one target must be provided");
  }

  const seed = decodeEd25519Key32(signingSeedHexOrBase64);
  const privateKey = await importEd25519PrivateSeed(seed);

  const sortedTargets = [...input.targets].sort((a, b) => a.target_key.localeCompare(b.target_key));
  const targets: Record<string, SignedTargetDescriptor> = {};

  for (const t of sortedTargets) {
    if (!t.target_key.trim()) {
      throw new Error("target_key must not be empty");
    }
    if (!isValidSha256Hex(t.sha256)) {
      throw new Error(`target '${t.target_key}' has invalid sha256`);
    }
    const targetShaLower = t.sha256.toLowerCase();
    const targetMsg = targetSigningMessage({
      app,
      artifact,
      channel: input.channel,
      sequence: input.sequence,
      version: input.version,
      targetKey: t.target_key,
      size: t.size,
      sha256Hex: targetShaLower,
    });
    const targetSig = await signEd25519Base64(privateKey, targetMsg);

    let signedPatches: SignedPatchDescriptor[] | undefined;
    if (t.patches && t.patches.length > 0) {
      signedPatches = [];
      const sortedPatches = [...t.patches].sort(
        (a, b) =>
          a.from_sha256.toLowerCase().localeCompare(b.from_sha256.toLowerCase()) ||
          a.format.localeCompare(b.format) ||
          a.url.localeCompare(b.url),
      );
      for (const p of sortedPatches) {
        const fromShaLower = p.from_sha256.toLowerCase();
        const patchShaLower = p.sha256.toLowerCase();
        if (
          fromShaLower === targetShaLower ||
          patchShaLower === targetShaLower ||
          patchShaLower === fromShaLower
        ) {
          throw new Error(`degenerate delta patch edge on target '${t.target_key}'`);
        }
        const patchMsg = patchSigningMessage({
          app,
          artifact,
          channel: input.channel,
          sequence: input.sequence,
          version: input.version,
          targetKey: t.target_key,
          patchFormat: p.format,
          fromSha256Hex: fromShaLower,
          targetSha256Hex: targetShaLower,
          patchSize: p.size,
          patchSha256Hex: patchShaLower,
        });
        const patchSig = await signEd25519Base64(privateKey, patchMsg);
        const signedPatch: SignedPatchDescriptor = {
          format: p.format,
          url: p.url,
          size: p.size,
          sha256: patchShaLower,
          from_sha256: fromShaLower,
          signature: patchSig,
        };
        if (p.from_version) {
          signedPatch.from_version = p.from_version;
        }
        signedPatches.push(signedPatch);
      }
    }

    const descriptor: SignedTargetDescriptor = {
      url: t.url,
      size: t.size,
      sha256: targetShaLower,
      signature: targetSig,
    };
    if (signedPatches && signedPatches.length > 0) {
      descriptor.patches = signedPatches;
    }
    targets[t.target_key] = descriptor;
  }

  const release: RuneUpdateManifestV1["release"] = {
    version: input.version,
    rollout_percent: rolloutPercent,
    required: Boolean(input.required),
    targets,
  };
  if (input.minimum_version) {
    release.minimum_version = input.minimum_version;
  }
  if (input.notes) {
    release.notes = input.notes;
  }

  return {
    schema: 1,
    app,
    artifact,
    channel: input.channel,
    sequence: input.sequence,
    release,
  };
}

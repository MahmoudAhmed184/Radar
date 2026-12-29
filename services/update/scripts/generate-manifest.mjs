#!/usr/bin/env node
/**
 * Zero-dependency CLI generating Ed25519-signed `rune-update` `schema: 1` `latest.json`
 * manifests for GitHub Releases fallback (`releases/latest/download/latest.json`) and
 * `POST /api/publish` payloads (#107).
 *
 * Usage:
 *   RADAR_UPDATE_SIGNING_SEED=<hex-or-base64-32-byte-seed> \
 *     node services/update/scripts/generate-manifest.mjs \
 *     --input release-spec.json --output latest.json
 */

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

const SIGNING_DOMAIN = "rune-update-v1";
const ED25519_PKCS8_PREFIX = Buffer.from("302e020100300506032b657004220420", "hex");

function decodeSeed32(raw) {
  const trimmed = raw.trim();
  const buf = /^[0-9a-fA-F]{64}$/.test(trimmed)
    ? Buffer.from(trimmed, "hex")
    : Buffer.from(trimmed, "base64");
  if (buf.length !== 32) {
    throw new Error(`Ed25519 signing seed must be 32 bytes, got ${buf.length}`);
  }
  return buf;
}

function encodeTuple(fields) {
  const parts = [];
  for (const [label, value] of fields) {
    for (let i = 0; i < value.length; i++) {
      const code = value.charCodeAt(i);
      if (code < 0x20 || code === 0x7f) {
        throw new Error(`signing tuple field '${label}' contains control character`);
      }
    }
    parts.push(Buffer.from(value, "utf8"), Buffer.from([0]));
  }
  return Buffer.concat(parts);
}

function signMessage(privateKey, message) {
  return crypto.sign(null, message, privateKey).toString("base64");
}

function parseArgs(argv) {
  let inputPath = null;
  let outputPath = null;
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--input" && argv[i + 1]) {
      inputPath = argv[++i];
    } else if (arg === "--output" && argv[i + 1]) {
      outputPath = argv[++i];
    } else if (arg === "-h" || arg === "--help") {
      console.log(
        "Usage: RADAR_UPDATE_SIGNING_SEED=<seed> generate-manifest.mjs --input <spec.json> [--output <latest.json>]",
      );
      process.exit(0);
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }
  if (!inputPath) {
    throw new Error("Missing required --input <spec.json>");
  }
  return { inputPath, outputPath };
}

function main() {
  const { inputPath, outputPath } = parseArgs(process.argv.slice(2));
  const rawSeed = process.env.RADAR_UPDATE_SIGNING_SEED;
  if (!rawSeed || !rawSeed.trim()) {
    throw new Error("RADAR_UPDATE_SIGNING_SEED environment variable is required");
  }
  const seed = decodeSeed32(rawSeed);
  const privateKey = crypto.createPrivateKey({
    key: Buffer.concat([ED25519_PKCS8_PREFIX, seed]),
    format: "der",
    type: "pkcs8",
  });

  const spec = JSON.parse(fs.readFileSync(inputPath, "utf8"));
  const app = (spec.app ?? "radar-desktop").trim();
  const artifact = (spec.artifact ?? "radar-desktop").trim();
  const channel = spec.channel;
  const sequence = spec.sequence;
  const version = spec.version;
  const rolloutPercent = spec.rollout_percent ?? 100;
  const required = Boolean(spec.required);

  if (channel !== "stable" && channel !== "beta") {
    throw new Error(`Invalid channel: ${channel}`);
  }
  if (!Number.isSafeInteger(sequence) || sequence < 1) {
    throw new Error(`Invalid sequence: ${sequence}`);
  }

  const targets = {};
  const sortedTargets = [...spec.targets].sort((a, b) => a.target_key.localeCompare(b.target_key));
  for (const t of sortedTargets) {
    const shaLower = t.sha256.toLowerCase();
    const targetMsg = encodeTuple([
      ["domain", SIGNING_DOMAIN],
      ["kind", "target"],
      ["app", app],
      ["artifact", artifact],
      ["channel", channel],
      ["sequence", String(sequence)],
      ["version", version],
      ["target_key", t.target_key],
      ["size", String(t.size)],
      ["digest", `sha256:${shaLower}`],
    ]);
    const desc = {
      url: t.url,
      size: t.size,
      sha256: shaLower,
      signature: signMessage(privateKey, targetMsg),
    };
    if (Array.isArray(t.patches) && t.patches.length > 0) {
      desc.patches = [...t.patches]
        .sort(
          (a, b) =>
            a.from_sha256.toLowerCase().localeCompare(b.from_sha256.toLowerCase()) ||
            a.format.localeCompare(b.format) ||
            a.url.localeCompare(b.url),
        )
        .map((p) => {
          const fromLower = p.from_sha256.toLowerCase();
          const patchShaLower = p.sha256.toLowerCase();
          const patchMsg = encodeTuple([
            ["domain", SIGNING_DOMAIN],
            ["kind", "patch"],
            ["app", app],
            ["artifact", artifact],
            ["channel", channel],
            ["sequence", String(sequence)],
            ["version", version],
            ["target_key", t.target_key],
            ["patch_format", p.format],
            ["edge", `sha256:${fromLower}->sha256:${shaLower}`],
            ["patch_spec", `${p.size}:sha256:${patchShaLower}`],
          ]);
          const signed = {
            format: p.format,
            url: p.url,
            size: p.size,
            sha256: patchShaLower,
            from_sha256: fromLower,
            signature: signMessage(privateKey, patchMsg),
          };
          if (p.from_version) {
            signed.from_version = p.from_version;
          }
          return signed;
        });
    }
    targets[t.target_key] = desc;
  }

  const manifest = {
    schema: 1,
    app,
    artifact,
    channel,
    sequence,
    release: {
      version,
      rollout_percent: rolloutPercent,
      required,
      ...(spec.minimum_version ? { minimum_version: spec.minimum_version } : {}),
      ...(spec.notes ? { notes: spec.notes } : {}),
      targets,
    },
  };

  const json = `${JSON.stringify(manifest, null, 2)}\n`;
  if (outputPath) {
    fs.mkdirSync(path.dirname(path.resolve(outputPath)), { recursive: true });
    fs.writeFileSync(outputPath, json, "utf8");
  } else {
    process.stdout.write(json);
  }
}

main();

export type ReleaseChannel = "stable" | "beta";

export interface SignedPatchDescriptor {
  format: "rnpatch-v1" | "ocpatch-v1";
  url: string;
  size: number;
  sha256: string;
  from_sha256: string;
  from_version?: string;
  signature: string;
}

export interface SignedTargetDescriptor {
  url: string;
  size: number;
  sha256: string;
  signature: string;
  patches?: SignedPatchDescriptor[];
}

export interface RuneUpdateManifestV1 {
  schema: 1;
  app: string;
  artifact: string;
  channel: ReleaseChannel;
  sequence: number;
  release: {
    version: string;
    rollout_percent: number;
    required: boolean;
    minimum_version?: string;
    notes?: string;
    targets: Record<string, SignedTargetDescriptor>;
  };
}

export interface ReleaseRow {
  id: number;
  channel: ReleaseChannel;
  version: string;
  sequence: number;
  notes: string | null;
  targets: Record<string, SignedTargetDescriptor>;
  published_by_run_id: string | null;
  published_at: string;
}

export interface ChannelStateRow {
  channel: ReleaseChannel;
  active_release_id: number | null;
  rollout_percent: number;
  minimum_version: string | null;
  updated_at: string;
}

export interface ActiveChannelRelease {
  state: ChannelStateRow;
  release: ReleaseRow | null;
}

export interface PublishReleaseInput {
  channel: ReleaseChannel;
  version: string;
  sequence: number;
  notes?: string;
  targets: Record<string, SignedTargetDescriptor>;
  activate?: boolean;
  rollout_percent?: number;
}

export interface AdminActivateInput {
  channel: ReleaseChannel;
  version?: string;
  sequence?: number;
  release_id?: number;
}

export interface AdminMinimumInput {
  channel: ReleaseChannel;
  minimum_version: string | null;
}

export interface AdminRolloutInput {
  channel: ReleaseChannel;
  rollout_percent: number;
}

export interface Env {
  DB?: D1Database;
  APP_ID?: string;
  ARTIFACT_ID?: string;
  GITHUB_REPOSITORY?: string;
  OIDC_AUDIENCE?: string;
  OIDC_JWKS_URL?: string;
  ALLOWED_GITHUB_REF_PREFIX?: string;
  ALLOWED_GITHUB_BETA_REFS?: string;
  ALLOWED_GITHUB_WORKFLOW_REF?: string;
  ADMIN_TOKEN?: string;
  ED25519_PUBLIC_KEYS?: string;
  CACHE_TTL_SECONDS?: string;
  RETRY_AFTER_SECONDS?: string;
}

/**
 * Privacy-safe log event schema. Strictly forbids client IP addresses, user agents,
 * cookies, tokens, or any device/user identifiers (#107).
 */
export interface PrivacySafeLogEvent {
  event:
    | "manifest_served"
    | "manifest_not_modified"
    | "manifest_not_found"
    | "storage_error"
    | "publish_succeeded"
    | "publish_rejected"
    | "admin_updated"
    | "admin_rejected";
  route: string;
  channel?: ReleaseChannel;
  target?: string;
  arch?: string;
  status: number;
  cache?: "hit" | "miss" | "bypass";
  error_code?: string;
}

export interface PrivacySafeLogger {
  log(entry: PrivacySafeLogEvent): void;
}

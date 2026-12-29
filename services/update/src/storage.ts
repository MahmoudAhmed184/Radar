import type {
  ActiveChannelRelease,
  ChannelStateRow,
  PublishReleaseInput,
  ReleaseChannel,
  ReleaseRow,
  SignedTargetDescriptor,
} from "./types.ts";

export class StorageUnavailableError extends Error {
  constructor(message: string, cause?: unknown) {
    super(message);
    this.name = "StorageUnavailableError";
    if (cause !== undefined) {
      (this as { cause?: unknown }).cause = cause;
    }
  }
}

export class StorageNotFoundError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "StorageNotFoundError";
  }
}

export interface UpdateStorage {
  getActiveRelease(channel: ReleaseChannel): Promise<ActiveChannelRelease>;
  publishRelease(
    input: PublishReleaseInput,
    publishedByRunId?: string,
  ): Promise<{ release: ReleaseRow; state: ChannelStateRow }>;
  activateRelease(params: {
    channel: ReleaseChannel;
    releaseId?: number;
    version?: string;
    sequence?: number;
  }): Promise<{ release: ReleaseRow; state: ChannelStateRow }>;
  setMinimumVersion(channel: ReleaseChannel, minimumVersion: string | null): Promise<ChannelStateRow>;
  setRolloutPercent(channel: ReleaseChannel, rolloutPercent: number): Promise<ChannelStateRow>;
}

interface RawReleaseDbRow {
  id: number;
  channel: string;
  version: string;
  sequence: number;
  notes: string | null;
  targets_json: string;
  published_by_run_id: string | null;
  published_at: string;
}

interface RawChannelStateDbRow {
  channel: string;
  active_release_id: number | null;
  rollout_percent: number;
  minimum_version: string | null;
  updated_at: string;
}

function hydrateRelease(row: RawReleaseDbRow): ReleaseRow {
  return {
    id: Number(row.id),
    channel: row.channel as ReleaseChannel,
    version: row.version,
    sequence: Number(row.sequence),
    notes: row.notes ?? null,
    targets: JSON.parse(row.targets_json) as Record<string, SignedTargetDescriptor>,
    published_by_run_id: row.published_by_run_id ?? null,
    published_at: row.published_at,
  };
}

function hydrateState(row: RawChannelStateDbRow): ChannelStateRow {
  return {
    channel: row.channel as ReleaseChannel,
    active_release_id: row.active_release_id === null ? null : Number(row.active_release_id),
    rollout_percent: Number(row.rollout_percent),
    minimum_version: row.minimum_version ?? null,
    updated_at: row.updated_at,
  };
}

/**
 * Cloudflare D1-backed [`UpdateStorage`] implementation (#107).
 */
export class D1UpdateStorage implements UpdateStorage {
  private readonly db: D1Database;

  constructor(db: D1Database) {
    this.db = db;
  }

  async getActiveRelease(channel: ReleaseChannel): Promise<ActiveChannelRelease> {
    try {
      const stateRow = await this.db
        .prepare(
          "SELECT channel, active_release_id, rollout_percent, minimum_version, updated_at FROM channel_state WHERE channel = ?1",
        )
        .bind(channel)
        .first<RawChannelStateDbRow>();

      const state: ChannelStateRow = stateRow
        ? hydrateState(stateRow)
        : {
            channel,
            active_release_id: null,
            rollout_percent: 100,
            minimum_version: null,
            updated_at: new Date(0).toISOString(),
          };

      if (state.active_release_id === null) {
        return { state, release: null };
      }

      const relRow = await this.db
        .prepare(
          "SELECT id, channel, version, sequence, notes, targets_json, published_by_run_id, published_at FROM releases WHERE id = ?1",
        )
        .bind(state.active_release_id)
        .first<RawReleaseDbRow>();

      return { state, release: relRow ? hydrateRelease(relRow) : null };
    } catch (err) {
      throw new StorageUnavailableError("Failed reading active release from D1", err);
    }
  }

  async publishRelease(
    input: PublishReleaseInput,
    publishedByRunId?: string,
  ): Promise<{ release: ReleaseRow; state: ChannelStateRow }> {
    const now = new Date().toISOString();
    const targetsJson = JSON.stringify(input.targets);
    try {
      await this.db
        .prepare(
          `INSERT INTO releases (channel, version, sequence, notes, targets_json, published_by_run_id, published_at)
           VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
           ON CONFLICT(channel, version, sequence) DO UPDATE SET
             notes = excluded.notes,
             targets_json = excluded.targets_json,
             published_by_run_id = excluded.published_by_run_id,
             published_at = excluded.published_at`,
        )
        .bind(
          input.channel,
          input.version,
          input.sequence,
          input.notes ?? null,
          targetsJson,
          publishedByRunId ?? null,
          now,
        )
        .run();

      const relRow = await this.db
        .prepare(
          "SELECT id, channel, version, sequence, notes, targets_json, published_by_run_id, published_at FROM releases WHERE channel = ?1 AND version = ?2 AND sequence = ?3",
        )
        .bind(input.channel, input.version, input.sequence)
        .first<RawReleaseDbRow>();

      if (!relRow) {
        throw new StorageUnavailableError("Inserted release could not be reloaded from D1");
      }
      const release = hydrateRelease(relRow);

      const shouldActivate = input.activate !== false;
      if (shouldActivate) {
        const rollout = input.rollout_percent;
        if (rollout !== undefined) {
          await this.db
            .prepare(
              `INSERT INTO channel_state (channel, active_release_id, rollout_percent, minimum_version, updated_at)
               VALUES (?1, ?2, ?3, NULL, ?4)
               ON CONFLICT(channel) DO UPDATE SET
                 active_release_id = excluded.active_release_id,
                 rollout_percent = excluded.rollout_percent,
                 updated_at = excluded.updated_at`,
            )
            .bind(input.channel, release.id, rollout, now)
            .run();
        } else {
          await this.db
            .prepare(
              `INSERT INTO channel_state (channel, active_release_id, rollout_percent, minimum_version, updated_at)
               VALUES (?1, ?2, 100, NULL, ?3)
               ON CONFLICT(channel) DO UPDATE SET
                 active_release_id = excluded.active_release_id,
                 updated_at = excluded.updated_at`,
            )
            .bind(input.channel, release.id, now)
            .run();
        }
      }

      const active = await this.getActiveRelease(input.channel);
      return { release, state: active.state };
    } catch (err) {
      if (err instanceof StorageUnavailableError) {
        throw err;
      }
      throw new StorageUnavailableError("Failed publishing release to D1", err);
    }
  }

  async activateRelease(params: {
    channel: ReleaseChannel;
    releaseId?: number;
    version?: string;
    sequence?: number;
  }): Promise<{ release: ReleaseRow; state: ChannelStateRow }> {
    const now = new Date().toISOString();
    try {
      let relRow: RawReleaseDbRow | null = null;
      if (params.releaseId !== undefined) {
        relRow = await this.db
          .prepare(
            "SELECT id, channel, version, sequence, notes, targets_json, published_by_run_id, published_at FROM releases WHERE id = ?1 AND channel = ?2",
          )
          .bind(params.releaseId, params.channel)
          .first<RawReleaseDbRow>();
      } else if (params.version !== undefined && params.sequence !== undefined) {
        relRow = await this.db
          .prepare(
            "SELECT id, channel, version, sequence, notes, targets_json, published_by_run_id, published_at FROM releases WHERE channel = ?1 AND version = ?2 AND sequence = ?3",
          )
          .bind(params.channel, params.version, params.sequence)
          .first<RawReleaseDbRow>();
      } else if (params.version !== undefined) {
        relRow = await this.db
          .prepare(
            "SELECT id, channel, version, sequence, notes, targets_json, published_by_run_id, published_at FROM releases WHERE channel = ?1 AND version = ?2 ORDER BY sequence DESC, id DESC LIMIT 1",
          )
          .bind(params.channel, params.version)
          .first<RawReleaseDbRow>();
      }
      if (!relRow) {
        throw new StorageNotFoundError(
          `Release not found in channel '${params.channel}' for activation`,
        );
      }
      const release = hydrateRelease(relRow);
      await this.db
        .prepare(
          `INSERT INTO channel_state (channel, active_release_id, rollout_percent, minimum_version, updated_at)
           VALUES (?1, ?2, 100, NULL, ?3)
           ON CONFLICT(channel) DO UPDATE SET
             active_release_id = excluded.active_release_id,
             updated_at = excluded.updated_at`,
        )
        .bind(params.channel, release.id, now)
        .run();
      const active = await this.getActiveRelease(params.channel);
      return { release, state: active.state };
    } catch (err) {
      if (err instanceof StorageNotFoundError || err instanceof StorageUnavailableError) {
        throw err;
      }
      throw new StorageUnavailableError("Failed activating release in D1", err);
    }
  }

  async setMinimumVersion(
    channel: ReleaseChannel,
    minimumVersion: string | null,
  ): Promise<ChannelStateRow> {
    const now = new Date().toISOString();
    try {
      await this.db
        .prepare(
          `INSERT INTO channel_state (channel, active_release_id, rollout_percent, minimum_version, updated_at)
           VALUES (?1, NULL, 100, ?2, ?3)
           ON CONFLICT(channel) DO UPDATE SET
             minimum_version = excluded.minimum_version,
             updated_at = excluded.updated_at`,
        )
        .bind(channel, minimumVersion, now)
        .run();
      const active = await this.getActiveRelease(channel);
      return active.state;
    } catch (err) {
      throw new StorageUnavailableError("Failed updating minimum_version in D1", err);
    }
  }

  async setRolloutPercent(
    channel: ReleaseChannel,
    rolloutPercent: number,
  ): Promise<ChannelStateRow> {
    const now = new Date().toISOString();
    try {
      await this.db
        .prepare(
          `INSERT INTO channel_state (channel, active_release_id, rollout_percent, minimum_version, updated_at)
           VALUES (?1, NULL, ?2, NULL, ?3)
           ON CONFLICT(channel) DO UPDATE SET
             rollout_percent = excluded.rollout_percent,
             updated_at = excluded.updated_at`,
        )
        .bind(channel, rolloutPercent, now)
        .run();
      const active = await this.getActiveRelease(channel);
      return active.state;
    } catch (err) {
      throw new StorageUnavailableError("Failed updating rollout_percent in D1", err);
    }
  }
}

/**
 * In-memory [`UpdateStorage`] with optional outage simulation for unit tests.
 */
export class MemoryUpdateStorage implements UpdateStorage {
  private nextId = 1;
  private readonly releases: ReleaseRow[] = [];
  private readonly states = new Map<ReleaseChannel, ChannelStateRow>([
    [
      "stable",
      {
        channel: "stable",
        active_release_id: null,
        rollout_percent: 100,
        minimum_version: null,
        updated_at: new Date(0).toISOString(),
      },
    ],
    [
      "beta",
      {
        channel: "beta",
        active_release_id: null,
        rollout_percent: 100,
        minimum_version: null,
        updated_at: new Date(0).toISOString(),
      },
    ],
  ]);

  public readCount = 0;
  public simulateOutage = false;

  private checkOutage(): void {
    if (this.simulateOutage) {
      throw new StorageUnavailableError("Simulated D1 storage outage");
    }
  }

  async getActiveRelease(channel: ReleaseChannel): Promise<ActiveChannelRelease> {
    this.checkOutage();
    this.readCount += 1;
    const state = { ...this.states.get(channel)! };
    const release =
      state.active_release_id === null
        ? null
        : (this.releases.find((r) => r.id === state.active_release_id) ?? null);
    return {
      state,
      release: release ? structuredClone(release) : null,
    };
  }

  async publishRelease(
    input: PublishReleaseInput,
    publishedByRunId?: string,
  ): Promise<{ release: ReleaseRow; state: ChannelStateRow }> {
    this.checkOutage();
    const now = new Date().toISOString();
    const existing = this.releases.find(
      (r) =>
        r.channel === input.channel &&
        r.version === input.version &&
        r.sequence === input.sequence,
    );
    let release: ReleaseRow;
    if (existing) {
      existing.notes = input.notes ?? null;
      existing.targets = structuredClone(input.targets);
      existing.published_by_run_id = publishedByRunId ?? null;
      existing.published_at = now;
      release = structuredClone(existing);
    } else {
      release = {
        id: this.nextId++,
        channel: input.channel,
        version: input.version,
        sequence: input.sequence,
        notes: input.notes ?? null,
        targets: structuredClone(input.targets),
        published_by_run_id: publishedByRunId ?? null,
        published_at: now,
      };
      this.releases.push(structuredClone(release));
    }

    const state = this.states.get(input.channel)!;
    if (input.activate !== false) {
      state.active_release_id = release.id;
      if (input.rollout_percent !== undefined) {
        state.rollout_percent = input.rollout_percent;
      }
      state.updated_at = now;
    }
    return { release, state: { ...state } };
  }

  async activateRelease(params: {
    channel: ReleaseChannel;
    releaseId?: number;
    version?: string;
    sequence?: number;
  }): Promise<{ release: ReleaseRow; state: ChannelStateRow }> {
    this.checkOutage();
    let found: ReleaseRow | undefined;
    if (params.releaseId !== undefined) {
      found = this.releases.find((r) => r.id === params.releaseId && r.channel === params.channel);
    } else if (params.version !== undefined && params.sequence !== undefined) {
      found = this.releases.find(
        (r) =>
          r.channel === params.channel &&
          r.version === params.version &&
          r.sequence === params.sequence,
      );
    } else if (params.version !== undefined) {
      found = this.releases
        .filter((r) => r.channel === params.channel && r.version === params.version)
        .sort((a, b) => b.sequence - a.sequence || b.id - a.id)[0];
    }
    if (!found) {
      throw new StorageNotFoundError(
        `Release not found in channel '${params.channel}' for activation`,
      );
    }
    const state = this.states.get(params.channel)!;
    state.active_release_id = found.id;
    state.updated_at = new Date().toISOString();
    return { release: structuredClone(found), state: { ...state } };
  }

  async setMinimumVersion(
    channel: ReleaseChannel,
    minimumVersion: string | null,
  ): Promise<ChannelStateRow> {
    this.checkOutage();
    const state = this.states.get(channel)!;
    state.minimum_version = minimumVersion;
    state.updated_at = new Date().toISOString();
    return { ...state };
  }

  async setRolloutPercent(
    channel: ReleaseChannel,
    rolloutPercent: number,
  ): Promise<ChannelStateRow> {
    this.checkOutage();
    const state = this.states.get(channel)!;
    state.rollout_percent = rolloutPercent;
    state.updated_at = new Date().toISOString();
    return { ...state };
  }
}

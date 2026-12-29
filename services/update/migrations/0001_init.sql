-- D1 schema for Radar's signed rune-update metadata service (#107).
-- Stores zero user-identifying data or client telemetry.

CREATE TABLE IF NOT EXISTS releases (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    channel TEXT NOT NULL CHECK (channel IN ('stable', 'beta')),
    version TEXT NOT NULL,
    sequence INTEGER NOT NULL CHECK (sequence >= 1),
    notes TEXT,
    targets_json TEXT NOT NULL,
    published_by_run_id TEXT,
    published_at TEXT NOT NULL,
    UNIQUE (channel, version, sequence)
);

CREATE INDEX IF NOT EXISTS idx_releases_channel_seq
    ON releases (channel, sequence DESC, id DESC);

CREATE TABLE IF NOT EXISTS channel_state (
    channel TEXT PRIMARY KEY CHECK (channel IN ('stable', 'beta')),
    active_release_id INTEGER REFERENCES releases (id) ON DELETE SET NULL,
    rollout_percent INTEGER NOT NULL DEFAULT 100 CHECK (rollout_percent >= 0 AND rollout_percent <= 100),
    minimum_version TEXT,
    updated_at TEXT NOT NULL
);

INSERT OR IGNORE INTO channel_state (channel, active_release_id, rollout_percent, minimum_version, updated_at)
VALUES
    ('stable', NULL, 100, NULL, '1970-01-01T00:00:00Z'),
    ('beta', NULL, 100, NULL, '1970-01-01T00:00:00Z');

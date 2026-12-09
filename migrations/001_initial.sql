-- ROI initial schema.
--
-- Design notes:
--  * Events are keyed by the content-derived id from Event::derive_id, so
--    re-collecting an observation updates rather than duplicates. This is
--    what makes collection idempotent.
--  * Coverage is stored per source and period, separately from events,
--    because "we failed to collect npm" is a fact about collection, not an
--    event that happened.
--  * Cumulative readings (lifetime downloads) live in their own table with
--    a collection timestamp, so they can never be mistaken for period data.

CREATE TABLE IF NOT EXISTS developers (
    id              TEXT PRIMARY KEY,
    display_name    TEXT,
    created_at      TEXT NOT NULL
);

-- An account on some platform. A developer may have several.
CREATE TABLE IF NOT EXISTS accounts (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    developer_id    TEXT NOT NULL REFERENCES developers(id) ON DELETE CASCADE,
    platform        TEXT NOT NULL,
    login           TEXT NOT NULL,
    platform_id     TEXT,
    is_bot          INTEGER NOT NULL DEFAULT 0,
    UNIQUE (platform, login)
);

-- Identity associations with their evidence and confidence. Kept as rows
-- rather than folded into accounts so an inferred link can be inspected,
-- corrected and overridden.
CREATE TABLE IF NOT EXISTS identity_links (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    developer_id    TEXT NOT NULL REFERENCES developers(id) ON DELETE CASCADE,
    platform        TEXT NOT NULL,
    account         TEXT NOT NULL,
    confidence      TEXT NOT NULL,
    evidence_json   TEXT NOT NULL,
    resolved_at     TEXT NOT NULL,
    user_override   INTEGER NOT NULL DEFAULT 0,
    UNIQUE (developer_id, platform, account)
);

CREATE TABLE IF NOT EXISTS repositories (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    platform            TEXT NOT NULL,
    name_with_owner     TEXT NOT NULL,
    platform_id         TEXT,
    created_at          TEXT,
    is_fork             INTEGER NOT NULL DEFAULT 0,
    is_archived         INTEGER NOT NULL DEFAULT 0,
    archived_at         TEXT,
    is_private          INTEGER NOT NULL DEFAULT 0,
    primary_language    TEXT,
    stargazer_count     INTEGER,
    fork_count           INTEGER,
    owner_login         TEXT,
    collected_at        TEXT NOT NULL,
    UNIQUE (platform, name_with_owner)
);

-- Current language byte counts. Explicitly current-state, not historical:
-- the collected_at column is the only period this data describes.
CREATE TABLE IF NOT EXISTS repository_languages (
    repository_id   INTEGER NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
    language        TEXT NOT NULL,
    bytes           INTEGER NOT NULL,
    collected_at    TEXT NOT NULL,
    PRIMARY KEY (repository_id, language)
);

-- A logical project, which may span repositories and registries.
CREATE TABLE IF NOT EXISTS projects (
    id              TEXT PRIMARY KEY,
    display_name    TEXT NOT NULL,
    created_at      TEXT
);

CREATE TABLE IF NOT EXISTS project_repositories (
    project_id      TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    repository_id   INTEGER NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
    PRIMARY KEY (project_id, repository_id)
);

CREATE TABLE IF NOT EXISTS packages (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    platform            TEXT NOT NULL,
    name                TEXT NOT NULL,
    declared_repository TEXT,
    project_id          TEXT REFERENCES projects(id) ON DELETE SET NULL,
    first_published_at  TEXT,
    collected_at        TEXT NOT NULL,
    UNIQUE (platform, name)
);

-- Normalized events. The content-derived id gives idempotent collection.
CREATE TABLE IF NOT EXISTS events (
    id              TEXT PRIMARY KEY,
    schema_version  INTEGER NOT NULL,
    kind            TEXT NOT NULL,
    occurred_at     TEXT NOT NULL,
    platform        TEXT NOT NULL,
    source_id       TEXT NOT NULL,
    actor_login     TEXT,
    actor_is_bot    INTEGER NOT NULL DEFAULT 0,
    project_id      TEXT,
    payload_json    TEXT NOT NULL,
    attribution     TEXT NOT NULL,
    evidence_json   TEXT NOT NULL,
    weight          INTEGER NOT NULL DEFAULT 1,
    collected_at    TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_events_period  ON events(occurred_at);
CREATE INDEX IF NOT EXISTS idx_events_kind    ON events(kind, occurred_at);
CREATE INDEX IF NOT EXISTS idx_events_actor   ON events(actor_login);
CREATE INDEX IF NOT EXISTS idx_events_platform ON events(platform, kind);

-- Point-in-time readings of cumulative counters, such as lifetime
-- downloads. Separate from events so a lifetime total can never be
-- queried as if it were period activity.
CREATE TABLE IF NOT EXISTS cumulative_snapshots (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    platform        TEXT NOT NULL,
    subject         TEXT NOT NULL,
    metric          TEXT NOT NULL,
    value           INTEGER NOT NULL,
    collected_at    TEXT NOT NULL,
    UNIQUE (platform, subject, metric, collected_at)
);

-- What a collection run managed to see, per source and period. This is how
-- a report distinguishes observed zero from unavailable.
CREATE TABLE IF NOT EXISTS source_coverage (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    developer_id    TEXT NOT NULL,
    platform        TEXT NOT NULL,
    period_start    TEXT NOT NULL,
    period_end      TEXT NOT NULL,
    state           TEXT NOT NULL,
    detail          TEXT,
    collected_at    TEXT NOT NULL,
    UNIQUE (developer_id, platform, period_start, period_end)
);

CREATE TABLE IF NOT EXISTS collection_jobs (
    id              TEXT PRIMARY KEY,
    developer_id    TEXT NOT NULL,
    state           TEXT NOT NULL,
    current_stage   TEXT,
    error           TEXT,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL
);

-- Progress per stage, so the web UI reports real stages rather than a
-- fabricated percentage.
CREATE TABLE IF NOT EXISTS job_stages (
    job_id          TEXT NOT NULL REFERENCES collection_jobs(id) ON DELETE CASCADE,
    stage           TEXT NOT NULL,
    state           TEXT NOT NULL,
    detail          TEXT,
    updated_at      TEXT NOT NULL,
    PRIMARY KEY (job_id, stage)
);

-- Resume points for incremental collection, so already-collected history
-- is not refetched.
CREATE TABLE IF NOT EXISTS collection_cursors (
    developer_id    TEXT NOT NULL,
    platform        TEXT NOT NULL,
    scope           TEXT NOT NULL,
    cursor          TEXT,
    collected_through TEXT,
    updated_at      TEXT NOT NULL,
    PRIMARY KEY (developer_id, platform, scope)
);

-- Immutable report snapshots, so a shared URL does not silently change
-- when new data is collected.
CREATE TABLE IF NOT EXISTS report_snapshots (
    id                  TEXT PRIMARY KEY,
    developer_id        TEXT NOT NULL,
    baseline_start      TEXT NOT NULL,
    baseline_end        TEXT NOT NULL,
    comparison_start    TEXT NOT NULL,
    comparison_end      TEXT NOT NULL,
    methodology_version INTEGER NOT NULL,
    generated_at        TEXT NOT NULL,
    report_json         TEXT NOT NULL,
    is_public           INTEGER NOT NULL DEFAULT 0
);

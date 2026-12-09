-- Public service schema: canonical identities, durable jobs, research
-- dataset, consent and removal.
--
-- Design notes:
--  * Accounts are keyed by the provider's stable numeric id, not by
--    username. A GitHub user can rename; their id cannot. Keying on the
--    username would create a second developer on every rename and would
--    let a renamed-and-reused handle inherit someone else's history.
--  * Jobs carry a lease rather than a plain "running" flag, so a worker
--    that crashes releases its work after the lease expires instead of
--    stranding the job forever.
--  * Research eligibility is per metric, because an account can have
--    enough commit history to compare while lacking any package
--    attribution.

-- Canonical developer identity, independent of any username.
CREATE TABLE IF NOT EXISTS canonical_accounts (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    platform            TEXT NOT NULL,
    -- The provider's stable identifier. This is the real primary key.
    provider_account_id TEXT NOT NULL,
    -- Most recently observed username, for display and lookup only.
    current_login       TEXT NOT NULL,
    account_created_at  TEXT,
    first_analyzed_at   TEXT NOT NULL,
    last_analyzed_at    TEXT,
    UNIQUE (platform, provider_account_id)
);

CREATE INDEX IF NOT EXISTS idx_canonical_login
    ON canonical_accounts(platform, current_login);

-- Every login an account has been seen under, so an old URL still
-- resolves after a rename.
CREATE TABLE IF NOT EXISTS account_login_history (
    canonical_id    INTEGER NOT NULL REFERENCES canonical_accounts(id) ON DELETE CASCADE,
    login           TEXT NOT NULL,
    first_seen_at   TEXT NOT NULL,
    last_seen_at    TEXT NOT NULL,
    PRIMARY KEY (canonical_id, login)
);

CREATE INDEX IF NOT EXISTS idx_login_history_login ON account_login_history(login);

-- How an account entered the dataset. Searching for someone does not
-- mean they volunteered, and the two must never be conflated.
CREATE TABLE IF NOT EXISTS account_provenance (
    canonical_id    INTEGER PRIMARY KEY REFERENCES canonical_accounts(id) ON DELETE CASCADE,
    -- 'visitor_submitted' | 'owner_submitted' | 'operator_seeded'
    submitted_by    TEXT NOT NULL,
    -- Set only once ownership has actually been verified.
    owner_verified_at   TEXT,
    verification_method TEXT,
    submitted_at    TEXT NOT NULL
);

-- Durable collection queue.
CREATE TABLE IF NOT EXISTS jobs (
    id              TEXT PRIMARY KEY,
    canonical_id    INTEGER REFERENCES canonical_accounts(id) ON DELETE CASCADE,
    -- Requested login, retained even if the account cannot be resolved.
    requested_login TEXT NOT NULL,
    kind            TEXT NOT NULL,
    -- 'pending' | 'running' | 'completed' | 'partial' | 'failed' | 'cancelled'
    state           TEXT NOT NULL DEFAULT 'pending',
    priority        INTEGER NOT NULL DEFAULT 100,
    attempts        INTEGER NOT NULL DEFAULT 0,
    max_attempts    INTEGER NOT NULL DEFAULT 3,
    -- Lease expiry. A crashed worker's job becomes claimable again.
    leased_until    TEXT,
    lease_owner     TEXT,
    -- Resume point, so a restart does not redo completed work.
    checkpoint_json TEXT,
    error           TEXT,
    -- Deduplication key, so concurrent requests for one account share a job.
    dedupe_key      TEXT NOT NULL,
    requested_at    TEXT NOT NULL,
    started_at      TEXT,
    finished_at     TEXT
);

CREATE INDEX IF NOT EXISTS idx_jobs_claimable ON jobs(state, priority, requested_at);
-- Only one live job per dedupe key. Partial unique index so completed
-- jobs do not block a later refresh.
CREATE UNIQUE INDEX IF NOT EXISTS idx_jobs_dedupe
    ON jobs(dedupe_key) WHERE state IN ('pending', 'running');

CREATE TABLE IF NOT EXISTS job_progress (
    job_id      TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    stage       TEXT NOT NULL,
    state       TEXT NOT NULL,
    detail      TEXT,
    sequence    INTEGER NOT NULL,
    updated_at  TEXT NOT NULL,
    PRIMARY KEY (job_id, stage)
);

-- Central API budget, so workers cannot independently exhaust one quota.
CREATE TABLE IF NOT EXISTS api_budgets (
    platform        TEXT PRIMARY KEY,
    requests_used   INTEGER NOT NULL DEFAULT 0,
    requests_limit  INTEGER NOT NULL,
    window_started_at TEXT NOT NULL,
    window_seconds  INTEGER NOT NULL,
    -- Provider-reported reset, preferred over our own window when known.
    provider_reset_at TEXT,
    updated_at      TEXT NOT NULL
);

-- Individual report snapshots, immutable once written.
CREATE TABLE IF NOT EXISTS report_snapshot_index (
    id                  TEXT PRIMARY KEY,
    canonical_id        INTEGER NOT NULL REFERENCES canonical_accounts(id) ON DELETE CASCADE,
    baseline_start      TEXT NOT NULL,
    baseline_end        TEXT NOT NULL,
    comparison_start    TEXT NOT NULL,
    comparison_end      TEXT NOT NULL,
    methodology_version INTEGER NOT NULL,
    generated_at        TEXT NOT NULL,
    report_json         TEXT NOT NULL,
    -- A removal request suppresses a snapshot without deleting the audit
    -- trail of its existence.
    suppressed_at       TEXT,
    suppression_reason  TEXT
);

CREATE INDEX IF NOT EXISTS idx_snapshots_account
    ON report_snapshot_index(canonical_id, generated_at DESC);

-- Per-metric research eligibility. An account can qualify for one metric
-- and not another, so eligibility cannot be a single flag.
CREATE TABLE IF NOT EXISTS research_eligibility (
    canonical_id    INTEGER NOT NULL REFERENCES canonical_accounts(id) ON DELETE CASCADE,
    metric_id       TEXT NOT NULL,
    baseline_start  TEXT NOT NULL,
    comparison_start TEXT NOT NULL,
    eligible        INTEGER NOT NULL,
    -- Why not, when ineligible.
    reason          TEXT,
    baseline_value  REAL,
    comparison_value REAL,
    evaluated_at    TEXT NOT NULL,
    PRIMARY KEY (canonical_id, metric_id, baseline_start, comparison_start)
);

CREATE INDEX IF NOT EXISTS idx_eligibility_metric
    ON research_eligibility(metric_id, eligible);

-- Versioned aggregate research snapshots. A published finding must stay
-- citable even after the dataset grows.
CREATE TABLE IF NOT EXISTS research_snapshots (
    id                  TEXT PRIMARY KEY,
    cutoff_at           TEXT NOT NULL,
    baseline_start      TEXT NOT NULL,
    baseline_end        TEXT NOT NULL,
    comparison_start    TEXT NOT NULL,
    comparison_end      TEXT NOT NULL,
    methodology_version INTEGER NOT NULL,
    accounts_analyzed   INTEGER NOT NULL,
    results_json        TEXT NOT NULL,
    published_at        TEXT,
    withdrawn_at        TEXT,
    withdrawal_reason   TEXT
);

-- Opt-in research participation. Separate from ownership verification:
-- proving you own an account is not agreeing to answer questions.
CREATE TABLE IF NOT EXISTS research_participants (
    canonical_id        INTEGER PRIMARY KEY REFERENCES canonical_accounts(id) ON DELETE CASCADE,
    joined_at           TEXT NOT NULL,
    withdrawn_at        TEXT,
    -- Consent is granular. Aggregate inclusion and public display are
    -- different permissions and are stored separately.
    consent_aggregate   INTEGER NOT NULL DEFAULT 0,
    consent_public_profile INTEGER NOT NULL DEFAULT 0,
    consent_public_context INTEGER NOT NULL DEFAULT 0
);

-- Append-only consent audit trail.
CREATE TABLE IF NOT EXISTS consent_records (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    canonical_id    INTEGER NOT NULL REFERENCES canonical_accounts(id) ON DELETE CASCADE,
    scope           TEXT NOT NULL,
    granted         INTEGER NOT NULL,
    recorded_at     TEXT NOT NULL,
    note            TEXT
);

-- Self-reported context, scoped to a reporting period. Current AI usage
-- does not describe past behaviour, so each response names its period.
CREATE TABLE IF NOT EXISTS self_reported_context (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    canonical_id        INTEGER NOT NULL REFERENCES canonical_accounts(id) ON DELETE CASCADE,
    period_start        TEXT NOT NULL,
    period_end          TEXT NOT NULL,
    -- 'none' | 'light' | 'moderate' | 'heavy' | 'unknown'. Never inferred.
    ai_usage_level      TEXT NOT NULL DEFAULT 'unknown',
    ai_adoption_date    TEXT,
    agents_used         TEXT,
    models_used         TEXT,
    monthly_spend_range TEXT,
    api_spend_range     TEXT,
    weekly_hours_range  TEXT,
    employment_changed  INTEGER,
    notes               TEXT,
    recorded_at         TEXT NOT NULL,
    UNIQUE (canonical_id, period_start, period_end)
);

-- Exclusion list. Keeps the minimum needed to honour a removal, so an
-- anonymous search cannot reintroduce a removed account.
CREATE TABLE IF NOT EXISTS exclusions (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    platform            TEXT NOT NULL,
    provider_account_id TEXT,
    login               TEXT,
    reason              TEXT NOT NULL,
    requested_at        TEXT NOT NULL,
    -- Whether existing research snapshots must also be withdrawn.
    withdraw_snapshots  INTEGER NOT NULL DEFAULT 0,
    UNIQUE (platform, provider_account_id),
    UNIQUE (platform, login)
);

-- Rate limiting for the public endpoint.
CREATE TABLE IF NOT EXISTS request_quota (
    client_key      TEXT NOT NULL,
    window_start    TEXT NOT NULL,
    requests        INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (client_key, window_start)
);

-- Scope every observation to the developer it belongs to.
--
-- The original schema assumed one database per developer, which held
-- for CLI use. The web service puts every analysed account in one
-- database, so queries that filtered only by period and kind returned
-- the union of everyone's activity: a report for one account showed
-- another's commits, releases and packages under their name.
--
-- developer_id is added to every table holding per-developer
-- observations. Existing rows are attributed to the sole developer when
-- there is exactly one, which is the only case where the old data is
-- unambiguous; otherwise they are left null and excluded from reports
-- rather than guessed at.

ALTER TABLE events ADD COLUMN developer_id TEXT;
ALTER TABLE repositories ADD COLUMN developer_id TEXT;
ALTER TABLE packages ADD COLUMN developer_id TEXT;
ALTER TABLE cumulative_snapshots ADD COLUMN developer_id TEXT;

-- Backfill only when the attribution is certain.
UPDATE events SET developer_id = (SELECT id FROM developers LIMIT 1)
  WHERE developer_id IS NULL AND (SELECT COUNT(*) FROM developers) = 1;
UPDATE repositories SET developer_id = (SELECT id FROM developers LIMIT 1)
  WHERE developer_id IS NULL AND (SELECT COUNT(*) FROM developers) = 1;
UPDATE packages SET developer_id = (SELECT id FROM developers LIMIT 1)
  WHERE developer_id IS NULL AND (SELECT COUNT(*) FROM developers) = 1;
UPDATE cumulative_snapshots SET developer_id = (SELECT id FROM developers LIMIT 1)
  WHERE developer_id IS NULL AND (SELECT COUNT(*) FROM developers) = 1;

-- Every period query filters on developer and time, so the index leads
-- with the developer.
CREATE INDEX IF NOT EXISTS idx_events_developer
    ON events(developer_id, occurred_at);
CREATE INDEX IF NOT EXISTS idx_events_developer_kind
    ON events(developer_id, kind, occurred_at);
CREATE INDEX IF NOT EXISTS idx_repositories_developer
    ON repositories(developer_id);
CREATE INDEX IF NOT EXISTS idx_packages_developer
    ON packages(developer_id);

-- The same observation seen for two developers is two rows, because the
-- attribution differs. Re-key the primary uniqueness accordingly: a
-- shared repository that two analysed developers both contribute to
-- must not have one of them overwrite the other's record.
DROP INDEX IF EXISTS idx_events_period;
CREATE INDEX IF NOT EXISTS idx_events_period ON events(occurred_at);

-- Per-metric collection notes.
--
-- Some metrics fail for a reason specific to them rather than to their
-- whole source: the dated stargazers connection needs a permission that
-- the star count does not, so GitHub coverage is Complete while one
-- metric is genuinely unreadable. Without a per-metric note the metric
-- would report a confident zero.
CREATE TABLE IF NOT EXISTS metric_notes (
    developer_id    TEXT NOT NULL,
    metric_id       TEXT NOT NULL,
    note            TEXT NOT NULL,
    recorded_at     TEXT NOT NULL,
    PRIMARY KEY (developer_id, metric_id)
);

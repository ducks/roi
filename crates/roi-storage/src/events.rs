//! Event persistence and period queries.

use chrono::{DateTime, Utc};
use roi_core::{Confidence, Event, EventKind, EventPayload, Period, SourcePlatform};
use rusqlite::params;

use crate::{Result, Store};

/// Which actors to include when querying. Bot filtering is a user-visible
/// choice, so it is a query parameter rather than a stored default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActorFilter {
    /// Everything collected.
    #[default]
    All,
    /// Exclude events whose actor is automation.
    ExcludeBots,
    /// Only automated events, for inspecting how much is pipeline-driven.
    OnlyBots,
}

impl ActorFilter {
    fn sql(&self) -> &'static str {
        match self {
            ActorFilter::All => "",
            ActorFilter::ExcludeBots => " AND actor_is_bot = 0",
            ActorFilter::OnlyBots => " AND actor_is_bot = 1",
        }
    }
}

impl Store {
    /// Insert or update an event, keyed by its content-derived id.
    ///
    /// Re-collecting the same observation overwrites the row rather than
    /// adding one, which is what makes a collection run resumable. The
    /// payload and attribution are refreshed because identity resolution
    /// may have improved since the event was first seen.
    /// Insert or update an event, scoped to a developer.
    ///
    /// The stored id combines the developer with the event's
    /// content-derived id. Two developers analysing the same repository
    /// produce the same content id for the same upstream observation,
    /// and without the prefix one would overwrite the other's
    /// attribution.
    pub fn put_event(&self, developer_id: &str, event: &Event) -> Result<()> {
        let scoped_id = scoped_event_id(developer_id, &event.id);
        let (actor_login, actor_is_bot) = match &event.actor {
            Some(a) => (Some(a.login.clone()), a.is_bot),
            None => (None, false),
        };

        self.conn().execute(
            "INSERT INTO events (
                 id, schema_version, kind, occurred_at, platform, source_id,
                 actor_login, actor_is_bot, project_id, payload_json,
                 attribution, evidence_json, weight, collected_at, developer_id
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)
             ON CONFLICT(id) DO UPDATE SET
                 payload_json  = excluded.payload_json,
                 attribution   = excluded.attribution,
                 evidence_json = excluded.evidence_json,
                 weight        = excluded.weight,
                 project_id    = excluded.project_id,
                 actor_login   = excluded.actor_login,
                 actor_is_bot  = excluded.actor_is_bot,
                 collected_at  = excluded.collected_at",
            params![
                scoped_id,
                event.schema_version as i64,
                serde_json::to_string(&event.kind)?.trim_matches('"'),
                event.occurred_at.to_rfc3339(),
                event.platform.slug(),
                event.source_id,
                actor_login,
                actor_is_bot as i64,
                event.project,
                serde_json::to_string(&event.payload)?,
                serde_json::to_string(&event.attribution)?.trim_matches('"'),
                serde_json::to_string(&event.evidence)?,
                event.weight() as i64,
                Utc::now().to_rfc3339(),
                developer_id,
            ],
        )?;
        Ok(())
    }

    /// Insert many events in one transaction.
    pub fn put_events(&mut self, developer_id: &str, events: &[Event]) -> Result<usize> {
        let tx = self.conn_mut().transaction()?;
        for e in events {
            let (actor_login, actor_is_bot) = match &e.actor {
                Some(a) => (Some(a.login.clone()), a.is_bot),
                None => (None, false),
            };
            tx.execute(
                "INSERT INTO events (
                     id, schema_version, kind, occurred_at, platform, source_id,
                     actor_login, actor_is_bot, project_id, payload_json,
                     attribution, evidence_json, weight, collected_at, developer_id
                 ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)
                 ON CONFLICT(id) DO UPDATE SET
                     payload_json  = excluded.payload_json,
                     attribution   = excluded.attribution,
                     evidence_json = excluded.evidence_json,
                     weight        = excluded.weight,
                     project_id    = excluded.project_id,
                     collected_at  = excluded.collected_at",
                params![
                    scoped_event_id(developer_id, &e.id),
                    e.schema_version as i64,
                    serde_json::to_string(&e.kind)?.trim_matches('"'),
                    e.occurred_at.to_rfc3339(),
                    e.platform.slug(),
                    e.source_id,
                    actor_login,
                    actor_is_bot as i64,
                    e.project,
                    serde_json::to_string(&e.payload)?,
                    serde_json::to_string(&e.attribution)?.trim_matches('"'),
                    serde_json::to_string(&e.evidence)?,
                    e.weight() as i64,
                    Utc::now().to_rfc3339(),
                    developer_id,
                ],
            )?;
        }
        tx.commit()?;
        Ok(events.len())
    }

    /// Total weight of events of a kind within a period.
    ///
    /// Uses `weight`, not row count, because a commit event aggregates many
    /// commits. Counting rows would report repositories, not commits.
    pub fn sum_weight(
        &self,
        developer_id: &str,
        kind: EventKind,
        period: Period,
        filter: ActorFilter,
    ) -> Result<i64> {
        let kind_slug = serde_json::to_string(&kind)?.trim_matches('"').to_string();
        let sql = format!(
            "SELECT COALESCE(SUM(weight), 0) FROM events
             WHERE developer_id = ?4
               AND kind = ?1 AND occurred_at >= ?2 AND occurred_at < ?3{}",
            filter.sql()
        );
        let total: i64 = self.conn().query_row(
            &sql,
            params![
                kind_slug,
                period.start.to_rfc3339(),
                period.end.to_rfc3339(),
                developer_id
            ],
            |r| r.get(0),
        )?;
        Ok(total)
    }

    /// Number of distinct events of a kind in a period, ignoring weight.
    pub fn count_events(
        &self,
        developer_id: &str,
        kind: EventKind,
        period: Period,
        filter: ActorFilter,
    ) -> Result<i64> {
        let kind_slug = serde_json::to_string(&kind)?.trim_matches('"').to_string();
        let sql = format!(
            "SELECT COUNT(*) FROM events
             WHERE developer_id = ?4
               AND kind = ?1 AND occurred_at >= ?2 AND occurred_at < ?3{}",
            filter.sql()
        );
        let n: i64 = self.conn().query_row(
            &sql,
            params![
                kind_slug,
                period.start.to_rfc3339(),
                period.end.to_rfc3339(),
                developer_id
            ],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    /// Load events of a kind in a period, for drill-down.
    pub fn events_in_period(
        &self,
        developer_id: &str,
        kind: EventKind,
        period: Period,
        filter: ActorFilter,
    ) -> Result<Vec<Event>> {
        let kind_slug = serde_json::to_string(&kind)?.trim_matches('"').to_string();
        let sql = format!(
            "SELECT id, schema_version, kind, occurred_at, platform, source_id,
                    actor_login, actor_is_bot, project_id, payload_json,
                    attribution, evidence_json
             FROM events
             WHERE developer_id = ?4
               AND kind = ?1 AND occurred_at >= ?2 AND occurred_at < ?3{}
             ORDER BY occurred_at",
            filter.sql()
        );
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map(
            params![
                kind_slug,
                period.start.to_rfc3339(),
                period.end.to_rfc3339(),
                developer_id
            ],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, i64>(7)?,
                    r.get::<_, Option<String>>(8)?,
                    r.get::<_, String>(9)?,
                    r.get::<_, String>(10)?,
                    r.get::<_, String>(11)?,
                ))
            },
        )?;

        let mut out = Vec::new();
        for row in rows {
            let (
                id,
                schema_version,
                kind_s,
                occurred,
                platform_s,
                source_id,
                actor_login,
                is_bot,
                project,
                payload_s,
                attribution_s,
                evidence_s,
            ) = row?;

            let kind: EventKind = serde_json::from_str(&format!("\"{kind_s}\""))?;
            let platform = platform_from_slug(&platform_s);
            let payload: EventPayload = serde_json::from_str(&payload_s)?;
            let attribution: Confidence = serde_json::from_str(&format!("\"{attribution_s}\""))?;

            out.push(Event {
                // Strip the developer prefix so callers see the
                // content-derived id they created.
                id: id
                    .split_once('|')
                    .map(|(_, rest)| rest.to_string())
                    .unwrap_or(id),
                schema_version: schema_version as u32,
                kind,
                occurred_at: DateTime::parse_from_rfc3339(&occurred)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
                platform,
                source_id,
                actor: actor_login.map(|login| roi_core::Actor {
                    platform,
                    login,
                    platform_id: None,
                    is_bot: is_bot != 0,
                }),
                project,
                payload,
                attribution,
                evidence: serde_json::from_str(&evidence_s)?,
            });
        }
        Ok(out)
    }

    /// Distinct UTC dates carrying a commit event in the period.
    pub fn active_days(
        &self,
        developer_id: &str,
        period: Period,
        filter: ActorFilter,
    ) -> Result<i64> {
        let sql = format!(
            "SELECT COUNT(DISTINCT substr(occurred_at, 1, 10)) FROM events
             WHERE developer_id = ?3
               AND kind = 'commit_authored' AND occurred_at >= ?1 AND occurred_at < ?2{}",
            filter.sql()
        );
        let n: i64 = self.conn().query_row(
            &sql,
            params![
                period.start.to_rfc3339(),
                period.end.to_rfc3339(),
                developer_id
            ],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    /// Events stored for one developer.
    ///
    /// Used to report a collection's real output rather than a sum of
    /// per-stage tallies, which is easy to get wrong as stages are
    /// added. Scoped, so a shared database does not report another
    /// developer's observations as this run's output.
    pub fn total_events(&self, developer_id: &str) -> Result<i64> {
        Ok(self.conn().query_row(
            "SELECT COUNT(*) FROM events WHERE developer_id = ?1",
            params![developer_id],
            |r| r.get(0),
        )?)
    }

    /// Record a reading of a cumulative counter, such as lifetime downloads.
    ///
    /// Deliberately not an event. A lifetime total describes the moment of
    /// collection, so storing it separately removes any chance of a period
    /// query picking it up as activity.
    pub fn put_cumulative_snapshot(
        &self,
        developer_id: &str,
        platform: SourcePlatform,
        subject: &str,
        metric: &str,
        value: u64,
        collected_at: DateTime<Utc>,
    ) -> Result<()> {
        self.conn().execute(
            "INSERT INTO cumulative_snapshots
                 (platform, subject, metric, value, collected_at, developer_id)
             VALUES (?1,?2,?3,?4,?5,?6)
             ON CONFLICT(platform, subject, metric, collected_at)
             DO UPDATE SET value = excluded.value,
                           developer_id = excluded.developer_id",
            params![
                platform.slug(),
                subject,
                metric,
                value as i64,
                collected_at.to_rfc3339(),
                developer_id
            ],
        )?;
        Ok(())
    }

    /// The most recent reading of a cumulative counter, with its date.
    pub fn latest_cumulative(
        &self,
        developer_id: &str,
        platform: SourcePlatform,
        metric: &str,
    ) -> Result<Option<(u64, DateTime<Utc>)>> {
        let row = self
            .conn()
            .query_row(
                // Each subject is collected at its own instant, so
                // filtering on one global maximum would return only
                // whichever was written last. Take the latest reading
                // per subject and sum those.
                "SELECT SUM(latest.value), MAX(latest.collected_at)
                 FROM (
                     SELECT subject, value, collected_at
                     FROM cumulative_snapshots c
                     WHERE platform = ?1 AND metric = ?2 AND developer_id = ?3
                       AND collected_at = (
                           SELECT MAX(collected_at) FROM cumulative_snapshots
                           WHERE platform = c.platform
                             AND metric = c.metric
                             AND subject = c.subject
                             AND developer_id = c.developer_id
                       )
                 ) AS latest",
                params![platform.slug(), metric, developer_id],
                |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, Option<String>>(1)?)),
            )
            .ok();

        Ok(match row {
            Some((Some(v), Some(at))) => Some((
                v as u64,
                DateTime::parse_from_rfc3339(&at)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
            )),
            _ => None,
        })
    }
}

/// Combine a developer with an event's content-derived id.
///
/// Keeps collection idempotent per developer while letting two
/// developers hold their own attribution of the same observation.
pub(crate) fn scoped_event_id(developer_id: &str, event_id: &str) -> String {
    format!("{developer_id}|{event_id}")
}

pub(crate) fn platform_from_slug(slug: &str) -> SourcePlatform {
    match slug {
        "crates.io" => SourcePlatform::CratesIo,
        "npm" => SourcePlatform::Npm,
        "pypi" => SourcePlatform::PyPI,
        "gitlab" => SourcePlatform::GitLab,
        "codeberg" => SourcePlatform::Codeberg,
        "local-git" => SourcePlatform::LocalGit,
        "ghcr" => SourcePlatform::Ghcr,
        "docker-hub" => SourcePlatform::DockerHub,
        "self-reported" => SourcePlatform::SelfReported,
        _ => SourcePlatform::GitHub,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use roi_core::{Actor, Evidence};

    fn commit_event(repo: &str, when: DateTime<Utc>, count: u32, bot: bool) -> Event {
        let id = Event::derive_id(
            SourcePlatform::GitHub,
            EventKind::CommitAuthored,
            repo,
            when,
        );
        Event {
            id,
            schema_version: 1,
            kind: EventKind::CommitAuthored,
            occurred_at: when,
            platform: SourcePlatform::GitHub,
            source_id: repo.to_string(),
            actor: Some(Actor {
                platform: SourcePlatform::GitHub,
                login: if bot {
                    "github-actions[bot]".into()
                } else {
                    "ducks".into()
                },
                platform_id: None,
                is_bot: bot,
            }),
            project: None,
            payload: EventPayload::Commit {
                repository: repo.to_string(),
                count,
                repository_total: Some(count),
            },
            attribution: Confidence::Verified,
            evidence: vec![Evidence {
                source_ref: "graphql:history".into(),
                url: None,
                collected_at: when,
            }],
        }
    }

    fn at(y: i32, m: u32, d: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, 12, 0, 0).unwrap()
    }

    #[test]
    fn one_developers_events_are_invisible_to_another() {
        // The bug this exists for: with one database per developer the
        // queries filtered only on period and kind, which was correct.
        // Serving many developers from one database, that returned the
        // union of everyone's activity, so a report for one account
        // showed another's commits under their name.
        let mut store = Store::open_in_memory().unwrap();
        store.upsert_developer("github:alice", None).unwrap();
        store.upsert_developer("github:bob", None).unwrap();

        store
            .put_events(
                "github:alice",
                &[commit_event("alice/app", at(2026, 3, 1), 500, false)],
            )
            .unwrap();
        store
            .put_events(
                "github:bob",
                &[commit_event("bob/thing", at(2026, 3, 1), 7, false)],
            )
            .unwrap();

        let p = Period::calendar_year(2026);
        assert_eq!(
            store
                .sum_weight(
                    "github:alice",
                    EventKind::CommitAuthored,
                    p,
                    ActorFilter::All
                )
                .unwrap(),
            500
        );
        assert_eq!(
            store
                .sum_weight("github:bob", EventKind::CommitAuthored, p, ActorFilter::All)
                .unwrap(),
            7,
            "bob must not inherit alice's commits"
        );

        // A developer with no events sees zero, not everyone else's.
        store.upsert_developer("github:carol", None).unwrap();
        assert_eq!(
            store
                .sum_weight(
                    "github:carol",
                    EventKind::CommitAuthored,
                    p,
                    ActorFilter::All
                )
                .unwrap(),
            0
        );
    }

    #[test]
    fn two_developers_can_hold_the_same_observation_separately() {
        // Two people analysed for the same shared repository produce the
        // same content-derived event id. Without scoping, one would
        // overwrite the other's attribution.
        let mut store = Store::open_in_memory().unwrap();
        store.upsert_developer("github:alice", None).unwrap();
        store.upsert_developer("github:bob", None).unwrap();

        let shared = commit_event("org/shared", at(2026, 3, 1), 10, false);
        store
            .put_events("github:alice", std::slice::from_ref(&shared))
            .unwrap();
        store
            .put_events("github:bob", std::slice::from_ref(&shared))
            .unwrap();

        let p = Period::calendar_year(2026);
        for dev in ["github:alice", "github:bob"] {
            assert_eq!(
                store
                    .sum_weight(dev, EventKind::CommitAuthored, p, ActorFilter::All)
                    .unwrap(),
                10,
                "{dev} keeps their own attribution of the shared observation"
            );
        }
        let rows: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 2, "one row per developer, not one overwritten row");
    }

    #[test]
    fn re_collection_stays_idempotent_within_a_developer() {
        let mut store = Store::open_in_memory().unwrap();
        store.upsert_developer("github:alice", None).unwrap();
        let e = commit_event("alice/app", at(2026, 3, 1), 10, false);
        for _ in 0..3 {
            store
                .put_events("github:alice", std::slice::from_ref(&e))
                .unwrap();
        }
        let rows: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 1);
    }

    #[test]
    fn recollecting_the_same_event_does_not_duplicate_it() {
        let store = Store::open_in_memory().unwrap();
        let e = commit_event("ducks/roi", at(2026, 3, 1), 10, false);
        store.put_event("github:ducks", &e).unwrap();
        store.put_event("github:ducks", &e).unwrap();
        store.put_event("github:ducks", &e).unwrap();

        let n: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1, "collection must be idempotent");
        assert_eq!(
            store
                .sum_weight(
                    "github:ducks",
                    EventKind::CommitAuthored,
                    Period::calendar_year(2026),
                    ActorFilter::All
                )
                .unwrap(),
            10
        );
    }

    #[test]
    fn commit_totals_use_weight_not_row_count() {
        let mut store = Store::open_in_memory().unwrap();
        let events = vec![
            commit_event("ducks/a", at(2026, 1, 5), 683, false),
            commit_event("ducks/b", at(2026, 2, 5), 317, false),
        ];
        store.put_events("github:ducks", &events).unwrap();

        let period = Period::calendar_year(2026);
        assert_eq!(
            store
                .sum_weight(
                    "github:ducks",
                    EventKind::CommitAuthored,
                    period,
                    ActorFilter::All
                )
                .unwrap(),
            1000
        );
        // Two rows, a thousand commits. Conflating these would report 2.
        assert_eq!(
            store
                .count_events(
                    "github:ducks",
                    EventKind::CommitAuthored,
                    period,
                    ActorFilter::All
                )
                .unwrap(),
            2
        );
    }

    #[test]
    fn period_boundaries_do_not_leak_between_years() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .put_events(
                "github:ducks",
                &[
                    commit_event(
                        "ducks/a",
                        Utc.with_ymd_and_hms(2025, 12, 31, 23, 59, 59).unwrap(),
                        1,
                        false,
                    ),
                    commit_event(
                        "ducks/b",
                        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
                        1,
                        false,
                    ),
                ],
            )
            .unwrap();

        assert_eq!(
            store
                .sum_weight(
                    "github:ducks",
                    EventKind::CommitAuthored,
                    Period::calendar_year(2025),
                    ActorFilter::All
                )
                .unwrap(),
            1
        );
        assert_eq!(
            store
                .sum_weight(
                    "github:ducks",
                    EventKind::CommitAuthored,
                    Period::calendar_year(2026),
                    ActorFilter::All
                )
                .unwrap(),
            1
        );
    }

    #[test]
    fn bot_filtering_changes_the_total() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .put_events(
                "github:ducks",
                &[
                    commit_event("ducks/a", at(2026, 1, 5), 100, false),
                    commit_event("ducks/b", at(2026, 1, 6), 50, true),
                ],
            )
            .unwrap();
        let p = Period::calendar_year(2026);
        assert_eq!(
            store
                .sum_weight(
                    "github:ducks",
                    EventKind::CommitAuthored,
                    p,
                    ActorFilter::All
                )
                .unwrap(),
            150
        );
        assert_eq!(
            store
                .sum_weight(
                    "github:ducks",
                    EventKind::CommitAuthored,
                    p,
                    ActorFilter::ExcludeBots
                )
                .unwrap(),
            100
        );
        assert_eq!(
            store
                .sum_weight(
                    "github:ducks",
                    EventKind::CommitAuthored,
                    p,
                    ActorFilter::OnlyBots
                )
                .unwrap(),
            50
        );
    }

    #[test]
    fn active_days_counts_distinct_dates_not_events() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .put_events(
                "github:ducks",
                &[
                    commit_event("ducks/a", at(2026, 5, 1), 5, false),
                    commit_event("ducks/b", at(2026, 5, 1), 7, false),
                    commit_event("ducks/c", at(2026, 5, 2), 1, false),
                ],
            )
            .unwrap();
        assert_eq!(
            store
                .active_days(
                    "github:ducks",
                    Period::calendar_year(2026),
                    ActorFilter::All
                )
                .unwrap(),
            2
        );
    }

    #[test]
    fn events_round_trip_through_storage() {
        let store = Store::open_in_memory().unwrap();
        let e = commit_event("ducks/roi", at(2026, 3, 1), 42, false);
        store.put_event("github:ducks", &e).unwrap();

        let loaded = store
            .events_in_period(
                "github:ducks",
                EventKind::CommitAuthored,
                Period::calendar_year(2026),
                ActorFilter::All,
            )
            .unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, e.id);
        assert_eq!(loaded[0].weight(), 42);
        assert_eq!(loaded[0].attribution, Confidence::Verified);
        assert_eq!(loaded[0].evidence.len(), 1);
    }

    #[test]
    fn the_latest_reading_per_subject_is_summed() {
        // Each package is collected at its own instant, so a single
        // global maximum would return only the last one written. The
        // reference account has 28 crates and briefly reported the
        // total of one.
        let store = Store::open_in_memory().unwrap();
        for (i, name) in ["a", "b", "c"].iter().enumerate() {
            store
                .put_cumulative_snapshot(
                    "github:ducks",
                    SourcePlatform::CratesIo,
                    name,
                    "downloads",
                    100,
                    at(2026, 12, 1) + chrono::Duration::seconds(i as i64),
                )
                .unwrap();
        }
        let (total, _) = store
            .latest_cumulative("github:ducks", SourcePlatform::CratesIo, "downloads")
            .unwrap()
            .unwrap();
        assert_eq!(total, 300, "every subject contributes its latest reading");
    }

    #[test]
    fn a_resnapshotted_subject_is_counted_once_at_its_newest_value() {
        let store = Store::open_in_memory().unwrap();
        store
            .put_cumulative_snapshot(
                "github:ducks",
                SourcePlatform::CratesIo,
                "a",
                "downloads",
                100,
                at(2026, 1, 1),
            )
            .unwrap();
        store
            .put_cumulative_snapshot(
                "github:ducks",
                SourcePlatform::CratesIo,
                "a",
                "downloads",
                250,
                at(2026, 6, 1),
            )
            .unwrap();

        let (total, _) = store
            .latest_cumulative("github:ducks", SourcePlatform::CratesIo, "downloads")
            .unwrap()
            .unwrap();
        assert_eq!(total, 250, "the older reading must not be added again");
    }

    #[test]
    fn cumulative_snapshots_are_not_visible_as_period_events() {
        let store = Store::open_in_memory().unwrap();
        store
            .put_cumulative_snapshot(
                "github:ducks",
                SourcePlatform::CratesIo,
                "jobl",
                "downloads",
                557,
                at(2026, 12, 9),
            )
            .unwrap();

        // A lifetime download total must never surface as 2026 activity.
        let events: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(events, 0);

        let (value, _at) = store
            .latest_cumulative("github:ducks", SourcePlatform::CratesIo, "downloads")
            .unwrap()
            .unwrap();
        assert_eq!(value, 557);
    }
}

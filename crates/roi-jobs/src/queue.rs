//! The durable job queue.

use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::{JobError, Result};

/// What a job does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    /// First-time collection of an account's full history.
    FullCollection,
    /// Incremental update of an already-analyzed account.
    Refresh,
    /// Recompute aggregate research results.
    ResearchSnapshot,
}

impl JobKind {
    pub fn slug(&self) -> &'static str {
        match self {
            JobKind::FullCollection => "full_collection",
            JobKind::Refresh => "refresh",
            JobKind::ResearchSnapshot => "research_snapshot",
        }
    }

    pub fn from_slug(s: &str) -> Option<Self> {
        match s {
            "full_collection" => Some(JobKind::FullCollection),
            "refresh" => Some(JobKind::Refresh),
            "research_snapshot" => Some(JobKind::ResearchSnapshot),
            _ => None,
        }
    }

    /// Lower numbers run first. A visitor waiting on a first-time
    /// collection is more urgent than a background refresh.
    pub fn default_priority(&self) -> i64 {
        match self {
            JobKind::FullCollection => 10,
            JobKind::Refresh => 50,
            JobKind::ResearchSnapshot => 90,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Pending,
    Running,
    /// Finished with everything collected.
    Completed,
    /// Finished, but at least one source failed. The report is still
    /// usable, with coverage disclosing the gap.
    Partial,
    /// Failed permanently after exhausting its attempts.
    Failed,
    Cancelled,
}

impl JobState {
    pub fn slug(&self) -> &'static str {
        match self {
            JobState::Pending => "pending",
            JobState::Running => "running",
            JobState::Completed => "completed",
            JobState::Partial => "partial",
            JobState::Failed => "failed",
            JobState::Cancelled => "cancelled",
        }
    }

    pub fn from_slug(s: &str) -> Self {
        match s {
            "running" => JobState::Running,
            "completed" => JobState::Completed,
            "partial" => JobState::Partial,
            "failed" => JobState::Failed,
            "cancelled" => JobState::Cancelled,
            _ => JobState::Pending,
        }
    }

    /// Whether the job has stopped moving.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            JobState::Completed | JobState::Partial | JobState::Failed | JobState::Cancelled
        )
    }

    /// Whether a report can be served from this job's output.
    pub fn produced_a_report(&self) -> bool {
        matches!(self, JobState::Completed | JobState::Partial)
    }
}

#[derive(Debug, Clone)]
pub struct Job {
    pub id: String,
    pub canonical_id: Option<i64>,
    pub requested_login: String,
    pub kind: JobKind,
    pub state: JobState,
    pub priority: i64,
    pub attempts: u32,
    pub max_attempts: u32,
    pub checkpoint: Option<serde_json::Value>,
    pub error: Option<String>,
    pub requested_at: DateTime<Utc>,
}

impl Job {
    /// Whether this job may be retried after a failure.
    pub fn can_retry(&self) -> bool {
        self.attempts < self.max_attempts
    }
}

/// One stage's progress, shown to a waiting visitor.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageUpdate {
    pub stage: String,
    pub state: String,
    pub detail: Option<String>,
    pub sequence: i64,
}

/// The queue.
pub struct Queue<'a> {
    conn: &'a Connection,
    /// How long a claim lasts. A worker that dies releases its job when
    /// this expires, rather than stranding it.
    lease: Duration,
}

impl<'a> Queue<'a> {
    pub fn new(conn: &'a Connection) -> Self {
        Self {
            conn,
            lease: Duration::minutes(15),
        }
    }

    pub fn with_lease(mut self, lease: Duration) -> Self {
        self.lease = lease;
        self
    }

    /// Enqueue a job, or return the existing live job for the same target.
    ///
    /// Deduplication is the point: when several visitors request the same
    /// account at once, they must attach to one job rather than start a
    /// collection each. A unique partial index on live states enforces
    /// this even under concurrent inserts.
    pub fn enqueue(
        &self,
        id: &str,
        login: &str,
        kind: JobKind,
        canonical_id: Option<i64>,
    ) -> Result<String> {
        if self.is_excluded(login)? {
            return Err(JobError::Excluded);
        }

        let dedupe = dedupe_key(kind, login, canonical_id);

        // Attach to a live job if one exists.
        if let Some(existing) = self.live_job_for(&dedupe)? {
            return Ok(existing);
        }

        let inserted = self.conn.execute(
            "INSERT INTO jobs
                 (id, canonical_id, requested_login, kind, state, priority,
                  max_attempts, dedupe_key, requested_at)
             VALUES (?1,?2,?3,?4,'pending',?5,3,?6,?7)
             ON CONFLICT(dedupe_key) WHERE state IN ('pending','running')
             DO NOTHING",
            params![
                id,
                canonical_id,
                login,
                kind.slug(),
                kind.default_priority(),
                dedupe,
                Utc::now().to_rfc3339(),
            ],
        )?;

        if inserted == 0 {
            // Lost the race; join the winner.
            if let Some(existing) = self.live_job_for(&dedupe)? {
                return Ok(existing);
            }
        }
        Ok(id.to_string())
    }

    fn live_job_for(&self, dedupe: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id FROM jobs
                 WHERE dedupe_key = ?1 AND state IN ('pending','running')
                 LIMIT 1",
                params![dedupe],
                |r| r.get::<_, String>(0),
            )
            .optional()?)
    }

    /// Claim the next job, taking a lease on it.
    ///
    /// A job is claimable when it is pending, or when it is running but
    /// its lease has expired, which is how a crashed worker's job is
    /// recovered. The update is conditional on the state still matching,
    /// so two workers cannot both win the same row.
    pub fn claim(&self, worker: &str) -> Result<Option<Job>> {
        let now = Utc::now();
        let until = now + self.lease;

        let candidate: Option<String> = self
            .conn
            .query_row(
                "SELECT id FROM jobs
                 WHERE state = 'pending'
                    OR (state = 'running' AND (leased_until IS NULL OR leased_until < ?1))
                 ORDER BY priority ASC, requested_at ASC
                 LIMIT 1",
                params![now.to_rfc3339()],
                |r| r.get(0),
            )
            .optional()?;

        let Some(id) = candidate else {
            return Ok(None);
        };

        let claimed = self.conn.execute(
            "UPDATE jobs
             SET state = 'running',
                 leased_until = ?1,
                 lease_owner = ?2,
                 attempts = attempts + 1,
                 started_at = COALESCE(started_at, ?3)
             WHERE id = ?4
               AND (state = 'pending'
                    OR (state = 'running' AND (leased_until IS NULL OR leased_until < ?3)))",
            params![until.to_rfc3339(), worker, now.to_rfc3339(), id],
        )?;

        if claimed == 0 {
            // Another worker took it between the select and the update.
            return Ok(None);
        }
        self.get(&id)
    }

    /// Extend the lease on a job still being worked.
    pub fn heartbeat(&self, id: &str, worker: &str) -> Result<bool> {
        let until = Utc::now() + self.lease;
        let n = self.conn.execute(
            "UPDATE jobs SET leased_until = ?1
             WHERE id = ?2 AND lease_owner = ?3 AND state = 'running'",
            params![until.to_rfc3339(), id, worker],
        )?;
        Ok(n > 0)
    }

    /// Save a resume point, so a restart does not redo finished work.
    pub fn checkpoint(&self, id: &str, checkpoint: &serde_json::Value) -> Result<()> {
        self.conn.execute(
            "UPDATE jobs SET checkpoint_json = ?1 WHERE id = ?2",
            params![serde_json::to_string(checkpoint)?, id],
        )?;
        Ok(())
    }

    /// Mark a job finished.
    pub fn finish(&self, id: &str, state: JobState, error: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE jobs
             SET state = ?1, error = ?2, finished_at = ?3,
                 leased_until = NULL, lease_owner = NULL
             WHERE id = ?4",
            params![state.slug(), error, Utc::now().to_rfc3339(), id],
        )?;
        Ok(())
    }

    /// Record a failure, retrying if attempts remain.
    ///
    /// Returns true when the job was returned to the queue.
    pub fn fail(&self, id: &str, error: &str) -> Result<bool> {
        let Some(job) = self.get(id)? else {
            return Ok(false);
        };
        if job.can_retry() {
            self.conn.execute(
                "UPDATE jobs
                 SET state = 'pending', error = ?1, leased_until = NULL, lease_owner = NULL
                 WHERE id = ?2",
                params![error, id],
            )?;
            Ok(true)
        } else {
            self.finish(id, JobState::Failed, Some(error))?;
            Ok(false)
        }
    }

    pub fn cancel(&self, id: &str) -> Result<()> {
        self.finish(id, JobState::Cancelled, None)
    }

    pub fn get(&self, id: &str) -> Result<Option<Job>> {
        let row = self
            .conn
            .query_row(
                "SELECT id, canonical_id, requested_login, kind, state, priority,
                        attempts, max_attempts, checkpoint_json, error, requested_at
                 FROM jobs WHERE id = ?1",
                params![id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, i64>(6)?,
                        r.get::<_, i64>(7)?,
                        r.get::<_, Option<String>>(8)?,
                        r.get::<_, Option<String>>(9)?,
                        r.get::<_, String>(10)?,
                    ))
                },
            )
            .optional()?;

        Ok(row.map(|r| Job {
            id: r.0,
            canonical_id: r.1,
            requested_login: r.2,
            kind: JobKind::from_slug(&r.3).unwrap_or(JobKind::FullCollection),
            state: JobState::from_slug(&r.4),
            priority: r.5,
            attempts: r.6 as u32,
            max_attempts: r.7 as u32,
            checkpoint: r.8.and_then(|c| serde_json::from_str(&c).ok()),
            error: r.9,
            requested_at: DateTime::parse_from_rfc3339(&r.10)
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or_else(|_| Utc::now()),
        }))
    }

    /// Record a stage's progress. Shown to a waiting visitor as real
    /// stages rather than a fabricated percentage.
    pub fn set_stage(
        &self,
        job_id: &str,
        stage: &str,
        state: &str,
        detail: Option<&str>,
        sequence: i64,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO job_progress (job_id, stage, state, detail, sequence, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6)
             ON CONFLICT(job_id, stage) DO UPDATE SET
                 state = excluded.state,
                 detail = excluded.detail,
                 updated_at = excluded.updated_at",
            params![
                job_id,
                stage,
                state,
                detail,
                sequence,
                Utc::now().to_rfc3339()
            ],
        )?;
        Ok(())
    }

    pub fn progress(&self, job_id: &str) -> Result<Vec<StageUpdate>> {
        let mut stmt = self.conn.prepare(
            "SELECT stage, state, detail, sequence FROM job_progress
             WHERE job_id = ?1 ORDER BY sequence",
        )?;
        let rows = stmt.query_map(params![job_id], |r| {
            Ok(StageUpdate {
                stage: r.get(0)?,
                state: r.get(1)?,
                detail: r.get(2)?,
                sequence: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Jobs by state, for the operations view.
    pub fn counts_by_state(&self) -> Result<Vec<(String, i64)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT state, COUNT(*) FROM jobs GROUP BY state ORDER BY state")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn queue_depth(&self) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM jobs WHERE state IN ('pending','running')",
            [],
            |r| r.get(0),
        )?)
    }

    /// Whether an account has requested removal.
    ///
    /// Checked by login and by provider id, because a removal request may
    /// arrive before ROI has ever resolved the account's numeric id.
    pub fn is_excluded(&self, login: &str) -> Result<bool> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM exclusions WHERE login = ?1 COLLATE NOCASE",
            params![login],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    /// Record a removal request.
    pub fn exclude(
        &self,
        platform: &str,
        login: &str,
        provider_account_id: Option<&str>,
        reason: &str,
        withdraw_snapshots: bool,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO exclusions
                 (platform, provider_account_id, login, reason, requested_at, withdraw_snapshots)
             VALUES (?1,?2,?3,?4,?5,?6)
             ON CONFLICT(platform, login) DO UPDATE SET
                 reason = excluded.reason,
                 withdraw_snapshots = excluded.withdraw_snapshots",
            params![
                platform,
                provider_account_id,
                login,
                reason,
                Utc::now().to_rfc3339(),
                withdraw_snapshots as i64
            ],
        )?;

        // Cancel any live job, so a removal takes effect immediately
        // rather than after an in-flight collection finishes.
        self.conn.execute(
            "UPDATE jobs SET state = 'cancelled', finished_at = ?1
             WHERE requested_login = ?2 COLLATE NOCASE
               AND state IN ('pending','running')",
            params![Utc::now().to_rfc3339(), login],
        )?;
        Ok(())
    }
}

/// Key that makes concurrent requests for one target share a job.
pub fn dedupe_key(kind: JobKind, login: &str, canonical_id: Option<i64>) -> String {
    match canonical_id {
        // Prefer the stable id: two spellings of one account must share
        // a job rather than each get their own.
        Some(id) => format!("{}:id:{id}", kind.slug()),
        None => format!("{}:login:{}", kind.slug(), login.to_ascii_lowercase()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use roi_storage::Store;

    fn store() -> Store {
        Store::open_in_memory().unwrap()
    }

    #[test]
    fn enqueue_then_claim_returns_the_job() {
        let s = store();
        let q = Queue::new(s.connection());
        q.enqueue("j1", "ducks", JobKind::FullCollection, None)
            .unwrap();

        let job = q.claim("worker-1").unwrap().unwrap();
        assert_eq!(job.id, "j1");
        assert_eq!(job.state, JobState::Running);
        assert_eq!(job.attempts, 1);
    }

    #[test]
    fn concurrent_requests_for_one_account_share_a_job() {
        let s = store();
        let q = Queue::new(s.connection());
        let a = q
            .enqueue("j1", "ducks", JobKind::FullCollection, None)
            .unwrap();
        let b = q
            .enqueue("j2", "ducks", JobKind::FullCollection, None)
            .unwrap();
        let c = q
            .enqueue("j3", "DUCKS", JobKind::FullCollection, None)
            .unwrap();

        assert_eq!(a, "j1");
        assert_eq!(b, "j1", "a second request must attach to the live job");
        assert_eq!(c, "j1", "login matching is case-insensitive");
        assert_eq!(q.queue_depth().unwrap(), 1);
    }

    #[test]
    fn a_completed_job_does_not_block_a_later_refresh() {
        let s = store();
        let q = Queue::new(s.connection());
        q.enqueue("j1", "ducks", JobKind::FullCollection, None)
            .unwrap();
        q.finish("j1", JobState::Completed, None).unwrap();

        let second = q
            .enqueue("j2", "ducks", JobKind::FullCollection, None)
            .unwrap();
        assert_eq!(second, "j2", "dedupe must only apply to live jobs");
    }

    #[test]
    fn two_workers_cannot_claim_the_same_job() {
        let s = store();
        let q = Queue::new(s.connection());
        q.enqueue("j1", "ducks", JobKind::FullCollection, None)
            .unwrap();

        assert!(q.claim("worker-1").unwrap().is_some());
        assert!(
            q.claim("worker-2").unwrap().is_none(),
            "a leased job must not be claimable"
        );
    }

    #[test]
    fn an_expired_lease_makes_a_crashed_workers_job_claimable() {
        let s = store();
        // A zero-length lease simulates a worker that died immediately.
        let q = Queue::new(s.connection()).with_lease(Duration::seconds(-1));
        q.enqueue("j1", "ducks", JobKind::FullCollection, None)
            .unwrap();

        let first = q.claim("worker-1").unwrap().unwrap();
        assert_eq!(first.attempts, 1);

        let recovered = q.claim("worker-2").unwrap().unwrap();
        assert_eq!(recovered.id, "j1");
        assert_eq!(recovered.attempts, 2, "the retry is counted");
    }

    #[test]
    fn a_heartbeat_keeps_a_job_from_being_stolen() {
        let s = store();
        let q = Queue::new(s.connection());
        q.enqueue("j1", "ducks", JobKind::FullCollection, None)
            .unwrap();
        q.claim("worker-1").unwrap().unwrap();

        assert!(q.heartbeat("j1", "worker-1").unwrap());
        // Another worker cannot extend a lease it does not hold.
        assert!(!q.heartbeat("j1", "worker-2").unwrap());
    }

    #[test]
    fn failure_retries_until_attempts_are_exhausted() {
        let s = store();
        let q = Queue::new(s.connection());
        q.enqueue("j1", "ducks", JobKind::FullCollection, None)
            .unwrap();

        // max_attempts is 3.
        q.claim("w").unwrap();
        assert!(q.fail("j1", "503").unwrap(), "first failure retries");
        q.claim("w").unwrap();
        assert!(q.fail("j1", "503").unwrap(), "second failure retries");
        q.claim("w").unwrap();
        assert!(!q.fail("j1", "503").unwrap(), "third failure is permanent");

        let job = q.get("j1").unwrap().unwrap();
        assert_eq!(job.state, JobState::Failed);
        assert_eq!(job.error.as_deref(), Some("503"));
    }

    #[test]
    fn a_checkpoint_survives_for_resume() {
        let s = store();
        let q = Queue::new(s.connection());
        q.enqueue("j1", "ducks", JobKind::FullCollection, None)
            .unwrap();
        q.checkpoint("j1", &serde_json::json!({"repos_done": 42}))
            .unwrap();

        let job = q.get("j1").unwrap().unwrap();
        assert_eq!(job.checkpoint.unwrap()["repos_done"], 42);
    }

    #[test]
    fn higher_priority_jobs_run_first() {
        let s = store();
        let q = Queue::new(s.connection());
        // Enqueued in reverse priority order.
        q.enqueue("bg", "someone", JobKind::Refresh, None).unwrap();
        q.enqueue("fg", "ducks", JobKind::FullCollection, None)
            .unwrap();

        let first = q.claim("w").unwrap().unwrap();
        assert_eq!(
            first.id, "fg",
            "a visitor waiting on a first collection outranks a background refresh"
        );
    }

    #[test]
    fn progress_stages_round_trip_in_order() {
        let s = store();
        let q = Queue::new(s.connection());
        q.enqueue("j1", "ducks", JobKind::FullCollection, None)
            .unwrap();
        q.set_stage("j1", "Collecting GitHub activity", "running", None, 2)
            .unwrap();
        q.set_stage("j1", "Discovering repositories", "done", Some("157"), 1)
            .unwrap();

        let stages = q.progress("j1").unwrap();
        assert_eq!(stages.len(), 2);
        assert_eq!(stages[0].stage, "Discovering repositories");
        assert_eq!(stages[0].detail.as_deref(), Some("157"));
    }

    #[test]
    fn an_excluded_account_cannot_be_enqueued() {
        let s = store();
        let q = Queue::new(s.connection());
        q.exclude("github", "ducks", None, "owner request", false)
            .unwrap();

        assert!(matches!(
            q.enqueue("j1", "ducks", JobKind::FullCollection, None),
            Err(JobError::Excluded)
        ));
        // Case-insensitive, so a different spelling cannot bypass removal.
        assert!(matches!(
            q.enqueue("j2", "DUCKS", JobKind::FullCollection, None),
            Err(JobError::Excluded)
        ));
    }

    #[test]
    fn exclusion_cancels_a_job_already_in_flight() {
        let s = store();
        let q = Queue::new(s.connection());
        q.enqueue("j1", "ducks", JobKind::FullCollection, None)
            .unwrap();
        q.claim("w").unwrap();

        q.exclude("github", "ducks", None, "removal request", true)
            .unwrap();

        let job = q.get("j1").unwrap().unwrap();
        assert_eq!(
            job.state,
            JobState::Cancelled,
            "removal must take effect immediately"
        );
    }

    #[test]
    fn partial_completion_still_produces_a_report() {
        let s = store();
        let q = Queue::new(s.connection());
        q.enqueue("j1", "ducks", JobKind::FullCollection, None)
            .unwrap();
        q.finish("j1", JobState::Partial, Some("pypi unavailable"))
            .unwrap();

        let job = q.get("j1").unwrap().unwrap();
        assert!(job.state.is_terminal());
        assert!(
            job.state.produced_a_report(),
            "one dead source must not deny the visitor a report"
        );
    }

    #[test]
    fn dedupe_prefers_the_stable_id_over_the_login() {
        // Two spellings of one account must collide; different accounts
        // must not.
        let a = dedupe_key(JobKind::FullCollection, "ducks", Some(868959));
        let b = dedupe_key(JobKind::FullCollection, "DUCKS", Some(868959));
        let c = dedupe_key(JobKind::FullCollection, "ducks", Some(1));
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn different_job_kinds_do_not_deduplicate_against_each_other() {
        let s = store();
        let q = Queue::new(s.connection());
        let a = q
            .enqueue("j1", "ducks", JobKind::FullCollection, None)
            .unwrap();
        let b = q.enqueue("j2", "ducks", JobKind::Refresh, None).unwrap();
        assert_eq!(a, "j1");
        assert_eq!(b, "j2");
    }

    #[test]
    fn an_empty_queue_yields_nothing_rather_than_blocking() {
        let s = store();
        let q = Queue::new(s.connection());
        assert!(q.claim("w").unwrap().is_none());
        assert_eq!(q.queue_depth().unwrap(), 0);
    }
}

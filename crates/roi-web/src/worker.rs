//! The background collection worker.
//!
//! Runs in the same process as the web server, which is appropriate for a
//! modular monolith on one server: no broker, no separate deployment.
//! Concurrency is bounded by the number of worker tasks, and each job is
//! held by a lease so a crash cannot strand work.

use std::sync::Arc;

use chrono::Duration;
use roi_jobs::{JobKind, JobState, Queue};

use crate::AppState;

/// How often an idle worker checks for new work.
const IDLE_POLL: std::time::Duration = std::time::Duration::from_secs(2);

/// Spawn `count` workers.
pub fn spawn(state: Arc<AppState>, count: usize) {
    for i in 0..count.max(1) {
        let state = state.clone();
        let name = format!("worker-{i}");
        tokio::spawn(async move {
            run(state, name).await;
        });
    }
}

async fn run(state: Arc<AppState>, worker: String) {
    loop {
        let claimed = {
            let store = state.store.lock().unwrap();
            let queue = Queue::new(store.connection()).with_lease(Duration::minutes(30));
            queue.claim(&worker).ok().flatten()
        };

        let Some(job) = claimed else {
            tokio::time::sleep(IDLE_POLL).await;
            continue;
        };

        tracing::info!(
            worker = %worker,
            job = %job.id,
            login = %job.requested_login,
            "claimed job"
        );

        let outcome = execute(&state, &job.id, &job.requested_login, job.kind).await;

        let store = state.store.lock().unwrap();
        let queue = Queue::new(store.connection());
        match outcome {
            Ok(state_) => {
                let _ = queue.finish(&job.id, state_, None);
            }
            Err(e) => {
                // A failure is recorded and retried if attempts remain,
                // rather than losing the request.
                let msg = roi_sources::http::redact_secrets(&e.to_string());
                match queue.fail(&job.id, &msg) {
                    Ok(true) => tracing::warn!(job = %job.id, "job requeued: {msg}"),
                    _ => tracing::error!(job = %job.id, "job failed permanently: {msg}"),
                }
            }
        }
    }
}

/// Run one job.
///
/// Returns `Partial` when collection succeeded but at least one source
/// was unavailable, because a report is still worth serving with its
/// coverage disclosing the gap.
async fn execute(
    state: &Arc<AppState>,
    job_id: &str,
    login: &str,
    kind: JobKind,
) -> anyhow::Result<JobState> {
    let Some(token) = state.github_token.clone() else {
        anyhow::bail!("collection is not configured on this instance");
    };

    let _ = kind;
    let stages = roi_analysis::Stage::ALL;

    // Mark every stage pending up front so the visitor sees the plan
    // rather than an empty box while the first stage runs.
    {
        let store = state.store.lock().unwrap();
        let queue = Queue::new(store.connection());
        for (i, s) in stages.iter().enumerate() {
            let _ = queue.set_stage(job_id, s.title(), "pending", None, i as i64);
        }
    }

    let periods = state.config.collection_periods();

    // Collection runs against its own Store handle, so the web server's
    // connection is not held across the whole job. SQLite in WAL mode
    // allows the reader and this writer to proceed concurrently.
    let config = state.collection_config();
    let db_path = state.db_path.clone();
    let login_owned = login.to_string();

    // Collection and eligibility recording share one Store handle, so
    // the account's dataset entry is written in the same database as its
    // observations.
    let result = {
        let mut store = roi_storage::Store::open(&db_path)?;
        let mut collector = roi_analysis::Collector::new(&config, &mut store, token, false)
            // A website visitor is not a volunteer, and the dataset
            // records which this was.
            .with_provenance(roi_research::Provenance::VisitorSubmitted);

        match collector.run(&login_owned, &periods).await {
            Ok((outcomes, progress, written)) => {
                let canonical_id = collector.canonical_id();

                // Register per-metric eligibility so the analysis
                // contributes to aggregate research instead of being
                // discarded once the report is rendered.
                if let Some(id) = canonical_id {
                    let periods = state.config.period_pair();
                    let recorded = roi_analysis::build_report(
                        &store,
                        &format!("github:{login_owned}"),
                        &login_owned,
                        periods,
                        false,
                        state.config.maintenance_commit_threshold,
                        state.config.language_byte_threshold,
                    )
                    .and_then(|report| {
                        roi_analysis::assemble::record_research_eligibility(&store, id, &report)
                    });
                    match recorded {
                        Ok(n) => {
                            tracing::info!(job = %job_id, "recorded eligibility for {n} metrics")
                        }
                        Err(e) => tracing::warn!(job = %job_id, "eligibility not recorded: {e}"),
                    }
                }
                Ok((outcomes, progress, written, canonical_id))
            }
            Err(e) => Err(e),
        }
    };

    let (outcomes, progress, written, canonical_id) = match result {
        Ok(v) => v,
        Err(e) => {
            // Record which stage failed before propagating, so the
            // visitor sees where it stopped rather than a bare error.
            let store = state.store.lock().unwrap();
            let queue = Queue::new(store.connection());
            let _ = queue.set_stage(
                job_id,
                stages[0].title(),
                "failed",
                Some(&roi_sources::http::redact_secrets(&e.to_string())),
                0,
            );
            return Err(e);
        }
    };

    // Mirror the collector's own stage states onto the job.
    {
        let store = state.store.lock().unwrap();
        let queue = Queue::new(store.connection());
        for (i, (title, st)) in progress.stages.iter().enumerate() {
            let (label, detail) = match st {
                roi_analysis::StageState::Done { detail } => ("done", Some(detail.clone())),
                roi_analysis::StageState::Failed { reason } => ("failed", Some(reason.clone())),
                roi_analysis::StageState::Skipped { reason } => ("skipped", Some(reason.clone())),
                roi_analysis::StageState::Running => ("running", None),
                roi_analysis::StageState::Pending => ("pending", None),
            };
            let _ = queue.set_stage(job_id, title, label, detail.as_deref(), i as i64);
        }

        // The last two stages are this worker's responsibility rather
        // than the collector's.
        let _ = queue.set_stage(
            job_id,
            roi_analysis::Stage::CalculatingMetrics.title(),
            "done",
            Some(&format!("{written} observations")),
            5,
        );
        let _ = queue.set_stage(
            job_id,
            roi_analysis::Stage::GeneratingReport.title(),
            "done",
            None,
            6,
        );
    }

    // A source that could not be read makes the result partial, not
    // failed: the rest of the report is still accurate and its coverage
    // says what is missing.
    let had_failure = outcomes.iter().any(|o| !o.coverage.is_comparable());

    tracing::info!(
        job = %job_id,
        login = %login,
        written,
        canonical_id = ?canonical_id,
        partial = had_failure,
        "collection finished"
    );

    Ok(if had_failure {
        JobState::Partial
    } else {
        JobState::Completed
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::WebConfig;
    use roi_storage::Store;

    #[tokio::test]
    async fn a_job_fails_cleanly_when_collection_is_unconfigured() {
        let store = Store::open_in_memory().unwrap();
        let state = AppState::new(WebConfig::default(), ":memory:", store, None);

        let err = execute(&state, "j1", "ducks", JobKind::FullCollection)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not configured"));
    }

    #[test]
    fn the_idle_poll_is_short_enough_to_feel_responsive() {
        assert!(IDLE_POLL <= std::time::Duration::from_secs(5));
    }
}

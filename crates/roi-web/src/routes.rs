//! HTTP routes.
//!
//! The public submit endpoint is the one that can cost real money, so it
//! is guarded by a per-client quota, a global queue cap, and job
//! deduplication before any collection is queued.

use std::sync::Arc;

use askama::Template;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use chrono::{Datelike, Duration, Utc};
use serde::Deserialize;

use crate::AppState;
use crate::state::quota;
use crate::views::{self, MessagePage, valid_login};

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/analyze", post(analyze))
        .route("/developer/{login}", get(developer))
        .route(
            "/developer/{login}/metric/{metric_id}",
            get(metric_drilldown),
        )
        .route("/developer/{login}/export.json", get(export_json))
        .route("/developer/{login}/export.csv", get(export_csv))
        .route("/developer/{login}/export.md", get(export_markdown))
        .route("/jobs/{id}", get(job_page))
        .route("/jobs/{id}/progress", get(job_progress))
        .route("/directory", get(directory))
        .route("/research", get(research))
        .route("/research/export.json", get(research_export_json))
        .route("/research/export.csv", get(research_export_csv))
        .route("/methodology", get(methodology))
        .route("/participate", get(participate))
        .route("/healthz", get(health))
        .fallback(not_found)
        .with_state(state)
}

// ---- Pages -------------------------------------------------------------

#[derive(Template)]
#[template(path = "index.html")]
struct IndexPage {
    site_name: String,
    tagline: String,
    default_baseline: i32,
    default_comparison: i32,
    max_year: i32,
    can_collect: bool,
    has_findings: bool,
    accounts_analyzed: i64,
    accounts_comparable: i64,
    headline_findings: Vec<HeadlineFinding>,
}

struct HeadlineFinding {
    label: String,
    value: String,
    sample_size: usize,
}

async fn index(State(state): State<Arc<AppState>>) -> Response {
    let (analyzed, comparable) = {
        let store = state.store.lock().unwrap();
        crate::state::dataset_counts(&store).unwrap_or((0, 0))
    };

    // Findings only appear once the population can support a median that
    // describes more than a handful of people.
    let has_findings = comparable as usize >= roi_research::MIN_POPULATION;

    let page = IndexPage {
        site_name: state.config.site_name.clone(),
        tagline: state.config.tagline.clone(),
        default_baseline: state.config.default_baseline,
        default_comparison: state.config.default_comparison,
        max_year: Utc::now().year(),
        can_collect: state.can_collect(),
        has_findings,
        accounts_analyzed: analyzed,
        accounts_comparable: comparable,
        headline_findings: Vec::new(),
    };
    render(page)
}

#[derive(Deserialize)]
struct AnalyzeForm {
    login: String,
    baseline: Option<i32>,
    comparison: Option<i32>,
}

/// Earliest year worth comparing. GitHub launched in 2008, so anything
/// before that cannot have activity.
const EARLIEST_YEAR: i32 = 2008;

/// Validate a requested comparison.
///
/// Years come from a visitor, so they are bounded before they reach
/// collection: an unbounded range would let one request ask for decades
/// of periods and consume the whole API budget.
fn validate_years(
    baseline: Option<i32>,
    comparison: Option<i32>,
    now_year: i32,
) -> std::result::Result<(i32, i32), &'static str> {
    let (Some(b), Some(c)) = (baseline, comparison) else {
        return Err("both years are required");
    };
    if b < EARLIEST_YEAR || c < EARLIEST_YEAR {
        return Err("years before 2008 predate GitHub");
    }
    if b > now_year || c > now_year {
        return Err("a year in the future has no activity to compare");
    }
    if b == c {
        return Err("the two periods must be different years");
    }
    Ok((b, c))
}

async fn analyze(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    Form(form): Form<AnalyzeForm>,
) -> Response {
    let login = form.login.trim();

    // Bound the requested years before they reach collection.
    let years = validate_years(
        form.baseline.or(Some(state.config.default_baseline)),
        form.comparison.or(Some(state.config.default_comparison)),
        Utc::now().year(),
    );
    if let Err(reason) = years {
        return message(
            &state,
            StatusCode::BAD_REQUEST,
            "That comparison will not work",
            reason,
            None,
        );
    }

    // Validate before the string reaches an API path or the database.
    if !valid_login(login) {
        return message(
            &state,
            StatusCode::BAD_REQUEST,
            "That does not look like a username",
            "GitHub usernames are up to 39 letters, digits and single hyphens.",
            None,
        );
    }

    let client_key = client_key(&addr, &headers);

    let (decision, queued) = {
        let store = state.store.lock().unwrap();
        let conn = store.connection();

        // Per-client quota first: refuse cheaply before doing any work.
        let allowed = quota::check_and_record(
            conn,
            &client_key,
            state.config.rate_limit_requests,
            Duration::seconds(state.config.rate_limit_window_seconds),
        )
        .unwrap_or(true);

        if !allowed {
            (QuotaDecision::RateLimited, None)
        } else {
            let queue = roi_jobs::Queue::new(conn);

            // A global cap, so a burst cannot commit the server to more
            // collection than it can work through.
            if queue.queue_depth().unwrap_or(0) >= state.config.max_queue_depth {
                (QuotaDecision::QueueFull, None)
            } else {
                let job_id = format!("job-{}", uuid_like());
                match queue.enqueue(&job_id, login, roi_jobs::JobKind::FullCollection, None) {
                    // enqueue returns the live job for this account when
                    // one exists, so concurrent visitors share it.
                    Ok(id) => (QuotaDecision::Queued, Some(id)),
                    Err(roi_jobs::JobError::Excluded) => (QuotaDecision::Excluded, None),
                    Err(_) => (QuotaDecision::Error, None),
                }
            }
        }
    };

    match (decision, queued) {
        (QuotaDecision::Queued, Some(id)) => Redirect::to(&format!("/jobs/{id}")).into_response(),
        (QuotaDecision::RateLimited, _) => message(
            &state,
            StatusCode::TOO_MANY_REQUESTS,
            "Too many requests",
            "This instance limits how many analyses one visitor can queue. Try again shortly.",
            None,
        ),
        (QuotaDecision::QueueFull, _) => message(
            &state,
            StatusCode::SERVICE_UNAVAILABLE,
            "The queue is full",
            "Too many analyses are already running. Existing reports are still available.",
            None,
        ),
        (QuotaDecision::Excluded, _) => message(
            &state,
            StatusCode::FORBIDDEN,
            "This account has been excluded",
            "The owner of this account has asked not to be analyzed, and that request is \
             honoured for every visitor.",
            None,
        ),
        _ => message(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not queue the analysis",
            "Something went wrong queueing this request.",
            None,
        ),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuotaDecision {
    Queued,
    RateLimited,
    QueueFull,
    Excluded,
    Error,
}

#[derive(Template)]
#[template(path = "progress.html")]
struct ProgressPage {
    site_name: String,
    login: String,
    job_id: String,
    stages: Vec<views::StageView>,
    finished: bool,
    report_url: Option<String>,
    error: Option<String>,
}

#[derive(Template)]
#[template(path = "_progress_fragment.html")]
struct ProgressFragment {
    job_id: String,
    stages: Vec<views::StageView>,
    finished: bool,
    report_url: Option<String>,
    error: Option<String>,
}

async fn job_page(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let Some(view) = job_view(&state, &id) else {
        return message(
            &state,
            StatusCode::NOT_FOUND,
            "No such job",
            "That analysis could not be found. It may have expired.",
            None,
        );
    };

    render(ProgressPage {
        site_name: state.config.site_name.clone(),
        login: view.login,
        job_id: view.job_id,
        stages: view.stages,
        finished: view.finished,
        report_url: view.report_url,
        error: view.error,
    })
}

/// The HTMX-polled fragment.
///
/// Stops advertising a poll trigger once the job finishes, so a browser
/// left open does not keep requesting indefinitely.
async fn job_progress(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let Some(view) = job_view(&state, &id) else {
        return (
            StatusCode::NOT_FOUND,
            Html("<div id=\"progress\">Job not found.</div>"),
        )
            .into_response();
    };
    render(ProgressFragment {
        job_id: view.job_id,
        stages: view.stages,
        finished: view.finished,
        report_url: view.report_url,
        error: view.error,
    })
}

struct JobView {
    job_id: String,
    login: String,
    stages: Vec<views::StageView>,
    finished: bool,
    report_url: Option<String>,
    error: Option<String>,
}

fn job_view(state: &AppState, id: &str) -> Option<JobView> {
    let store = state.store.lock().unwrap();
    let queue = roi_jobs::Queue::new(store.connection());
    let job = queue.get(id).ok().flatten()?;
    let progress = queue.progress(id).unwrap_or_default();

    let stages: Vec<views::StageView> = if progress.is_empty() {
        // Show the planned stages before the worker reports any, so the
        // visitor sees what will happen rather than an empty box.
        roi_analysis::Stage::ALL
            .iter()
            .map(|s| views::StageView::new(s.title().to_string(), "pending".into(), None))
            .collect()
    } else {
        progress
            .into_iter()
            .map(|p| views::StageView::new(p.stage, p.state, p.detail))
            .collect()
    };

    let finished = job.state.is_terminal();
    let report_url = job
        .state
        .produced_a_report()
        .then(|| format!("/developer/{}", job.requested_login));

    Some(JobView {
        job_id: job.id,
        login: job.requested_login,
        stages,
        finished,
        report_url,
        error: job.error,
    })
}

#[derive(Template)]
#[template(path = "report.html")]
struct ReportPage {
    site_name: String,
    login: String,
    baseline_label: String,
    comparison_label: String,
    baseline_year: i32,
    comparison_year: i32,
    generated_at: String,
    methodology_version: u32,
    alignment_note: String,
    period_warning: Option<String>,
    owner_verified: bool,
    share_url: String,
    og_description: String,
    coverage: Vec<views::CoverageView>,
    sections: Vec<views::SectionView>,
    uncollected: Vec<views::UncollectedView>,
    limitations: Vec<String>,
}

/// Build the report for a login, or explain why there isn't one.
fn load_report(
    state: &AppState,
    login: &str,
) -> std::result::Result<roi_analysis::Report, Response> {
    if !valid_login(login) {
        return Err(message(
            state,
            StatusCode::BAD_REQUEST,
            "That does not look like a username",
            "GitHub usernames are up to 39 letters, digits and single hyphens.",
            None,
        ));
    }

    let store = state.store.lock().unwrap();

    // A removal request is honoured before anything is served.
    let queue = roi_jobs::Queue::new(store.connection());
    if queue.is_excluded(login).unwrap_or(false) {
        return Err(message(
            state,
            StatusCode::FORBIDDEN,
            "This account has been excluded",
            "The owner of this account has asked not to be analyzed, and that request is \
             honoured for every visitor.",
            None,
        ));
    }

    let developer_id = format!("github:{login}");
    let periods = match store.latest_collected_pair(
        &developer_id,
        state.config.default_baseline,
        state.config.default_comparison,
    ) {
        Ok(Some(pair)) => pair,
        Ok(None) => {
            return Err(message(
                state,
                StatusCode::NOT_FOUND,
                "No report yet",
                &format!("No collected comparison is available for {login} on this instance."),
                Some("Submit the username from the home page to queue one.".into()),
            ));
        }
        Err(e) => {
            tracing::error!("report period lookup failed for {login}: {e}");
            return Err(message(
                state,
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not load the report",
                "The stored analysis could not be read.",
                None,
            ));
        }
    };

    match roi_analysis::build_report(
        &store,
        &developer_id,
        login,
        periods,
        false,
        state.config.maintenance_commit_threshold,
        state.config.language_byte_threshold,
    ) {
        Ok(report) => Ok(report),
        Err(e) => {
            tracing::error!("report build failed for {login}: {e}");
            Err(message(
                state,
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not build the report",
                "Something went wrong assembling this report.",
                None,
            ))
        }
    }
}

async fn developer(State(state): State<Arc<AppState>>, Path(login): Path<String>) -> Response {
    let report = match load_report(&state, &login) {
        Ok(r) => r,
        Err(resp) => return resp,
    };

    render(ReportPage {
        site_name: state.config.site_name.clone(),
        login: login.clone(),
        baseline_label: report.baseline_label.clone(),
        comparison_label: report.comparison_label.clone(),
        baseline_year: report.baseline.start.year(),
        comparison_year: report.comparison.start.year(),
        generated_at: report.generated_at.format("%Y-%m-%d %H:%M UTC").to_string(),
        methodology_version: report.methodology_version,
        alignment_note: views::alignment_note(report.alignment).to_string(),
        period_warning: report.period_warning.clone(),
        owner_verified: false,
        share_url: format!("{}/developer/{}", state.config.base_url, login),
        og_description: views::share_description(&report),
        coverage: views::report_coverage(&report),
        sections: views::report_sections(&report),
        uncollected: views::report_uncollected(&report),
        limitations: report.limitations.clone(),
    })
}

#[derive(Template)]
#[template(path = "drilldown.html")]
struct DrilldownPage {
    site_name: String,
    login: String,
    metric_title: String,
    baseline_label: String,
    comparison_label: String,
    baseline: String,
    comparison: String,
    baseline_coverage: String,
    comparison_coverage: String,
    change: String,
    normalized_note: String,
    definition: String,
    provenance: String,
    limitations: String,
    coverage_detail: Option<String>,
    events: Vec<EventView>,
    truncated: bool,
}

struct EventView {
    occurred_at: String,
    platform: String,
    subject: String,
    url: Option<String>,
    count: String,
    attribution: String,
    is_bot: bool,
}

/// How many observations a drill-down lists.
///
/// Bounded because an active account can have thousands, and a page that
/// renders all of them would be unusable as well as slow.
const DRILLDOWN_LIMIT: usize = 200;

async fn metric_drilldown(
    State(state): State<Arc<AppState>>,
    Path((login, metric_id)): Path<(String, String)>,
) -> Response {
    let report = match load_report(&state, &login) {
        Ok(r) => r,
        Err(resp) => return resp,
    };

    let Some(row) = report.metric(&metric_id) else {
        return message(
            &state,
            StatusCode::NOT_FOUND,
            "No such metric",
            "That metric is not in the catalog.",
            None,
        );
    };

    // The underlying observations, so a number can always be traced.
    let (events, truncated) = {
        let store = state.store.lock().unwrap();
        collect_evidence(
            &store,
            &format!("github:{login}"),
            &metric_id,
            report.comparison,
        )
    };

    render(DrilldownPage {
        site_name: state.config.site_name.clone(),
        login,
        metric_title: row.title.clone(),
        baseline_label: report.baseline_label.clone(),
        comparison_label: report.comparison_label.clone(),
        baseline: roi_report::format_value(&row.baseline),
        comparison: roi_report::format_value(&row.comparison),
        baseline_coverage: coverage_text(&row.baseline.coverage),
        comparison_coverage: coverage_text(&row.comparison.coverage),
        change: row.change.clone(),
        normalized_note: if row.normalized_change == row.change {
            String::new()
        } else {
            format!("{} adjusted for period length", row.normalized_change)
        },
        definition: row.definition.clone(),
        provenance: row.provenance.clone(),
        limitations: row.limitations.clone(),
        coverage_detail: row.coverage.detail().map(|s| s.to_string()),
        events,
        truncated,
    })
}

fn coverage_text(c: &roi_core::Coverage) -> String {
    match c.detail() {
        Some(d) => format!("{} ({d})", c.label()),
        None => c.label().to_string(),
    }
}

/// Load the events behind a metric for the drill-down table.
fn collect_evidence(
    store: &roi_storage::Store,
    developer_id: &str,
    metric_id: &str,
    period: roi_core::Period,
) -> (Vec<EventView>, bool) {
    use roi_core::EventKind;
    use roi_storage::events::ActorFilter;

    // Which event kinds feed which metric. Only metrics backed by
    // individual events have evidence to show.
    let kinds: &[EventKind] = match metric_id {
        "commits_authored" | "active_days" | "commits_per_active_day" => {
            &[EventKind::CommitAuthored]
        }
        "older_projects_maintained" | "new_to_maintained_ratio" | "external_contributions" => {
            &[EventKind::RepositoryCommitsAttributed]
        }
        "github_releases" => &[EventKind::ReleasePublished],
        "package_versions_published" => &[EventKind::PackageVersionPublished],
        "packages_first_published" | "projects_reaching_first_release" => {
            &[EventKind::PackageFirstPublished]
        }
        "unique_logical_releases" | "distribution_events" | "distribution_channels_used" => &[
            EventKind::ReleasePublished,
            EventKind::PackageVersionPublished,
            EventKind::PackageFirstPublished,
        ],
        _ => &[],
    };

    let mut events = Vec::new();
    for kind in kinds {
        if let Ok(found) = store.events_in_period(developer_id, *kind, period, ActorFilter::All) {
            events.extend(found);
        }
    }
    events.sort_by_key(|e| e.occurred_at);

    let truncated = events.len() > DRILLDOWN_LIMIT;
    let views = events
        .into_iter()
        .take(DRILLDOWN_LIMIT)
        .map(|e| EventView {
            occurred_at: e.occurred_at.format("%Y-%m-%d").to_string(),
            platform: e.platform.slug().to_string(),
            subject: e.source_id.clone(),
            // Only a validated URL reaches an href, since event URLs
            // derive from fetched registry metadata.
            url: e
                .evidence
                .first()
                .and_then(|ev| ev.url.clone())
                .filter(|u| roi_sources::http::validate_outbound_url(u).is_ok()),
            count: e.weight().to_string(),
            attribution: e.attribution.label().to_string(),
            is_bot: e.is_automated(),
        })
        .collect();

    (views, truncated)
}

// ---- Exports -----------------------------------------------------------

async fn export_json(State(state): State<Arc<AppState>>, Path(login): Path<String>) -> Response {
    match load_report(&state, &login) {
        Ok(r) => match r.to_json() {
            Ok(body) => ([(header::CONTENT_TYPE, "application/json")], body).into_response(),
            Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "serialization failed").into_response(),
        },
        Err(resp) => resp,
    }
}

async fn export_csv(State(state): State<Arc<AppState>>, Path(login): Path<String>) -> Response {
    match load_report(&state, &login) {
        Ok(r) => (
            [(header::CONTENT_TYPE, "text/csv; charset=utf-8")],
            roi_report::to_csv(&r),
        )
            .into_response(),
        Err(resp) => resp,
    }
}

async fn export_markdown(
    State(state): State<Arc<AppState>>,
    Path(login): Path<String>,
) -> Response {
    match load_report(&state, &login) {
        Ok(r) => (
            [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
            roi_report::to_markdown(&r),
        )
            .into_response(),
        Err(resp) => resp,
    }
}

#[derive(Template)]
#[template(path = "directory.html")]
struct DirectoryPage {
    site_name: String,
    comparison_label: String,
    total: i64,
    entries: Vec<DirectoryRow>,
    offset: i64,
    next_offset: i64,
    prev_offset: i64,
    has_more: bool,
}

struct DirectoryRow {
    login: String,
    analyzed_at: String,
    owner_verified: bool,
    opted_in: bool,
    /// How much of the report is answerable for this account.
    metrics_comparable: i64,
    metrics_total: usize,
    /// Commits in the comparison period, or a coverage word when there
    /// is no comparable figure. Never a zero standing in for missing
    /// data.
    commits: String,
}

#[derive(Deserialize)]
struct Paging {
    offset: Option<i64>,
}

/// How many accounts one directory page shows.
const DIRECTORY_PAGE: i64 = 100;

async fn directory(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(paging): axum::extract::Query<Paging>,
) -> Response {
    // Clamp the offset so a crafted query cannot ask for an absurd page.
    let offset = paging.offset.unwrap_or(0).max(0);

    let (total, entries) = {
        let store = state.store.lock().unwrap();
        let conn = store.connection();
        let total = roi_research::dataset::directory_count(conn).unwrap_or(0);
        let entries =
            roi_research::dataset::directory(conn, DIRECTORY_PAGE, offset).unwrap_or_default();
        (total, entries)
    };

    let rows: Vec<DirectoryRow> = entries
        .into_iter()
        .map(|e| DirectoryRow {
            login: e.login,
            analyzed_at: e
                .analyzed_at
                .map(|d| d.format("%Y-%m-%d").to_string())
                .unwrap_or_else(|| "unknown".into()),
            owner_verified: e.owner_verified,
            opted_in: e.opted_in,
            metrics_comparable: e.metrics_comparable,
            metrics_total: roi_metrics::catalog().len(),
            commits: match e.commits_comparison {
                Some(v) => roi_report::format_integer(v as i64),
                None => "not available".into(),
            },
        })
        .collect();

    let has_more = offset + (rows.len() as i64) < total;

    render(DirectoryPage {
        site_name: state.config.site_name.clone(),
        comparison_label: state.config.period_pair().comparison.label(),
        total,
        entries: rows,
        offset,
        next_offset: offset + DIRECTORY_PAGE,
        prev_offset: (offset - DIRECTORY_PAGE).max(0),
        has_more,
    })
}

#[derive(Template)]
#[template(path = "research.html")]
struct ResearchPage {
    site_name: String,
    accounts_analyzed: i64,
    accounts_comparable: i64,
    owners_verified: i64,
    research_participants: i64,
    ai_usage_known: i64,
    cutoff: Option<String>,
    publishable: bool,
    min_population: usize,
    metrics: Vec<FindingView>,
    limitations: Vec<String>,
}

struct FindingView {
    title: String,
    median: String,
    iqr_range: String,
    mean: String,
    population: usize,
    zero_baseline: usize,
    missing_pct: u32,
    is_skewed: bool,
    thresholds: Vec<ThresholdView>,
}

struct ThresholdView {
    label: String,
    share: String,
    count: usize,
    of: usize,
}

async fn research(State(state): State<Arc<AppState>>) -> Response {
    let (counts, findings) = {
        let store = state.store.lock().unwrap();
        let conn = store.connection();
        let counts =
            roi_research::population_counts(conn).unwrap_or(roi_research::PopulationCounts {
                analyzed: 0,
                comparable: 0,
                owners_verified: 0,
                participants: 0,
                ai_usage_known: 0,
            });
        let findings = aggregate_findings(conn, state.config.period_pair());
        (counts, findings)
    };

    render(ResearchPage {
        site_name: state.config.site_name.clone(),
        accounts_analyzed: counts.analyzed,
        accounts_comparable: counts.comparable,
        owners_verified: counts.owners_verified,
        research_participants: counts.participants,
        ai_usage_known: counts.ai_usage_known,
        cutoff: None,
        // Findings appear only when at least one metric clears the
        // population floor, rather than whenever the dataset is non-empty.
        publishable: !findings.is_empty(),
        min_population: roi_research::MIN_POPULATION,
        metrics: findings,
        limitations: roi_research::snapshot::standing_limitations(),
    })
}

/// Aggregate every catalog metric over the dataset.
///
/// Only metrics clearing the population floor are returned, so the page
/// cannot show a "median" describing three people.
fn aggregate_findings(
    conn: &rusqlite::Connection,
    periods: roi_core::PeriodPair,
) -> Vec<FindingView> {
    let mut out = Vec::new();

    for def in roi_metrics::catalog() {
        let Ok(results) = roi_research::dataset::eligibility_for_metric(
            conn,
            def.id,
            periods.baseline,
            periods.comparison,
        ) else {
            continue;
        };

        let agg = roi_research::aggregate_metric(
            def.id,
            &results,
            &roi_research::aggregate::DEFAULT_THRESHOLDS,
        );
        if !agg.is_publishable() {
            continue;
        }
        let Some(d) = &agg.ratio_distribution else {
            continue;
        };

        out.push(FindingView {
            title: def.title.to_string(),
            median: format!("{:.1}x", d.median),
            iqr_range: format!("{:.1}x to {:.1}x", d.p25, d.p75),
            mean: format!("{:.1}x", d.mean),
            population: agg.population,
            zero_baseline: agg.zero_baseline,
            missing_pct: (agg.missing_rate * 100.0).round() as u32,
            is_skewed: d.is_skewed(),
            thresholds: agg
                .thresholds
                .iter()
                // The 1.0 threshold is "grew at all", which reads oddly
                // as a headline, so it is omitted from this list.
                .filter(|t| t.threshold > 1.0 && t.count > 0)
                .map(|t| ThresholdView {
                    label: format!("Reached {:.0}x or more", t.threshold),
                    share: format!("{:.0}%", t.share * 100.0),
                    count: t.count,
                    of: t.of_population,
                })
                .collect(),
        });
    }
    out
}

/// Aggregate research exports.
async fn research_export_json(State(state): State<Arc<AppState>>) -> Response {
    let snapshot = build_snapshot(&state);
    match snapshot.to_json() {
        Ok(body) => ([(header::CONTENT_TYPE, "application/json")], body).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "serialization failed").into_response(),
    }
}

async fn research_export_csv(State(state): State<Arc<AppState>>) -> Response {
    let snapshot = build_snapshot(&state);
    (
        [(header::CONTENT_TYPE, "text/csv; charset=utf-8")],
        snapshot.to_csv(),
    )
        .into_response()
}

/// Build a snapshot of the current dataset.
///
/// Unpublished, so it is not citable as a fixed finding. Publishing a
/// snapshot is a deliberate operator action, because a citable number
/// must not change under a reader's feet.
fn build_snapshot(state: &AppState) -> roi_research::ResearchSnapshot {
    let store = state.store.lock().unwrap();
    let conn = store.connection();
    let periods = state.config.period_pair();
    let counts = roi_research::population_counts(conn).unwrap_or(roi_research::PopulationCounts {
        analyzed: 0,
        comparable: 0,
        owners_verified: 0,
        participants: 0,
        ai_usage_known: 0,
    });

    let mut builder = roi_research::SnapshotBuilder::new(
        format!("live-{}", Utc::now().format("%Y%m%dT%H%M%SZ")),
        periods.baseline,
        periods.comparison,
    )
    .populations(
        counts.analyzed as usize,
        counts.comparable as usize,
        counts.owners_verified as usize,
        counts.participants as usize,
        counts.ai_usage_known as usize,
    );

    for def in roi_metrics::catalog() {
        if let Ok(results) = roi_research::dataset::eligibility_for_metric(
            conn,
            def.id,
            periods.baseline,
            periods.comparison,
        ) {
            builder = builder.metric(roi_research::aggregate_metric(
                def.id,
                &results,
                &roi_research::aggregate::DEFAULT_THRESHOLDS,
            ));
        }
    }

    builder
        .limitation(
            "This export reflects the dataset at the moment of the request and is not a \
             published snapshot. It is not a stable citation."
                .to_string(),
        )
        .build()
}

#[derive(Template)]
#[template(path = "methodology.html")]
struct MethodologyPage {
    site_name: String,
}

async fn methodology(State(state): State<Arc<AppState>>) -> Response {
    render(MethodologyPage {
        site_name: state.config.site_name.clone(),
    })
}

#[derive(Template)]
#[template(path = "participate.html")]
struct ParticipatePage {
    site_name: String,
    contact_email: String,
}

async fn participate(State(state): State<Arc<AppState>>) -> Response {
    render(ParticipatePage {
        site_name: state.config.site_name.clone(),
        contact_email: state.config.contact_email.clone(),
    })
}

/// Health check for deployment monitoring.
///
/// Reports queue depth so an operator can see backlog, but no credentials
/// or account details.
async fn health(State(state): State<Arc<AppState>>) -> Response {
    let (depth, ok) = {
        match state.store.lock() {
            Ok(store) => {
                let queue = roi_jobs::Queue::new(store.connection());
                match queue.queue_depth() {
                    Ok(d) => (d, true),
                    Err(_) => (0, false),
                }
            }
            Err(_) => (0, false),
        }
    };

    let body = serde_json::json!({
        "status": if ok { "ok" } else { "degraded" },
        "queue_depth": depth,
        "collection_enabled": state.can_collect(),
        "methodology_version": roi_core::METHODOLOGY_VERSION,
    });

    let code = if ok {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (
        code,
        [(header::CONTENT_TYPE, "application/json")],
        body.to_string(),
    )
        .into_response()
}

async fn not_found(State(state): State<Arc<AppState>>) -> Response {
    message(
        &state,
        StatusCode::NOT_FOUND,
        "Not found",
        "That page does not exist.",
        None,
    )
}

// ---- Helpers -----------------------------------------------------------

fn render<T: Template>(page: T) -> Response {
    match page.render() {
        Ok(html) => Html(html).into_response(),
        Err(e) => {
            tracing::error!("template render failed: {e}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Html("<h1>Internal error</h1>"),
            )
                .into_response()
        }
    }
}

fn message(
    state: &AppState,
    code: StatusCode,
    heading: &str,
    body: &str,
    detail: Option<String>,
) -> Response {
    let page = MessagePage {
        site_name: state.config.site_name.clone(),
        heading: heading.to_string(),
        body: body.to_string(),
        detail,
    };
    match page.render() {
        Ok(html) => (code, Html(html)).into_response(),
        Err(_) => (code, Html(format!("<h1>{heading}</h1>"))).into_response(),
    }
}

/// Identify a client for rate limiting.
///
/// Prefers the reverse proxy's forwarded address, since the socket
/// address behind a proxy is the proxy itself and would pool every
/// visitor into one bucket.
fn client_key(addr: &std::net::SocketAddr, headers: &HeaderMap) -> String {
    for name in ["x-forwarded-for", "x-real-ip"] {
        if let Some(v) = headers.get(name).and_then(|v| v.to_str().ok()) {
            let trimmed = v.split(',').next().unwrap_or("").trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    addr.ip().to_string()
}

/// A short unique-enough job id, without pulling in a uuid dependency.
fn uuid_like() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{nanos:x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn historical_report_state(coverage: roi_core::Coverage) -> Arc<AppState> {
        use chrono::TimeZone;
        let store = roi_storage::Store::open_in_memory().unwrap();
        store.upsert_developer("github:ducks", None).unwrap();
        // Deliberately in the past: both daily rollover and year rollover
        // have occurred by the time this report is requested.
        let cutoff = Utc.with_ymd_and_hms(2020, 12, 11, 0, 0, 0).unwrap();
        let pair = roi_core::PeriodPair::year_to_date(2019, 2020, cutoff);
        for period in [pair.baseline, pair.comparison] {
            store
                .put_coverage(
                    "github:ducks",
                    roi_core::SourcePlatform::GitHub,
                    period,
                    &coverage,
                )
                .unwrap();
        }
        AppState::new(
            crate::state::WebConfig {
                default_baseline: 2019,
                default_comparison: 2020,
                ..Default::default()
            },
            ":memory:",
            store,
            None,
        )
    }

    #[tokio::test]
    async fn collected_reports_and_exports_survive_day_and_year_rollover() {
        let state = historical_report_state(roi_core::Coverage::Complete);
        let report = load_report(&state, "ducks").unwrap();
        assert_eq!(report.baseline_label, "2019-01-01 to 2019-12-11");
        assert_eq!(report.comparison_label, "2020-01-01 to 2020-12-11");
        assert!(!report.headline_metrics().is_empty());
        let page = developer(State(state.clone()), Path("ducks".into())).await;
        assert_eq!(page.status(), StatusCode::OK);
        let body = axum::body::to_bytes(page.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&body).contains("2020-01-01 to 2020-12-11"));
        assert_eq!(
            export_json(State(state.clone()), Path("ducks".into()))
                .await
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            export_csv(State(state.clone()), Path("ducks".into()))
                .await
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            export_markdown(State(state.clone()), Path("ducks".into()))
                .await
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            metric_drilldown(
                State(state.clone()),
                Path(("ducks".into(), "commits_authored".into()))
            )
            .await
            .status(),
            StatusCode::OK
        );
        assert_eq!(
            load_report(&state, "never-collected").unwrap_err().status(),
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn failed_coverage_is_not_misreported_as_no_analysis() {
        let state = historical_report_state(roi_core::Coverage::Unavailable {
            reason: "API temporarily unavailable".into(),
        });
        let report = load_report(&state, "ducks").unwrap();
        assert!(report.headline_metrics().is_empty());
        assert_eq!(report.comparison_label, "2020-01-01 to 2020-12-11");
    }

    fn headers_with(name: &'static str, value: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(name, value.parse().unwrap());
        h
    }

    #[test]
    fn the_forwarded_address_identifies_the_client_behind_a_proxy() {
        let addr: std::net::SocketAddr = "127.0.0.1:1234".parse().unwrap();
        let h = headers_with("x-forwarded-for", "203.0.113.7, 10.0.0.1");
        assert_eq!(
            client_key(&addr, &h),
            "203.0.113.7",
            "the first forwarded hop is the visitor"
        );
    }

    #[test]
    fn without_a_proxy_header_the_socket_address_is_used() {
        let addr: std::net::SocketAddr = "198.51.100.4:9000".parse().unwrap();
        assert_eq!(client_key(&addr, &HeaderMap::new()), "198.51.100.4");
    }

    #[test]
    fn an_empty_forwarded_header_falls_back_rather_than_pooling_everyone() {
        let addr: std::net::SocketAddr = "198.51.100.4:9000".parse().unwrap();
        let h = headers_with("x-forwarded-for", "   ");
        assert_eq!(client_key(&addr, &h), "198.51.100.4");
    }

    #[test]
    fn a_reasonable_comparison_is_accepted() {
        assert_eq!(
            validate_years(Some(2025), Some(2026), 2026),
            Ok((2025, 2026))
        );
        assert_eq!(
            validate_years(Some(2024), Some(2025), 2026),
            Ok((2024, 2025))
        );
    }

    #[test]
    fn years_are_bounded_so_one_request_cannot_drain_the_api_budget() {
        // Pre-GitHub, future, and identical years are all refused.
        assert!(validate_years(Some(1970), Some(2026), 2026).is_err());
        assert!(validate_years(Some(2025), Some(2099), 2026).is_err());
        assert!(validate_years(Some(2026), Some(2026), 2026).is_err());
        assert!(validate_years(None, Some(2026), 2026).is_err());
    }

    #[test]
    fn a_comparison_against_an_earlier_year_is_allowed() {
        // Comparing backwards is a legitimate question, not an error.
        assert_eq!(
            validate_years(Some(2026), Some(2025), 2026),
            Ok((2026, 2025))
        );
    }

    #[test]
    fn job_ids_are_distinct() {
        let a = uuid_like();
        std::thread::sleep(std::time::Duration::from_nanos(10));
        let b = uuid_like();
        assert_ne!(a, b);
    }
}

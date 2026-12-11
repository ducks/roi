//! ROI command line interface.
//!
//! The CLI is a first-class interface: a web report can be reproduced
//! entirely from here. Collection, metric assembly and rendering all come
//! from the shared library crates, so the two front ends cannot drift.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use chrono::{Datelike, Utc};
use clap::{Parser, Subcommand, ValueEnum};
use roi_analysis::StageState;
use roi_core::{Period, PeriodPair};
use roi_metrics::catalog;
use roi_sources::adapter::SourceAdapter;
use roi_storage::Store;

use roi_analysis::Config;

#[derive(Parser)]
#[command(
    name = "roi",
    about = "Return on Inference: compare observable software engineering activity across periods",
    long_about = "ROI collects observable public software engineering activity and compares \
                  equivalent reporting periods.\n\nIt does not measure productivity, and a \
                  change between periods is not evidence of a cause.",
    version
)]
struct Cli {
    /// Configuration file.
    #[arg(long, default_value = "roi.toml", global = true)]
    config: PathBuf,

    /// Database path, overriding the configuration.
    #[arg(long, global = true)]
    database: Option<String>,

    /// Print collection diagnostics.
    #[arg(long, short, global = true)]
    verbose: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Collect activity for a developer.
    Collect {
        /// Forge username.
        login: String,
        /// Years to collect, repeatable. Defaults to the configured
        /// baseline and comparison years plus the preceding year.
        #[arg(long = "year", value_name = "YEAR")]
        years: Vec<i32>,
    },

    /// Compare two periods and render a report.
    Compare {
        login: String,
        #[arg(long)]
        baseline: Option<i32>,
        #[arg(long)]
        comparison: Option<i32>,
        /// Truncate both periods to the same elapsed portion of the year.
        #[arg(long)]
        ytd: bool,
        /// Exclude automated activity.
        #[arg(long)]
        exclude_bots: bool,
        #[arg(long, value_enum, default_value_t = Format::Table)]
        format: Format,
        /// Write to a file instead of stdout.
        #[arg(long, short)]
        output: Option<PathBuf>,
    },

    /// Render a report from already-collected data.
    Report {
        login: String,
        #[arg(long)]
        baseline: Option<i32>,
        #[arg(long)]
        comparison: Option<i32>,
        #[arg(long)]
        ytd: bool,
        #[arg(long)]
        exclude_bots: bool,
        #[arg(long, value_enum, default_value_t = Format::Markdown)]
        format: Format,
        #[arg(long, short)]
        output: Option<PathBuf>,
    },

    /// Inspect data sources.
    Sources {
        #[command(subcommand)]
        command: SourcesCommand,
    },

    /// Inspect identity resolution.
    Identity {
        #[command(subcommand)]
        command: IdentityCommand,
    },

    /// Explain a metric's definition, provenance and limitations.
    Metrics {
        #[command(subcommand)]
        command: MetricsCommand,
    },

    /// Inspect the collection queue.
    Jobs {
        #[command(subcommand)]
        command: JobsCommand,
    },

    /// Aggregate research across analyzed accounts.
    Research {
        #[command(subcommand)]
        command: ResearchCommand,
    },

    /// Run the public web application.
    Serve {
        /// Address to bind, overriding configuration.
        #[arg(long)]
        bind: Option<String>,
        /// Background collection workers.
        #[arg(long, default_value_t = 1)]
        workers: usize,
    },
}

#[derive(Subcommand)]
enum JobsCommand {
    /// Show queue depth and job states.
    List,
    /// Retry a failed job.
    Retry { id: String },
    /// Exclude an account from analysis, honouring a removal request.
    Exclude {
        login: String,
        #[arg(long, default_value = "owner request")]
        reason: String,
        /// Also withdraw published research snapshots including it.
        #[arg(long)]
        withdraw_snapshots: bool,
    },
}

#[derive(Subcommand)]
enum ResearchCommand {
    /// Show the current aggregate dataset.
    Summary,
}

#[derive(Subcommand)]
enum SourcesCommand {
    /// List adapters and their declared capabilities.
    List {
        /// Show full capability detail.
        #[arg(long)]
        detail: bool,
    },
    /// Show what each source provided for a developer.
    Status { login: String },
}

#[derive(Subcommand)]
enum IdentityCommand {
    /// Show resolved identities and their evidence.
    Inspect { login: String },
}

#[derive(Subcommand)]
enum MetricsCommand {
    /// List every metric in the catalog.
    List,
    /// Explain one metric.
    Explain { id: String },
}

#[derive(Copy, Clone, PartialEq, Eq, ValueEnum)]
enum Format {
    Table,
    Markdown,
    Json,
    Csv,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "roi=info".into()),
        )
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    let mut config = Config::load(&cli.config)?;
    if let Some(db) = &cli.database {
        config.database = db.clone();
    }

    match cli.command {
        Command::Collect { login, years } => {
            let token = github_token()?;
            let periods = resolve_collection_periods(&config, &years);
            let mut store = Store::open(&config.database)?;

            eprintln!("Collecting {login} across {} period(s)", periods.len());
            let mut collector =
                roi_analysis::Collector::new(&config, &mut store, token, cli.verbose);
            let (outcomes, progress, written) = collector.run(&login, &periods).await?;
            let canonical_id = collector.canonical_id();

            eprintln!();
            for (title, state) in &progress.stages {
                let line = match state {
                    StageState::Done { detail } if detail.is_empty() => {
                        format!("  done     {title}")
                    }
                    StageState::Done { detail } => format!("  done     {title}: {detail}"),
                    StageState::Failed { reason } => format!("  FAILED   {title}: {reason}"),
                    StageState::Skipped { reason } => format!("  skipped  {title}: {reason}"),
                    StageState::Running => format!("  running  {title}"),
                    StageState::Pending => format!("  pending  {title}"),
                };
                eprintln!("{line}");
            }

            eprintln!("\n{written} events written to {}", config.database);

            // Register the account's per-metric eligibility, so the
            // analysis contributes to aggregate research rather than
            // being discarded after the report is rendered.
            let periods = resolve_period_pair(&config, None, None, false);
            if let Some(canonical_id) = canonical_id {
                match roi_analysis::build_report(
                    &store,
                    &format!("github:{login}"),
                    &login,
                    periods,
                    false,
                    config.maintenance_commit_threshold,
                    config.language_byte_threshold,
                )
                .and_then(|report| {
                    roi_analysis::assemble::record_research_eligibility(
                        &store,
                        canonical_id,
                        &report,
                    )
                }) {
                    Ok(n) => eprintln!("recorded eligibility for {n} metrics"),
                    Err(e) => eprintln!("warning: could not record research eligibility: {e}"),
                }
            }

            let failed: Vec<_> = outcomes
                .iter()
                .filter(|o| !o.coverage.is_comparable())
                .collect();
            if !failed.is_empty() {
                eprintln!("\nSources with incomplete coverage:");
                for f in failed {
                    eprintln!(
                        "  {} ({}): {} — {}",
                        f.platform.slug(),
                        f.period.label(),
                        f.coverage.label(),
                        f.coverage.detail().unwrap_or("no detail")
                    );
                }
            }
            Ok(())
        }

        Command::Compare {
            login,
            baseline,
            comparison,
            ytd,
            exclude_bots,
            format,
            output,
        }
        | Command::Report {
            login,
            baseline,
            comparison,
            ytd,
            exclude_bots,
            format,
            output,
        } => {
            let store = Store::open(&config.database)?;
            let periods = resolve_period_pair(&config, baseline, comparison, ytd);
            let developer_id = format!("github:{login}");

            let report = roi_analysis::build_report(
                &store,
                &developer_id,
                &login,
                periods,
                exclude_bots,
                config.maintenance_commit_threshold,
                config.language_byte_threshold,
            )?;

            let rendered = match format {
                Format::Table => roi_report::markdown::to_summary_table(&report),
                Format::Markdown => roi_report::to_markdown(&report),
                Format::Json => report.to_json()?,
                Format::Csv => roi_report::to_csv(&report),
            };

            match output {
                Some(path) => {
                    std::fs::write(&path, &rendered)
                        .with_context(|| format!("writing {}", path.display()))?;
                    eprintln!("wrote {}", path.display());
                }
                None => println!("{rendered}"),
            }

            if format == Format::Table {
                if let Some(w) = &report.period_warning {
                    eprintln!("\nWarning: {w}");
                }
                eprintln!(
                    "\nThese are counts of observable public activity, not measurements of \
                     productivity. Run with --format markdown for full methodology."
                );
            }
            Ok(())
        }

        Command::Sources { command } => match command {
            SourcesCommand::List { detail } => {
                let http = roi_sources::HttpClient::new(&config.user_agent)?;
                let caps = vec![
                    roi_sources::github::GitHubAdapter::new(
                        roi_sources::HttpClient::new(&config.user_agent)?,
                        "",
                    )
                    .capabilities(),
                    roi_sources::crates_io::CratesIoAdapter::new(http).capabilities(),
                    roi_sources::npm::NpmAdapter::new(roi_sources::HttpClient::new(
                        &config.user_agent,
                    )?)
                    .capabilities(),
                    roi_sources::pypi::PyPiAdapter::new(roi_sources::HttpClient::new(
                        &config.user_agent,
                    )?)
                    .capabilities(),
                    roi_sources::rubygems::RubyGemsAdapter::new(roi_sources::HttpClient::new(
                        &config.user_agent,
                    )?)
                    .capabilities(),
                ];

                for c in caps {
                    let enabled = if config.enables(c.platform.slug()) {
                        "enabled"
                    } else {
                        "disabled"
                    };
                    println!("{} ({enabled})", c.platform.slug());
                    println!("  auth: {:?}", c.auth);
                    println!("  history: {:?}", c.historical);
                    println!("  rate limit: {}", c.rate_limit);
                    if detail {
                        println!("  pagination: {}", c.pagination);
                        println!("  event kinds: {}", c.event_kinds.len());
                        println!("  completeness:");
                        for n in &c.completeness_notes {
                            println!("    - {n}");
                        }
                        println!("  attribution:");
                        for n in &c.attribution_notes {
                            println!("    - {n}");
                        }
                    }
                    println!();
                }
                Ok(())
            }
            SourcesCommand::Status { login } => {
                let store = Store::open(&config.database)?;
                let developer_id = format!("github:{login}");
                let mut any = false;
                for year in [
                    config.default_baseline - 1,
                    config.default_baseline,
                    config.default_comparison,
                ] {
                    let period = Period::calendar_year(year);
                    let rows = store.coverage_summary(&developer_id, period)?;
                    if rows.is_empty() {
                        continue;
                    }
                    any = true;
                    println!("{}", period.label());
                    for (platform, coverage) in rows {
                        println!(
                            "  {:<12} {:<24} {}",
                            platform.slug(),
                            coverage.label(),
                            coverage.detail().unwrap_or("")
                        );
                    }
                    println!();
                }
                if !any {
                    println!("No collection recorded for {login}. Run: roi collect {login}");
                }
                Ok(())
            }
        },

        Command::Identity { command } => match command {
            IdentityCommand::Inspect { login } => {
                println!("Configured identity mappings for {login}:\n");
                let by_platform = config.identity.by_platform();
                if by_platform.is_empty() {
                    println!("  (none configured)");
                } else {
                    for (platform, accounts) in by_platform {
                        println!("  {platform}: {}", accounts.join(", "));
                    }
                }
                if !config.identity.also_mine.is_empty() {
                    println!("\n  Additional owned repositories:");
                    for r in &config.identity.also_mine {
                        println!("    {r}");
                    }
                }
                if !config.identity.not_mine.is_empty() {
                    println!("\n  Disclaimed packages:");
                    for p in &config.identity.not_mine {
                        println!("    {p}");
                    }
                }
                println!(
                    "\nAn account is only counted toward headline metrics when the evidence \
                     reaches 'strongly supported' or better. Add an entry to [identity] in \
                     {} to confirm one manually.",
                    cli.config.display()
                );
                Ok(())
            }
        },

        Command::Serve { bind, workers } => {
            let mut web_config = roi_web::state::WebConfig {
                default_baseline: config.default_baseline,
                default_comparison: config.default_comparison,
                ..Default::default()
            };
            if let Some(b) = bind {
                web_config.bind = b;
            }

            let store = Store::open(&config.database)?;
            // A missing token is not fatal: existing reports stay
            // readable and the site explains that collection is off.
            let token = github_token().ok();
            if token.is_none() {
                eprintln!(
                    "warning: no GitHub token set, so collection is disabled. \
                     Existing reports remain available."
                );
            }

            let state = roi_web::AppState::new(web_config, config.database.clone(), store, token);
            roi_web::worker::spawn(state.clone(), workers);
            roi_web::serve(state).await?;
            Ok(())
        }

        Command::Jobs { command } => {
            let store = Store::open(&config.database)?;
            let queue = roi_jobs::Queue::new(store.connection());
            match command {
                JobsCommand::List => {
                    println!("queue depth: {}", queue.queue_depth()?);
                    for (state, count) in queue.counts_by_state()? {
                        println!("  {state:<12} {count}");
                    }
                    Ok(())
                }
                JobsCommand::Retry { id } => {
                    let Some(job) = queue.get(&id)? else {
                        bail!("no such job: {id}");
                    };
                    if !job.state.is_terminal() {
                        bail!("job {id} is still {:?}; nothing to retry", job.state);
                    }
                    // Requeue under a fresh id, since the original's
                    // attempts are spent.
                    let new_id = format!("{id}-retry");
                    queue.enqueue(&new_id, &job.requested_login, job.kind, job.canonical_id)?;
                    println!("requeued as {new_id}");
                    Ok(())
                }
                JobsCommand::Exclude {
                    login,
                    reason,
                    withdraw_snapshots,
                } => {
                    queue.exclude("github", &login, None, &reason, withdraw_snapshots)?;
                    println!(
                        "excluded {login}. Future searches cannot reintroduce it, and any \
                         in-flight collection has been cancelled."
                    );
                    if withdraw_snapshots {
                        println!("published research snapshots including it will be withdrawn.");
                    }
                    Ok(())
                }
            }
        }

        Command::Research { command } => match command {
            ResearchCommand::Summary => {
                let store = Store::open(&config.database)?;
                let (analyzed, comparable) =
                    roi_web::state::dataset_counts(&store).unwrap_or((0, 0));
                println!("Accounts analyzed:            {analyzed}");
                println!("With comparable history:      {comparable}");
                println!(
                    "Publication threshold:        {}",
                    roi_research::MIN_POPULATION
                );
                if (comparable as usize) < roi_research::MIN_POPULATION {
                    println!(
                        "\nToo few accounts to publish an aggregate figure. A median over a \
                         handful of people describes those people, not a population."
                    );
                }
                Ok(())
            }
        },

        Command::Metrics { command } => match command {
            MetricsCommand::List => {
                let mut current = None;
                for m in catalog() {
                    if current != Some(m.dimension) {
                        println!("\n{}", m.dimension.title().to_uppercase());
                        current = Some(m.dimension);
                    }
                    let status = if m.implemented {
                        ""
                    } else {
                        "  (not implemented)"
                    };
                    println!("  {:<36} {}{status}", m.id, m.title);
                }
                println!();
                Ok(())
            }
            MetricsCommand::Explain { id } => {
                let Some(m) = catalog::find(&id) else {
                    bail!("unknown metric '{id}'. Run 'roi metrics list' to see all metric ids.");
                };
                println!("{}\n", m.title);
                println!("id:         {}", m.id);
                println!("dimension:  {}", m.dimension.title());
                println!("direction:  {:?}", m.direction);
                println!("implemented: {}", m.implemented);
                println!("\nDefinition\n  {}", m.definition);
                println!("\nProvenance\n  {}", m.provenance);
                println!("\nLimitations\n  {}", m.limitations);
                println!("\nDimension caveat\n  {}", m.dimension.caveat());
                Ok(())
            }
        },
    }
}

/// Read the GitHub token from the environment.
///
/// Never accepted as a command-line argument, because arguments are
/// visible in the process list and shell history.
fn github_token() -> Result<String> {
    for var in ["ROI_GITHUB_TOKEN", "GITHUB_TOKEN", "GH_TOKEN"] {
        if let Ok(v) = std::env::var(var)
            && !v.trim().is_empty()
        {
            return Ok(v);
        }
    }
    bail!(
        "no GitHub token found. Set ROI_GITHUB_TOKEN (or GITHUB_TOKEN). \
         GitHub allows only 60 unauthenticated requests per hour, which is not enough to \
         collect a year of activity.\n\nWith the GitHub CLI installed:\n  \
         export ROI_GITHUB_TOKEN=$(gh auth token)"
    )
}

/// Periods to collect.
///
/// Must match the windows the report asks about. Commit counts are
/// apportioned across a period's active days from one period total, so
/// summing part of an apportioned series is not the same as asking
/// GitHub about that shorter window.
fn resolve_collection_periods(config: &Config, years: &[i32]) -> Vec<Period> {
    let now = Utc::now();
    let years: Vec<i32> = if years.is_empty() {
        vec![
            config.default_baseline - 1,
            config.default_baseline,
            config.default_comparison,
        ]
    } else {
        years.to_vec()
    };

    // When the comparison year is still running the report compares
    // year-to-date windows, so every collected period uses the same
    // alignment. Mixing a full calendar year with a year-to-date report
    // window means the report slices an apportioned series, which does
    // not reproduce the provider's figure for that slice.
    let ytd = years.iter().any(|y| *y >= now.year());

    years
        .into_iter()
        .map(|y| {
            if ytd {
                Period::year_to_date(y, now)
            } else {
                Period::calendar_year(y)
            }
        })
        .collect()
}

/// Resolve the comparison pair.
///
/// Year-to-date alignment is applied automatically when the comparison year
/// is still running, because comparing a partial year against a full one
/// would misstate every metric.
fn resolve_period_pair(
    config: &Config,
    baseline: Option<i32>,
    comparison: Option<i32>,
    force_ytd: bool,
) -> PeriodPair {
    let now = Utc::now();
    let b = baseline.unwrap_or(config.default_baseline);
    let c = comparison.unwrap_or(config.default_comparison);

    if force_ytd || c >= now.year() {
        PeriodPair::year_to_date(b, c, now)
    } else {
        PeriodPair::calendar_years(b, c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_incomplete_comparison_year_forces_year_to_date_alignment() {
        let config = Config::default();
        let pair = resolve_period_pair(&config, Some(2025), Some(Utc::now().year()), false);
        assert_eq!(
            pair.alignment(),
            roi_core::period::PeriodAlignment::YearToDate,
            "a running year must not be compared against a full one"
        );
        assert!(pair.mismatch_warning().is_none());
    }

    #[test]
    fn two_past_years_compare_as_full_calendar_years() {
        let config = Config::default();
        let pair = resolve_period_pair(&config, Some(2023), Some(2024), false);
        assert_eq!(
            pair.alignment(),
            roi_core::period::PeriodAlignment::FullCalendar
        );
    }

    #[test]
    fn ytd_can_be_forced_for_past_years() {
        let config = Config::default();
        let pair = resolve_period_pair(&config, Some(2023), Some(2024), true);
        assert_eq!(
            pair.alignment(),
            roi_core::period::PeriodAlignment::YearToDate
        );
    }

    #[test]
    fn collection_defaults_include_a_historical_baseline() {
        let config = Config::default();
        let periods = resolve_collection_periods(&config, &[]);
        assert_eq!(periods.len(), 3, "baseline-1, baseline, comparison");
        assert_eq!(periods[0].start.year(), config.default_baseline - 1);
    }

    #[test]
    fn collected_periods_match_the_reported_pair() {
        // The failure this prevents: collecting a full calendar year
        // while reporting a year-to-date window makes the report sum
        // part of an apportioned series, which under-reported one
        // account's baseline by 7%.
        let config = Config::default();
        let collected = resolve_collection_periods(&config, &[]);
        let reported = resolve_period_pair(&config, None, None, false);

        assert!(
            collected.contains(&reported.baseline),
            "the baseline window must be collected exactly as reported"
        );
        assert!(
            collected.contains(&reported.comparison),
            "the comparison window must be collected exactly as reported"
        );
    }

    #[test]
    fn a_running_year_is_collected_only_to_date() {
        let config = Config::default();
        let this_year = Utc::now().year();
        let periods = resolve_collection_periods(&config, &[this_year]);
        assert!(
            periods[0].end <= Utc::now(),
            "a partial year must not be stored as complete"
        );
    }

    #[test]
    fn explicit_years_override_the_defaults() {
        let config = Config::default();
        let periods = resolve_collection_periods(&config, &[2019, 2020]);
        assert_eq!(periods.len(), 2);
        assert_eq!(periods[0].start.year(), 2019);
    }
}

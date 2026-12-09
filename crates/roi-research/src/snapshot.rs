//! Versioned research snapshots.
//!
//! The dataset grows as more accounts are analyzed, so a published
//! finding must stay citable. A snapshot records its cutoff, population
//! and methodology version, and is never silently recomputed.

use chrono::{DateTime, Utc};
use roi_core::{METHODOLOGY_VERSION, Period};
use serde::{Deserialize, Serialize};

use crate::aggregate::MetricAggregate;

/// An immutable aggregate result set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResearchSnapshot {
    pub id: String,
    /// Observations after this instant are not included, which is what
    /// makes the snapshot reproducible.
    pub cutoff_at: DateTime<Utc>,
    pub baseline: Period,
    pub comparison: Period,
    pub methodology_version: u32,
    /// Accounts analyzed in total, which is not the same as any one
    /// metric's population.
    pub accounts_analyzed: usize,
    /// Accounts with enough comparable history for at least one metric.
    pub accounts_comparable: usize,
    /// Accounts whose owner has verified ownership.
    pub owners_verified: usize,
    /// Accounts whose owner opted into research participation.
    pub research_participants: usize,
    /// Participants who reported their AI usage. Everyone else is
    /// unknown, which is not the same as "no AI".
    pub ai_usage_known: usize,
    pub metrics: Vec<MetricAggregate>,
    pub limitations: Vec<String>,
    pub published_at: Option<DateTime<Utc>>,
    pub withdrawn_at: Option<DateTime<Utc>>,
}

impl ResearchSnapshot {
    pub fn metric(&self, id: &str) -> Option<&MetricAggregate> {
        self.metrics.iter().find(|m| m.metric_id == id)
    }

    /// Whether this snapshot may be shown publicly.
    pub fn is_citable(&self) -> bool {
        self.published_at.is_some() && self.withdrawn_at.is_none()
    }

    /// Metrics with a large enough population to publish.
    pub fn publishable_metrics(&self) -> impl Iterator<Item = &MetricAggregate> {
        self.metrics.iter().filter(|m| m.is_publishable())
    }

    pub fn to_json(&self) -> std::result::Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// CSV of aggregate results, for the public export.
    ///
    /// Aggregate only. Individual-level rows are not exported, because
    /// they would be trivially reidentifiable.
    pub fn to_csv(&self) -> String {
        let mut out = String::from(
            "metric_id,population,with_ratio,zero_baseline,ineligible,missing_rate,\
             median_ratio,p25_ratio,p75_ratio,mean_ratio,median_baseline,\
             share_above_2x,share_above_10x\n",
        );
        for m in &self.metrics {
            if !m.is_publishable() {
                continue;
            }
            let d = m.ratio_distribution.as_ref();
            let b = m.baseline_distribution.as_ref();
            let share = |t: f64| {
                m.thresholds
                    .iter()
                    .find(|x| x.threshold == t)
                    .map(|x| format!("{:.4}", x.share))
                    .unwrap_or_default()
            };
            out.push_str(&format!(
                "{},{},{},{},{},{:.4},{},{},{},{},{},{},{}\n",
                m.metric_id,
                m.population,
                m.with_ratio,
                m.zero_baseline,
                m.ineligible,
                m.missing_rate,
                d.map(|d| format!("{:.4}", d.median)).unwrap_or_default(),
                d.map(|d| format!("{:.4}", d.p25)).unwrap_or_default(),
                d.map(|d| format!("{:.4}", d.p75)).unwrap_or_default(),
                d.map(|d| format!("{:.4}", d.mean)).unwrap_or_default(),
                b.map(|b| format!("{:.4}", b.median)).unwrap_or_default(),
                share(2.0),
                share(10.0),
            ));
        }
        out
    }
}

/// Limitations that apply to every aggregate result, not just individual
/// reports. Selection bias is the dominant one and is stated first.
pub fn standing_limitations() -> Vec<String> {
    vec![
        "This population is not a random sample of software developers. It consists of \
         accounts submitted to a website about AI and developer productivity, so developers \
         curious about that question are over-represented, as are accounts someone found \
         interesting enough to look up."
            .into(),
        "Searching for an account does not mean its owner volunteered, endorsed this \
         research, or disclosed anything about their AI usage."
            .into(),
        "AI usage is unknown for most accounts. Unknown is not the same as no AI usage, and \
         the two are never combined."
            .into(),
        "Aggregate changes are not evidence that AI caused them. The population lived through \
         many simultaneous changes, and this data sees none of them."
            .into(),
        "Medians and distributions are reported rather than means of individual multipliers, \
         because a single developer going from one release to a hundred would dominate an \
         average."
            .into(),
        "Accounts with a zero baseline have no multiplier and are reported as a separate \
         population rather than assigned a value."
            .into(),
        "Each metric has its own population. An account may have enough commit history to \
         compare while having no package attribution at all, so sample sizes differ per \
         metric and are reported per metric."
            .into(),
    ]
}

/// Builds a snapshot.
pub struct SnapshotBuilder {
    id: String,
    cutoff_at: DateTime<Utc>,
    baseline: Period,
    comparison: Period,
    accounts_analyzed: usize,
    accounts_comparable: usize,
    owners_verified: usize,
    research_participants: usize,
    ai_usage_known: usize,
    metrics: Vec<MetricAggregate>,
    extra_limitations: Vec<String>,
}

impl SnapshotBuilder {
    pub fn new(id: impl Into<String>, baseline: Period, comparison: Period) -> Self {
        Self {
            id: id.into(),
            cutoff_at: Utc::now(),
            baseline,
            comparison,
            accounts_analyzed: 0,
            accounts_comparable: 0,
            owners_verified: 0,
            research_participants: 0,
            ai_usage_known: 0,
            metrics: Vec::new(),
            extra_limitations: Vec::new(),
        }
    }

    pub fn cutoff(mut self, at: DateTime<Utc>) -> Self {
        self.cutoff_at = at;
        self
    }

    /// Set the population counts.
    ///
    /// These are distinct populations and must not be conflated: an
    /// analyzed account is not a verified owner, and a verified owner is
    /// not a research participant.
    pub fn populations(
        mut self,
        analyzed: usize,
        comparable: usize,
        verified: usize,
        participants: usize,
        ai_known: usize,
    ) -> Self {
        self.accounts_analyzed = analyzed;
        self.accounts_comparable = comparable;
        self.owners_verified = verified;
        self.research_participants = participants;
        self.ai_usage_known = ai_known;
        self
    }

    pub fn metric(mut self, aggregate: MetricAggregate) -> Self {
        self.metrics.push(aggregate);
        self
    }

    pub fn limitation(mut self, text: impl Into<String>) -> Self {
        self.extra_limitations.push(text.into());
        self
    }

    pub fn build(self) -> ResearchSnapshot {
        let mut limitations = standing_limitations();
        limitations.extend(self.extra_limitations);

        // Disclose a thin dataset in the limitations rather than letting a
        // reader assume the numbers are robust.
        if self.accounts_comparable < crate::MIN_POPULATION * 4 {
            limitations.insert(
                0,
                format!(
                    "This snapshot covers only {} accounts with comparable history. The study \
                     is still collecting observations, and these figures should be read as \
                     preliminary.",
                    self.accounts_comparable
                ),
            );
        }

        ResearchSnapshot {
            id: self.id,
            cutoff_at: self.cutoff_at,
            baseline: self.baseline,
            comparison: self.comparison,
            methodology_version: METHODOLOGY_VERSION,
            accounts_analyzed: self.accounts_analyzed,
            accounts_comparable: self.accounts_comparable,
            owners_verified: self.owners_verified,
            research_participants: self.research_participants,
            ai_usage_known: self.ai_usage_known,
            metrics: self.metrics,
            limitations,
            published_at: None,
            withdrawn_at: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aggregate::{DEFAULT_THRESHOLDS, aggregate_metric};
    use crate::eligibility::Eligibility;

    fn snapshot_with(n: usize) -> ResearchSnapshot {
        let results: Vec<_> = (0..n)
            .map(|i| Eligibility::Eligible {
                baseline: 10.0,
                comparison: 20.0 + i as f64,
            })
            .collect();
        SnapshotBuilder::new(
            "snap-1",
            Period::calendar_year(2025),
            Period::calendar_year(2026),
        )
        .populations(n, n, 0, 0, 0)
        .metric(aggregate_metric(
            "commits_authored",
            &results,
            &DEFAULT_THRESHOLDS,
        ))
        .build()
    }

    #[test]
    fn a_snapshot_records_its_methodology_and_cutoff() {
        let s = snapshot_with(10);
        assert_eq!(s.methodology_version, METHODOLOGY_VERSION);
        assert!(s.cutoff_at <= Utc::now());
    }

    #[test]
    fn an_unpublished_snapshot_is_not_citable() {
        let s = snapshot_with(30);
        assert!(!s.is_citable());
    }

    #[test]
    fn a_withdrawn_snapshot_stops_being_citable() {
        let mut s = snapshot_with(30);
        s.published_at = Some(Utc::now());
        assert!(s.is_citable());

        // A removal request or a methodological error must be able to
        // retract a published finding.
        s.withdrawn_at = Some(Utc::now());
        assert!(!s.is_citable());
    }

    #[test]
    fn a_thin_dataset_is_disclosed_first() {
        let s = snapshot_with(6);
        assert!(
            s.limitations[0].contains("still collecting"),
            "a small population must be the first thing a reader sees"
        );
        assert!(s.limitations[0].contains('6'));
    }

    #[test]
    fn a_large_dataset_does_not_carry_the_preliminary_warning() {
        let s = snapshot_with(100);
        assert!(!s.limitations[0].contains("still collecting"));
    }

    #[test]
    fn selection_bias_is_always_the_first_standing_limitation() {
        let s = snapshot_with(100);
        assert!(s.limitations[0].contains("not a random sample"));
    }

    #[test]
    fn unknown_ai_usage_is_never_equated_with_no_ai_usage() {
        let s = snapshot_with(100);
        let text = s.limitations.join(" ");
        assert!(text.contains("Unknown is not the same as no AI usage"));
    }

    #[test]
    fn populations_are_tracked_separately() {
        let s = SnapshotBuilder::new(
            "s",
            Period::calendar_year(2025),
            Period::calendar_year(2026),
        )
        .populations(1000, 800, 50, 30, 25)
        .build();

        // Analyzed is not verified is not participating.
        assert_eq!(s.accounts_analyzed, 1000);
        assert_eq!(s.accounts_comparable, 800);
        assert_eq!(s.owners_verified, 50);
        assert_eq!(s.research_participants, 30);
        assert_eq!(s.ai_usage_known, 25);
    }

    #[test]
    fn snapshots_round_trip_through_json() {
        let s = snapshot_with(20);
        let back: ResearchSnapshot = serde_json::from_str(&s.to_json().unwrap()).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn csv_export_omits_metrics_below_the_population_floor() {
        let thin: Vec<_> = (0..2)
            .map(|_| Eligibility::Eligible {
                baseline: 1.0,
                comparison: 2.0,
            })
            .collect();
        let s = SnapshotBuilder::new(
            "s",
            Period::calendar_year(2025),
            Period::calendar_year(2026),
        )
        .populations(2, 2, 0, 0, 0)
        .metric(aggregate_metric("thin_metric", &thin, &DEFAULT_THRESHOLDS))
        .build();

        let csv = s.to_csv();
        assert!(csv.starts_with("metric_id,"));
        assert!(
            !csv.contains("thin_metric"),
            "an under-populated metric must not be exported"
        );
    }

    #[test]
    fn csv_export_includes_sample_sizes_alongside_every_figure() {
        let s = snapshot_with(20);
        let csv = s.to_csv();
        let row = csv
            .lines()
            .find(|l| l.contains("commits_authored"))
            .unwrap();
        // Population and missing rate travel with the median.
        assert!(row.contains(",20,"));
        assert!(csv.contains("population"));
        assert!(csv.contains("missing_rate"));
    }
}

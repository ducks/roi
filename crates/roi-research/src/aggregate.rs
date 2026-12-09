//! Aggregate statistics across a population.
//!
//! Deliberately median-centred. The mean of individual multipliers is
//! the wrong summary for this data: one developer going from one release
//! to a hundred contributes a 100x that swamps everyone else.

use serde::{Deserialize, Serialize};

use crate::MIN_POPULATION;
use crate::eligibility::Eligibility;

/// The shape of a distribution, not just its centre.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Distribution {
    pub count: usize,
    pub median: f64,
    pub p25: f64,
    pub p75: f64,
    pub min: f64,
    pub max: f64,
    /// Reported alongside the median so the gap between them is visible.
    /// A large gap is itself a finding about skew.
    pub mean: f64,
}

impl Distribution {
    /// Build from values. Returns `None` below the publication threshold,
    /// because a "median" of three people is not a population statistic.
    pub fn from_values(mut values: Vec<f64>) -> Option<Self> {
        if values.len() < MIN_POPULATION {
            return None;
        }
        values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

        Some(Self {
            count: values.len(),
            median: percentile(&values, 0.50),
            p25: percentile(&values, 0.25),
            p75: percentile(&values, 0.75),
            min: values[0],
            max: values[values.len() - 1],
            mean: values.iter().sum::<f64>() / values.len() as f64,
        })
    }

    /// Interquartile range, a spread measure robust to outliers.
    pub fn iqr(&self) -> f64 {
        self.p75 - self.p25
    }

    /// Whether the mean is far enough from the median that quoting the
    /// mean alone would mislead.
    pub fn is_skewed(&self) -> bool {
        if self.median == 0.0 {
            return self.mean != 0.0;
        }
        (self.mean / self.median - 1.0).abs() > 0.25
    }
}

/// Linear-interpolated percentile over a sorted slice.
fn percentile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let pos = q * (sorted.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    if lo == hi {
        return sorted[lo];
    }
    let frac = pos - lo as f64;
    sorted[lo] * (1.0 - frac) + sorted[hi] * frac
}

/// Share of the population at or above a multiplier threshold.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThresholdShare {
    pub threshold: f64,
    pub count: usize,
    /// Denominator: accounts that yielded a ratio. Zero-baseline
    /// accounts are excluded here because they have no multiplier, and
    /// are reported in their own count instead.
    pub of_population: usize,
    pub share: f64,
}

/// One metric aggregated across a population.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricAggregate {
    pub metric_id: String,
    /// Accounts counted for this metric, including zero-baseline ones.
    pub population: usize,
    /// Accounts that produced a usable multiplier.
    pub with_ratio: usize,
    /// Accounts whose baseline was a measured zero. These have no
    /// multiplier and are a distinct finding: new activity, not growth.
    pub zero_baseline: usize,
    /// Accounts excluded, by reason.
    pub ineligible: usize,
    /// Share of accounts that could not contribute, for honesty about
    /// how thin a metric's coverage is.
    pub missing_rate: f64,
    /// Distribution of multipliers, absent below the population floor.
    pub ratio_distribution: Option<Distribution>,
    /// Distribution of baseline values, so a reader can see whether
    /// growth is concentrated among already-prolific developers.
    pub baseline_distribution: Option<Distribution>,
    pub thresholds: Vec<ThresholdShare>,
}

impl MetricAggregate {
    /// Whether this aggregate may be published.
    pub fn is_publishable(&self) -> bool {
        self.population >= MIN_POPULATION
    }
}

/// Aggregate one metric over a population's eligibility results.
pub fn aggregate_metric(
    metric_id: &str,
    results: &[Eligibility],
    thresholds: &[f64],
) -> MetricAggregate {
    let counted: Vec<&Eligibility> = results.iter().filter(|e| e.is_counted()).collect();
    let ineligible = results.len() - counted.len();

    let ratios: Vec<f64> = counted.iter().filter_map(|e| e.ratio()).collect();

    let baselines: Vec<f64> = counted
        .iter()
        .filter_map(|e| match e {
            Eligibility::Eligible { baseline, .. } => Some(*baseline),
            Eligibility::ZeroBaseline { .. } => Some(0.0),
            _ => None,
        })
        .collect();

    let zero_baseline = counted
        .iter()
        .filter(|e| matches!(e, Eligibility::ZeroBaseline { .. }))
        .count();

    let threshold_shares = thresholds
        .iter()
        .map(|t| {
            let count = ratios.iter().filter(|r| **r >= *t).count();
            ThresholdShare {
                threshold: *t,
                count,
                of_population: ratios.len(),
                share: if ratios.is_empty() {
                    0.0
                } else {
                    count as f64 / ratios.len() as f64
                },
            }
        })
        .collect();

    MetricAggregate {
        metric_id: metric_id.to_string(),
        population: counted.len(),
        with_ratio: ratios.len(),
        zero_baseline,
        ineligible,
        missing_rate: if results.is_empty() {
            0.0
        } else {
            ineligible as f64 / results.len() as f64
        },
        ratio_distribution: Distribution::from_values(ratios),
        baseline_distribution: Distribution::from_values(baselines),
        thresholds: threshold_shares,
    }
}

/// Thresholds the research page reports by default.
pub const DEFAULT_THRESHOLDS: [f64; 4] = [1.0, 2.0, 5.0, 10.0];

#[cfg(test)]
mod tests {
    use super::*;

    fn eligible(b: f64, c: f64) -> Eligibility {
        Eligibility::Eligible {
            baseline: b,
            comparison: c,
        }
    }

    #[test]
    fn a_population_below_the_floor_is_not_published() {
        let results: Vec<_> = (0..3).map(|i| eligible(10.0, 20.0 + i as f64)).collect();
        let agg = aggregate_metric("commits_authored", &results, &DEFAULT_THRESHOLDS);
        assert!(!agg.is_publishable());
        assert!(
            agg.ratio_distribution.is_none(),
            "a median of three people is not a population statistic"
        );
    }

    #[test]
    fn the_median_resists_an_extreme_outlier() {
        // Five developers around 2x, plus one at 100x.
        let mut results: Vec<_> = (0..5).map(|_| eligible(10.0, 20.0)).collect();
        results.push(eligible(1.0, 100.0));

        let agg = aggregate_metric("unique_logical_releases", &results, &DEFAULT_THRESHOLDS);
        let d = agg.ratio_distribution.unwrap();

        assert_eq!(d.median, 2.0, "the median is unmoved by the outlier");
        assert!(d.mean > 18.0, "the mean is dragged upward");
        assert!(
            d.is_skewed(),
            "the gap between mean and median must be flagged"
        );
    }

    #[test]
    fn zero_baseline_accounts_are_counted_separately_not_dropped() {
        let mut results: Vec<_> = (0..5).map(|_| eligible(10.0, 20.0)).collect();
        results.push(Eligibility::ZeroBaseline { comparison: 12.0 });
        results.push(Eligibility::ZeroBaseline { comparison: 3.0 });

        let agg = aggregate_metric("packages_first_published", &results, &DEFAULT_THRESHOLDS);
        assert_eq!(agg.population, 7, "all seven are in the population");
        assert_eq!(agg.with_ratio, 5, "only five have a multiplier");
        assert_eq!(agg.zero_baseline, 2);
        // The ratio distribution must not include a fabricated multiplier.
        assert_eq!(agg.ratio_distribution.unwrap().count, 5);
    }

    #[test]
    fn ineligible_accounts_raise_the_missing_rate() {
        let mut results: Vec<_> = (0..5).map(|_| eligible(10.0, 20.0)).collect();
        for _ in 0..5 {
            results.push(Eligibility::Ineligible(
                crate::eligibility::IneligibilityReason::MissingData {
                    detail: "pypi unavailable".into(),
                },
            ));
        }
        let agg = aggregate_metric("package_versions_published", &results, &DEFAULT_THRESHOLDS);
        assert_eq!(agg.population, 5);
        assert_eq!(agg.ineligible, 5);
        assert_eq!(agg.missing_rate, 0.5);
    }

    #[test]
    fn threshold_shares_use_the_ratio_population_as_denominator() {
        // Four at 2x, one at 10x, plus two zero-baseline accounts.
        let mut results: Vec<_> = (0..4).map(|_| eligible(10.0, 20.0)).collect();
        results.push(eligible(10.0, 100.0));
        results.push(Eligibility::ZeroBaseline { comparison: 50.0 });
        results.push(Eligibility::ZeroBaseline { comparison: 50.0 });

        let agg = aggregate_metric("m", &results, &DEFAULT_THRESHOLDS);
        let ten_x = agg.thresholds.iter().find(|t| t.threshold == 10.0).unwrap();

        assert_eq!(ten_x.count, 1);
        assert_eq!(
            ten_x.of_population, 5,
            "zero-baseline accounts have no multiplier and are not in the denominator"
        );
        assert!((ten_x.share - 0.2).abs() < 1e-9);
    }

    #[test]
    fn the_threshold_at_one_separates_growth_from_decline() {
        let mut results: Vec<_> = (0..3).map(|_| eligible(10.0, 20.0)).collect();
        results.extend((0..3).map(|_| eligible(10.0, 5.0)));

        let agg = aggregate_metric("m", &results, &DEFAULT_THRESHOLDS);
        let grew = agg.thresholds.iter().find(|t| t.threshold == 1.0).unwrap();
        assert_eq!(grew.count, 3, "half the population declined");
        assert!((grew.share - 0.5).abs() < 1e-9);
    }

    #[test]
    fn percentiles_interpolate_between_values() {
        let vs = vec![1.0, 2.0, 3.0, 4.0, 5.0];
        assert_eq!(percentile(&vs, 0.0), 1.0);
        assert_eq!(percentile(&vs, 0.5), 3.0);
        assert_eq!(percentile(&vs, 1.0), 5.0);
        assert_eq!(percentile(&vs, 0.25), 2.0);
    }

    #[test]
    fn the_baseline_distribution_shows_who_was_already_prolific() {
        // The question of whether growth concentrates among the already
        // active needs baseline levels, not just ratios.
        let results: Vec<_> = vec![
            eligible(1.0, 2.0),
            eligible(5.0, 10.0),
            eligible(10.0, 20.0),
            eligible(100.0, 200.0),
            eligible(1000.0, 2000.0),
        ];
        let agg = aggregate_metric("commits_authored", &results, &DEFAULT_THRESHOLDS);
        let b = agg.baseline_distribution.unwrap();
        assert_eq!(b.median, 10.0);
        assert_eq!(b.max, 1000.0);
        // Every ratio is 2x despite wildly different baselines.
        assert_eq!(agg.ratio_distribution.unwrap().median, 2.0);
    }

    #[test]
    fn an_unskewed_distribution_is_not_flagged() {
        let results: Vec<_> = (0..6).map(|_| eligible(10.0, 20.0)).collect();
        let d = aggregate_metric("m", &results, &DEFAULT_THRESHOLDS)
            .ratio_distribution
            .unwrap();
        assert!(!d.is_skewed());
        assert_eq!(d.iqr(), 0.0);
    }

    #[test]
    fn an_empty_population_does_not_panic() {
        let agg = aggregate_metric("m", &[], &DEFAULT_THRESHOLDS);
        assert_eq!(agg.population, 0);
        assert_eq!(agg.missing_rate, 0.0);
        assert!(agg.ratio_distribution.is_none());
        assert!(!agg.is_publishable());
    }
}

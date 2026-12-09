//! Per-metric population eligibility.

use serde::{Deserialize, Serialize};

/// Why an account does not contribute to a metric's aggregate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum IneligibilityReason {
    /// The source could not be collected for one or both periods, so
    /// there is nothing to compare. Distinct from a measured zero.
    MissingData { detail: String },
    /// The metric is not supported for this account's sources.
    Unsupported { detail: String },
    /// Data exists but could not be attributed confidently.
    UnresolvedAttribution { detail: String },
    /// The account did not exist for the whole baseline period, so a
    /// year-over-year comparison would measure account age.
    AccountTooNew { created: String },
    /// The owner requested removal.
    Excluded,
}

/// Whether an account contributes to one metric's aggregate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Eligibility {
    /// Contributes a comparable pair of values.
    Eligible { baseline: f64, comparison: f64 },
    /// Contributes to the zero-baseline population, which has no
    /// multiplier and is reported separately.
    ZeroBaseline { comparison: f64 },
    /// Does not contribute.
    Ineligible(IneligibilityReason),
}

impl Eligibility {
    /// Whether this account contributes a usable multiplier.
    pub fn yields_a_ratio(&self) -> bool {
        matches!(self, Eligibility::Eligible { baseline, .. } if *baseline > 0.0)
    }

    /// The multiplier, where one exists.
    pub fn ratio(&self) -> Option<f64> {
        match self {
            Eligibility::Eligible {
                baseline,
                comparison,
            } if *baseline > 0.0 => Some(comparison / baseline),
            _ => None,
        }
    }

    /// Whether this account is counted in the metric's population at all,
    /// including the zero-baseline group.
    pub fn is_counted(&self) -> bool {
        !matches!(self, Eligibility::Ineligible(_))
    }
}

/// Decide eligibility from a metric row's two period values.
///
/// Takes coverage into account rather than only the numbers, because a
/// zero from a failed fetch and a measured zero mean opposite things.
pub fn evaluate(
    baseline: Option<f64>,
    baseline_comparable: bool,
    comparison: Option<f64>,
    comparison_comparable: bool,
    detail: &str,
) -> Eligibility {
    if !baseline_comparable || !comparison_comparable {
        return Eligibility::Ineligible(IneligibilityReason::MissingData {
            detail: detail.to_string(),
        });
    }

    let (Some(b), Some(c)) = (baseline, comparison) else {
        return Eligibility::Ineligible(IneligibilityReason::MissingData {
            detail: detail.to_string(),
        });
    };

    if b == 0.0 {
        // No multiplier exists. This account joins the zero-baseline
        // population instead of being dropped or given a made-up ratio.
        return Eligibility::ZeroBaseline { comparison: c };
    }

    Eligibility::Eligible {
        baseline: b,
        comparison: c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_comparable_pair_is_eligible_with_a_ratio() {
        let e = evaluate(Some(100.0), true, Some(250.0), true, "");
        assert!(e.yields_a_ratio());
        assert_eq!(e.ratio(), Some(2.5));
        assert!(e.is_counted());
    }

    #[test]
    fn a_zero_baseline_is_a_separate_population_not_an_exclusion() {
        let e = evaluate(Some(0.0), true, Some(12.0), true, "");
        assert_eq!(e, Eligibility::ZeroBaseline { comparison: 12.0 });
        assert!(
            e.is_counted(),
            "zero-baseline accounts must still be counted"
        );
        assert!(
            !e.yields_a_ratio(),
            "and must never contribute a multiplier"
        );
        assert_eq!(e.ratio(), None);
    }

    #[test]
    fn missing_data_is_ineligible_rather_than_a_zero() {
        let e = evaluate(None, false, Some(12.0), true, "pypi unavailable");
        assert!(!e.is_counted());
        assert!(matches!(
            e,
            Eligibility::Ineligible(IneligibilityReason::MissingData { .. })
        ));
    }

    #[test]
    fn a_present_number_with_bad_coverage_is_still_ineligible() {
        // A count derived from a failed collection is not a measurement.
        let e = evaluate(Some(5.0), false, Some(12.0), true, "partial fetch");
        assert!(!e.is_counted());
    }

    #[test]
    fn both_periods_zero_is_counted_as_a_zero_baseline() {
        let e = evaluate(Some(0.0), true, Some(0.0), true, "");
        assert_eq!(e, Eligibility::ZeroBaseline { comparison: 0.0 });
        assert!(e.is_counted());
    }

    #[test]
    fn a_decline_is_eligible_and_yields_a_fractional_ratio() {
        let e = evaluate(Some(100.0), true, Some(40.0), true, "");
        assert_eq!(e.ratio(), Some(0.4));
    }
}

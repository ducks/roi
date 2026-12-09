//! Separating absence of evidence from evidence of absence.

use serde::{Deserialize, Serialize};

/// Why a metric has the value it has.
///
/// The research question makes this distinction load-bearing. A developer
/// who published nothing to npm and a developer whose npm data we failed to
/// fetch both produce the number 0, and reporting them identically would be
/// a lie. Every metric value in a report carries one of these.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Coverage {
    /// The source was queried successfully and the activity genuinely did
    /// not occur. This is a real measurement of zero.
    ObservedZero,

    /// The source was queried successfully and returned data.
    Complete,

    /// Data was returned, but the source is known to have truncated it.
    /// `note` must say what was cut off, e.g. GitHub's 100-repository cap
    /// on `commitContributionsByRepository`.
    Partial { note: String },

    /// The source could not be queried. `reason` carries the failure.
    /// A report containing this must still render; partial results are a
    /// requirement, not a degraded mode.
    Unavailable { reason: String },

    /// The source does not expose this metric at all, for anyone. For
    /// example crates.io does not expose historical per-period downloads.
    Unsupported { reason: String },

    /// Data exists but could not be attributed to this developer with
    /// enough confidence to count. Distinct from zero: the activity may
    /// have happened.
    UnresolvedAttribution { note: String },
}

impl Coverage {
    /// Whether a numeric value accompanying this coverage may be used in
    /// arithmetic, such as computing a year-over-year change.
    ///
    /// `ObservedZero` is comparable because zero is a real quantity.
    /// `Partial` is comparable but any derived figure inherits the caveat.
    pub fn is_comparable(&self) -> bool {
        matches!(
            self,
            Coverage::Complete | Coverage::ObservedZero | Coverage::Partial { .. }
        )
    }

    /// Whether this coverage state should visibly caveat a number shown to
    /// a reader.
    pub fn needs_caveat(&self) -> bool {
        !matches!(self, Coverage::Complete | Coverage::ObservedZero)
    }

    /// Short label for report tables.
    pub fn label(&self) -> &'static str {
        match self {
            Coverage::ObservedZero => "observed zero",
            Coverage::Complete => "complete",
            Coverage::Partial { .. } => "partial",
            Coverage::Unavailable { .. } => "unavailable",
            Coverage::Unsupported { .. } => "unsupported",
            Coverage::UnresolvedAttribution { .. } => "unresolved attribution",
        }
    }

    /// The explanatory text, if this state carries one.
    pub fn detail(&self) -> Option<&str> {
        match self {
            Coverage::Partial { note } | Coverage::UnresolvedAttribution { note } => {
                Some(note.as_str())
            }
            Coverage::Unavailable { reason } | Coverage::Unsupported { reason } => {
                Some(reason.as_str())
            }
            _ => None,
        }
    }

    /// Combine coverage from several sources feeding one metric. The result
    /// is the most pessimistic input, so a metric is never presented as
    /// more complete than its weakest contributing source.
    pub fn merge(states: impl IntoIterator<Item = Coverage>) -> Coverage {
        let mut worst: Option<Coverage> = None;
        for s in states {
            let replace = match (&worst, &s) {
                (None, _) => true,
                (Some(w), c) => c.severity() > w.severity(),
            };
            if replace {
                worst = Some(s);
            }
        }
        worst.unwrap_or(Coverage::Complete)
    }

    fn severity(&self) -> u8 {
        match self {
            Coverage::Complete => 0,
            Coverage::ObservedZero => 1,
            Coverage::Partial { .. } => 2,
            Coverage::UnresolvedAttribution { .. } => 3,
            Coverage::Unsupported { .. } => 4,
            Coverage::Unavailable { .. } => 5,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observed_zero_is_comparable_but_unavailable_is_not() {
        assert!(Coverage::ObservedZero.is_comparable());
        assert!(
            !Coverage::Unavailable {
                reason: "timeout".into()
            }
            .is_comparable()
        );
    }

    #[test]
    fn zero_needs_no_caveat_but_partial_does() {
        assert!(!Coverage::ObservedZero.needs_caveat());
        assert!(
            Coverage::Partial {
                note: "capped".into()
            }
            .needs_caveat()
        );
    }

    #[test]
    fn merge_takes_the_most_pessimistic_state() {
        let merged = Coverage::merge([
            Coverage::Complete,
            Coverage::Partial {
                note: "capped at 100".into(),
            },
            Coverage::Complete,
        ]);
        assert!(matches!(merged, Coverage::Partial { .. }));

        let merged = Coverage::merge([
            Coverage::Partial {
                note: "capped".into(),
            },
            Coverage::Unavailable {
                reason: "503".into(),
            },
        ]);
        assert!(matches!(merged, Coverage::Unavailable { .. }));
    }

    #[test]
    fn merge_of_nothing_is_complete_not_a_panic() {
        assert_eq!(Coverage::merge([]), Coverage::Complete);
    }
}

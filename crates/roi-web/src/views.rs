//! View models.
//!
//! Templates receive prepared, already-formatted data. Keeping
//! formatting here rather than in templates means the presentation
//! rules, especially the ones about not asserting a judgement through
//! colour, are testable.

use askama::Template;
use roi_analysis::Report;
use roi_core::Coverage;
use roi_core::period::PeriodAlignment;
use roi_metrics::Direction;
use roi_report::format_value;

/// Validate a forge username.
///
/// GitHub logins are alphanumeric with single internal hyphens, up to 39
/// characters. Validating before use keeps an arbitrary string out of API
/// paths and out of rendered output.
pub fn valid_login(s: &str) -> bool {
    let len = s.chars().count();
    if len == 0 || len > 39 {
        return false;
    }
    if s.starts_with('-') || s.ends_with('-') {
        return false;
    }
    if s.contains("--") {
        return false;
    }
    s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// A CSS class for a coverage state. Used to dim uncertain figures
/// without implying a value judgement about the number itself.
pub fn coverage_css(c: &Coverage) -> &'static str {
    match c {
        Coverage::Complete => "complete",
        Coverage::ObservedZero => "zero",
        Coverage::Partial { .. } => "partial",
        Coverage::Unavailable { .. } => "unavailable",
        Coverage::Unsupported { .. } => "unsupported",
        Coverage::UnresolvedAttribution { .. } => "unresolved",
    }
}

/// A CSS class for a rendered change.
///
/// Deliberately does not encode direction. Colouring every increase green
/// would assert that more is better, which is exactly the claim ROI
/// declines to make. Only "no comparable data" is visually distinguished.
pub fn change_css(change: &str) -> &'static str {
    if change == "n/a" {
        "na"
    } else if change.starts_with("new") {
        "new"
    } else {
        "plain"
    }
}

#[derive(Debug, Clone)]
pub struct StageView {
    pub stage: String,
    pub state: String,
    pub css_state: String,
    pub icon: String,
    pub detail: Option<String>,
}

impl StageView {
    pub fn new(stage: String, state: String, detail: Option<String>) -> Self {
        let (css, icon) = match state.as_str() {
            "done" => ("done", "✓"),
            "running" => ("running", "◆"),
            "failed" => ("failed", "✕"),
            "skipped" => ("pending", "–"),
            _ => ("pending", "·"),
        };
        Self {
            stage,
            state,
            css_state: css.to_string(),
            icon: icon.to_string(),
            detail,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MetricView {
    pub id: String,
    pub title: String,
    pub baseline: String,
    pub comparison: String,
    pub change: String,
    pub change_css: String,
    pub higher_is_worse: bool,
    /// Bar widths, scaled against the larger of the two values so the
    /// pair is comparable at a glance.
    pub baseline_pct: u32,
    pub comparison_pct: u32,
}

#[derive(Debug, Clone)]
pub struct SectionView {
    pub slug: String,
    pub title: String,
    pub caveat: String,
    pub metrics: Vec<MetricView>,
}

#[derive(Debug, Clone)]
pub struct CoverageView {
    pub platform: String,
    pub baseline: String,
    pub baseline_detail: Option<String>,
    pub baseline_css: String,
    pub comparison: String,
    pub comparison_detail: Option<String>,
    pub comparison_css: String,
}

#[derive(Debug, Clone)]
pub struct UncollectedView {
    pub title: String,
    pub reason: String,
}

/// Build the report view from a report.
pub fn report_sections(report: &Report) -> Vec<SectionView> {
    report
        .sections
        .iter()
        .map(|s| {
            let metrics: Vec<MetricView> = s
                .metrics
                .iter()
                // A metric with a measured value but no valid comparison
                // still belongs in its section, rendered as a standalone
                // figure. Dropping it would tell the reader nothing was
                // collected when something was.
                .filter(|m| m.is_comparable() || m.has_standalone_value())
                .map(|m| {
                    let standalone = !m.is_comparable();
                    let b = m.baseline.value.unwrap_or(0.0);
                    let c = m.comparison.value.unwrap_or(0.0);
                    let peak = b.max(c).max(f64::MIN_POSITIVE);
                    MetricView {
                        id: m.id.clone(),
                        title: m.title.clone(),
                        baseline: format_value(&m.baseline),
                        comparison: format_value(&m.comparison),
                        // A standalone figure has no change to report,
                        // and saying "n/a" would imply the measurement
                        // failed rather than that comparison does not
                        // apply.
                        change: if standalone {
                            "snapshot".to_string()
                        } else {
                            m.change.clone()
                        },
                        change_css: if standalone {
                            "na".to_string()
                        } else {
                            change_css(&m.change).to_string()
                        },
                        higher_is_worse: m.direction == Direction::HigherIsWorse,
                        // No bars for a figure that is not a comparison.
                        baseline_pct: if standalone {
                            0
                        } else {
                            ((b / peak) * 100.0).round() as u32
                        },
                        comparison_pct: if standalone {
                            0
                        } else {
                            ((c / peak) * 100.0).round() as u32
                        },
                    }
                })
                .collect();

            SectionView {
                slug: s.slug.clone(),
                title: s.title.clone(),
                caveat: s.caveat.clone(),
                metrics,
            }
        })
        .collect()
}

pub fn report_coverage(report: &Report) -> Vec<CoverageView> {
    report
        .source_coverage
        .iter()
        .map(|c| CoverageView {
            platform: c.platform.clone(),
            baseline: c.baseline.label().to_string(),
            baseline_detail: c.baseline.detail().map(|s| s.to_string()),
            baseline_css: coverage_css(&c.baseline).to_string(),
            comparison: c.comparison.label().to_string(),
            comparison_detail: c.comparison.detail().map(|s| s.to_string()),
            comparison_css: coverage_css(&c.comparison).to_string(),
        })
        .collect()
}

pub fn report_uncollected(report: &Report) -> Vec<UncollectedView> {
    report
        .sections
        .iter()
        .flat_map(|s| s.metrics.iter())
        .filter(|m| !m.is_comparable() && !m.has_standalone_value())
        .map(|m| UncollectedView {
            title: m.title.clone(),
            reason: m
                .coverage
                .detail()
                .unwrap_or("not collected in this run")
                .to_string(),
        })
        .collect()
}

pub fn alignment_note(alignment: PeriodAlignment) -> &'static str {
    match alignment {
        PeriodAlignment::FullCalendar => "Both periods cover a full calendar year.",
        PeriodAlignment::YearToDate => {
            "Both periods cover the same elapsed portion of the year, so the comparison is \
             like-for-like."
        }
        PeriodAlignment::Mismatched => {
            "The two periods cover different extents, so differences partly reflect the \
             unequal windows."
        }
    }
}

/// A factual one-line summary for social preview metadata.
///
/// Deliberately avoids causal phrasing. "AI made me a 7.4x developer" is
/// not a claim this data supports; "package publications increased 7.4x"
/// is a statement about what was observed.
pub fn share_description(report: &Report) -> String {
    let headline = report.headline_metrics();
    if headline.is_empty() {
        return format!(
            "Observable engineering activity for {}, comparing {} with {}.",
            report.developer, report.baseline_label, report.comparison_label
        );
    }
    let parts: Vec<String> = headline
        .iter()
        .take(3)
        .map(|m| format!("{} {}", m.title.to_lowercase(), m.change))
        .collect();
    format!(
        "Observed between {} and {}: {}.",
        report.baseline_label,
        report.comparison_label,
        parts.join(", ")
    )
}

// ---- Templates ---------------------------------------------------------

#[derive(Template)]
#[template(path = "message.html")]
pub struct MessagePage {
    pub site_name: String,
    pub heading: String,
    pub body: String,
    pub detail: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use roi_analysis::ReportBuilder;
    use roi_core::{Period, PeriodPair, SourcePlatform};
    use roi_metrics::MetricValue;

    fn report() -> Report {
        let pair = PeriodPair::calendar_years(2025, 2026);
        ReportBuilder::new("ducks", pair)
            .metric(
                "commits_authored",
                MetricValue::complete(1364.0, pair.baseline),
                MetricValue::complete(8552.0, pair.comparison),
            )
            .metric(
                "packages_first_published",
                MetricValue::observed_zero(pair.baseline),
                MetricValue::complete(23.0, pair.comparison),
            )
            .metric(
                "backlog_growth",
                MetricValue::complete(5.0, pair.baseline),
                MetricValue::complete(40.0, pair.comparison),
            )
            .source_coverage(
                SourcePlatform::Npm,
                Coverage::ObservedZero,
                Coverage::ObservedZero,
            )
            .build()
    }

    #[test]
    fn accepts_real_github_logins() {
        for ok in ["ducks", "octocat", "a", "my-user-name", "user123", "a-b"] {
            assert!(valid_login(ok), "{ok} should be valid");
        }
    }

    #[test]
    fn rejects_logins_that_could_escape_a_url_or_template() {
        for bad in [
            "",
            "-leading",
            "trailing-",
            "double--hyphen",
            "has space",
            "has/slash",
            "has.dot",
            "../etc/passwd",
            "<script>",
            "a@b",
            "name%00",
        ] {
            assert!(!valid_login(bad), "{bad:?} must be rejected");
        }
        // Over the 39-character limit.
        assert!(!valid_login(&"a".repeat(40)));
        assert!(valid_login(&"a".repeat(39)));
    }

    #[test]
    fn change_styling_never_encodes_direction() {
        // A rise and a fall must style identically: the data does not say
        // which is better.
        assert_eq!(change_css("2.5x"), change_css("0.4x"));
        assert_eq!(change_css("17.4x"), "plain");
        // Only absent data and growth-from-zero are distinguished.
        assert_eq!(change_css("n/a"), "na");
        assert_eq!(change_css("new (+23)"), "new");
    }

    #[test]
    fn metrics_where_more_is_worse_are_flagged_for_the_reader() {
        let sections = report_sections(&report());
        let flagged: Vec<_> = sections
            .iter()
            .flat_map(|s| s.metrics.iter())
            .filter(|m| m.higher_is_worse)
            .map(|m| m.id.clone())
            .collect();
        assert!(flagged.contains(&"backlog_growth".to_string()));
    }

    #[test]
    fn bars_scale_against_the_larger_value() {
        let sections = report_sections(&report());
        let m = sections
            .iter()
            .flat_map(|s| s.metrics.iter())
            .find(|m| m.id == "commits_authored")
            .unwrap();
        assert_eq!(m.comparison_pct, 100, "the larger value fills the bar");
        assert!(m.baseline_pct > 10 && m.baseline_pct < 20);
    }

    #[test]
    fn a_zero_baseline_bar_does_not_divide_by_zero() {
        let sections = report_sections(&report());
        let m = sections
            .iter()
            .flat_map(|s| s.metrics.iter())
            .find(|m| m.id == "packages_first_published")
            .unwrap();
        assert_eq!(m.baseline_pct, 0);
        assert_eq!(m.comparison_pct, 100);
        assert_eq!(m.change, "new (+23)");
    }

    #[test]
    fn uncomparable_metrics_are_moved_out_of_the_tables() {
        let r = report();
        let sections = report_sections(&r);
        let shown: Vec<_> = sections
            .iter()
            .flat_map(|s| s.metrics.iter())
            .map(|m| m.id.clone())
            .collect();
        // Never collected, so it must not appear as a row with numbers.
        assert!(!shown.contains(&"ci_success_rate".to_string()));
        // But it must still be disclosed.
        let uncollected = report_uncollected(&r);
        assert!(uncollected.iter().any(|u| u.title.contains("CI success")));
    }

    #[test]
    fn coverage_views_carry_their_explanation() {
        let views = report_coverage(&report());
        let npm = views.iter().find(|c| c.platform == "npm").unwrap();
        assert_eq!(npm.baseline, "observed zero");
        assert_eq!(npm.baseline_css, "zero");
    }

    #[test]
    fn share_text_states_observations_rather_than_causes() {
        let text = share_description(&report());
        assert!(text.contains("Observed between"));
        // No causal claim, and no "10x developer" phrasing.
        for forbidden in ["AI made", "developer", "because"] {
            assert!(
                !text.contains(forbidden),
                "share text must not imply causation: {text}"
            );
        }
    }

    #[test]
    fn stage_views_map_states_to_distinct_icons() {
        let done = StageView::new("Discovering".into(), "done".into(), Some("157".into()));
        let failed = StageView::new("Packages".into(), "failed".into(), None);
        assert_eq!(done.css_state, "done");
        assert_eq!(failed.css_state, "failed");
        assert_ne!(done.icon, failed.icon);
    }

    #[test]
    fn a_mismatched_period_pair_gets_an_explicit_note() {
        let note = alignment_note(PeriodAlignment::Mismatched);
        assert!(note.contains("different extents"));
    }

    #[test]
    fn the_message_page_renders() {
        let page = MessagePage {
            site_name: "ROI".into(),
            heading: "Not found".into(),
            body: "No such account.".into(),
            detail: None,
        };
        let html = page.render().unwrap();
        assert!(html.contains("Not found"));
        assert!(
            html.contains("data-theme=\"dark\""),
            "dark mode is the default"
        );
    }

    #[test]
    fn rendered_output_escapes_hostile_input() {
        // Repository and package names reach the browser, so escaping
        // must be on by default.
        let page = MessagePage {
            site_name: "ROI".into(),
            heading: "x".into(),
            body: "<script>alert(1)</script>".into(),
            detail: Some("\"><img onerror=alert(1) src=x>".into()),
        };
        let html = page.render().unwrap();
        // The exact entity spelling is the engine's business; what matters
        // is that no executable markup survives.
        assert!(!html.contains("<script>alert"));
        assert!(!html.contains("<img onerror"));
        assert!(!html.contains("\"><img"));
        assert!(
            html.contains("script") && html.contains("&"),
            "the text should still be visible, just escaped: {html}"
        );
    }

    #[test]
    fn unused_period_import_is_referenced() {
        // Keeps the Period import meaningful in this test module.
        assert_eq!(Period::calendar_year(2026).days(), 365);
    }
}

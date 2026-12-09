//! Report rendering.
//!
//! Three machine-or-human readable formats over the same report structure.
//! Metric definitions and limitations come from the catalog, so a renderer
//! never restates methodology in its own words and cannot drift from it.

pub mod csv;
pub mod markdown;

pub use csv::to_csv;
pub use markdown::to_markdown;

/// Format a metric value for display.
///
/// An absent value renders as a coverage label rather than as a number, so
/// a reader can never mistake missing data for zero.
pub fn format_value(v: &roi_metrics::MetricValue) -> String {
    match v.value {
        Some(x) if x.fract().abs() < f64::EPSILON => format_integer(x as i64),
        Some(x) => format!("{x:.1}"),
        None => v.coverage.label().to_string(),
    }
}

/// Thousands separators, because a report is read by people.
pub fn format_integer(n: i64) -> String {
    let neg = n < 0;
    let digits = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if neg { format!("-{out}") } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;
    use roi_core::Period;
    use roi_metrics::MetricValue;

    #[test]
    fn integers_get_thousands_separators() {
        assert_eq!(format_integer(0), "0");
        assert_eq!(format_integer(842), "842");
        assert_eq!(format_integer(2104), "2,104");
        assert_eq!(format_integer(8545), "8,545");
        assert_eq!(format_integer(1234567), "1,234,567");
        assert_eq!(format_integer(-60), "-60");
    }

    #[test]
    fn an_absent_value_renders_as_its_coverage_not_as_zero() {
        let v = MetricValue::unsupported(Period::calendar_year(2026), "lifetime only");
        assert_eq!(format_value(&v), "unsupported");

        let v = MetricValue::unavailable(Period::calendar_year(2026), "503");
        assert_eq!(format_value(&v), "unavailable");
    }

    #[test]
    fn an_observed_zero_renders_as_zero() {
        let v = MetricValue::observed_zero(Period::calendar_year(2026));
        assert_eq!(format_value(&v), "0");
    }

    #[test]
    fn fractional_values_keep_one_decimal() {
        let v = MetricValue::complete(25.13, Period::calendar_year(2026));
        assert_eq!(format_value(&v), "25.1");
    }
}

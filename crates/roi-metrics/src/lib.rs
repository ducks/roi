//! Metric definitions and period comparison.
//!
//! Metrics are declared as data in [`catalog`], not hardcoded in report
//! templates, so that adding a metric does not mean touching the web or
//! CLI layers. Every metric carries its own definition and caveat text,
//! which is what makes the drill-down honest.

pub mod catalog;
pub mod comparison;
pub mod dimension;

pub use catalog::{MetricDef, catalog};
pub use comparison::{Comparison, Direction, MetricValue, Ratio};
pub use dimension::Dimension;

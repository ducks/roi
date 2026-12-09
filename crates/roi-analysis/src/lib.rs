//! Analysis: release association and report assembly.
//!
//! This crate turns stored events into a report. It is where the two
//! measurements the brief insists on staying separate are produced: unique
//! logical releases, and the distribution events that make them up.

pub mod assemble;
pub mod collect;
pub mod collector;
pub mod config;
pub mod release;
pub mod report;

pub use assemble::build_report;
pub use collect::{CollectionSummary, Progress, SourceResult, Stage, StageState};
pub use collector::{Collector, SourceOutcome};
pub use config::Config;
pub use release::{LogicalRelease, associate_releases, normalize_version};
pub use report::{DimensionSection, MetricRow, Report, ReportBuilder};

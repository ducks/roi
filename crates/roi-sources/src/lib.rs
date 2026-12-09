//! Data source adapters.
//!
//! An adapter collects observations and normalizes them into
//! `roi_core::Event`. Adapters never compute productivity figures; that is
//! `roi-metrics`' job. Keeping that boundary means a new source cannot
//! quietly invent its own definition of a metric.
//!
//! Every adapter declares its capabilities up front via
//! [`SourceCapabilities`], so the report can explain what a source could
//! and could not provide without hardcoding knowledge about it.

pub mod adapter;
pub mod crates_io;
pub mod github;
pub mod http;
pub mod npm;
pub mod pypi;
pub mod registry;
pub mod rubygems;

pub use adapter::{
    AuthRequirement, CollectionOutcome, HistoricalCoverage, SourceAdapter, SourceCapabilities,
};
pub use http::{HttpClient, SourceError};

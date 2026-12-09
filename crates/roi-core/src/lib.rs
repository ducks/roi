//! Core domain model for ROI.
//!
//! This crate deliberately has no I/O, no HTTP client and no database. It
//! defines what an observation *is* so that every other crate agrees. The
//! two ideas that matter most here are [`Coverage`], which keeps "we saw
//! zero" separate from "we could not look", and [`Confidence`], which keeps
//! an inference from being promoted into a fact.

pub mod coverage;
pub mod event;
pub mod identity;
pub mod period;

pub use coverage::Coverage;
pub use event::{Actor, Event, EventKind, EventPayload, Evidence, SourcePlatform};
pub use identity::{Confidence, IdentityLink};
pub use period::{Period, PeriodPair};

/// Version of the event schema. Persisted alongside events so that a stored
/// report can be interpreted by a later build that has changed the model.
pub const EVENT_SCHEMA_VERSION: u32 = 1;

/// Version of the metric methodology. Any change to how a metric is derived
/// must bump this, because it invalidates comparison against older snapshots.
pub const METHODOLOGY_VERSION: u32 = 1;

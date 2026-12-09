//! Identity resolution.
//!
//! Decides whether a registry account and a forge account belong to the
//! same person, and how sure that conclusion is. Deliberately conservative:
//! a matching username is not evidence, and an uncertain match never
//! becomes a fact.
//!
//! Overrides are supported because inference will be wrong. The reference
//! account has a crate declaring a repository under a different GitHub
//! account belonging to the same person, which no amount of metadata
//! matching can resolve correctly.

pub mod overrides;
pub mod resolver;

pub use overrides::{IdentityOverrides, OverrideEntry};
pub use resolver::{PackageAssociation, Resolver, association_for};

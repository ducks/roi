//! The independent dimensions a report is organised around.
//!
//! Deliberately plural. Reducing engineering output to one score is the
//! failure mode this project exists to avoid, so there is no aggregate.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dimension {
    /// Observable engineering activity: commits, PRs, issues.
    DevelopmentActivity,
    /// Evidence software was shipped: releases and package publications.
    DeliveryDistribution,
    /// Whether technical range expanded: languages, ecosystems.
    EngineeringBreadth,
    /// Whether what was created is being looked after.
    MaintenanceSustainability,
    /// Contextual quality signals, never a quality score.
    QualityReliability,
    /// Whether the software reached anyone.
    AdoptionImpact,
    /// Proxies for speed, never measurements of hours worked.
    EngineeringEfficiency,
}

impl Dimension {
    pub const ALL: [Dimension; 7] = [
        Dimension::DevelopmentActivity,
        Dimension::DeliveryDistribution,
        Dimension::EngineeringBreadth,
        Dimension::MaintenanceSustainability,
        Dimension::QualityReliability,
        Dimension::AdoptionImpact,
        Dimension::EngineeringEfficiency,
    ];

    pub fn title(&self) -> &'static str {
        match self {
            Dimension::DevelopmentActivity => "Development activity",
            Dimension::DeliveryDistribution => "Delivery and distribution",
            Dimension::EngineeringBreadth => "Engineering breadth",
            Dimension::MaintenanceSustainability => "Maintenance and sustainability",
            Dimension::QualityReliability => "Quality and reliability signals",
            Dimension::AdoptionImpact => "Adoption and external impact",
            Dimension::EngineeringEfficiency => "Engineering efficiency",
        }
    }

    pub fn slug(&self) -> &'static str {
        match self {
            Dimension::DevelopmentActivity => "development-activity",
            Dimension::DeliveryDistribution => "delivery-distribution",
            Dimension::EngineeringBreadth => "engineering-breadth",
            Dimension::MaintenanceSustainability => "maintenance-sustainability",
            Dimension::QualityReliability => "quality-reliability",
            Dimension::AdoptionImpact => "adoption-impact",
            Dimension::EngineeringEfficiency => "engineering-efficiency",
        }
    }

    /// What this dimension can and cannot show. Rendered with the section,
    /// so the caveat travels with the numbers rather than living in a
    /// footnote nobody reads.
    pub fn caveat(&self) -> &'static str {
        match self {
            Dimension::DevelopmentActivity => {
                "Counts observable public activity. Commit volume is not productivity: \
                 squash merges, commit conventions and monorepo layout all change these \
                 numbers without changing the work done."
            }
            Dimension::DeliveryDistribution => {
                "A release event means a version was published, not that it was useful. \
                 Automated release pipelines can publish without human effort per release."
            }
            Dimension::EngineeringBreadth => {
                "Language detection reflects bytes in a repository today, not what was \
                 written during a past period. A generated config file is not evidence \
                 of adopting a language."
            }
            Dimension::MaintenanceSustainability => {
                "A finished project is not an abandoned one. Absence of commits may mean \
                 the software is complete."
            }
            Dimension::QualityReliability => {
                "These are contextual signals, not measurements of quality. More reported \
                 bugs can mean more users, better reporting, or worse software. Missing CI \
                 history is not a passing CI run."
            }
            Dimension::AdoptionImpact => {
                "Adoption is not productivity. Download counts are lifetime totals at the \
                 moment of collection unless a dated snapshot series exists. A useful \
                 internal tool may have no public adoption at all."
            }
            Dimension::EngineeringEfficiency => {
                "Every figure here is a proxy derived from timestamps. None of them measure \
                 hours worked or effort expended."
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_dimension_has_a_unique_slug() {
        let slugs: HashSet<_> = Dimension::ALL.iter().map(|d| d.slug()).collect();
        assert_eq!(slugs.len(), Dimension::ALL.len());
    }

    #[test]
    fn every_dimension_states_its_limitations() {
        for d in Dimension::ALL {
            assert!(d.caveat().len() > 40, "{:?} needs a real caveat", d);
        }
    }
}

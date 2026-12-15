use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use crate::{CfgDecision, CfgValue};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CfgUnavailable {
    Unmodeled,
    RequiresUnit,
    UnverifiedCompiler,
    UnverifiedTarget,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CfgCoverage {
    Complete,
    PositiveOnly,
    Unknown(CfgUnavailable),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CfgCoverageSet {
    pub flags: BTreeMap<String, CfgCoverage>,
    pub keys: BTreeMap<String, CfgCoverage>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Snapshot {
    evidence: String,
    observations: BTreeSet<CfgValue>,
    coverage: CfgCoverageSet,
    active: Vec<CfgValue>,
}

/// An invocation's observations and what they prove are separate. In particular,
/// the same spelling may have an exhaustive key/value set but an unknown flag.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TargetCfgFacts(Arc<Snapshot>);

impl CfgCoverage {
    pub fn decide(self, present: bool) -> CfgDecision {
        match (self, present) {
            (Self::Unknown(_), _) | (Self::PositiveOnly, false) => CfgDecision::Unknown,
            (Self::Complete, false) => CfgDecision::False,
            (_, true) => CfgDecision::True,
        }
    }
}

impl TargetCfgFacts {
    pub fn new(
        evidence: String,
        observations: BTreeSet<CfgValue>,
        coverage: CfgCoverageSet,
    ) -> Self {
        let active = observations
            .iter()
            .filter(|value| {
                coverage_for(&coverage, value.name(), value.value()).decide(true)
                    == CfgDecision::True
            })
            .cloned()
            .collect();
        Self(Arc::new(Snapshot {
            evidence,
            observations,
            coverage,
            active,
        }))
    }

    /// Positive facts only; absence from this slice alone never proves false.
    pub fn active(&self) -> &[CfgValue] {
        &self.0.active
    }

    pub fn coverage(&self, name: &str, expected: Option<&str>) -> CfgCoverage {
        coverage_for(&self.0.coverage, name, expected)
    }

    pub fn evaluate(&self, name: &str, expected: Option<&str>) -> CfgDecision {
        self.coverage(name, expected).decide(
            self.active()
                .iter()
                .any(|value| value.name() == name && value.value() == expected),
        )
    }

    /// Include completeness even for empty families. Untrusted observations do
    /// not influence the result, and must not become part of the active values.
    pub fn identity(&self) -> String {
        format!(
            "{}|{:?}|{:?}",
            self.0.evidence, self.0.coverage, self.0.active
        )
    }
}

fn coverage_for(coverage: &CfgCoverageSet, name: &str, expected: Option<&str>) -> CfgCoverage {
    let families = if let Some(value) = expected {
        if matches!(
            name,
            "target_has_atomic" | "target_has_atomic_primitive_alignment"
        ) && !CfgValue::is_atomic_width(value)
        {
            return CfgCoverage::Unknown(CfgUnavailable::Unmodeled);
        }
        &coverage.keys
    } else {
        &coverage.flags
    };
    families
        .get(name)
        .copied()
        .unwrap_or(CfgCoverage::Unknown(CfgUnavailable::Unmodeled))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{CfgCoverage, CfgCoverageSet, CfgUnavailable, TargetCfgFacts};
    use crate::{CfgContext, CfgDecision, CfgEvaluator, CfgExpression, CfgValue};

    #[test]
    fn observes_both_forms_without_authorizing_both_forms() {
        let atomic = "target_has_atomic";
        let mut coverage = CfgCoverageSet::default();
        coverage
            .keys
            .insert(atomic.to_owned(), CfgCoverage::Complete);
        coverage
            .keys
            .insert("target_family".into(), CfgCoverage::PositiveOnly);
        coverage.keys.insert(
            "target_feature".into(),
            CfgCoverage::Unknown(CfgUnavailable::RequiresUnit),
        );
        let facts = TargetCfgFacts::new(
            "example".into(),
            BTreeSet::from([
                CfgValue::new(atomic, None),
                CfgValue::new(atomic, Some("ptr".into())),
                CfgValue::new("target_family", Some("unix".into())),
                CfgValue::new("target_feature", Some("sse2".into())),
            ]),
            coverage,
        );
        let overrides = [
            CfgValue::new(atomic, Some("64".into())),
            CfgValue::new("miri", None),
        ];
        let context = CfgContext::from_target_facts(&facts, None).with_overrides(&overrides);
        let evaluator = CfgEvaluator::new(&context);

        assert_eq!(facts.active().len(), 2);
        for (source, expected) in [
            (atomic, CfgDecision::Unknown),
            ("target_has_atomic=\"ptr\"", CfgDecision::True),
            ("target_has_atomic=\"64\"", CfgDecision::False),
            ("target_has_atomic=\"bogus\"", CfgDecision::Unknown),
            ("target_family=\"unix\"", CfgDecision::True),
            ("target_family=\"windows\"", CfgDecision::Unknown),
            ("target_feature=\"sse2\"", CfgDecision::Unknown),
            ("target_thread_local", CfgDecision::Unknown),
            ("miri", CfgDecision::True),
        ] {
            assert_eq!(
                evaluator.evaluate(&CfgExpression::parse(source).unwrap()),
                expected,
                "{source}"
            );
        }
    }

    #[test]
    fn a_complete_empty_family_is_distinct_from_an_unknown_one() {
        let atomic = "target_has_atomic";
        let mut coverage = CfgCoverageSet::default();
        let unknown = TargetCfgFacts::new("same".into(), BTreeSet::new(), coverage.clone());
        coverage
            .keys
            .insert(atomic.to_owned(), CfgCoverage::Complete);
        let empty = TargetCfgFacts::new("same".into(), BTreeSet::new(), coverage);

        assert_ne!(unknown.identity(), empty.identity());
        assert_eq!(unknown.evaluate(atomic, Some("ptr")), CfgDecision::Unknown);
        assert_eq!(empty.evaluate(atomic, Some("ptr")), CfgDecision::False);
        assert_eq!(empty.evaluate(atomic, None), CfgDecision::Unknown);
    }
}

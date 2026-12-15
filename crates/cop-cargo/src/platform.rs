use std::collections::{BTreeMap, BTreeSet};

use cop_cfg::{CfgContext, CfgDecision, CfgEvaluator, CfgExpression, TargetCfgFacts};
use cop_i18n::t;
use cop_model::ToolErrorKind;

use crate::{CargoDependency, CargoError, CargoFailure, CargoPackage};

enum Predicate {
    Triple(String),
    Cfg(CfgExpression),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PlatformCondition {
    pub(crate) text: Option<String>,
    pub(crate) decision: CfgDecision,
}

pub(crate) struct DependencyPlatform {
    conditions: BTreeMap<String, PlatformCondition>,
}

pub(crate) struct DependencyPlatforms {
    by_target: BTreeMap<String, DependencyPlatform>,
}

impl Predicate {
    fn parse(condition: &str) -> Result<Self, CargoFailure> {
        let condition = condition.trim();
        if !condition.starts_with("cfg(") {
            return Ok(Self::Triple(condition.to_owned()));
        }
        CfgExpression::parse(condition).map(Self::Cfg).map_err(|_| {
            match t!(name: "cargo.target_cfg_invalid", args: { condition: condition }) {
                Ok(message) => CargoError::from_localized(ToolErrorKind::CargoMetadata, message),
                Err(error) => CargoFailure::Render(error),
            }
        })
    }

    fn evaluate(&self, triple: &str, evaluator: &CfgEvaluator<'_, '_>) -> PlatformCondition {
        match self {
            Self::Triple(name) => PlatformCondition {
                text: Some(name.clone()),
                decision: if name == triple {
                    CfgDecision::True
                } else {
                    CfgDecision::False
                },
            },
            Self::Cfg(expression) => PlatformCondition {
                text: Some(expression.normalized()),
                decision: evaluator.evaluate(expression),
            },
        }
    }
}

impl DependencyPlatforms {
    /// Cargo consults the consumer platform before compiling any particular unit.
    /// Only this part of the result can be shared across declarations: neither
    /// kind nor optional activation is a property of the predicate.
    pub(crate) fn new(
        packages: &[CargoPackage],
        cfg_by_target: &BTreeMap<String, TargetCfgFacts>,
    ) -> Result<Self, CargoFailure> {
        let predicates = packages
            .iter()
            .flat_map(|package| package.dependencies().dependencies())
            .filter_map(CargoDependency::target_condition)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|text| Predicate::parse(text).map(|predicate| (text, predicate)))
            .collect::<Result<Vec<_>, _>>()?;
        let mut by_target = BTreeMap::new();
        for (triple, values) in cfg_by_target {
            // Source-only overrides, package features, cfg(test) and proc_macro
            // are not evidence that Cargo has activated a target table.
            let context = CfgContext::from_target_facts(values, None);
            let evaluator = CfgEvaluator::new(&context);
            let conditions = predicates
                .iter()
                .map(|(text, predicate)| {
                    ((*text).to_owned(), predicate.evaluate(triple, &evaluator))
                })
                .collect();
            by_target.insert(triple.clone(), DependencyPlatform { conditions });
        }
        Ok(Self { by_target })
    }

    pub(crate) fn get(&self, triple: &str) -> &DependencyPlatform {
        &self.by_target[triple]
    }
}

impl DependencyPlatform {
    pub(crate) fn condition(&self, dependency: &CargoDependency) -> PlatformCondition {
        match dependency.target_condition() {
            Some(condition) => self.conditions[condition].clone(),
            None => PlatformCondition {
                text: None,
                decision: CfgDecision::True,
            },
        }
    }
}

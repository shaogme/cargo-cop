use std::collections::BTreeMap;

use cop_cfg::{CfgCondition, CfgDecision, CfgExpression};

const MAX_VARIABLES: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Satisfiability {
    Satisfiable,
    Unsatisfiable,
    Unknown,
}

pub(super) struct CfgSatisfiability<Evaluate> {
    evaluate: Evaluate,
}

impl<Evaluate> CfgSatisfiability<Evaluate>
where
    Evaluate: Fn(&CfgExpression) -> CfgDecision,
{
    pub(super) fn new(evaluate: Evaluate) -> Self {
        Self { evaluate }
    }

    pub(super) fn check(&self, conditions: &[CfgCondition]) -> Satisfiability {
        self.check_with_budget(conditions, 16_384)
    }

    fn check_with_budget(&self, conditions: &[CfgCondition], mut budget: usize) -> Satisfiability {
        let mut assignments = BTreeMap::new();
        for condition in conditions {
            collect_fixed_assignments(condition, &self.evaluate, &mut assignments);
        }
        let mut variables = BTreeMap::<String, ()>::new();
        for condition in conditions {
            collect_unknown_variables(condition, &self.evaluate, &mut variables);
        }
        if variables.len() > MAX_VARIABLES {
            return Satisfiability::Unknown;
        }
        match search(conditions, &variables, &mut assignments, &mut budget) {
            SearchResult::Satisfiable => Satisfiability::Satisfiable,
            SearchResult::Unsatisfiable => Satisfiability::Unsatisfiable,
            SearchResult::Exhausted => Satisfiability::Unknown,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PartialValue {
    True,
    False,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SearchResult {
    Satisfiable,
    Unsatisfiable,
    Exhausted,
}

fn collect_fixed_assignments<Evaluate>(
    condition: &CfgCondition,
    evaluate: &Evaluate,
    assignments: &mut BTreeMap<String, bool>,
) where
    Evaluate: Fn(&CfgExpression) -> CfgDecision,
{
    match condition {
        CfgCondition::Expression(expression) => match evaluate(expression) {
            CfgDecision::True => {
                assignments.insert(expression.normalized(), true);
            }
            CfgDecision::False => {
                assignments.insert(expression.normalized(), false);
            }
            CfgDecision::Unknown => {}
        },
        CfgCondition::All(conditions) | CfgCondition::Any(conditions) => {
            for nested in conditions {
                collect_fixed_assignments(nested, evaluate, assignments);
            }
        }
        CfgCondition::Not(nested) => collect_fixed_assignments(nested, evaluate, assignments),
        CfgCondition::Constant(_) => {}
    }
}

fn collect_unknown_variables<Evaluate>(
    condition: &CfgCondition,
    evaluate: &Evaluate,
    variables: &mut BTreeMap<String, ()>,
) where
    Evaluate: Fn(&CfgExpression) -> CfgDecision,
{
    match condition {
        CfgCondition::Expression(expression) => {
            if evaluate(expression) == CfgDecision::Unknown {
                variables.insert(expression.normalized(), ());
            }
        }
        CfgCondition::All(conditions) | CfgCondition::Any(conditions) => {
            for nested in conditions {
                collect_unknown_variables(nested, evaluate, variables);
            }
        }
        CfgCondition::Not(nested) => collect_unknown_variables(nested, evaluate, variables),
        CfgCondition::Constant(_) => {}
    }
}

fn search(
    conditions: &[CfgCondition],
    variables: &BTreeMap<String, ()>,
    assignments: &mut BTreeMap<String, bool>,
    budget: &mut usize,
) -> SearchResult {
    if *budget == 0 {
        return SearchResult::Exhausted;
    }
    *budget -= 1;
    let mut unresolved = false;
    for condition in conditions {
        match evaluate_partial(condition, assignments) {
            PartialValue::False => return SearchResult::Unsatisfiable,
            PartialValue::Unknown => unresolved = true,
            PartialValue::True => {}
        }
    }
    if !unresolved {
        return SearchResult::Satisfiable;
    }
    let Some(variable) = variables
        .keys()
        .find(|variable| !assignments.contains_key(*variable))
    else {
        return SearchResult::Unsatisfiable;
    };
    let variable = variable.clone();
    let mut exhausted = false;
    for value in [false, true] {
        assignments.insert(variable.clone(), value);
        match search(conditions, variables, assignments, budget) {
            SearchResult::Satisfiable => {
                assignments.remove(&variable);
                return SearchResult::Satisfiable;
            }
            SearchResult::Exhausted => exhausted = true,
            SearchResult::Unsatisfiable => {}
        }
    }
    assignments.remove(&variable);
    if exhausted {
        SearchResult::Exhausted
    } else {
        SearchResult::Unsatisfiable
    }
}

fn evaluate_partial(
    condition: &CfgCondition,
    assignments: &BTreeMap<String, bool>,
) -> PartialValue {
    match condition {
        CfgCondition::Constant(value) => {
            if *value {
                PartialValue::True
            } else {
                PartialValue::False
            }
        }
        CfgCondition::Expression(expression) => {
            assignments
                .get(&expression.normalized())
                .map_or(PartialValue::Unknown, |value| {
                    if *value {
                        PartialValue::True
                    } else {
                        PartialValue::False
                    }
                })
        }
        CfgCondition::All(conditions) => {
            let mut unresolved = false;
            for nested in conditions {
                match evaluate_partial(nested, assignments) {
                    PartialValue::False => return PartialValue::False,
                    PartialValue::Unknown => unresolved = true,
                    PartialValue::True => {}
                }
            }
            if unresolved {
                PartialValue::Unknown
            } else {
                PartialValue::True
            }
        }
        CfgCondition::Any(conditions) => {
            let mut unresolved = false;
            for nested in conditions {
                match evaluate_partial(nested, assignments) {
                    PartialValue::True => return PartialValue::True,
                    PartialValue::Unknown => unresolved = true,
                    PartialValue::False => {}
                }
            }
            if unresolved {
                PartialValue::Unknown
            } else {
                PartialValue::False
            }
        }
        CfgCondition::Not(nested) => match evaluate_partial(nested, assignments) {
            PartialValue::True => PartialValue::False,
            PartialValue::False => PartialValue::True,
            PartialValue::Unknown => PartialValue::Unknown,
        },
    }
}

#[cfg(test)]
mod tests {
    use cop_cfg::{CfgCondition, CfgDecision, CfgExpression};

    use super::{CfgSatisfiability, Satisfiability};

    #[test]
    fn checks_the_entire_condition_conjunction() {
        let solver = CfgSatisfiability::new(|_| CfgDecision::Unknown);
        let conditions = [
            CfgCondition::parse("all(a, b)").expect("condition A"),
            CfgCondition::parse("any(not(a), c)").expect("condition B"),
            CfgCondition::parse("any(not(b), not(c))").expect("condition C"),
        ];

        assert_eq!(solver.check(&conditions), Satisfiability::Unsatisfiable);
    }

    #[test]
    fn uses_target_decisions_for_known_atoms() {
        let solver = CfgSatisfiability::new(|expression: &CfgExpression| {
            if expression.normalized() == "target_os = \"linux\"" {
                CfgDecision::True
            } else {
                CfgDecision::Unknown
            }
        });
        let conditions = [
            CfgCondition::parse("target_os = \"linux\"").expect("known cfg"),
            CfgCondition::parse("not(target_os = \"linux\")").expect("opposite cfg"),
        ];

        assert_eq!(solver.check(&conditions), Satisfiability::Unsatisfiable);
    }

    #[test]
    fn returns_unknown_when_the_search_budget_is_exhausted() {
        let solver = CfgSatisfiability::new(|_| CfgDecision::Unknown);
        let conditions = [CfgCondition::parse("custom_gate").expect("condition")];

        assert_eq!(
            solver.check_with_budget(&conditions, 0),
            Satisfiability::Unknown
        );
    }

    #[test]
    fn rejects_invalid_cfg_source_as_an_unknown_proof() {
        assert!(CfgCondition::parse("all(custom_gate,").is_err());
    }
}

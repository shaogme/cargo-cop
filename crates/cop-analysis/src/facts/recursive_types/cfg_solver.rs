use std::{cell::RefCell, collections::BTreeMap};

use cop_cfg::{CfgCondition, CfgDecision, CfgExpression};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Satisfiability {
    Satisfiable,
    Unsatisfiable,
    Unknown,
}

pub(super) struct CfgSatisfiability<Evaluate> {
    evaluate: Evaluate,
    cache: RefCell<BTreeMap<String, Satisfiability>>,
}

impl<Evaluate> CfgSatisfiability<Evaluate>
where
    Evaluate: Fn(&CfgExpression) -> CfgDecision,
{
    pub(super) fn new(evaluate: Evaluate) -> Self {
        Self {
            evaluate,
            cache: RefCell::new(BTreeMap::new()),
        }
    }

    pub(super) fn check(&self, conditions: &[CfgCondition]) -> Satisfiability {
        let condition = CfgCondition::all(conditions.iter().cloned());
        let key = condition.normalized();
        if let Some(result) = self.cache.borrow().get(&key).copied() {
            return result;
        }
        let mut assignments = BTreeMap::new();
        let mut variables = BTreeMap::<String, ()>::new();
        collect_fixed_assignments(&condition, &self.evaluate, &mut assignments);
        collect_unknown_variables(&condition, &self.evaluate, &mut variables);
        let result = match search(&condition, &variables, &mut assignments) {
            SearchResult::Satisfiable => Satisfiability::Satisfiable,
            SearchResult::Unsatisfiable => Satisfiability::Unsatisfiable,
            SearchResult::Unknown => Satisfiability::Unknown,
        };
        self.cache.borrow_mut().insert(key, result);
        result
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
    Unknown,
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
    condition: &CfgCondition,
    variables: &BTreeMap<String, ()>,
    assignments: &mut BTreeMap<String, bool>,
) -> SearchResult {
    let mut frames = Vec::<(String, bool)>::new();
    loop {
        match evaluate_partial(condition, assignments) {
            PartialValue::True => return SearchResult::Satisfiable,
            PartialValue::False => {
                if !backtrack(&mut frames, assignments) {
                    return SearchResult::Unsatisfiable;
                }
            }
            PartialValue::Unknown => {
                let Some(variable) = variables
                    .keys()
                    .find(|variable| !assignments.contains_key(*variable))
                    .cloned()
                else {
                    return SearchResult::Unknown;
                };
                assignments.insert(variable.clone(), false);
                frames.push((variable, true));
            }
        }
    }
}

fn backtrack(frames: &mut Vec<(String, bool)>, assignments: &mut BTreeMap<String, bool>) -> bool {
    loop {
        let Some((variable, next_value)) = frames.last_mut() else {
            return false;
        };
        assignments.remove(variable);
        if *next_value {
            *next_value = false;
            assignments.insert(variable.clone(), true);
            return true;
        }
        let variable = variable.clone();
        frames.pop();
        assignments.remove(&variable);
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
    fn resolves_formulas_with_more_than_sixty_four_unknown_atoms() {
        let solver = CfgSatisfiability::new(|_| CfgDecision::Unknown);
        let atoms = (0..96)
            .map(|index| format!("gate_{index}"))
            .collect::<Vec<_>>();
        let condition =
            CfgCondition::parse(&format!("all({})", atoms.join(","))).expect("condition");

        assert_eq!(solver.check(&[condition]), Satisfiability::Satisfiable);
    }

    #[test]
    fn proves_unsatisfiable_formulas_with_more_than_sixty_four_unknown_atoms() {
        let solver = CfgSatisfiability::new(|_| CfgDecision::Unknown);
        let atoms = (0..96)
            .map(|index| format!("gate_{index}"))
            .collect::<Vec<_>>();
        let condition = format!("all({}, not(gate_0))", atoms.join(","));
        let conditions = [CfgCondition::parse(&condition).expect("condition")];

        assert_eq!(solver.check(&conditions), Satisfiability::Unsatisfiable);
    }

    #[test]
    fn rejects_invalid_cfg_source_as_an_unknown_proof() {
        assert!(CfgCondition::parse("all(custom_gate,").is_err());
    }
}

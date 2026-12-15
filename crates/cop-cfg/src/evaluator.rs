use std::collections::BTreeSet;

use crate::{CfgCondition, CfgCoverage, CfgExpression, TargetCfgFacts};

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct CfgValue {
    name: String,
    value: Option<String>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ScopedCfgValue {
    package: Option<String>,
    target: Option<String>,
    value: CfgValue,
}

pub struct CfgContext<'a> {
    facts: Option<&'a TargetCfgFacts>,
    values: &'a [CfgValue],
    feature_coverage: CfgCoverage,
    features: Option<&'a BTreeSet<String>>,
    test: Option<bool>,
    proc_macro: Option<bool>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CfgDecision {
    True,
    False,
    Unknown,
}

pub struct CfgEvaluator<'context, 'values> {
    context: &'context CfgContext<'values>,
}

impl CfgValue {
    pub fn new(name: impl Into<String>, value: Option<String>) -> Self {
        Self {
            name: name.into(),
            value,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn value(&self) -> Option<&str> {
        self.value.as_deref()
    }

    pub fn is_atomic_width(value: &str) -> bool {
        value == "ptr"
            || (!value.starts_with('0')
                && value
                    .parse::<u32>()
                    .is_ok_and(|bits| bits >= 8 && bits.is_power_of_two())
                && value.bytes().all(|byte| byte.is_ascii_digit()))
    }

    pub fn can_override(name: &str) -> bool {
        !Self::is_builtin_name(name) && !matches!(name, "true" | "false")
    }

    pub fn is_builtin_name(name: &str) -> bool {
        matches!(
            name,
            "all"
                | "any"
                | "contract_checks"
                | "debug_assertions"
                | "fmt_debug"
                | "overflow_checks"
                | "relocation_model"
                | "sanitize"
                | "sanitizer_cfi_generalize_pointers"
                | "sanitizer_cfi_normalize_integers"
                | "ub_checks"
                | "feature"
                | "not"
                | "panic"
                | "proc_macro"
                | "target_abi"
                | "target_arch"
                | "target_c_int"
                | "target_endian"
                | "target_env"
                | "target_family"
                | "target_feature"
                | "target_has_atomic"
                | "target_has_atomic_equal_alignment"
                | "target_has_atomic_load_store"
                | "target_has_atomic_primitive_alignment"
                | "target_has_reliable_f16"
                | "target_has_reliable_f16_math"
                | "target_has_reliable_f16b"
                | "target_has_reliable_f128"
                | "target_has_reliable_f128_math"
                | "target_has_threads"
                | "target_object_format"
                | "target_os"
                | "target_pointer_width"
                | "target_thread_local"
                | "target_vendor"
                | "test"
                | "unix"
                | "windows"
        )
    }
}

impl ScopedCfgValue {
    pub fn new(package: Option<String>, target: Option<String>, value: CfgValue) -> Self {
        Self {
            package,
            target,
            value,
        }
    }

    pub fn package(&self) -> Option<&str> {
        self.package.as_deref()
    }

    pub fn target(&self) -> Option<&str> {
        self.target.as_deref()
    }

    pub fn value(&self) -> &CfgValue {
        &self.value
    }

    pub fn applies_to(&self, package: &str, target_name: &str, target_triple: &str) -> bool {
        self.package
            .as_deref()
            .is_none_or(|configured| configured == package)
            && self
                .target
                .as_deref()
                .is_none_or(|configured| configured == target_name || configured == target_triple)
    }
}

impl<'a> CfgContext<'a> {
    /// A list of manually supplied values has no proof of completeness for
    /// compiler predicates. Explicit custom names retain their set semantics.
    pub fn new(values: &'a [CfgValue], features: Option<&'a BTreeSet<String>>) -> Self {
        Self {
            facts: None,
            values,
            features,
            feature_coverage: CfgCoverage::Complete,
            test: None,
            proc_macro: None,
        }
    }

    pub fn from_target_facts(
        facts: &'a TargetCfgFacts,
        features: Option<&'a BTreeSet<String>>,
    ) -> Self {
        Self {
            facts: Some(facts),
            ..Self::new(&[], features)
        }
    }

    pub fn with_overrides(mut self, values: &'a [CfgValue]) -> Self {
        self.values = values;
        self
    }

    pub fn with_feature_certainty(mut self, certain: bool) -> Self {
        self.feature_coverage = if certain {
            CfgCoverage::Complete
        } else {
            CfgCoverage::PositiveOnly
        };
        self
    }

    pub fn with_test(mut self, test: Option<bool>) -> Self {
        self.test = test;
        self
    }

    pub fn with_proc_macro(mut self, proc_macro: Option<bool>) -> Self {
        self.proc_macro = proc_macro;
        self
    }

    fn values(&self) -> &[CfgValue] {
        self.values
    }

    fn features(&self) -> Option<&BTreeSet<String>> {
        self.features
    }

    fn test(&self) -> Option<bool> {
        self.test
    }

    fn proc_macro(&self) -> Option<bool> {
        self.proc_macro
    }
}

impl CfgDecision {
    pub fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::False, _) | (_, Self::False) => Self::False,
            (Self::True, Self::True) => Self::True,
            _ => Self::Unknown,
        }
    }

    pub fn or(self, other: Self) -> Self {
        match (self, other) {
            (Self::True, _) | (_, Self::True) => Self::True,
            (Self::False, Self::False) => Self::False,
            _ => Self::Unknown,
        }
    }

    pub fn negate(self) -> Self {
        match self {
            Self::True => Self::False,
            Self::False => Self::True,
            Self::Unknown => Self::Unknown,
        }
    }
}

impl<'context, 'values> CfgEvaluator<'context, 'values> {
    pub fn new(context: &'context CfgContext<'values>) -> Self {
        Self { context }
    }

    pub fn evaluate(&self, expression: &CfgExpression) -> CfgDecision {
        self.evaluate_expression(expression)
    }

    pub fn evaluate_expression(&self, expression: &CfgExpression) -> CfgDecision {
        match expression {
            CfgExpression::Flag { name, .. } => match name.as_str() {
                "true" => CfgDecision::True,
                "false" => CfgDecision::False,
                _ => self.evaluate_atom(name, None),
            },
            CfgExpression::KeyValue { name, value, .. } => self.evaluate_atom(name, Some(value)),
            CfgExpression::All { expressions, .. } => expressions
                .iter()
                .map(|expression| self.evaluate_expression(expression))
                .fold(CfgDecision::True, CfgDecision::and),
            CfgExpression::Any { expressions, .. } => expressions
                .iter()
                .map(|expression| self.evaluate_expression(expression))
                .fold(CfgDecision::False, CfgDecision::or),
            CfgExpression::Not { expression, .. } => self.evaluate_expression(expression).negate(),
        }
    }

    pub fn evaluate_condition(&self, condition: &CfgCondition) -> CfgDecision {
        condition.evaluate(&|expression| self.evaluate(expression))
    }

    fn evaluate_atom(&self, name: &str, expected: Option<&str>) -> CfgDecision {
        if name == "feature" {
            return match (expected, self.context.features()) {
                (Some(feature), Some(features)) => self
                    .context
                    .feature_coverage
                    .decide(features.contains(feature)),
                _ => CfgDecision::Unknown,
            };
        }
        if name == "test" {
            return self.context_boolean(self.context.test(), expected);
        }
        if name == "proc_macro" {
            return self.context_boolean(self.context.proc_macro(), expected);
        }
        if let Some(facts) = self.context.facts {
            if !CfgValue::can_override(name) {
                return facts.evaluate(name, expected);
            }
        }
        let mut named = self
            .context
            .values()
            .iter()
            .filter(|value| value.name() == name)
            .peekable();
        let coverage = if CfgValue::can_override(name) && named.peek().is_some() {
            CfgCoverage::Complete
        } else {
            CfgCoverage::PositiveOnly
        };
        coverage.decide(named.any(|value| value.value() == expected))
    }

    fn context_boolean(&self, actual: Option<bool>, expected: Option<&str>) -> CfgDecision {
        if expected.is_some() {
            return CfgDecision::Unknown;
        }
        match actual {
            Some(true) => CfgDecision::True,
            Some(false) => CfgDecision::False,
            None => CfgDecision::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{CfgContext, CfgDecision, CfgEvaluator, CfgExpression, CfgValue};

    #[test]
    fn evaluates_target_feature_test_and_proc_macro_contexts() {
        let values = [
            CfgValue::new("unix", None),
            CfgValue::new("target_os", Some("linux".to_owned())),
        ];
        let features = BTreeSet::from(["enabled".to_owned()]);
        let context = CfgContext::new(&values, Some(&features))
            .with_test(Some(true))
            .with_proc_macro(Some(false));
        let evaluator = CfgEvaluator::new(&context);

        assert_eq!(
            evaluator.evaluate(&CfgExpression::parse("target_os = \"linux\"").expect("cfg")),
            CfgDecision::True
        );
        assert_eq!(
            evaluator.evaluate(&CfgExpression::parse("target_vendor = \"none\"").expect("cfg")),
            CfgDecision::Unknown
        );
        assert_eq!(
            evaluator.evaluate(&CfgExpression::parse("feature = \"enabled\"").expect("cfg")),
            CfgDecision::True
        );
        assert_eq!(
            evaluator.evaluate(&CfgExpression::parse("test").expect("cfg")),
            CfgDecision::True
        );
        assert_eq!(
            evaluator.evaluate(&CfgExpression::parse("proc_macro").expect("cfg")),
            CfgDecision::False
        );
    }

    #[test]
    fn incomplete_units_only_prove_enabled_features() {
        let features = BTreeSet::from(["one".to_owned()]);
        let context = CfgContext::new(&[], Some(&features)).with_feature_certainty(false);
        let evaluator = CfgEvaluator::new(&context);
        for (source, expected) in [
            ("feature = \"one\"", CfgDecision::True),
            ("feature = \"two\"", CfgDecision::Unknown),
            ("proc_macro", CfgDecision::Unknown),
            ("test", CfgDecision::Unknown),
            ("target_has_atomic=\"ptr\"", CfgDecision::Unknown),
            ("not(target_thread_local)", CfgDecision::Unknown),
        ] {
            assert_eq!(
                evaluator.evaluate(&CfgExpression::parse(source).unwrap()),
                expected,
                "{source}"
            );
        }
    }

    #[test]
    fn preserves_unknown_custom_cfgs_through_boolean_operators() {
        let context = CfgContext::new(&[], None);
        let evaluator = CfgEvaluator::new(&context);

        assert_eq!(
            evaluator.evaluate(&CfgExpression::parse("custom_mode").expect("cfg")),
            CfgDecision::Unknown
        );
        assert_eq!(
            evaluator.evaluate(&CfgExpression::parse("not(custom_mode)").expect("cfg")),
            CfgDecision::Unknown
        );
        assert_eq!(
            evaluator.evaluate(&CfgExpression::parse("all(custom_mode, any())").expect("cfg")),
            CfgDecision::False
        );
        assert_eq!(
            evaluator.evaluate(&CfgExpression::parse("any(custom_mode, all())").expect("cfg")),
            CfgDecision::True
        );
    }

    #[test]
    fn evaluates_explicit_custom_flags_and_multiple_values() {
        let values = [
            CfgValue::new("custom_mode", None),
            CfgValue::new("backend", Some("fast".to_owned())),
            CfgValue::new("backend", Some("safe".to_owned())),
        ];
        let context = CfgContext::new(&values, None);
        let evaluator = CfgEvaluator::new(&context);

        assert_eq!(
            evaluator.evaluate_expression(&CfgExpression::parse("custom_mode").expect("flag")),
            CfgDecision::True
        );
        assert_eq!(
            evaluator.evaluate_expression(
                &CfgExpression::parse("backend = \"safe\"").expect("key/value")
            ),
            CfgDecision::True
        );
        assert_eq!(
            evaluator.evaluate_expression(
                &CfgExpression::parse("backend = \"other\"").expect("key/value")
            ),
            CfgDecision::False
        );
    }
}

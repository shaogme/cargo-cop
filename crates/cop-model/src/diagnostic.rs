use std::{
    borrow::Cow,
    error::Error,
    fmt,
    path::{Path, PathBuf},
    str::FromStr,
};

use crate::location::SourceSpan;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum RuleId {
    ModuleFileLayout,
    NoLintRelaxation,
    ItemSpacing,
    ItemTriviaOrder,
    ChildModuleVisibility,
    NoParentPathAttribute,
    NoPathAttributeInSrc,
    NoParentPrivateDependency,
    ChildModuleLineCount,
    CrateRootLineCount,
    ImplLocality,
    TraitImplLocality,
    PrivateFieldsForBehaviorTypes,
    PrivateConstants,
    PrivateStatics,
    ChildPublicFreeFunctions,
    DeclarationBeforeUse,
    ParameterLimit,
    TupleArity,
    NoInlineQualifiedPath,
    NoGlobImports,
    MergeCommonPrefixImports,
    ExternCrateAtScopeStart,
    ImportsAtScopeStart,
    OutOfLineModulesAtScopeStart,
    UseGroupSpacing,
    CfgInsideUseTree,
    UnnecessaryPubCrate,
    NoPubInVisibility,
    NoMemberPathDependencies,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnknownRuleId {
    value: String,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Severity {
    Warning,
    Error,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ToolErrorKind {
    Arguments,
    Manifest,
    Configuration,
    CargoMetadata,
    Io,
    Output,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum AnalysisIssueKind {
    ParserCoverage,
    InvalidMacroGrammar,
    UnsupportedMacroInput,
    MacroExpansionLimited,
    MacroMatcherNoArm,
    MacroMatcherAmbiguous,
    MacroMatcherLimited,
    MacroDefinitionInvalid,
    MacroCaptureInvalid,
    UnknownCfg,
    CfgSelectNoMatch,
    MacroGeneratedModule,
    DynamicInput,
    MissingModule,
    AmbiguousModule,
    ModuleCycle,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum DiagnosticKind {
    Rule(RuleId),
    Tool(ToolErrorKind),
    Analysis(AnalysisIssueKind),
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Diagnostic {
    kind: DiagnosticKind,
    severity: Severity,
    package: Option<String>,
    package_manifest_path: Option<PathBuf>,
    target: Option<String>,
    target_kind: Vec<String>,
    target_triple: Option<String>,
    span: Option<SourceSpan>,
    message: Cow<'static, str>,
    detail: Option<String>,
    namespace: Option<String>,
    cfg_condition: Option<String>,
}

impl RuleId {
    const ALL: [Self; 30] = [
        Self::ModuleFileLayout,
        Self::NoLintRelaxation,
        Self::ItemSpacing,
        Self::ItemTriviaOrder,
        Self::ChildModuleVisibility,
        Self::NoParentPathAttribute,
        Self::NoPathAttributeInSrc,
        Self::NoParentPrivateDependency,
        Self::ChildModuleLineCount,
        Self::CrateRootLineCount,
        Self::ImplLocality,
        Self::TraitImplLocality,
        Self::PrivateFieldsForBehaviorTypes,
        Self::PrivateConstants,
        Self::PrivateStatics,
        Self::ChildPublicFreeFunctions,
        Self::DeclarationBeforeUse,
        Self::ParameterLimit,
        Self::TupleArity,
        Self::NoInlineQualifiedPath,
        Self::NoGlobImports,
        Self::MergeCommonPrefixImports,
        Self::ExternCrateAtScopeStart,
        Self::ImportsAtScopeStart,
        Self::OutOfLineModulesAtScopeStart,
        Self::UseGroupSpacing,
        Self::CfgInsideUseTree,
        Self::UnnecessaryPubCrate,
        Self::NoPubInVisibility,
        Self::NoMemberPathDependencies,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ModuleFileLayout => "module_file_layout",
            Self::NoLintRelaxation => "no_lint_relaxation",
            Self::ItemSpacing => "item_spacing",
            Self::ItemTriviaOrder => "item_trivia_order",
            Self::ChildModuleVisibility => "child_module_visibility",
            Self::NoParentPathAttribute => "no_parent_path_attribute",
            Self::NoPathAttributeInSrc => "no_path_attribute_in_src",
            Self::NoParentPrivateDependency => "no_parent_private_dependency",
            Self::ChildModuleLineCount => "child_module_line_count",
            Self::CrateRootLineCount => "crate_root_line_count",
            Self::ImplLocality => "impl_locality",
            Self::TraitImplLocality => "trait_impl_locality",
            Self::PrivateFieldsForBehaviorTypes => "private_fields_for_behavior_types",
            Self::PrivateConstants => "private_constants",
            Self::PrivateStatics => "private_statics",
            Self::ChildPublicFreeFunctions => "child_public_free_functions",
            Self::DeclarationBeforeUse => "declaration_before_use",
            Self::ParameterLimit => "parameter_limit",
            Self::TupleArity => "tuple_arity",
            Self::NoInlineQualifiedPath => "no_inline_qualified_path",
            Self::NoGlobImports => "no_glob_imports",
            Self::MergeCommonPrefixImports => "merge_common_prefix_imports",
            Self::ExternCrateAtScopeStart => "extern_crate_at_scope_start",
            Self::ImportsAtScopeStart => "imports_at_scope_start",
            Self::OutOfLineModulesAtScopeStart => "out_of_line_modules_at_scope_start",
            Self::UseGroupSpacing => "use_group_spacing",
            Self::CfgInsideUseTree => "cfg_inside_use_tree",
            Self::UnnecessaryPubCrate => "unnecessary_pub_crate",
            Self::NoPubInVisibility => "no_pub_in_visibility",
            Self::NoMemberPathDependencies => "no_member_path_dependencies",
        }
    }

    pub fn all() -> &'static [Self] {
        &Self::ALL
    }
}

impl FromStr for RuleId {
    type Err = UnknownRuleId;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|rule| rule.as_str() == value)
            .ok_or_else(|| UnknownRuleId {
                value: value.to_owned(),
            })
    }
}

impl UnknownRuleId {
    pub fn value(&self) -> &str {
        &self.value
    }
}

impl fmt::Display for UnknownRuleId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "unknown rule ID: {}", self.value)
    }
}

impl Error for UnknownRuleId {}

impl fmt::Display for RuleId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

impl fmt::Display for Severity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl ToolErrorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Arguments => "arguments",
            Self::Manifest => "manifest",
            Self::Configuration => "configuration",
            Self::CargoMetadata => "cargo_metadata",
            Self::Io => "io",
            Self::Output => "output",
        }
    }
}

impl AnalysisIssueKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ParserCoverage => "parser_coverage",
            Self::InvalidMacroGrammar => "invalid_macro_grammar",
            Self::UnsupportedMacroInput => "unsupported_macro_input",
            Self::MacroExpansionLimited => "macro_expansion_limited",
            Self::MacroMatcherNoArm => "macro_matcher_no_arm",
            Self::MacroMatcherAmbiguous => "macro_matcher_ambiguous",
            Self::MacroMatcherLimited => "macro_matcher_limited",
            Self::MacroDefinitionInvalid => "macro_definition_invalid",
            Self::MacroCaptureInvalid => "macro_capture_invalid",
            Self::UnknownCfg => "unknown_cfg",
            Self::CfgSelectNoMatch => "cfg_select_no_match",
            Self::MacroGeneratedModule => "macro_generated_module",
            Self::DynamicInput => "dynamic_input",
            Self::MissingModule => "missing_module",
            Self::AmbiguousModule => "ambiguous_module",
            Self::ModuleCycle => "module_cycle",
        }
    }
}

impl DiagnosticKind {
    pub fn rule_id(self) -> Option<RuleId> {
        match self {
            Self::Rule(rule_id) => Some(rule_id),
            Self::Tool(_) | Self::Analysis(_) => None,
        }
    }

    pub fn is_tool_error(self) -> bool {
        matches!(self, Self::Tool(_))
    }

    pub fn is_analysis_issue(self) -> bool {
        matches!(self, Self::Analysis(_))
    }
}

impl Diagnostic {
    pub fn rule(rule_id: RuleId, severity: Severity, message: Cow<'static, str>) -> Self {
        Self::new(DiagnosticKind::Rule(rule_id), severity, message)
    }

    pub fn tool(error_kind: ToolErrorKind, message: Cow<'static, str>) -> Self {
        Self::new(DiagnosticKind::Tool(error_kind), Severity::Error, message)
    }

    pub fn analysis(
        issue_kind: AnalysisIssueKind,
        severity: Severity,
        message: Cow<'static, str>,
    ) -> Self {
        Self::new(DiagnosticKind::Analysis(issue_kind), severity, message)
    }

    pub fn with_package(mut self, package: impl Into<String>) -> Self {
        self.package = Some(package.into());
        self
    }

    pub fn with_package_manifest_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.package_manifest_path = Some(path.into());
        self
    }

    pub fn with_target(mut self, target: impl Into<String>) -> Self {
        self.target = Some(target.into());
        self
    }

    pub fn with_target_kind(mut self, target_kind: Vec<String>) -> Self {
        self.target_kind = target_kind;
        self.target_kind.sort();
        self.target_kind.dedup();
        self
    }

    pub fn with_target_triple(mut self, target_triple: impl Into<String>) -> Self {
        self.target_triple = Some(target_triple.into());
        self
    }

    pub fn with_span(mut self, span: SourceSpan) -> Self {
        self.span = Some(span);
        self
    }

    pub fn with_namespace(mut self, namespace: impl Into<String>) -> Self {
        self.namespace = Some(namespace.into());
        self
    }

    pub fn with_cfg_condition(mut self, cfg_condition: impl Into<String>) -> Self {
        self.cfg_condition = Some(cfg_condition.into());
        self
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn kind(&self) -> DiagnosticKind {
        self.kind
    }

    pub fn severity(&self) -> Severity {
        self.severity
    }

    pub fn package(&self) -> Option<&str> {
        self.package.as_deref()
    }

    pub fn package_manifest_path(&self) -> Option<&Path> {
        self.package_manifest_path.as_deref()
    }

    pub fn target(&self) -> Option<&str> {
        self.target.as_deref()
    }

    pub fn target_kind(&self) -> &[String] {
        &self.target_kind
    }

    pub fn target_triple(&self) -> Option<&str> {
        self.target_triple.as_deref()
    }

    pub fn span(&self) -> Option<&SourceSpan> {
        self.span.as_ref()
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    pub fn namespace(&self) -> Option<&str> {
        self.namespace.as_deref()
    }

    pub fn cfg_condition(&self) -> Option<&str> {
        self.cfg_condition.as_deref()
    }

    fn new(kind: DiagnosticKind, severity: Severity, message: Cow<'static, str>) -> Self {
        Self {
            kind,
            severity,
            package: None,
            package_manifest_path: None,
            target: None,
            target_kind: Vec::new(),
            target_triple: None,
            span: None,
            message,
            detail: None,
            namespace: None,
            cfg_condition: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::{Diagnostic, RuleId, Severity};

    #[test]
    fn retains_static_messages_as_borrowed_and_owned_messages_as_owned() {
        let borrowed = Diagnostic::rule(
            RuleId::ModuleFileLayout,
            Severity::Warning,
            Cow::Borrowed("static"),
        );
        let owned = Diagnostic::rule(
            RuleId::ModuleFileLayout,
            Severity::Warning,
            Cow::Owned(String::from("formatted")),
        );

        assert!(matches!(borrowed.message, Cow::Borrowed("static")));
        assert!(matches!(owned.message, Cow::Owned(message) if message == "formatted"));
    }

    #[test]
    fn rule_ids_round_trip_to_their_stable_names() {
        for rule_id in RuleId::all() {
            assert_eq!(
                rule_id.as_str().parse::<RuleId>().expect("known rule ID"),
                *rule_id
            );
        }
        assert_eq!(RuleId::PrivateConstants.as_str(), "private_constants");
        assert_eq!(RuleId::PrivateStatics.as_str(), "private_statics");
    }
}

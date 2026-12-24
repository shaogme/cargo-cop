use std::{ops::Range, sync::Arc};

use cop_cfg::CfgExpression;

use crate::{
    ast::{MacroDefinitionArm, MacroDefinitionId, MacroDefinitionState, MacroMatcherOutcome},
    Delimiter, RustEdition, Token, TokenKind,
};

/// A configuration predicate candidate retained from a resolved `cfg!` call.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CfgCandidate {
    predicate: Option<CfgExpression>,
    predicate_bounds: Range<usize>,
    error_offset: Option<usize>,
}

/// Identifies the assembly macro form selected by resolved macro identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AssemblyMacroKind {
    /// Inline assembly emitted as an expression.
    Inline,
    /// Assembly emitted at module scope.
    Global,
    /// Assembly emitted in a naked function body.
    Naked,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LogMacroProfile {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
    Log,
    LogEnabled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TracingMacroProfile {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
    Event,
    Span,
    TraceSpan,
    DebugSpan,
    InfoSpan,
    WarnSpan,
    ErrorSpan,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AnyhowMacroProfile {
    Anyhow,
    Bail,
    Ensure,
    FormatErr,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TokioMacroProfile {
    Join,
    TryJoin,
    Select,
    SelectCfg,
    Pin,
    TaskLocal,
}

/// Grammar shape used to parse a macro input after its identity is resolved.
///
/// This key describes syntax only; it does not identify a macro or prove that the
/// invocation is valid Rust.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum MacroParserProfile {
    /// One required expression followed by optional format arguments.
    Assert,
    /// An expression, a pattern, and optional assertion message arguments.
    AssertMatches,
    /// A configuration predicate handled by the analysis layer.
    Cfg,
    /// Ordered configuration predicates with expression or item payloads.
    CfgSelect,
    /// The declarations accepted by `thread_local!`.
    ThreadLocal,
    /// A single source expression whose expansion may introduce items.
    Include,
    /// A comma-separated list of expressions.
    Expressions,
    /// A comma-separated list of literals.
    Literals,
    /// Arbitrary token trees that are retained without expression analysis.
    Tokens,
    /// An invocation with no input tokens.
    Empty,
    /// The optional message grammar accepted by `unreachable!`.
    Unreachable,
    /// A single expression with an optional trailing comma.
    SingleTrailing,
    /// The target-only or target-plus-format grammar accepted by `writeln!`.
    WriteLine,
    /// Two required expressions followed by optional format arguments.
    AssertEq,
    /// Two required expressions followed by optional format arguments.
    AssertNe,
    /// An expression, a pattern, and an optional guard expression.
    Matches,
    /// A format string followed by formatting arguments.
    Format,
    /// A format string followed by formatting arguments, or an empty invocation.
    FormatLine,
    /// A panic message whose single-expression form depends on the Rust edition.
    Panic,
    /// A formatting target, a format string, and formatting arguments.
    Write,
    /// The logging-style error format grammar.
    Error,
    /// A comma-separated expression list or repeated expression.
    Vec,
    /// One or two string-literal arguments.
    Env,
    /// The supported JSON-like object and array grammar.
    Json,
    /// An explicitly resolved log macro input grammar.
    Log(LogMacroProfile),
    /// An explicitly resolved tracing macro input grammar.
    Tracing(TracingMacroProfile),
    /// An explicitly resolved anyhow macro input grammar.
    Anyhow(AnyhowMacroProfile),
    /// An explicitly resolved Tokio macro input grammar.
    Tokio(TokioMacroProfile),
    /// The static-loader declaration grammar.
    StaticLoader,
    /// A single required expression.
    SingleExpression,
    /// A type followed by a field access path.
    OffsetOf,
    /// One string or byte-string literal.
    StringLiteral,
    /// Rust operands for an assembly macro, excluding template and control syntax.
    Assembly(AssemblyMacroKind),
}

/// Records an input limitation or an expansion effect of a macro invocation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MacroInputLimit {
    /// The macro can inject source items that are unavailable to this parser.
    SourceExpansion,
    /// One or more assembly operands are outside the supported syntax subset.
    AssemblyOperand,
    /// The compiler version predates the selected public macro path.
    CompilerVersion,
    /// The selected public macro path is unavailable for this target.
    Target,
    /// The resolved crate release is outside the audited parser catalog.
    UnsupportedVersion,
    /// A profile contains a fragment whose syntax is not modeled.
    UnsupportedFragment,
    /// The macro input affects control flow that is not modeled.
    ControlFlow,
    /// The macro introduces a local binding whose scope is not modeled.
    LocalBinding,
    /// The macro introduces declarations that are not added to the source index.
    GeneratedDeclaration,
    /// The macro's behavior depends on an unresolved dependency feature.
    FeatureVariant,
    /// The resolved dependency does not enable a required macro feature.
    DependencyFeatureUnavailable,
    /// The macro reads the build environment, whose value is unavailable here.
    EnvironmentRead,
    /// The macro reads an external file value. This does not itself obscure Rust input syntax.
    FileRead,
    /// The dependency identity needed to select a third-party profile is unavailable.
    DependencyIdentity,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MacroAnalysisCoverage {
    Complete,
    Limited(Vec<MacroInputLimit>),
}

/// A resolved local macro definition supplied explicitly to the syntax parser.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalMacroBinding {
    definition: MacroDefinitionId,
    state: MacroDefinitionState,
    edition: RustEdition,
    arms: Arc<[MacroDefinitionArm]>,
    identity_candidates: Arc<[MacroDefinitionId]>,
    identity_uncertain: bool,
    definition_crate_root: Option<String>,
}

/// Values identifying the selected compilation context that owns a macro definition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MacroProviderContextData {
    pub stable_identity: String,
    pub package_id: String,
    pub compilation_unit_id: String,
    pub target_triple: String,
    pub host_target: bool,
    pub crate_root: String,
}

/// The selected compilation context that owns an exported macro definition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MacroProviderContext {
    stable_identity: String,
    package_id: String,
    compilation_unit_id: String,
    target_triple: String,
    host_target: bool,
    crate_root: String,
}

/// A definition-edition-aware macro program with its provider identity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MacroMatcherBinding {
    state: MacroDefinitionState,
    edition: RustEdition,
    arms: Arc<[MacroDefinitionArm]>,
    definition_crate_root: Option<String>,
    provider_context: Option<MacroProviderContext>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum MacroInputBindingKind {
    Fixed {
        grammar: MacroParserProfile,
        limit: Option<MacroInputLimit>,
        coverage_limits: Vec<MacroInputLimit>,
    },
    LocalMatcher(LocalMacroBinding),
    MacroMatcher(MacroMatcherBinding),
    ExternalDefinitionUnavailable {
        dependency: String,
    },
    ExternalIdentityUncertain {
        dependency: String,
    },
    ThirdPartyIdentityUnknown {
        dependency: String,
    },
}

/// Binds a macro call's source range to an explicitly resolved grammar.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MacroProfileBinding {
    call_bounds: Range<usize>,
    kind: MacroInputBindingKind,
}

/// Describes how a macro input is represented in the syntax tree.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MacroInputParseResult {
    /// Retains the predicate of a resolved cfg macro for configuration analysis.
    CfgCandidate(CfgCandidate),
    /// The entire source input matched the resolved grammar.
    Parsed(MacroParserProfile),
    /// The caller provided no grammar binding for this invocation.
    Unbound,
    /// The invocation may resolve to a dependency macro whose definition is unavailable.
    ExternalDefinitionUnavailable { dependency: String },
    /// The dependency macro is known, but its workspace definition context is uncertain.
    ExternalIdentityUncertain { dependency: String },
    /// A known third-party macro candidate has no unique resolved package identity.
    ThirdPartyIdentityUnknown { dependency: String },
    /// A grammar binding was present, but the input did not match it.
    InvalidGrammar,
    /// The input is known but has a specific unsupported effect or fragment.
    Limited(MacroInputLimit),
    /// The invocation matched a resolved macro definition.
    Matcher(MacroMatcherOutcome),
}

impl MacroProfileBinding {
    /// Create a binding for the full macro invocation range.
    pub fn new(call_bounds: Range<usize>, grammar: MacroParserProfile) -> Self {
        Self {
            call_bounds,
            kind: MacroInputBindingKind::Fixed {
                grammar,
                limit: None,
                coverage_limits: Vec::new(),
            },
        }
    }

    /// Create a binding for a known macro path that cannot be analyzed here.
    pub fn limited(
        call_bounds: Range<usize>,
        grammar: MacroParserProfile,
        limit: MacroInputLimit,
    ) -> Self {
        Self {
            call_bounds,
            kind: MacroInputBindingKind::Fixed {
                grammar,
                limit: Some(limit),
                coverage_limits: Vec::new(),
            },
        }
    }

    pub fn with_coverage_limits(mut self, coverage_limits: Vec<MacroInputLimit>) -> Self {
        if let MacroInputBindingKind::Fixed {
            coverage_limits: current,
            ..
        } = &mut self.kind
        {
            *current = coverage_limits;
        }
        self
    }

    /// Create a binding for a resolved local `macro_rules!` definition.
    pub fn local_matcher(call_bounds: Range<usize>, definition: LocalMacroBinding) -> Self {
        Self {
            call_bounds,
            kind: MacroInputBindingKind::LocalMatcher(definition),
        }
    }

    /// Create a matcher binding whose source identity belongs to another crate.
    pub fn macro_matcher(call_bounds: Range<usize>, matcher: MacroMatcherBinding) -> Self {
        Self {
            call_bounds,
            kind: MacroInputBindingKind::MacroMatcher(matcher),
        }
    }

    /// Retain a dependency macro identity when its source definition is unavailable.
    pub fn external_definition_unavailable(
        call_bounds: Range<usize>,
        dependency: impl Into<String>,
    ) -> Self {
        Self {
            call_bounds,
            kind: MacroInputBindingKind::ExternalDefinitionUnavailable {
                dependency: dependency.into(),
            },
        }
    }

    /// Retain an external macro call whose provider identity cannot be proven.
    pub fn external_identity_uncertain(
        call_bounds: Range<usize>,
        dependency: impl Into<String>,
    ) -> Self {
        Self {
            call_bounds,
            kind: MacroInputBindingKind::ExternalIdentityUncertain {
                dependency: dependency.into(),
            },
        }
    }

    pub fn third_party_identity_unknown(
        call_bounds: Range<usize>,
        dependency: impl Into<String>,
    ) -> Self {
        Self {
            call_bounds,
            kind: MacroInputBindingKind::ThirdPartyIdentityUnknown {
                dependency: dependency.into(),
            },
        }
    }

    /// Return the full call range used to match this binding during parsing.
    pub fn call_bounds(&self) -> Range<usize> {
        self.call_bounds.clone()
    }

    /// Return the input grammar selected for this call.
    pub fn grammar(&self) -> MacroParserProfile {
        match &self.kind {
            MacroInputBindingKind::Fixed { grammar, .. } => *grammar,
            MacroInputBindingKind::LocalMatcher(_)
            | MacroInputBindingKind::MacroMatcher(_)
            | MacroInputBindingKind::ExternalDefinitionUnavailable { .. }
            | MacroInputBindingKind::ExternalIdentityUncertain { .. }
            | MacroInputBindingKind::ThirdPartyIdentityUnknown { .. } => MacroParserProfile::Tokens,
        }
    }

    /// Return the known limitation that prevents parsing, if any.
    pub fn limit(&self) -> Option<MacroInputLimit> {
        match &self.kind {
            MacroInputBindingKind::Fixed { limit, .. } => *limit,
            MacroInputBindingKind::LocalMatcher(_)
            | MacroInputBindingKind::MacroMatcher(_)
            | MacroInputBindingKind::ExternalDefinitionUnavailable { .. }
            | MacroInputBindingKind::ExternalIdentityUncertain { .. }
            | MacroInputBindingKind::ThirdPartyIdentityUnknown { .. } => None,
        }
    }

    pub fn coverage_limits(&self) -> &[MacroInputLimit] {
        match &self.kind {
            MacroInputBindingKind::Fixed {
                coverage_limits, ..
            } => coverage_limits,
            MacroInputBindingKind::LocalMatcher(_)
            | MacroInputBindingKind::MacroMatcher(_)
            | MacroInputBindingKind::ExternalDefinitionUnavailable { .. }
            | MacroInputBindingKind::ExternalIdentityUncertain { .. }
            | MacroInputBindingKind::ThirdPartyIdentityUnknown { .. } => &[],
        }
    }

    /// Return the local matcher definition selected for this invocation, if any.
    pub fn local_definition(&self) -> Option<&LocalMacroBinding> {
        match &self.kind {
            MacroInputBindingKind::Fixed { .. } => None,
            MacroInputBindingKind::LocalMatcher(definition) => Some(definition),
            MacroInputBindingKind::MacroMatcher(_) => None,
            MacroInputBindingKind::ExternalDefinitionUnavailable { .. }
            | MacroInputBindingKind::ExternalIdentityUncertain { .. }
            | MacroInputBindingKind::ThirdPartyIdentityUnknown { .. } => None,
        }
    }

    /// Return a matcher program without its definition identity, if one is bound.
    pub fn matcher_definition(&self) -> Option<&MacroMatcherBinding> {
        match &self.kind {
            MacroInputBindingKind::MacroMatcher(matcher) => Some(matcher),
            MacroInputBindingKind::Fixed { .. }
            | MacroInputBindingKind::LocalMatcher(_)
            | MacroInputBindingKind::ExternalDefinitionUnavailable { .. }
            | MacroInputBindingKind::ExternalIdentityUncertain { .. }
            | MacroInputBindingKind::ThirdPartyIdentityUnknown { .. } => None,
        }
    }

    /// Return whether a local matcher binding has ambiguous source identity.
    pub fn matcher_identity_is_uncertain(&self) -> bool {
        matches!(&self.kind, MacroInputBindingKind::LocalMatcher(binding) if binding.identity_is_uncertain())
    }

    /// Return the dependency owning an unresolved external macro, if known.
    pub fn external_dependency(&self) -> Option<&str> {
        match &self.kind {
            MacroInputBindingKind::ExternalDefinitionUnavailable { dependency }
            | MacroInputBindingKind::ExternalIdentityUncertain { dependency } => Some(dependency),
            MacroInputBindingKind::Fixed { .. }
            | MacroInputBindingKind::LocalMatcher(_)
            | MacroInputBindingKind::MacroMatcher(_)
            | MacroInputBindingKind::ThirdPartyIdentityUnknown { .. } => None,
        }
    }

    pub fn third_party_identity_unknown_dependency(&self) -> Option<&str> {
        match &self.kind {
            MacroInputBindingKind::ThirdPartyIdentityUnknown { dependency } => Some(dependency),
            MacroInputBindingKind::Fixed { .. }
            | MacroInputBindingKind::LocalMatcher(_)
            | MacroInputBindingKind::MacroMatcher(_)
            | MacroInputBindingKind::ExternalDefinitionUnavailable { .. }
            | MacroInputBindingKind::ExternalIdentityUncertain { .. } => None,
        }
    }

    /// Return whether the external identity is uncertain instead of unavailable.
    pub fn external_identity_is_uncertain(&self) -> bool {
        matches!(
            &self.kind,
            MacroInputBindingKind::ExternalIdentityUncertain { .. }
        )
    }
}

impl LocalMacroBinding {
    /// Create a resolved local definition binding using stable source coordinates.
    pub fn new(
        definition: MacroDefinitionId,
        state: MacroDefinitionState,
        edition: RustEdition,
        arms: Vec<MacroDefinitionArm>,
    ) -> Self {
        Self::from_shared(definition, state, edition, Arc::from(arms))
    }

    /// Create a resolved local definition binding that shares its matcher program.
    pub fn from_shared(
        definition: MacroDefinitionId,
        state: MacroDefinitionState,
        edition: RustEdition,
        arms: Arc<[MacroDefinitionArm]>,
    ) -> Self {
        Self {
            identity_candidates: Arc::from([definition.clone()]),
            definition,
            state,
            edition,
            arms,
            identity_uncertain: false,
            definition_crate_root: None,
        }
    }

    /// Mark a binding whose configured or imported candidates are not unique.
    pub fn with_uncertain_identity(mut self) -> Self {
        self.identity_uncertain = true;
        self
    }

    pub fn with_definition_crate_root(mut self, crate_root: impl Into<String>) -> Self {
        self.definition_crate_root = Some(crate_root.into());
        self
    }

    /// Record every stable source candidate that prevents a unique resolution.
    pub fn with_identity_candidates(mut self, mut candidates: Vec<MacroDefinitionId>) -> Self {
        candidates.push(self.definition.clone());
        candidates.sort_by_key(|candidate| {
            let bounds = candidate.bounds();
            (candidate.source_instance(), (bounds.start, bounds.end))
        });
        candidates.dedup();
        self.identity_candidates = Arc::from(candidates);
        self.identity_uncertain |= self.identity_candidates.len() > 1;
        self
    }

    /// Return the stable identity of this source definition.
    pub fn definition(&self) -> &MacroDefinitionId {
        &self.definition
    }

    /// Return the static matcher analysis result for this definition.
    pub fn state(&self) -> MacroDefinitionState {
        self.state
    }

    /// Return the edition of the crate containing the definition.
    pub fn edition(&self) -> RustEdition {
        self.edition
    }

    /// Return the source-ordered matcher arms.
    pub fn arms(&self) -> &[MacroDefinitionArm] {
        &self.arms
    }

    /// Clone the matcher program without carrying local source identity.
    pub fn matcher_binding(&self) -> MacroMatcherBinding {
        let binding =
            MacroMatcherBinding::from_shared(self.state, self.edition, Arc::clone(&self.arms));
        self.definition_crate_root
            .as_ref()
            .map_or(binding.clone(), |root| {
                binding.with_definition_crate_root(root.clone())
            })
    }

    /// Return whether multiple configured candidates prevent a unique binding.
    pub fn identity_is_uncertain(&self) -> bool {
        self.identity_uncertain
    }

    /// Return the sorted source identities considered during resolution.
    pub fn identity_candidates(&self) -> &[MacroDefinitionId] {
        &self.identity_candidates
    }
}

impl MacroMatcherBinding {
    /// Create a matcher program for an already parsed macro definition.
    pub fn new(
        state: MacroDefinitionState,
        edition: RustEdition,
        arms: Vec<MacroDefinitionArm>,
    ) -> Self {
        Self::from_shared(state, edition, Arc::from(arms))
    }

    /// Create a matcher program that shares its immutable arm storage.
    pub fn from_shared(
        state: MacroDefinitionState,
        edition: RustEdition,
        arms: Arc<[MacroDefinitionArm]>,
    ) -> Self {
        Self {
            state,
            edition,
            arms,
            definition_crate_root: None,
            provider_context: None,
        }
    }

    pub fn state(&self) -> MacroDefinitionState {
        self.state
    }

    pub fn edition(&self) -> RustEdition {
        self.edition
    }

    pub fn arms(&self) -> &[MacroDefinitionArm] {
        &self.arms
    }

    pub fn with_definition_crate_root(mut self, crate_root: impl Into<String>) -> Self {
        self.definition_crate_root = Some(crate_root.into());
        self
    }

    pub fn with_provider_context(mut self, context: MacroProviderContext) -> Self {
        self.definition_crate_root = Some(context.crate_root.clone());
        self.provider_context = Some(context);
        self
    }

    pub fn definition_crate_root(&self) -> Option<&str> {
        self.definition_crate_root.as_deref()
    }

    pub fn provider_context(&self) -> Option<&MacroProviderContext> {
        self.provider_context.as_ref()
    }
}

impl MacroProviderContext {
    pub fn new(data: MacroProviderContextData) -> Self {
        Self {
            stable_identity: data.stable_identity,
            package_id: data.package_id,
            compilation_unit_id: data.compilation_unit_id,
            target_triple: data.target_triple,
            host_target: data.host_target,
            crate_root: data.crate_root,
        }
    }

    pub fn stable_identity(&self) -> &str {
        &self.stable_identity
    }

    pub fn package_id(&self) -> &str {
        &self.package_id
    }

    pub fn compilation_unit_id(&self) -> &str {
        &self.compilation_unit_id
    }

    pub fn target_triple(&self) -> &str {
        &self.target_triple
    }

    pub fn is_host_target(&self) -> bool {
        self.host_target
    }

    pub fn crate_root(&self) -> &str {
        &self.crate_root
    }
}

impl CfgCandidate {
    /// Create a candidate with its parsed predicate and source bounds.
    pub fn new(
        predicate: Option<CfgExpression>,
        predicate_bounds: Range<usize>,
        error_offset: Option<usize>,
    ) -> Self {
        Self {
            predicate,
            predicate_bounds,
            error_offset,
        }
    }

    /// Return the parsed predicate, or `None` when predicate parsing failed.
    pub fn predicate(&self) -> Option<&CfgExpression> {
        self.predicate.as_ref()
    }

    /// Return the byte range occupied by the predicate input.
    pub fn predicate_bounds(&self) -> Range<usize> {
        self.predicate_bounds.clone()
    }

    /// Return the byte offset where predicate parsing failed, if any.
    pub fn error_offset(&self) -> Option<usize> {
        self.error_offset
    }
}

/// A lossless token-tree view of a macro argument.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MacroTokenTree {
    /// A token that is not an opening delimiter group.
    Leaf {
        /// The lexical kind of this token.
        kind: TokenKind,
        /// The token's byte range in the source file.
        bounds: Range<usize>,
    },
    /// A delimited token group and its recursively parsed children.
    Group {
        /// The delimiter surrounding the group contents.
        delimiter: Delimiter,
        /// The byte range from the opening through closing delimiter.
        bounds: Range<usize>,
        /// Nested token trees inside this group.
        children: Vec<MacroTokenTree>,
    },
}

/// The syntax representation of a macro invocation's input.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MacroInput {
    delimiter: Delimiter,
    bounds: Range<usize>,
    trees: Vec<MacroTokenTree>,
    status: MacroInputParseResult,
    balanced: bool,
}

struct MacroTreeReader<'a> {
    tokens: &'a [Token],
    delimiter_pairs: &'a [Option<usize>],
    range_start: usize,
}

impl MacroTreeReader<'_> {
    fn read_trees(
        &self,
        index: &mut usize,
        end: usize,
        balanced: &mut bool,
    ) -> Vec<MacroTokenTree> {
        let mut trees = Vec::new();
        while *index < end {
            let Some(token) = self.tokens.get(*index) else {
                *balanced = false;
                break;
            };
            if let TokenKind::OpenDelimiter(delimiter) = token.kind() {
                if let Some(close) = self
                    .delimiter_pairs
                    .get(*index - self.range_start)
                    .copied()
                    .flatten()
                    .filter(|close| *close < end)
                {
                    let open_index = *index;
                    let mut child_index = open_index + 1;
                    let children = self.read_trees(&mut child_index, close, balanced);
                    let close_token = &self.tokens[close];
                    trees.push(MacroTokenTree::Group {
                        delimiter: *delimiter,
                        bounds: token.start()..close_token.end(),
                        children,
                    });
                    *index = close + 1;
                    continue;
                }
                *balanced = false;
            }
            trees.push(MacroTokenTree::Leaf {
                kind: token.kind().clone(),
                bounds: token.start()..token.end(),
            });
            *index += 1;
        }
        trees
    }
}

impl MacroInput {
    pub(crate) fn from_tokens(
        tokens: &[Token],
        bounds: Range<usize>,
        status: MacroInputParseResult,
    ) -> Self {
        let token_range = Self::token_range(tokens, &bounds);
        let Some(range) = token_range else {
            return Self {
                delimiter: Delimiter::Parenthesis,
                bounds,
                trees: Vec::new(),
                status: Self::malformed_status(status),
                balanced: false,
            };
        };
        let Some(TokenKind::OpenDelimiter(delimiter)) = tokens.get(range.start).map(Token::kind)
        else {
            return Self {
                delimiter: Delimiter::Parenthesis,
                bounds,
                trees: Vec::new(),
                status: Self::malformed_status(status),
                balanced: false,
            };
        };
        let Some(close_index) = range.end.checked_sub(1) else {
            return Self {
                delimiter: *delimiter,
                bounds,
                trees: Vec::new(),
                status: Self::malformed_status(status),
                balanced: false,
            };
        };
        let (delimiter_pairs, well_formed) = Self::delimiter_pairs(tokens, range.start, range.end);
        let balanced =
            delimiter_pairs.first().copied().flatten() == Some(close_index) && well_formed;
        let mut index = range.start + 1;
        let mut tree_balanced = balanced;
        let reader = MacroTreeReader {
            tokens,
            delimiter_pairs: &delimiter_pairs,
            range_start: range.start,
        };
        let trees = reader.read_trees(&mut index, close_index, &mut tree_balanced);
        let balanced = balanced && tree_balanced;
        Self {
            delimiter: *delimiter,
            bounds,
            trees,
            status: if balanced {
                status
            } else {
                Self::malformed_status(status)
            },
            balanced,
        }
    }

    fn malformed_status(status: MacroInputParseResult) -> MacroInputParseResult {
        match status {
            MacroInputParseResult::Unbound => MacroInputParseResult::Unbound,
            unavailable @ MacroInputParseResult::ExternalDefinitionUnavailable { .. } => {
                unavailable
            }
            uncertain @ MacroInputParseResult::ExternalIdentityUncertain { .. } => uncertain,
            unknown @ MacroInputParseResult::ThirdPartyIdentityUnknown { .. } => unknown,
            limited @ MacroInputParseResult::Limited(
                MacroInputLimit::CompilerVersion
                | MacroInputLimit::Target
                | MacroInputLimit::DependencyFeatureUnavailable,
            ) => limited,
            MacroInputParseResult::Matcher(_) => {
                MacroInputParseResult::Matcher(MacroMatcherOutcome::InputMalformed)
            }
            _ => MacroInputParseResult::InvalidGrammar,
        }
    }

    fn token_range(tokens: &[Token], bounds: &Range<usize>) -> Option<Range<usize>> {
        let start = tokens
            .iter()
            .position(|token| token.start() == bounds.start)?;
        let end = tokens
            .iter()
            .enumerate()
            .skip(start)
            .find(|(_, token)| token.end() == bounds.end)
            .map(|(index, _)| index + 1)?;
        (start < end).then_some(start..end)
    }

    fn delimiter_pairs(tokens: &[Token], start: usize, end: usize) -> (Vec<Option<usize>>, bool) {
        let mut pairs = vec![None; end - start];
        let mut stack = Vec::new();
        let mut balanced = true;
        for (index, token) in tokens.iter().enumerate().take(end).skip(start) {
            match token.kind() {
                TokenKind::OpenDelimiter(delimiter) => stack.push((index, *delimiter)),
                TokenKind::CloseDelimiter(delimiter)
                    if stack.last().is_some_and(|(_, open)| open == delimiter) =>
                {
                    if let Some((open_index, _)) = stack.pop() {
                        pairs[open_index - start] = Some(index);
                    }
                }
                TokenKind::CloseDelimiter(delimiter) => {
                    balanced = false;
                    if let Some(position) = stack.iter().rposition(|(_, open)| open == delimiter) {
                        let (open_index, _) = stack[position];
                        stack.truncate(position);
                        pairs[open_index - start] = Some(index);
                    }
                }
                _ => {}
            }
        }
        balanced &= stack.is_empty();
        (pairs, balanced)
    }

    /// Return the outer delimiter used by the invocation.
    pub fn delimiter(&self) -> Delimiter {
        self.delimiter
    }

    /// Return the byte range occupied by the macro input including delimiters.
    pub fn bounds(&self) -> Range<usize> {
        self.bounds.clone()
    }

    /// Return the top-level token trees inside the input delimiters.
    pub fn trees(&self) -> &[MacroTokenTree] {
        &self.trees
    }

    /// Return the grammar or limitation status assigned to this input.
    pub fn status(&self) -> &MacroInputParseResult {
        &self.status
    }

    /// Report whether all input delimiters were balanced.
    pub fn is_balanced(&self) -> bool {
        self.balanced
    }
}

impl MacroTokenTree {
    /// Return the byte range occupied by this token or token group.
    pub fn bounds(&self) -> Range<usize> {
        match self {
            Self::Leaf { bounds, .. } | Self::Group { bounds, .. } => bounds.clone(),
        }
    }

    /// Return the delimiter when this tree is a group.
    pub fn delimiter(&self) -> Option<Delimiter> {
        match self {
            Self::Group { delimiter, .. } => Some(*delimiter),
            Self::Leaf { .. } => None,
        }
    }

    /// Return the lexical kind when this tree is a leaf token.
    pub fn kind(&self) -> Option<&TokenKind> {
        match self {
            Self::Leaf { kind, .. } => Some(kind),
            Self::Group { .. } => None,
        }
    }

    /// Return the nested trees, or an empty slice for a leaf token.
    pub fn children(&self) -> &[MacroTokenTree] {
        match self {
            Self::Group { children, .. } => children,
            Self::Leaf { .. } => &[],
        }
    }
}

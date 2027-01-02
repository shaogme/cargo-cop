use std::ops::Range;

use crate::{Delimiter, TokenKind};

/// A stable source key for a macro definition within one source instance.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MacroDefinitionId {
    source_instance: usize,
    bounds: Range<usize>,
    expansion_id: Option<String>,
}

/// A fragment kind accepted by a `macro_rules!` matcher.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MacroFragmentSpecifier {
    Block,
    Expr,
    Expr2021,
    Ident,
    Item,
    Lifetime,
    Literal,
    Meta,
    Pat,
    PatParam,
    Path,
    Stmt,
    TokenTree,
    Type,
    Visibility,
}

impl MacroFragmentSpecifier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Block => "block",
            Self::Expr => "expr",
            Self::Expr2021 => "expr_2021",
            Self::Ident => "ident",
            Self::Item => "item",
            Self::Lifetime => "lifetime",
            Self::Literal => "literal",
            Self::Meta => "meta",
            Self::Pat => "pat",
            Self::PatParam => "pat_param",
            Self::Path => "path",
            Self::Stmt => "stmt",
            Self::TokenTree => "tt",
            Self::Type => "ty",
            Self::Visibility => "vis",
        }
    }
}

/// The repetition operator following a matcher sequence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MacroRepetitionOperator {
    ZeroOrMore,
    OneOrMore,
    ZeroOrOne,
}

/// A fixed token in a matcher, with spelling independent of its definition source.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MacroMatcherToken {
    kind: TokenKind,
    text: String,
    definition_bounds: Range<usize>,
}

/// One token-tree element in a matcher.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MacroMatcherElement {
    Token(MacroMatcherToken),
    Group {
        delimiter: Delimiter,
        bounds: Range<usize>,
        elements: Vec<MacroMatcherElement>,
    },
    Metavariable {
        name: String,
        fragment: MacroFragmentSpecifier,
        bounds: Range<usize>,
    },
    Repetition {
        bounds: Range<usize>,
        elements: Vec<MacroMatcherElement>,
        separator: Option<Box<MacroMatcherElement>>,
        operator: MacroRepetitionOperator,
    },
}

/// One lexical token in a macro transcriber.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MacroTranscriberToken {
    kind: TokenKind,
    text: String,
    leading_trivia: String,
    bounds: Range<usize>,
}

/// One token-tree element in a macro transcriber.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MacroTranscriberElement {
    Token(MacroTranscriberToken),
    Group {
        delimiter: Delimiter,
        open: MacroTranscriberToken,
        close: MacroTranscriberToken,
        elements: Vec<MacroTranscriberElement>,
    },
    Metavariable {
        name: String,
        bounds: Range<usize>,
    },
    DollarCrate {
        bounds: Range<usize>,
    },
    Repetition {
        bounds: Range<usize>,
        elements: Vec<MacroTranscriberElement>,
        separator: Option<MacroTranscriberToken>,
        operator: MacroRepetitionOperator,
    },
}

/// Whether a definition's matcher can be used by the local matcher.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MacroDefinitionState {
    Usable,
    Unsupported,
    Invalid,
    Incomplete,
}

/// One matcher and its executable transcriber in a macro definition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MacroDefinitionArm {
    bounds: Range<usize>,
    matcher_delimiter: Delimiter,
    matcher_bounds: Range<usize>,
    matcher: Vec<MacroMatcherElement>,
    matcher_state: MacroDefinitionState,
    transcriber_bounds: Range<usize>,
    transcriber: Vec<MacroTranscriberElement>,
    transcriber_state: MacroDefinitionState,
    separator: Option<TokenKind>,
    separator_bounds: Option<Range<usize>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct MacroDefinitionArmParts {
    pub(crate) bounds: Range<usize>,
    pub(crate) matcher_delimiter: Delimiter,
    pub(crate) matcher_bounds: Range<usize>,
    pub(crate) matcher: Vec<MacroMatcherElement>,
    pub(crate) matcher_state: MacroDefinitionState,
    pub(crate) transcriber_bounds: Range<usize>,
    pub(crate) transcriber: Vec<MacroTranscriberElement>,
    pub(crate) transcriber_state: MacroDefinitionState,
    pub(crate) separator: Option<TokenKind>,
    pub(crate) separator_bounds: Option<Range<usize>>,
}

/// Grammar coverage for captures selected by a successful matcher arm.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MacroCaptureCoverage {
    Complete,
    Unsupported,
    Invalid,
}

/// One source range captured at a particular nested repetition position.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MacroCaptureOccurrence {
    repetition_path: Vec<usize>,
    bounds: Range<usize>,
    coverage: MacroCaptureCoverage,
}

/// A capture made by a successful matcher arm.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MacroCapture {
    name: String,
    fragment: MacroFragmentSpecifier,
    occurrences: Vec<MacroCaptureOccurrence>,
}

/// Metadata attached to one capture occurrence in the invocation syntax tree.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MacroCaptureNode {
    name: String,
    fragment: MacroFragmentSpecifier,
    repetition_path: Vec<usize>,
}

/// The result of matching a macro invocation against a definition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MacroMatcherOutcome {
    InputMalformed,
    IdentityUncertain,
    DefinitionUnavailable(MacroDefinitionState),
    NoArm,
    Ambiguous,
    MatcherLimited {
        name: String,
        fragment: MacroFragmentSpecifier,
        bounds: Range<usize>,
    },
    BudgetExceeded,
    Matched {
        arm_index: usize,
        captures: Vec<MacroCapture>,
        capture_coverage: MacroCaptureCoverage,
    },
}

impl MacroDefinitionId {
    pub fn new(source_instance: usize, bounds: Range<usize>) -> Self {
        Self {
            source_instance,
            bounds,
            expansion_id: None,
        }
    }

    pub fn generated(
        source_instance: usize,
        expansion_id: impl Into<String>,
        bounds: Range<usize>,
    ) -> Self {
        Self {
            source_instance,
            bounds,
            expansion_id: Some(expansion_id.into()),
        }
    }

    pub fn source_instance(&self) -> usize {
        self.source_instance
    }

    pub fn bounds(&self) -> Range<usize> {
        self.bounds.clone()
    }

    pub fn expansion_id(&self) -> Option<&str> {
        self.expansion_id.as_deref()
    }
}

impl MacroDefinitionArm {
    pub(crate) fn new(parts: MacroDefinitionArmParts) -> Self {
        Self {
            bounds: parts.bounds,
            matcher_delimiter: parts.matcher_delimiter,
            matcher_bounds: parts.matcher_bounds,
            matcher: parts.matcher,
            matcher_state: parts.matcher_state,
            transcriber_bounds: parts.transcriber_bounds,
            transcriber: parts.transcriber,
            transcriber_state: parts.transcriber_state,
            separator: parts.separator,
            separator_bounds: parts.separator_bounds,
        }
    }

    pub fn bounds(&self) -> Range<usize> {
        self.bounds.clone()
    }

    pub fn matcher_delimiter(&self) -> Delimiter {
        self.matcher_delimiter
    }

    pub fn matcher_bounds(&self) -> Range<usize> {
        self.matcher_bounds.clone()
    }

    pub fn matcher(&self) -> &[MacroMatcherElement] {
        &self.matcher
    }

    pub fn matcher_state(&self) -> MacroDefinitionState {
        self.matcher_state
    }

    pub fn transcriber_bounds(&self) -> Range<usize> {
        self.transcriber_bounds.clone()
    }

    pub fn transcriber(&self) -> &[MacroTranscriberElement] {
        &self.transcriber
    }

    pub fn transcriber_state(&self) -> MacroDefinitionState {
        self.transcriber_state
    }

    pub fn separator(&self) -> Option<&TokenKind> {
        self.separator.as_ref()
    }

    pub fn separator_bounds(&self) -> Option<Range<usize>> {
        self.separator_bounds.clone()
    }
}

impl MacroTranscriberToken {
    pub(crate) fn new(
        kind: TokenKind,
        text: String,
        leading_trivia: String,
        bounds: Range<usize>,
    ) -> Self {
        Self {
            kind,
            text,
            leading_trivia,
            bounds,
        }
    }

    pub fn kind(&self) -> &TokenKind {
        &self.kind
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn leading_trivia(&self) -> &str {
        &self.leading_trivia
    }

    pub fn bounds(&self) -> Range<usize> {
        self.bounds.clone()
    }
}

impl MacroMatcherElement {
    pub fn bounds(&self) -> Range<usize> {
        match self {
            Self::Token(token) => token.definition_bounds(),
            Self::Group { bounds, .. }
            | Self::Metavariable { bounds, .. }
            | Self::Repetition { bounds, .. } => bounds.clone(),
        }
    }

    pub fn group(&self) -> Option<(Delimiter, &[MacroMatcherElement])> {
        match self {
            Self::Group {
                delimiter,
                elements,
                ..
            } => Some((*delimiter, elements)),
            _ => None,
        }
    }

    pub fn metavariable(&self) -> Option<(&str, MacroFragmentSpecifier)> {
        match self {
            Self::Metavariable { name, fragment, .. } => Some((name, *fragment)),
            _ => None,
        }
    }
}

impl MacroMatcherToken {
    pub fn new(kind: TokenKind, text: String, definition_bounds: Range<usize>) -> Self {
        Self {
            kind,
            text,
            definition_bounds,
        }
    }

    pub fn kind(&self) -> &TokenKind {
        &self.kind
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn definition_bounds(&self) -> Range<usize> {
        self.definition_bounds.clone()
    }
}

impl MacroCapture {
    pub(crate) fn new(
        name: String,
        fragment: MacroFragmentSpecifier,
        occurrences: Vec<MacroCaptureOccurrence>,
    ) -> Self {
        Self {
            name,
            fragment,
            occurrences,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn fragment(&self) -> MacroFragmentSpecifier {
        self.fragment
    }

    pub fn occurrences(&self) -> &[MacroCaptureOccurrence] {
        &self.occurrences
    }
}

impl MacroCaptureOccurrence {
    pub(crate) fn new(
        repetition_path: Vec<usize>,
        bounds: Range<usize>,
        coverage: MacroCaptureCoverage,
    ) -> Self {
        Self {
            repetition_path,
            bounds,
            coverage,
        }
    }

    pub fn repetition_path(&self) -> &[usize] {
        &self.repetition_path
    }

    pub fn bounds(&self) -> Range<usize> {
        self.bounds.clone()
    }

    pub fn coverage(&self) -> MacroCaptureCoverage {
        self.coverage
    }
}

impl MacroCaptureNode {
    pub(crate) fn new(
        name: String,
        fragment: MacroFragmentSpecifier,
        repetition_path: Vec<usize>,
    ) -> Self {
        Self {
            name,
            fragment,
            repetition_path,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn fragment(&self) -> MacroFragmentSpecifier {
        self.fragment
    }

    pub fn repetition_path(&self) -> &[usize] {
        &self.repetition_path
    }
}

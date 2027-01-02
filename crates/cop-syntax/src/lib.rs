#![forbid(unsafe_code)]

mod ast;
mod lexer;
mod parser;
mod recovery;
mod source;
mod string_literal;

pub use ast::{
    AnyhowMacroProfile, AssemblyMacroKind, AssociatedHeadSyntax, AssociatedRelationSyntax,
    AstNodeId, Attribute, AttributeMeta, AttributeMetaArgument, AttributeMetaKind,
    AttributeMetaValue, AttributeMetaValueKind, CfgCandidate, ClosureParameterSyntax,
    CoverageStatus, ExpressionBlockKind, ExpressionErrorKind, ExpressionFieldSyntax,
    ExpressionMatchArmSyntax, ExpressionSyntax, ExpressionSyntaxKind, ExpressionUnsupportedKind,
    FieldPathSegmentKind, FieldPathSegmentSyntax, FieldPathSyntax, ForeignFunctionSafety,
    ForeignItemSyntaxData, ForeignItemSyntaxKind, FunctionTraitArgumentsSyntax,
    GenericArgumentSyntax, GenericParameterKind, GenericParameterSyntax, ImplSyntaxData,
    ItemExpansion, ItemExpansionCoverage, ItemSyntaxData, ItemSyntaxKind, LocalMacroBinding,
    LogMacroProfile, MacroAnalysisCoverage, MacroCapture, MacroCaptureCoverage, MacroCaptureNode,
    MacroCaptureOccurrence, MacroDefinition, MacroDefinitionArm, MacroDefinitionId,
    MacroDefinitionState, MacroExpander, MacroExpansion, MacroExpansionFailure,
    MacroExpansionToken, MacroFragmentSpecifier, MacroInput, MacroInputLimit,
    MacroInputParseResult, MacroInvocation, MacroMatcherBinding, MacroMatcherElement,
    MacroMatcherOutcome, MacroMatcherToken, MacroParserProfile, MacroProfileBinding,
    MacroProviderContext, MacroProviderContextData, MacroRepetitionOperator, MacroTokenProvenance,
    MacroTokenTree, MacroTranscriberElement, MacroTranscriberToken, ParseIssue, ParseIssueCode,
    ParseIssueKind, ParseOutput, PathSegmentSyntax, PathSyntax, PatternFieldSyntax, PatternSyntax,
    PatternSyntaxKind, StatementSyntaxKind, SyntaxNode, SyntaxNodeData, SyntaxNodeKind,
    TokioMacroProfile, TracingMacroProfile, TraitBoundKind, TraitBoundSyntax, TypeSyntax,
    TypeSyntaxKind, UnaryOperator, UnsupportedConstructKind, UseTreeSyntaxData, UseTreeTail,
    Visibility, VisibilityKind, WhereClauseSyntax, WherePredicateKind, WherePredicateSyntax,
};
pub use lexer::{
    Delimiter, LexIssue, LexOutput, LiteralKind, RustEdition, RustLexer, Token, TokenKind, Trivia,
    TriviaKind,
};
pub use parser::{ParseOptions, RustParser};
pub use source::SourceFile;
pub use string_literal::RustStringLiteral;

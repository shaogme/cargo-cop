#![forbid(unsafe_code)]

mod ast;
mod lexer;
mod parser;
mod recovery;
mod source;
mod string_literal;

pub use ast::{
    AssemblyMacroKind, AstNodeId, Attribute, AttributeMeta, AttributeMetaArgument,
    AttributeMetaKind, AttributeMetaValue, AttributeMetaValueKind, CfgCandidate,
    ClosureParameterSyntax, CoverageStatus, ExpressionBlockKind, ExpressionErrorKind,
    ExpressionFieldSyntax, ExpressionMatchArmSyntax, ExpressionSyntax, ExpressionSyntaxKind,
    ExpressionUnsupportedKind, FieldPathSegmentKind, FieldPathSegmentSyntax, FieldPathSyntax,
    ForeignFunctionSafety, ForeignItemSyntaxData, ForeignItemSyntaxKind,
    FunctionTraitArgumentsSyntax, GenericArgumentSyntax, GenericParameterKind,
    GenericParameterSyntax, ImplSyntaxData, ItemSyntaxData, ItemSyntaxKind, LocalMacroBinding,
    MacroCapture, MacroCaptureCoverage, MacroCaptureNode, MacroCaptureOccurrence, MacroDefinition,
    MacroDefinitionArm, MacroDefinitionId, MacroDefinitionState, MacroFragmentSpecifier,
    MacroGrammar, MacroInput, MacroInputBinding, MacroInputLimit, MacroInputStatus,
    MacroInvocation, MacroMatcherBinding, MacroMatcherElement, MacroMatcherOutcome,
    MacroRepetitionOperator, MacroTokenTree, ParseIssue, ParseIssueCode, ParseIssueKind,
    ParseOutput, PathSegmentSyntax, PathSyntax, PatternFieldSyntax, PatternSyntax,
    PatternSyntaxKind, StatementSyntaxKind, SyntaxNode, SyntaxNodeData, SyntaxNodeKind,
    TraitBoundKind, TraitBoundSyntax, TypeSyntax, TypeSyntaxKind, UnaryOperator,
    UnsupportedConstructKind, UseTreeSyntaxData, Visibility, VisibilityKind, WhereClauseSyntax,
    WherePredicateKind, WherePredicateSyntax,
};
pub use lexer::{
    Delimiter, LexIssue, LexOutput, LiteralKind, RustEdition, RustLexer, Token, TokenKind, Trivia,
    TriviaKind,
};
pub use parser::{ParseOptions, RustParser};
pub use source::SourceFile;
pub use string_literal::RustStringLiteral;

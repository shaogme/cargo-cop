#![forbid(unsafe_code)]

mod analysis;
mod cfg_eval;
mod configured_ast;
mod facts;
mod macro_resolver;
mod module_graph;
mod symbol_index;
mod syntax_facts;
mod use_leaf;

pub use analysis::{AnalysisRequest, AnalysisSnapshot, ProjectAnalyzer, WorkspaceMacroCatalog};
pub use cfg_eval::CfgDecision;
pub use configured_ast::{
    ConfiguredAst, ConfiguredAstIssue, ConfiguredAstIssueKind, ConfiguredAttributeEvaluation,
    ConfiguredCfgMacro, ConfiguredLintRelaxation, ConfiguredNode, ConfiguredPathAttribute,
};
pub use cop_cfg::CfgCondition;
pub use facts::{
    AnalysisFacts, AnalysisReference, ApiDependency, CfgMacroFact, CoverageRegion,
    CoverageRegionKind, DeclarationFact, ImplOwnerCandidate, ImplOwnerRecord, ModuleId,
    ReferenceId, ReferenceKind, TypeAliasFact,
};
pub use macro_resolver::ResolvedMacroInput;
pub use module_graph::{
    AstScopeIdentity, ConfiguredAttribute, ExpansionLexicalScopeKind, ExpansionMacroSource,
    ExpansionOrigin, ExpansionRecord, ModuleNode,
};
pub use symbol_index::{
    ConditionedPathResolutionQuery, DefinitionId, DefinitionRecord, ExpansionPathResolutionQuery,
    ExternalItemIdentity, ExternalItemKind, ExternalItemSource, LexicalDefinitionRecord,
    LocalBindingId, PathNamespace, PathResolution, PathResolutionKind, PathRootIdentity,
    PathRootKind, ResolutionTarget, SymbolIndex, SymbolKind, SymbolRecord, SymbolVisibility,
    VisibilityResult,
};
pub use syntax_facts::{
    BlockItemFact, BlockScopeFact, FieldFact, ItemFact, ItemKindFact, ItemScopeFact,
    ModuleSyntaxFacts, PathAttributeFact, ScopeSequenceFact, ScopeSequenceKind, ShapeParameterFact,
    SyntaxShapeFact, SyntaxShapeKind, UseGroupVisibility,
};

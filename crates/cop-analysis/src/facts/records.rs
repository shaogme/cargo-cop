use std::ops::Range;

use cop_cfg::CfgExpression;
use cop_model::SourceSpan;
use cop_syntax::{AstNodeId, GenericParameterSyntax, PathSyntax, TypeSyntax};

use super::{ModuleId, ReferenceId, ReferenceKind};
use crate::{CfgDecision, DefinitionId, PathNamespace, PathResolution, SymbolVisibility};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AnalysisReference {
    id: ReferenceId,
    module_id: ModuleId,
    kind: ReferenceKind,
    namespace: PathNamespace,
    declaration_dependency_owner: Option<AstNodeId>,
    segments: Vec<String>,
    bounds: Range<usize>,
    expansion_id: Option<String>,
    condition: Option<String>,
    supported: bool,
    alias: Option<String>,
    glob: bool,
    resolution: PathResolution,
    prefix_resolutions: Vec<PathResolution>,
}

pub struct AnalysisReferenceData {
    pub(super) id: ReferenceId,
    pub(super) module_id: ModuleId,
    pub(super) kind: ReferenceKind,
    pub(super) namespace: PathNamespace,
    pub(super) declaration_dependency_owner: Option<AstNodeId>,
    pub(super) segments: Vec<String>,
    pub(super) bounds: Range<usize>,
    pub(super) expansion_id: Option<String>,
    pub(super) condition: Option<String>,
    pub(super) supported: bool,
    pub(super) alias: Option<String>,
    pub(super) glob: bool,
    pub(super) resolution: PathResolution,
    pub(super) prefix_resolutions: Vec<PathResolution>,
}

impl AnalysisReference {
    pub(super) fn new(data: AnalysisReferenceData) -> Self {
        Self {
            id: data.id,
            module_id: data.module_id,
            kind: data.kind,
            namespace: data.namespace,
            declaration_dependency_owner: data.declaration_dependency_owner,
            segments: data.segments,
            bounds: data.bounds,
            expansion_id: data.expansion_id,
            condition: data.condition,
            supported: data.supported,
            alias: data.alias,
            glob: data.glob,
            resolution: data.resolution,
            prefix_resolutions: data.prefix_resolutions,
        }
    }

    pub fn id(&self) -> ReferenceId {
        self.id
    }

    pub fn module_id(&self) -> ModuleId {
        self.module_id
    }

    pub fn kind(&self) -> ReferenceKind {
        self.kind
    }

    pub fn namespace(&self) -> PathNamespace {
        self.namespace
    }

    pub(super) fn declaration_dependency_owner(&self) -> Option<AstNodeId> {
        self.declaration_dependency_owner
    }

    pub fn segments(&self) -> &[String] {
        &self.segments
    }

    pub fn bounds(&self) -> Range<usize> {
        self.bounds.clone()
    }

    pub fn expansion_id(&self) -> Option<&str> {
        self.expansion_id.as_deref()
    }

    pub fn condition(&self) -> Option<&str> {
        self.condition.as_deref()
    }

    pub fn is_supported(&self) -> bool {
        self.supported
    }

    pub fn alias(&self) -> Option<&str> {
        self.alias.as_deref()
    }

    pub fn is_glob(&self) -> bool {
        self.glob
    }

    pub fn resolution(&self) -> &PathResolution {
        &self.resolution
    }

    pub fn prefix_resolutions(&self) -> &[PathResolution] {
        &self.prefix_resolutions
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApiDependency {
    source: DefinitionId,
    target: DefinitionId,
    reference: ReferenceId,
    visible_scope: Vec<String>,
    condition: Option<String>,
}

impl ApiDependency {
    pub(super) fn new(
        source: DefinitionId,
        target: DefinitionId,
        reference: ReferenceId,
        visible_scope: Vec<String>,
        condition: Option<String>,
    ) -> Self {
        Self {
            source,
            target,
            reference,
            visible_scope,
            condition,
        }
    }

    pub fn source(&self) -> DefinitionId {
        self.source
    }

    pub fn target(&self) -> DefinitionId {
        self.target
    }

    pub fn reference(&self) -> ReferenceId {
        self.reference
    }

    pub fn visible_scope(&self) -> &[String] {
        &self.visible_scope
    }

    pub fn condition(&self) -> Option<&str> {
        self.condition.as_deref()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeclarationFact {
    module_id: ModuleId,
    node_id: AstNodeId,
    visibility_bounds: Range<usize>,
    visibility: SymbolVisibility,
}

impl DeclarationFact {
    pub(super) fn new(
        module_id: ModuleId,
        node_id: AstNodeId,
        visibility_bounds: Range<usize>,
        visibility: SymbolVisibility,
    ) -> Self {
        Self {
            module_id,
            node_id,
            visibility_bounds,
            visibility,
        }
    }

    pub fn module_id(&self) -> ModuleId {
        self.module_id
    }

    pub fn node_id(&self) -> AstNodeId {
        self.node_id
    }

    pub fn visibility_bounds(&self) -> Range<usize> {
        self.visibility_bounds.clone()
    }

    pub fn visibility(&self) -> &SymbolVisibility {
        &self.visibility
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CoverageRegionKind {
    ParserIssue,
    OpaqueSyntax,
    MacroInvocation,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CoverageRegion {
    module_id: ModuleId,
    bounds: Range<usize>,
    condition: Option<String>,
    kind: CoverageRegionKind,
}

impl CoverageRegion {
    pub(super) fn new(
        module_id: ModuleId,
        bounds: Range<usize>,
        condition: Option<String>,
        kind: CoverageRegionKind,
    ) -> Self {
        Self {
            module_id,
            bounds,
            condition,
            kind,
        }
    }

    pub fn module_id(&self) -> ModuleId {
        self.module_id
    }

    pub fn bounds(&self) -> Range<usize> {
        self.bounds.clone()
    }

    pub fn condition(&self) -> Option<&str> {
        self.condition.as_deref()
    }

    pub fn kind(&self) -> CoverageRegionKind {
        self.kind
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImplOwnerCandidate {
    definition: DefinitionId,
    conditions: Vec<Option<String>>,
    inherent_nominal: bool,
}

impl ImplOwnerCandidate {
    pub(super) fn new(
        definition: DefinitionId,
        conditions: Vec<Option<String>>,
        inherent_nominal: bool,
    ) -> Self {
        Self {
            definition,
            conditions,
            inherent_nominal,
        }
    }

    pub fn definition(&self) -> DefinitionId {
        self.definition
    }

    pub fn conditions(&self) -> &[Option<String>] {
        &self.conditions
    }

    pub fn is_inherent_nominal(&self) -> bool {
        self.inherent_nominal
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImplOwnerRecord {
    module_id: ModuleId,
    bounds: Range<usize>,
    expansion_callsite: Option<SourceSpan>,
    expansion_id: Option<String>,
    resolution_anchor: Option<usize>,
    condition: Option<String>,
    direct_target: Option<DefinitionId>,
    owner: Option<DefinitionId>,
    owner_candidates: Vec<ImplOwnerCandidate>,
    target: Option<TypeSyntax>,
    trait_syntax: Option<PathSyntax>,
    generic_parameters: Vec<GenericParameterSyntax>,
    target_enabled: bool,
    target_supported: bool,
    target_is_structural: bool,
    trait_enabled: bool,
    trait_supported: bool,
    trait_impl: bool,
}

#[derive(Debug)]
pub struct ImplOwnerRecordData {
    pub(super) module_id: ModuleId,
    pub(super) bounds: Range<usize>,
    pub(super) expansion_callsite: Option<SourceSpan>,
    pub(super) expansion_id: Option<String>,
    pub(super) resolution_anchor: Option<usize>,
    pub(super) condition: Option<String>,
    pub(super) direct_target: Option<DefinitionId>,
    pub(super) owner: Option<DefinitionId>,
    pub(super) owner_candidates: Vec<ImplOwnerCandidate>,
    pub(super) target: Option<TypeSyntax>,
    pub(super) trait_syntax: Option<PathSyntax>,
    pub(super) generic_parameters: Vec<GenericParameterSyntax>,
    pub(super) target_enabled: bool,
    pub(super) target_supported: bool,
    pub(super) target_is_structural: bool,
    pub(super) trait_enabled: bool,
    pub(super) trait_supported: bool,
    pub(super) trait_impl: bool,
}

impl ImplOwnerRecord {
    pub(super) fn new(data: ImplOwnerRecordData) -> Self {
        Self {
            module_id: data.module_id,
            bounds: data.bounds,
            expansion_callsite: data.expansion_callsite,
            expansion_id: data.expansion_id,
            resolution_anchor: data.resolution_anchor,
            condition: data.condition,
            direct_target: data.direct_target,
            owner: data.owner,
            owner_candidates: data.owner_candidates,
            target: data.target,
            trait_syntax: data.trait_syntax,
            generic_parameters: data.generic_parameters,
            target_enabled: data.target_enabled,
            target_supported: data.target_supported,
            target_is_structural: data.target_is_structural,
            trait_enabled: data.trait_enabled,
            trait_supported: data.trait_supported,
            trait_impl: data.trait_impl,
        }
    }

    pub(super) fn set_owner(&mut self, owner: Option<DefinitionId>) {
        self.owner = owner;
    }

    pub(super) fn set_direct_target(&mut self, direct_target: Option<DefinitionId>) {
        self.direct_target = direct_target;
    }

    pub(super) fn set_owner_candidates(&mut self, owner_candidates: Vec<ImplOwnerCandidate>) {
        self.owner_candidates = owner_candidates;
    }

    pub fn module_id(&self) -> ModuleId {
        self.module_id
    }

    pub fn bounds(&self) -> Range<usize> {
        self.bounds.clone()
    }

    pub fn expansion_callsite(&self) -> Option<&SourceSpan> {
        self.expansion_callsite.as_ref()
    }

    pub fn expansion_id(&self) -> Option<&str> {
        self.expansion_id.as_deref()
    }

    pub fn resolution_anchor(&self) -> Option<usize> {
        self.resolution_anchor
    }

    pub fn condition(&self) -> Option<&str> {
        self.condition.as_deref()
    }

    pub fn owner(&self) -> Option<DefinitionId> {
        self.owner
    }

    pub fn owner_candidates(&self) -> &[ImplOwnerCandidate] {
        &self.owner_candidates
    }

    pub fn direct_target(&self) -> Option<DefinitionId> {
        self.direct_target
    }

    pub fn target_bounds(&self) -> Option<Range<usize>> {
        self.target.as_ref().map(TypeSyntax::bounds)
    }

    pub fn target(&self) -> Option<&TypeSyntax> {
        self.target.as_ref()
    }

    pub fn generic_parameters(&self) -> &[GenericParameterSyntax] {
        &self.generic_parameters
    }

    pub fn is_target_supported(&self) -> bool {
        self.target_supported
    }

    pub fn is_target_enabled(&self) -> bool {
        self.target_enabled
    }

    pub fn is_target_structural(&self) -> bool {
        self.target_is_structural
    }

    pub fn trait_bounds(&self) -> Option<Range<usize>> {
        self.trait_syntax.as_ref().map(PathSyntax::bounds)
    }

    pub fn trait_syntax(&self) -> Option<&PathSyntax> {
        self.trait_syntax.as_ref()
    }

    pub fn is_trait_enabled(&self) -> bool {
        self.trait_enabled
    }

    pub fn is_trait_supported(&self) -> bool {
        self.trait_supported
    }

    pub fn is_trait_impl(&self) -> bool {
        self.trait_impl
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TypeAliasFact {
    definition: DefinitionId,
    module_id: ModuleId,
    expansion_id: Option<String>,
    condition: Option<String>,
    parameters: Vec<GenericParameterSyntax>,
    right_hand_side: TypeSyntax,
}

pub(super) struct TypeAliasFactData {
    pub(super) definition: DefinitionId,
    pub(super) module_id: ModuleId,
    pub(super) expansion_id: Option<String>,
    pub(super) condition: Option<String>,
    pub(super) parameters: Vec<GenericParameterSyntax>,
    pub(super) right_hand_side: TypeSyntax,
}

impl TypeAliasFact {
    pub(super) fn new(data: TypeAliasFactData) -> Self {
        Self {
            definition: data.definition,
            module_id: data.module_id,
            expansion_id: data.expansion_id,
            condition: data.condition,
            parameters: data.parameters,
            right_hand_side: data.right_hand_side,
        }
    }

    pub fn definition(&self) -> DefinitionId {
        self.definition
    }

    pub fn module_id(&self) -> ModuleId {
        self.module_id
    }

    pub fn expansion_id(&self) -> Option<&str> {
        self.expansion_id.as_deref()
    }

    pub fn condition(&self) -> Option<&str> {
        self.condition.as_deref()
    }

    pub fn parameters(&self) -> &[GenericParameterSyntax] {
        &self.parameters
    }

    pub fn right_hand_side(&self) -> &TypeSyntax {
        &self.right_hand_side
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CfgMacroFact {
    module_id: ModuleId,
    ast_node_id: AstNodeId,
    predicate: CfgExpression,
    predicate_bounds: Range<usize>,
    decision: CfgDecision,
}

impl CfgMacroFact {
    pub(super) fn new(
        module_id: ModuleId,
        ast_node_id: AstNodeId,
        predicate: CfgExpression,
        predicate_bounds: Range<usize>,
        decision: CfgDecision,
    ) -> Self {
        Self {
            module_id,
            ast_node_id,
            predicate,
            predicate_bounds,
            decision,
        }
    }

    pub fn module_id(&self) -> ModuleId {
        self.module_id
    }

    pub fn ast_node_id(&self) -> AstNodeId {
        self.ast_node_id
    }

    pub fn predicate(&self) -> &CfgExpression {
        &self.predicate
    }

    pub fn predicate_bounds(&self) -> Range<usize> {
        self.predicate_bounds.clone()
    }

    pub fn decision(&self) -> CfgDecision {
        self.decision
    }
}

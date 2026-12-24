use std::ops::Range;

use cop_analysis::{
    AnalysisSnapshot, DefinitionId, DefinitionRecord, ImplOwnerRecord, ModuleNode, PathResolution,
    ResolutionTarget, SymbolKind,
};
use cop_syntax::{PathSyntax, SyntaxNode, SyntaxNodeKind, TypeSyntax, TypeSyntaxKind};

use crate::support::SyntaxSupport;

pub(super) struct TypeOriginResolver;

impl TypeOriginResolver {
    pub(super) fn implementation_target_name(
        module: &ModuleNode,
        implementation: &ImplOwnerRecord,
        bounds: &Range<usize>,
    ) -> String {
        module
            .parse_output()
            .source()
            .slice(bounds.start, bounds.end)
            .map(str::trim)
            .filter(|target| !target.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                implementation
                    .target()
                    .and_then(Self::type_path_segments)
                    .map(|path| path.join("::"))
            })
            .unwrap_or_else(|| "<unknown>".to_owned())
    }

    pub(super) fn cross_file_inherent_owner<'a>(
        snapshot: &'a AnalysisSnapshot,
        module: &ModuleNode,
        implementation: &ImplOwnerRecord,
    ) -> Option<&'a DefinitionRecord> {
        implementation
            .owner_candidates()
            .iter()
            .filter(|candidate| candidate.is_inherent_nominal())
            .filter(|candidate| {
                Self::conditions_may_coexist_with_impl(
                    implementation.condition(),
                    candidate.conditions(),
                )
            })
            .filter_map(|candidate| {
                snapshot
                    .facts()
                    .resolution_definition(candidate.definition())
            })
            .find(|definition| definition.file_path() != module.file_path())
    }

    pub(super) fn local_item_fields<'a>(
        module: &'a ModuleNode,
        item: &'a SyntaxNode,
    ) -> Vec<&'a SyntaxNode> {
        let output = module.parse_output();
        let mut pending = item.children().to_vec();
        let mut fields = Vec::new();
        while let Some(node_id) = pending.pop() {
            let Some(node) = output.node(node_id) else {
                continue;
            };
            if node.kind() == SyntaxNodeKind::Field {
                fields.push(node);
            } else {
                pending.extend(node.children().iter().copied());
            }
        }
        fields
    }

    pub(super) fn path_segments(path: &PathSyntax) -> Vec<String> {
        let mut segments = path
            .segments()
            .iter()
            .map(|segment| segment.name().to_owned())
            .collect::<Vec<_>>();
        if path.has_leading_colon() {
            segments.insert(0, "::".to_owned());
        }
        segments
    }

    pub(super) fn type_path_segments(ty: &TypeSyntax) -> Option<Vec<String>> {
        Self::path_in_type(ty).map(Self::path_segments)
    }

    fn path_in_type(ty: &TypeSyntax) -> Option<&PathSyntax> {
        match ty.kind() {
            TypeSyntaxKind::Path(path) if path.qualified_self().is_none() => Some(path),
            TypeSyntaxKind::Reference { target, .. }
            | TypeSyntaxKind::Pointer { target, .. }
            | TypeSyntaxKind::Parenthesized(target) => Self::path_in_type(target),
            _ => None,
        }
    }

    pub(super) fn definition_for_target<'a>(
        snapshot: &'a AnalysisSnapshot,
        resolution: &PathResolution,
    ) -> Option<&'a DefinitionRecord> {
        match resolution.target() {
            ResolutionTarget::Definition(definition) => {
                snapshot.facts().resolution_definition(*definition)
            }
            _ => None,
        }
    }

    pub(super) fn resolution_conditions(
        snapshot: &AnalysisSnapshot,
        resolution: &PathResolution,
        conditions: &mut Vec<Option<String>>,
    ) {
        if let Some(record) = Self::definition_for_target(snapshot, resolution) {
            conditions.push(record.cfg_condition().map(str::to_owned));
        }
        for definition in resolution.alias_definitions() {
            Self::append_definition_condition(snapshot, *definition, conditions);
        }
    }

    fn append_definition_condition(
        snapshot: &AnalysisSnapshot,
        definition: DefinitionId,
        conditions: &mut Vec<Option<String>>,
    ) {
        if let Some(record) = snapshot.facts().resolution_definition(definition) {
            conditions.push(record.cfg_condition().map(str::to_owned));
        }
    }

    pub(super) fn conditions_may_coexist_with_impl(
        implementation_condition: Option<&str>,
        definition_conditions: &[Option<String>],
    ) -> bool {
        let mut conditions = Vec::with_capacity(definition_conditions.len() + 1);
        conditions.push(implementation_condition);
        conditions.extend(definition_conditions.iter().map(Option::as_deref));
        SyntaxSupport::conditions_may_coexist_all(&conditions)
    }

    pub(super) fn is_nominal_type(kind: SymbolKind) -> bool {
        matches!(
            kind,
            SymbolKind::Struct | SymbolKind::Enum | SymbolKind::Union | SymbolKind::TypeAlias
        )
    }

    pub(super) fn is_repository_trait(kind: SymbolKind) -> bool {
        kind == SymbolKind::Trait
    }

    pub(super) fn is_unresolved_target(resolution: &PathResolution) -> bool {
        matches!(
            resolution.target(),
            ResolutionTarget::Unresolved
                | ResolutionTarget::Ambiguous
                | ResolutionTarget::AliasCycle
        )
    }

    pub(super) fn is_non_type_target(resolution: &PathResolution) -> bool {
        matches!(resolution.target(), ResolutionTarget::NonType)
    }
}

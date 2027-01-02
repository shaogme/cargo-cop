use std::collections::BTreeMap;

use cop_syntax::{SyntaxNode, TypeSyntaxKind};

use super::{
    collector::{RawReference, SyntaxFactCollector},
    AnalysisFacts, AnalysisReference, AnalysisReferenceData, ImplOwnerRecord, ImplOwnerRecordData,
    ModuleId, ReferenceId,
};
use crate::{
    cfg_eval::CfgDecision,
    module_graph::{ExpansionRecord, ModuleNode},
    ExpansionPathResolutionQuery, PathResolution,
};

pub(super) struct ExpansionFactCollector;

#[derive(Clone, Copy)]
struct ExpansionReferenceContext<'a> {
    module_id: ModuleId,
    expansion: &'a ExpansionRecord,
    anchor: usize,
}

impl ExpansionFactCollector {
    pub(super) fn collect(
        facts: &mut AnalysisFacts,
        modules: &[ModuleNode],
        expansions: &[ExpansionRecord],
    ) {
        for expansion in expansions {
            let Some((module_index, module)) = modules.iter().enumerate().find(|(_, module)| {
                module.context_index() == expansion.context_index()
                    && module.target_name() == expansion.target_name()
                    && module.namespace() == expansion.module_namespace()
                    && module.file_path() == expansion.callsite().start().path()
            }) else {
                continue;
            };
            let module_id = ModuleId(module_index);
            let anchor = expansion.callsite().start().byte_offset();
            let mut references = Vec::new();
            for node in expansion.virtual_source().syntax_nodes() {
                let Some(configured) = expansion.virtual_configured().node(node.id()) else {
                    continue;
                };
                if configured.availability_decision() != CfgDecision::True {
                    continue;
                }
                let condition = configured
                    .availability_condition()
                    .map(str::to_owned)
                    .or_else(|| expansion.effective_cfg().map(str::to_owned));
                references.extend(SyntaxFactCollector::collect_expansion_node(
                    expansion.virtual_source(),
                    expansion.virtual_configured(),
                    node,
                    condition.clone(),
                ));
                let Some(syntax) = node.impl_syntax() else {
                    continue;
                };
                let target = syntax.self_type();
                let trait_path = syntax.trait_path();
                let trait_bounds = trait_path.map(|path| path.bounds());
                let generic_parameters = node
                    .children()
                    .iter()
                    .filter_map(|child| expansion.virtual_source().node(*child))
                    .filter_map(SyntaxNode::generic_parameter_syntax)
                    .cloned()
                    .collect();
                facts
                    .impl_owners
                    .push(ImplOwnerRecord::new(ImplOwnerRecordData {
                        module_id,
                        bounds: node.start()..node.end(),
                        expansion_callsite: Some(expansion.callsite().clone()),
                        expansion_id: Some(expansion.id().to_owned()),
                        resolution_anchor: Some(
                            target.map_or(anchor, |target| target.bounds().start),
                        ),
                        condition,
                        direct_target: None,
                        owner: None,
                        owner_candidates: Vec::new(),
                        target: target.cloned(),
                        trait_syntax: trait_path.cloned(),
                        generic_parameters,
                        target_enabled: true,
                        target_supported: target.is_some_and(|target| {
                            expansion.virtual_configured().is_supported_range(
                                expansion.virtual_source(),
                                target.bounds().start,
                                target.bounds().end,
                            )
                        }),
                        target_is_structural: target.is_some_and(|target| {
                            matches!(
                                target.kind(),
                                TypeSyntaxKind::Reference { .. }
                                    | TypeSyntaxKind::Pointer { .. }
                                    | TypeSyntaxKind::Tuple(_)
                                    | TypeSyntaxKind::Slice(_)
                                    | TypeSyntaxKind::Array { .. }
                                    | TypeSyntaxKind::FunctionPointer { .. }
                                    | TypeSyntaxKind::Never
                            )
                        }),
                        trait_enabled: syntax.is_trait_impl(),
                        trait_supported: trait_bounds.as_ref().is_some_and(|bounds| {
                            expansion.virtual_configured().is_supported_range(
                                expansion.virtual_source(),
                                bounds.start,
                                bounds.end,
                            )
                        }),
                        trait_impl: syntax.is_trait_impl(),
                    }));
            }
            let reference_context = ExpansionReferenceContext {
                module_id,
                expansion,
                anchor,
            };
            let mut resolution_modules = BTreeMap::new();
            for reference in deduplicate_references(references) {
                let namespace = expansion.module_namespace_for_range(reference.bounds.clone());
                if namespace == module.namespace() {
                    Self::collect_reference(facts, reference_context, reference, module);
                    continue;
                }
                let resolution_module = resolution_modules
                    .entry(namespace.clone())
                    .or_insert_with(|| module.with_resolution_namespace(&namespace));
                Self::collect_reference(facts, reference_context, reference, resolution_module);
            }
        }
    }

    fn collect_reference(
        facts: &mut AnalysisFacts,
        context: ExpansionReferenceContext<'_>,
        raw: RawReference,
        module: &ModuleNode,
    ) {
        let ExpansionReferenceContext {
            module_id,
            expansion,
            anchor,
        } = context;
        if raw.segments.is_empty() {
            return;
        }
        let resolution = Self::resolve_reference(facts, module, expansion, &raw, anchor);
        let mut prefix_resolutions = Vec::with_capacity(raw.segments.len());
        for prefix_length in 1..=raw.segments.len() {
            let prefix = if prefix_length == raw.segments.len() {
                resolution.clone()
            } else {
                Self::resolve_reference(
                    facts,
                    module,
                    expansion,
                    &RawReference {
                        segments: raw.segments[..prefix_length].to_vec(),
                        ..raw.clone()
                    },
                    anchor,
                )
            };
            prefix_resolutions.push(prefix);
        }
        let id = ReferenceId(facts.references.len());
        let reference = AnalysisReference::new(AnalysisReferenceData {
            id,
            module_id,
            kind: raw.kind,
            namespace: raw.namespace,
            declaration_dependency_owner: None,
            segments: raw.segments,
            bounds: raw.bounds,
            expansion_id: Some(expansion.id().to_owned()),
            condition: raw.condition,
            supported: raw.supported,
            alias: raw.alias,
            glob: raw.glob,
            resolution,
            prefix_resolutions,
        });
        facts.record_reference_relations(&reference);
        facts.references_by_module[module_id.index()].push(id);
        facts.references.push(reference);
    }

    fn resolve_reference(
        facts: &AnalysisFacts,
        module: &ModuleNode,
        expansion: &ExpansionRecord,
        raw: &RawReference,
        anchor: usize,
    ) -> PathResolution {
        let condition = raw.condition.as_deref().or(expansion.effective_cfg());
        facts
            .symbols
            .resolve_path_at_in_namespace_for_expansion(ExpansionPathResolutionQuery {
                module,
                path: &raw.segments,
                source_range: Some(raw.bounds.clone()),
                fallback_source_range: Some(anchor..anchor),
                path_namespace: raw.namespace,
                query_condition: condition,
                expansion_id: expansion.id(),
            })
    }
}

fn deduplicate_references(mut references: Vec<RawReference>) -> Vec<RawReference> {
    references.sort_unstable_by(|left, right| {
        left.bounds
            .start
            .cmp(&right.bounds.start)
            .then_with(|| left.bounds.end.cmp(&right.bounds.end))
            .then_with(|| (left.kind as u8).cmp(&(right.kind as u8)))
            .then_with(|| left.segments.cmp(&right.segments))
    });
    let mut deduplicated = Vec::<RawReference>::with_capacity(references.len());
    for reference in references {
        if let Some(previous) = deduplicated.last_mut().filter(|previous| {
            previous.bounds == reference.bounds
                && previous.segments == reference.segments
                && previous.kind == reference.kind
                && previous.namespace == reference.namespace
                && previous.alias == reference.alias
                && previous.glob == reference.glob
        }) {
            previous.declaration_dependency_owner = previous
                .declaration_dependency_owner
                .or(reference.declaration_dependency_owner);
            previous.supported &= reference.supported;
        } else {
            deduplicated.push(reference);
        }
    }
    deduplicated
}

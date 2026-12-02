use std::collections::BTreeMap;

use cop_syntax::AstNodeId;

use crate::{
    facts::{AnalysisFacts, ApiDependency, DeclarationFact, ReferenceKind},
    module_graph::ModuleNode,
    symbol_index::{DefinitionId, ResolutionTarget, SymbolKind, SymbolRecord, SymbolVisibility},
};

use super::api_surface::{ApiSurfaceRange, PendingDeclaration};

pub(super) struct DeclarationCollectionInput<'a> {
    pub(super) facts: &'a AnalysisFacts,
    pub(super) modules: &'a [ModuleNode],
    pub(super) pending: &'a [PendingDeclaration],
}

pub(super) struct ApiDependencyInput<'a> {
    pub(super) facts: &'a AnalysisFacts,
    pub(super) modules: &'a [ModuleNode],
    pub(super) ranges_by_declaration: &'a BTreeMap<(usize, AstNodeId), Vec<ApiSurfaceRange>>,
}

pub(super) struct ApiDependencyCollector;

impl ApiDependencyCollector {
    pub(super) fn finish_declarations(
        input: DeclarationCollectionInput<'_>,
    ) -> BTreeMap<DefinitionId, DeclarationFact> {
        let DeclarationCollectionInput {
            facts,
            modules,
            pending,
        } = input;
        let candidates = facts.symbols().symbols().iter().filter(|symbol| {
            matches!(
                symbol.visibility(),
                SymbolVisibility::Restricted(scope) if scope == "(crate)"
            )
        });
        let mut declarations = BTreeMap::new();
        for symbol in candidates {
            let Some(module) = Self::declaration_module_for(modules, symbol) else {
                continue;
            };
            let Some(module_id) = facts.module_id(module) else {
                continue;
            };
            let Some(symbol_bounds) = symbol.span().map(|span| span.byte_range()) else {
                continue;
            };
            let Some(declaration) = pending
                .iter()
                .filter(|declaration| {
                    declaration.module_index == module_id.index()
                        && declaration.bounds.start <= symbol_bounds.start
                        && symbol_bounds.end <= declaration.bounds.end
                })
                .min_by_key(|declaration| {
                    declaration
                        .bounds
                        .end
                        .saturating_sub(declaration.bounds.start)
                })
            else {
                continue;
            };
            declarations.insert(
                symbol.definition_id(),
                DeclarationFact::new(
                    module_id,
                    declaration.node_id,
                    declaration.visibility_bounds.clone(),
                    declaration.visibility.clone(),
                ),
            );
        }
        declarations
    }

    pub(super) fn collect_dependencies(
        input: ApiDependencyInput<'_>,
    ) -> BTreeMap<DefinitionId, Vec<ApiDependency>> {
        let ApiDependencyInput {
            facts,
            modules,
            ranges_by_declaration,
        } = input;
        let candidates = facts
            .symbols()
            .symbols()
            .iter()
            .filter(|symbol| {
                matches!(
                    symbol.visibility(),
                    SymbolVisibility::Restricted(scope) if scope == "(crate)"
                )
            })
            .cloned()
            .collect::<Vec<_>>();
        let mut dependencies_by_definition = BTreeMap::new();
        for candidate in candidates {
            let Some(declaration) = facts.declaration_for_definition(candidate.definition_id())
            else {
                continue;
            };
            let Some(module) = modules.get(declaration.module_id().index()) else {
                continue;
            };
            let Some(symbol_bounds) = candidate.span().map(|span| span.byte_range()) else {
                continue;
            };
            let references = if candidate.kind() == SymbolKind::UseAlias {
                let visible_scope = candidate
                    .visibility()
                    .visible_scope(candidate.namespace())
                    .unwrap_or_default();
                facts
                    .use_references_for_module(module)
                    .filter(|reference| reference.bounds() == symbol_bounds)
                    .map(|reference| (reference, visible_scope.clone()))
                    .collect::<Vec<_>>()
            } else {
                let Some(ranges) = ranges_by_declaration
                    .get(&(declaration.module_id().index(), declaration.node_id()))
                else {
                    continue;
                };
                facts
                    .references_for_module(module)
                    .filter(|reference| reference.kind() != ReferenceKind::Use)
                    .flat_map(|reference| {
                        ranges
                            .iter()
                            .filter(|range| {
                                range.bounds.start <= reference.bounds().start
                                    && reference.bounds().end <= range.bounds.end
                            })
                            .map(move |range| (reference, range.visible_scope.clone()))
                    })
                    .collect::<Vec<_>>()
            };
            let mut dependency_facts = Vec::new();
            for (reference, visible_scope) in references {
                for resolution in reference.prefix_resolutions() {
                    if let ResolutionTarget::Definition(target) = resolution.target() {
                        dependency_facts.push(ApiDependency::new(
                            candidate.definition_id(),
                            *target,
                            reference.id(),
                            visible_scope.clone(),
                            reference.condition().map(str::to_owned),
                        ));
                    }
                    for alias in resolution.alias_definitions() {
                        dependency_facts.push(ApiDependency::new(
                            candidate.definition_id(),
                            *alias,
                            reference.id(),
                            visible_scope.clone(),
                            reference.condition().map(str::to_owned),
                        ));
                    }
                }
            }
            let dependencies = dependencies_by_definition
                .entry(candidate.definition_id())
                .or_insert_with(Vec::new);
            dependencies.extend(dependency_facts);
            dependencies.sort_by(|left: &ApiDependency, right| {
                left.target()
                    .cmp(&right.target())
                    .then_with(|| left.reference().cmp(&right.reference()))
                    .then_with(|| left.visible_scope().cmp(right.visible_scope()))
                    .then_with(|| left.condition().cmp(&right.condition()))
            });
            dependencies.dedup();
        }
        dependencies_by_definition
    }

    pub(super) fn declaration_module_for<'a>(
        modules: &'a [ModuleNode],
        symbol: &SymbolRecord,
    ) -> Option<&'a ModuleNode> {
        let namespace = if symbol.kind() == SymbolKind::AssociatedItem {
            &symbol.namespace()[..symbol.namespace().len().checked_sub(1)?]
        } else {
            symbol.namespace()
        };
        modules.iter().find(|module| {
            module.context_index() == symbol.context_index()
                && module.target_name() == symbol.target_name()
                && module.file_path() == symbol.file_path()
                && module.namespace() == namespace
        })
    }
}

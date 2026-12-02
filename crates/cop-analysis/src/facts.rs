mod alias_owner;
mod api_dependencies;
mod api_surface;
mod collector;
mod records;

pub use collector::ReferenceKind;
pub use records::{
    AnalysisReference, ApiDependency, CfgMacroFact, CoverageRegion, CoverageRegionKind,
    DeclarationFact, ImplOwnerCandidate, ImplOwnerRecord, TypeAliasFact,
};

use std::{
    collections::{BTreeMap, BTreeSet},
    mem,
    ops::Range,
    path::PathBuf,
};

use cop_cargo::SelectedPackage;
use cop_syntax::{
    AstNodeId, CoverageStatus, ItemSyntaxKind, SyntaxNode, SyntaxNodeKind, TypeSyntaxKind,
};

use self::{
    alias_owner::{AliasOwnerInput, AliasOwnerResolver},
    api_dependencies::{ApiDependencyCollector, ApiDependencyInput, DeclarationCollectionInput},
    api_surface::{ApiSurfaceCollector, ApiSurfaceRange, PendingDeclaration},
    collector::SyntaxFactCollector,
};
use crate::{
    module_graph::ModuleNode,
    symbol_index::{
        DefinitionId, DefinitionRecord, PathNamespace, ResolutionTarget, SymbolIndex,
        SymbolIndexBuilder, SymbolIndexSupport, SymbolKind, SymbolRecord, TypeDefinitionCandidate,
    },
    syntax_facts::{ModuleSyntaxFacts, SyntaxFactsCollector},
};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ModuleId(usize);

impl ModuleId {
    pub fn index(self) -> usize {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ReferenceId(usize);

impl ReferenceId {
    pub fn index(self) -> usize {
        self.0
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct ModuleKey {
    context_index: usize,
    target_name: String,
    namespace: Vec<String>,
    file_path: PathBuf,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct DefinitionLocation {
    module_id: ModuleId,
    start: usize,
    end: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct DefinitionOwnerAssociation {
    definition: DefinitionId,
    conditions: Vec<String>,
    inherent_nominal: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ImplDefinitionAssociation {
    implementation_index: usize,
    conditions: Vec<String>,
}

fn append_definition_condition(conditions: Vec<String>, next: Option<&str>) -> Option<Vec<String>> {
    append_definition_conditions(conditions, next.into_iter().map(str::to_owned))
}

fn append_definition_conditions(
    mut conditions: Vec<String>,
    next_conditions: impl IntoIterator<Item = String>,
) -> Option<Vec<String>> {
    for next in next_conditions {
        if !SymbolIndexSupport::conditions_may_coexist_all(
            conditions
                .iter()
                .map(|condition| Some(condition.as_str()))
                .chain([Some(next.as_str())]),
        ) {
            return None;
        }
        if !conditions.contains(&next) {
            conditions.push(next);
        }
    }
    Some(conditions)
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AnalysisFacts {
    symbols: SymbolIndex,
    references: Vec<AnalysisReference>,
    references_by_module: Vec<Vec<ReferenceId>>,
    references_by_definition: BTreeMap<DefinitionId, Vec<ReferenceId>>,
    module_ids: BTreeMap<ModuleKey, ModuleId>,
    coverage_regions: Vec<CoverageRegion>,
    impl_owners: Vec<ImplOwnerRecord>,
    impls_by_definition: BTreeMap<DefinitionId, Vec<ImplDefinitionAssociation>>,
    api_dependencies: BTreeMap<DefinitionId, Vec<ApiDependency>>,
    type_aliases: BTreeMap<DefinitionId, TypeAliasFact>,
    syntax_by_module: Vec<ModuleSyntaxFacts>,
    definitions_by_location: BTreeMap<DefinitionLocation, DefinitionId>,
    declarations_by_definition: BTreeMap<DefinitionId, DeclarationFact>,
    pending_declarations: Vec<PendingDeclaration>,
    api_ranges_by_declaration: BTreeMap<(usize, AstNodeId), Vec<ApiSurfaceRange>>,
    cfg_macros: Vec<CfgMacroFact>,
}

impl AnalysisFacts {
    pub(crate) fn build(package: &SelectedPackage, modules: &[ModuleNode]) -> Self {
        let mut facts = Self {
            references_by_module: vec![Vec::new(); modules.len()],
            ..Self::default()
        };
        let mut symbol_builder = SymbolIndexBuilder::new(package, modules);
        let mut api_surface_collector = ApiSurfaceCollector::default();
        let mut raw_references_by_module = Vec::with_capacity(modules.len());
        for (index, module) in modules.iter().enumerate() {
            facts.module_ids.insert(module_key(module), ModuleId(index));
        }
        for (index, module) in modules.iter().enumerate() {
            let module_id = ModuleId(index);
            facts.cfg_macros.extend(
                module
                    .configured_ast()
                    .cfg_macros()
                    .iter()
                    .map(|cfg_macro| {
                        CfgMacroFact::new(
                            module_id,
                            cfg_macro.ast_node_id(),
                            cfg_macro.predicate().clone(),
                            cfg_macro.predicate_bounds(),
                            cfg_macro.decision(),
                        )
                    }),
            );
            let mut syntax_collector = SyntaxFactsCollector::new(module);
            let mut reference_collector = SyntaxFactCollector::default();
            symbol_builder.begin_module();
            for node in module.parse_output().syntax_nodes() {
                syntax_collector.visit_node(module, node);
                reference_collector.visit_node(module, node);
                facts.collect_coverage_node(module, module_id, node);
                facts.collect_impl_owner_node(module, module_id, node);
                api_surface_collector.visit_node(index, module, node);
                symbol_builder.visit_node(index, module, node);
            }
            symbol_builder.finish_module(module);
            facts.syntax_by_module.push(syntax_collector.finish(module));
            raw_references_by_module.push(reference_collector.finish(module));
        }
        facts.pending_declarations = api_surface_collector.take_pending_declarations();
        facts.api_ranges_by_declaration = api_surface_collector.finish_ranges();
        facts.collect_parser_issues(modules);
        facts.symbols = symbol_builder.finish(modules);
        for (index, module) in modules.iter().enumerate() {
            let module_id = ModuleId(index);
            for raw in mem::take(&mut raw_references_by_module[index]) {
                let resolution = facts.symbols.resolve_path_at_in_namespace(
                    module,
                    &raw.segments,
                    Some(raw.bounds.clone()),
                    raw.namespace,
                );
                let mut prefix_resolutions = Vec::with_capacity(raw.segments.len());
                for prefix_length in 1..=raw.segments.len() {
                    let prefix = if prefix_length == raw.segments.len() {
                        resolution.clone()
                    } else {
                        facts.symbols.resolve_path_at_in_namespace(
                            module,
                            &raw.segments[..prefix_length],
                            Some(raw.bounds.clone()),
                            raw.namespace,
                        )
                    };
                    prefix_resolutions.push(prefix);
                }
                let id = ReferenceId(facts.references.len());
                let reference = AnalysisReference::new(records::AnalysisReferenceData {
                    id,
                    module_id,
                    kind: raw.kind,
                    namespace: raw.namespace,
                    segments: raw.segments,
                    bounds: raw.bounds,
                    condition: raw.condition,
                    supported: raw.supported,
                    alias: raw.alias,
                    glob: raw.glob,
                    resolution,
                    prefix_resolutions,
                });
                facts.record_reference_relations(&reference);
                facts.references_by_module[index].push(id);
                facts.references.push(reference);
            }
        }
        facts.collect_type_alias_facts(modules);
        for (index, module) in modules.iter().enumerate() {
            facts.resolve_impl_owners(module, ModuleId(index), modules);
        }
        for definition in facts.symbols.definitions() {
            let (module, bounds) = if let Some(symbol) = definition.module_symbol() {
                let Some(module) = ApiDependencyCollector::declaration_module_for(modules, symbol)
                else {
                    continue;
                };
                let Some(bounds) = symbol.span().map(|span| span.byte_range()) else {
                    continue;
                };
                (module, bounds)
            } else if let Some(lexical) = definition.lexical_record() {
                let Some(module) = modules.iter().find(|module| {
                    module.context_index() == lexical.context_index()
                        && module.target_name() == lexical.target_name()
                        && module.namespace() == lexical.module_namespace()
                        && module.file_path() == lexical.file_path()
                }) else {
                    continue;
                };
                (module, lexical.declaration())
            } else {
                continue;
            };
            let Some(module_id) = facts.module_id(module) else {
                continue;
            };
            facts.definitions_by_location.insert(
                DefinitionLocation {
                    module_id,
                    start: bounds.start,
                    end: bounds.end,
                },
                definition.definition_id(),
            );
        }
        facts.declarations_by_definition =
            ApiDependencyCollector::finish_declarations(DeclarationCollectionInput {
                facts: &facts,
                modules,
                pending: &facts.pending_declarations,
            });
        facts.api_dependencies = ApiDependencyCollector::collect_dependencies(ApiDependencyInput {
            facts: &facts,
            modules,
            ranges_by_declaration: &facts.api_ranges_by_declaration,
        });
        facts.cfg_macros.sort_by(|left, right| {
            left.module_id()
                .cmp(&right.module_id())
                .then_with(|| {
                    left.predicate_bounds()
                        .start
                        .cmp(&right.predicate_bounds().start)
                })
                .then_with(|| {
                    left.predicate_bounds()
                        .end
                        .cmp(&right.predicate_bounds().end)
                })
                .then_with(|| left.ast_node_id().cmp(&right.ast_node_id()))
        });
        facts
    }

    pub fn symbols(&self) -> &SymbolIndex {
        &self.symbols
    }

    pub fn references(&self) -> &[AnalysisReference] {
        &self.references
    }

    pub fn references_for_module(
        &self,
        module: &ModuleNode,
    ) -> impl Iterator<Item = &AnalysisReference> {
        self.module_id(module)
            .into_iter()
            .flat_map(|module_id| self.references_by_module[module_id.0].iter())
            .filter_map(|reference_id| self.references.get(reference_id.0))
    }

    pub fn reference_at(
        &self,
        module: &ModuleNode,
        bounds: Range<usize>,
    ) -> Option<&AnalysisReference> {
        self.references_for_module(module).find(|reference| {
            reference.bounds() == bounds && reference.kind() != ReferenceKind::Use
        })
    }

    pub fn use_references_for_module(
        &self,
        module: &ModuleNode,
    ) -> impl Iterator<Item = &AnalysisReference> {
        self.references_for_module(module)
            .filter(|reference| reference.kind() == ReferenceKind::Use)
    }

    pub fn references_to(&self, definition: DefinitionId) -> &[ReferenceId] {
        self.references_by_definition
            .get(&definition)
            .map_or(&[], Vec::as_slice)
    }

    pub fn coverage_regions(&self) -> &[CoverageRegion] {
        &self.coverage_regions
    }

    pub fn cfg_macros(&self) -> &[CfgMacroFact] {
        &self.cfg_macros
    }

    pub fn impl_owners(&self) -> &[ImplOwnerRecord] {
        &self.impl_owners
    }

    pub fn api_dependencies_for(&self, definition: DefinitionId) -> &[ApiDependency] {
        self.api_dependencies
            .get(&definition)
            .map_or(&[], Vec::as_slice)
    }

    pub fn impls_for_definition(
        &self,
        definition: DefinitionId,
    ) -> impl Iterator<Item = &ImplOwnerRecord> {
        let mut seen_implementations = BTreeSet::new();
        self.impls_by_definition
            .get(&definition)
            .into_iter()
            .flatten()
            .filter_map(move |association| {
                if !seen_implementations.insert(association.implementation_index) {
                    return None;
                }
                self.impl_owners.get(association.implementation_index)
            })
    }

    pub fn impls_for_module(&self, module: &ModuleNode) -> impl Iterator<Item = &ImplOwnerRecord> {
        self.module_id(module).into_iter().flat_map(|module_id| {
            self.impl_owners
                .iter()
                .filter(move |item| item.module_id() == module_id)
        })
    }

    pub fn module_id(&self, module: &ModuleNode) -> Option<ModuleId> {
        self.module_ids.get(&module_key(module)).copied()
    }

    pub fn syntax_for_module(&self, module: &ModuleNode) -> Option<&ModuleSyntaxFacts> {
        self.module_id(module)
            .and_then(|module_id| self.syntax_by_module.get(module_id.0))
    }

    pub fn definition(&self, id: DefinitionId) -> Option<&DefinitionRecord> {
        self.symbols.definitions().get(id.index())
    }

    pub fn definition_at(
        &self,
        module: &ModuleNode,
        bounds: Range<usize>,
    ) -> Option<&DefinitionRecord> {
        let module_id = self.module_id(module)?;
        let definition_id = self.definitions_by_location.get(&DefinitionLocation {
            module_id,
            start: bounds.start,
            end: bounds.end,
        })?;
        self.definition(*definition_id)
    }

    pub fn type_alias(&self, definition: DefinitionId) -> Option<&TypeAliasFact> {
        self.type_aliases.get(&definition)
    }

    pub fn declaration_for_definition(&self, definition: DefinitionId) -> Option<&DeclarationFact> {
        self.declarations_by_definition.get(&definition)
    }

    pub fn has_impl_for(&self, definition: DefinitionId, condition: Option<&str>) -> bool {
        self.impls_by_definition
            .get(&definition)
            .into_iter()
            .flatten()
            .any(|association| {
                self.impl_owners
                    .get(association.implementation_index)
                    .is_some_and(|implementation| {
                        SymbolIndexSupport::conditions_may_coexist(
                            implementation.condition(),
                            condition,
                        ) && association.conditions.iter().all(|association_condition| {
                            SymbolIndexSupport::conditions_may_coexist(
                                Some(association_condition),
                                implementation.condition(),
                            ) && SymbolIndexSupport::conditions_may_coexist(
                                Some(association_condition),
                                condition,
                            )
                        })
                    })
            })
    }

    fn record_reference_relations(&mut self, reference: &AnalysisReference) {
        let mut definitions = BTreeMap::new();
        for resolution in reference.prefix_resolutions() {
            if let ResolutionTarget::Definition(definition) = resolution.target() {
                definitions.insert(*definition, ());
            }
            for definition in resolution.alias_definitions() {
                definitions.insert(*definition, ());
            }
        }
        for definition in definitions.keys() {
            self.references_by_definition
                .entry(*definition)
                .or_default()
                .push(reference.id());
        }
    }

    fn collect_coverage_node(
        &mut self,
        module: &ModuleNode,
        module_id: ModuleId,
        node: &SyntaxNode,
    ) {
        let coverage = module.configured_ast().coverage_for_range(
            module.parse_output(),
            node.start(),
            node.end(),
        );
        if matches!(node.kind(), SyntaxNodeKind::Opaque | SyntaxNodeKind::Macro)
            && coverage != CoverageStatus::Complete
            && !SyntaxFactCollector::is_disabled(module, node.start(), node.end())
            && SyntaxFactCollector::is_in_module_scope(module, node)
        {
            self.coverage_regions.push(CoverageRegion::new(
                module_id,
                node.start()..node.end(),
                module
                    .configured_ast()
                    .condition_for_span(node.start(), node.end())
                    .map(str::to_owned),
                if node.kind() == SyntaxNodeKind::Opaque {
                    CoverageRegionKind::OpaqueSyntax
                } else {
                    CoverageRegionKind::MacroInvocation
                },
            ));
        }
    }

    fn collect_parser_issues(&mut self, modules: &[ModuleNode]) {
        for (index, module) in modules.iter().enumerate() {
            for issue in module.parse_output().issues() {
                if SyntaxFactCollector::is_disabled(module, issue.start(), issue.end()) {
                    continue;
                }
                self.coverage_regions.push(CoverageRegion::new(
                    ModuleId(index),
                    issue.start()..issue.end(),
                    module
                        .configured_ast()
                        .condition_for_span(issue.start(), issue.end())
                        .map(str::to_owned),
                    CoverageRegionKind::ParserIssue,
                ));
            }
        }
    }

    fn collect_impl_owner_node(
        &mut self,
        module: &ModuleNode,
        module_id: ModuleId,
        item: &SyntaxNode,
    ) {
        let Some(syntax) = item.impl_syntax() else {
            return;
        };
        if !SyntaxFactCollector::is_in_module_scope(module, item) {
            return;
        }
        let target = syntax.self_type();
        let trait_path = syntax.trait_path();
        let trait_bounds = trait_path.map(|path| path.bounds());
        let generic_parameters = item
            .children()
            .iter()
            .filter_map(|child| module.parse_output().node(*child))
            .filter_map(SyntaxNode::generic_parameter_syntax)
            .cloned()
            .collect();
        self.impl_owners
            .push(ImplOwnerRecord::new(records::ImplOwnerRecordData {
                module_id,
                bounds: item.start()..item.end(),
                condition: module
                    .configured_ast()
                    .condition_for_span(item.start(), item.end())
                    .map(str::to_owned),
                direct_target: None,
                owner: None,
                owner_candidates: Vec::new(),
                target: target.cloned(),
                trait_syntax: trait_path.cloned(),
                generic_parameters,
                target_enabled: module
                    .configured_ast()
                    .is_enabled_range(item.start(), item.end()),
                target_supported: target.is_some_and(|target| {
                    module.configured_ast().is_supported_range(
                        module.parse_output(),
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
                trait_enabled: syntax.is_trait_impl()
                    && module
                        .configured_ast()
                        .is_enabled_range(item.start(), item.end()),
                trait_supported: trait_bounds.as_ref().is_some_and(|bounds| {
                    module.configured_ast().is_supported_range(
                        module.parse_output(),
                        bounds.start,
                        bounds.end,
                    )
                }),
                trait_impl: syntax.is_trait_impl(),
            }));
    }

    fn collect_type_alias_facts(&mut self, modules: &[ModuleNode]) {
        let aliases = self
            .symbols
            .definitions()
            .iter()
            .filter(|definition| definition.kind() == SymbolKind::TypeAlias)
            .cloned()
            .collect::<Vec<_>>();
        for alias in aliases {
            let lexical = alias.lexical_record();
            let module = if let Some(lexical) = lexical {
                modules.iter().find(|module| {
                    module.context_index() == lexical.context_index()
                        && module.target_name() == lexical.target_name()
                        && module.namespace() == lexical.module_namespace()
                        && module.file_path() == lexical.file_path()
                })
            } else {
                alias.module_symbol().and_then(|symbol| {
                    ApiDependencyCollector::declaration_module_for(modules, symbol)
                })
            };
            let Some(module) = module else {
                continue;
            };
            let Some(module_id) = self.module_id(module) else {
                continue;
            };
            let bounds = lexical.map_or_else(
                || {
                    alias
                        .module_symbol()
                        .and_then(SymbolRecord::span)
                        .map(|span| span.byte_range())
                },
                |definition| Some(definition.declaration()),
            );
            let Some(bounds) = bounds else {
                continue;
            };
            let Some(alias_node) = lexical
                .and_then(|definition| module.parse_output().node(definition.node_id()))
                .or_else(|| {
                    module
                        .parse_output()
                        .syntax_nodes()
                        .iter()
                        .filter(|node| {
                            node.start() <= bounds.start
                                && bounds.end <= node.end()
                                && node.item_syntax().is_some_and(|item| {
                                    matches!(item.kind(), ItemSyntaxKind::TypeAlias(Some(name)) if name == alias.name())
                                })
                        })
                        .min_by_key(|node| node.end() - node.start())
                })
            else {
                continue;
            };
            let parameters = alias_node
                .children()
                .iter()
                .filter_map(|child| module.parse_output().node(*child))
                .filter_map(SyntaxNode::generic_parameter_syntax)
                .cloned()
                .collect();
            let Some(right_hand_side) = alias_node
                .children()
                .iter()
                .filter_map(|child| module.parse_output().node(*child))
                .filter_map(SyntaxNode::type_syntax)
                .find(|ty| ty.bounds().start >= bounds.start)
                .cloned()
            else {
                continue;
            };
            self.type_aliases.insert(
                alias.definition_id(),
                TypeAliasFact::new(
                    alias.definition_id(),
                    module_id,
                    alias.cfg_condition().map(str::to_owned),
                    parameters,
                    right_hand_side,
                ),
            );
        }
    }

    fn resolve_impl_owners(
        &mut self,
        module: &ModuleNode,
        module_id: ModuleId,
        modules: &[ModuleNode],
    ) {
        for record_index in 0..self.impl_owners.len() {
            let Some(implementation) = self.impl_owners.get(record_index) else {
                continue;
            };
            if implementation.module_id() != module_id {
                continue;
            }
            let (Some(target), Some(target_bounds)) =
                (implementation.target(), implementation.target_bounds())
            else {
                continue;
            };
            let Some(target_path) = SymbolIndexSupport::type_path(target) else {
                continue;
            };
            let target_reference = self
                .references_for_module(module)
                .filter(|reference| {
                    reference.namespace() == PathNamespace::Type
                        && reference.segments() == target_path
                        && target_bounds.start <= reference.bounds().start
                        && reference.bounds().end <= target_bounds.end
                })
                .min_by_key(|reference| reference.bounds().end - reference.bounds().start);
            let direct_target =
                target_reference.and_then(|reference| match reference.resolution().target() {
                    ResolutionTarget::Definition(definition) => Some(*definition),
                    _ => None,
                });
            let direct_alias_conditions = target_reference
                .into_iter()
                .flat_map(|reference| reference.resolution().alias_definitions())
                .filter_map(|definition| self.definition(*definition)?.cfg_condition())
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let mut target_candidates = Vec::<TypeDefinitionCandidate>::new();
            if target_path.len() == 1 && target_path[0] != "::" {
                target_candidates.extend(
                    self.symbols
                        .type_definition_candidates_at(
                            module,
                            target_bounds.start,
                            &target_path[0],
                            implementation.condition(),
                        )
                        .unwrap_or_default(),
                );
            }
            if let Some(definition) = direct_target.filter(|definition| {
                !target_candidates
                    .iter()
                    .any(|candidate| candidate.definition == *definition)
            }) {
                target_candidates.push(TypeDefinitionCandidate {
                    definition,
                    conditions: direct_alias_conditions,
                });
            }
            let direct_associations = target_candidates
                .iter()
                .filter_map(|candidate| {
                    let record = self.definition(candidate.definition)?;
                    let conditions = append_definition_condition(
                        candidate.conditions.clone(),
                        record.cfg_condition(),
                    )?;
                    Some(DefinitionOwnerAssociation {
                        definition: candidate.definition,
                        conditions,
                        inherent_nominal: matches!(
                            record.kind(),
                            SymbolKind::Struct | SymbolKind::Enum | SymbolKind::Union
                        ),
                    })
                })
                .collect::<Vec<_>>();
            let owners = target_candidates
                .iter()
                .filter_map(
                    |candidate| match self.definition(candidate.definition)?.kind() {
                        SymbolKind::Struct | SymbolKind::Enum | SymbolKind::Union => {
                            let record = self.definition(candidate.definition)?;
                            let conditions = append_definition_condition(
                                candidate.conditions.clone(),
                                record.cfg_condition(),
                            )?;
                            Some(DefinitionOwnerAssociation {
                                definition: candidate.definition,
                                conditions,
                                inherent_nominal: true,
                            })
                        }
                        SymbolKind::TypeAlias => {
                            let owner = AliasOwnerResolver::nominal_type_owner_for_alias(
                                AliasOwnerInput {
                                    facts: self,
                                    definition: candidate.definition,
                                    syntax: target,
                                    module,
                                    modules,
                                    implementation_condition: implementation.condition(),
                                },
                            )?;
                            let record = self.definition(owner.definition)?;
                            let conditions = append_definition_conditions(
                                owner.conditions,
                                candidate.conditions.clone(),
                            )?;
                            let conditions =
                                append_definition_condition(conditions, record.cfg_condition())?;
                            Some(DefinitionOwnerAssociation {
                                definition: owner.definition,
                                conditions,
                                inherent_nominal: owner.inherent_nominal,
                            })
                        }
                        _ => None,
                    },
                )
                .collect::<Vec<_>>();
            let owner = owners.first().and_then(|first| {
                owners
                    .iter()
                    .all(|association| association.definition == first.definition)
                    .then_some(first.definition)
            });
            let owner_candidates = owners
                .iter()
                .map(|association| {
                    ImplOwnerCandidate::new(
                        association.definition,
                        association.conditions.iter().cloned().map(Some).collect(),
                        association.inherent_nominal,
                    )
                })
                .collect();
            if let Some(implementation) = self.impl_owners.get_mut(record_index) {
                implementation.set_direct_target(direct_target);
                implementation.set_owner(owner);
                implementation.set_owner_candidates(owner_candidates);
            }
            for association in direct_associations.into_iter().chain(owners) {
                let implementations = self
                    .impls_by_definition
                    .entry(association.definition)
                    .or_default();
                let link = ImplDefinitionAssociation {
                    implementation_index: record_index,
                    conditions: association.conditions,
                };
                if !implementations.contains(&link) {
                    implementations.push(link);
                }
            }
        }
    }
}

fn module_key(module: &ModuleNode) -> ModuleKey {
    ModuleKey {
        context_index: module.context_index(),
        target_name: module.target_name().to_owned(),
        namespace: module.namespace().to_vec(),
        file_path: module.file_path().to_path_buf(),
    }
}

use std::collections::BTreeSet;

use crate::{
    module_graph::ModuleNode,
    symbol_index::{
        DefinitionId, ExpansionTypeDefinitionQuery, PathNamespace, ResolutionTarget,
        SymbolIndexSupport, SymbolKind, TypeDefinitionCandidate,
    },
};

use super::{
    alias_owner::{AliasOwnerInput, AliasOwnerResolver},
    AnalysisFacts, ImplOwnerCandidate, ImplOwnerRecord,
};

pub(super) struct ImplOwnerResolveInput<'a> {
    pub(super) facts: &'a AnalysisFacts,
    pub(super) implementation: &'a ImplOwnerRecord,
    pub(super) module: &'a ModuleNode,
    pub(super) modules: &'a [ModuleNode],
}

pub(super) struct DefinitionOwnerAssociation {
    pub(super) definition: DefinitionId,
    pub(super) conditions: Vec<String>,
    inherent_nominal: bool,
}

pub(super) struct ImplOwnerResolution {
    pub(super) direct_target: Option<DefinitionId>,
    pub(super) owner: Option<DefinitionId>,
    pub(super) owner_candidates: Vec<ImplOwnerCandidate>,
    pub(super) associations: Vec<DefinitionOwnerAssociation>,
}

struct ExpansionAliasOwnerInput<'a> {
    definition: DefinitionId,
    module: &'a ModuleNode,
    implementation_condition: Option<&'a str>,
    conditions: &'a [String],
    visited: &'a mut BTreeSet<DefinitionId>,
}

pub(super) struct ImplOwnerResolver;

impl ImplOwnerResolver {
    pub(super) fn resolve(input: ImplOwnerResolveInput<'_>) -> Option<ImplOwnerResolution> {
        let ImplOwnerResolveInput {
            facts,
            implementation,
            module,
            modules,
        } = input;
        let (Some(target), Some(target_bounds)) =
            (implementation.target(), implementation.target_bounds())
        else {
            return None;
        };
        let resolution_anchor = implementation
            .resolution_anchor()
            .unwrap_or(target_bounds.start);
        let target_path = SymbolIndexSupport::type_path(target)?;
        let target_reference = facts
            .references_for_module(module)
            .filter(|reference| {
                reference.namespace() == PathNamespace::Type
                    && reference.segments() == target_path
                    && implementation
                        .expansion_id()
                        .is_none_or(|expansion_id| reference.expansion_id() == Some(expansion_id))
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
            .filter_map(|definition| facts.resolution_definition(*definition)?.cfg_condition())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let mut target_candidates = Vec::<TypeDefinitionCandidate>::new();
        if target_path.len() == 1 && target_path[0] != "::" {
            let candidates = implementation.expansion_id().map_or_else(
                || {
                    facts.symbols().type_definition_candidates_at(
                        module,
                        resolution_anchor,
                        &target_path[0],
                        implementation.condition(),
                    )
                },
                |expansion_id| {
                    facts.symbols().type_definition_candidates_at_in_expansion(
                        ExpansionTypeDefinitionQuery {
                            module,
                            offset: resolution_anchor,
                            name: &target_path[0],
                            query_condition: implementation.condition(),
                            expansion_id,
                        },
                    )
                },
            );
            target_candidates.extend(candidates.unwrap_or_default());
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
                let record = facts.resolution_definition(candidate.definition)?;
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
            .filter_map(|candidate| {
                match facts.resolution_definition(candidate.definition)?.kind() {
                    SymbolKind::Struct | SymbolKind::Enum | SymbolKind::Union => {
                        let record = facts.resolution_definition(candidate.definition)?;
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
                        let alias = facts.resolution_definition(candidate.definition)?;
                        let owner = if alias.is_resolution_overlay() {
                            Self::expansion_alias_owner(
                                facts,
                                ExpansionAliasOwnerInput {
                                    definition: candidate.definition,
                                    module,
                                    implementation_condition: implementation.condition(),
                                    conditions: &candidate.conditions,
                                    visited: &mut BTreeSet::new(),
                                },
                            )?
                        } else {
                            let owner = AliasOwnerResolver::nominal_type_owner_for_alias(
                                AliasOwnerInput {
                                    facts,
                                    definition: candidate.definition,
                                    syntax: target,
                                    module,
                                    modules,
                                    implementation_condition: implementation.condition(),
                                },
                            )?;
                            DefinitionOwnerAssociation {
                                definition: owner.definition,
                                conditions: owner.conditions,
                                inherent_nominal: owner.inherent_nominal,
                            }
                        };
                        let record = facts.resolution_definition(owner.definition)?;
                        let conditions = append_definition_conditions(
                            owner.conditions,
                            candidate.conditions.clone(),
                        )?;
                        Some(DefinitionOwnerAssociation {
                            definition: owner.definition,
                            conditions: append_definition_condition(
                                conditions,
                                record.cfg_condition(),
                            )?,
                            inherent_nominal: owner.inherent_nominal,
                        })
                    }
                    _ => None,
                }
            })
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
        let associations = direct_associations.into_iter().chain(owners).collect();
        Some(ImplOwnerResolution {
            direct_target,
            owner,
            owner_candidates,
            associations,
        })
    }

    fn expansion_alias_owner(
        facts: &AnalysisFacts,
        input: ExpansionAliasOwnerInput<'_>,
    ) -> Option<DefinitionOwnerAssociation> {
        if !input.visited.insert(input.definition) {
            return None;
        }
        let alias = facts.resolution_definition(input.definition)?;
        let symbol = alias.module_symbol()?;
        let target_path = symbol.target_path()?;
        let offset = symbol.resolution_offset()?;
        let mut alias_conditions = append_definition_conditions(
            input.conditions.to_vec(),
            alias.cfg_condition().into_iter().map(str::to_owned),
        )?;
        if !SymbolIndexSupport::conditions_may_coexist_all(
            alias_conditions
                .iter()
                .map(|condition| Some(condition.as_str()))
                .chain([input.implementation_condition]),
        ) {
            return None;
        }
        let target = facts.symbols().resolve_path_at_in_namespace(
            input.module,
            target_path,
            Some(offset..offset),
            PathNamespace::Type,
        );
        let ResolutionTarget::Definition(target_definition) = target.target() else {
            return None;
        };
        let target_record = facts.resolution_definition(*target_definition)?;
        if let Some(condition) = target_record.cfg_condition() {
            if !SymbolIndexSupport::conditions_may_coexist(
                Some(condition),
                input.implementation_condition,
            ) {
                return None;
            }
            if !alias_conditions
                .iter()
                .any(|existing| existing == condition)
            {
                alias_conditions.push(condition.to_owned());
            }
        }
        let owner = match target_record.kind() {
            SymbolKind::Struct | SymbolKind::Enum | SymbolKind::Union => {
                Some(DefinitionOwnerAssociation {
                    definition: *target_definition,
                    conditions: alias_conditions,
                    inherent_nominal: true,
                })
            }
            SymbolKind::TypeAlias if target_record.is_resolution_overlay() => {
                Self::expansion_alias_owner(
                    facts,
                    ExpansionAliasOwnerInput {
                        definition: *target_definition,
                        module: input.module,
                        implementation_condition: input.implementation_condition,
                        conditions: &alias_conditions,
                        visited: input.visited,
                    },
                )
            }
            _ => None,
        };
        input.visited.remove(&input.definition);
        owner
    }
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

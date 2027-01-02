use cop_cfg::CfgCondition;

use crate::{
    module_graph::ModuleNode,
    symbol_index::{
        DefinitionId, DefinitionRecord, ExpansionPathResolutionQuery, LexicalDefinitionRecord,
        PathNamespace, ResolutionTarget, SymbolIndex, SymbolIndexSupport, SymbolKind, SymbolRecord,
    },
};

pub(crate) struct TypeDefinitionCandidate {
    pub(crate) definition: DefinitionId,
    pub(crate) conditions: Vec<String>,
}

pub(super) struct TypeDefinitionQuery<'a> {
    pub(super) index: &'a SymbolIndex,
    pub(super) module: &'a ModuleNode,
    pub(super) name: &'a str,
    pub(super) query_condition: Option<&'a str>,
    pub(super) lexical: Vec<&'a LexicalDefinitionRecord>,
}

pub(super) struct TypeDefinitionCandidateResolver;

impl TypeDefinitionCandidateResolver {
    pub(super) fn candidates_at(
        query: TypeDefinitionQuery<'_>,
    ) -> Result<Vec<TypeDefinitionCandidate>, ()> {
        let TypeDefinitionQuery {
            index,
            module,
            name,
            query_condition,
            lexical,
        } = query;
        let lexical = lexical
            .into_iter()
            .filter(|definition| {
                if definition.kind() != SymbolKind::UseAlias {
                    return true;
                }
                let Some(target_path) = definition.target_path() else {
                    return true;
                };
                let declaration = definition.declaration();
                let resolution = if let Some(expansion_id) = definition.resolution_overlay_id() {
                    index.resolve_path_at_in_namespace_for_expansion(ExpansionPathResolutionQuery {
                        module,
                        path: target_path,
                        source_range: Some(
                            definition.resolution_anchor()..definition.resolution_anchor(),
                        ),
                        fallback_source_range: Some(declaration.start..declaration.start),
                        path_namespace: PathNamespace::Type,
                        query_condition,
                        expansion_id,
                    })
                } else {
                    index.resolve_path_at_in_namespace(
                        module,
                        target_path,
                        Some(definition.resolution_anchor()..definition.resolution_anchor()),
                        PathNamespace::Type,
                    )
                };
                !matches!(resolution.target(), ResolutionTarget::NonType)
            })
            .collect::<Vec<_>>();
        let mut candidates = lexical
            .iter()
            .map(|definition| TypeDefinitionCandidate {
                definition: definition.definition_id(),
                conditions: definition
                    .cfg_condition()
                    .map(str::to_owned)
                    .into_iter()
                    .collect(),
            })
            .collect::<Vec<_>>();
        let mut fallback_conditions =
            uncovered_condition(lexical.iter().map(|definition| definition.cfg_condition()))
                .into_iter()
                .collect::<Vec<_>>();
        if !lexical.is_empty() && fallback_conditions.is_empty() {
            return Ok(candidates);
        }
        for depth in (0..=module.namespace().len()).rev() {
            let scope = &module.namespace()[..depth];
            let scoped_symbols = index
                .resolution_symbols()
                .filter(|symbol| {
                    symbol.context_index() == module.context_index()
                        && symbol.namespace() == scope
                        && SymbolIndexSupport::identifier_name(symbol.name())
                            == SymbolIndexSupport::identifier_name(name)
                        && SymbolIndexSupport::symbol_matches_namespace(
                            symbol.kind(),
                            PathNamespace::Type,
                        )
                        && SymbolIndexSupport::conditions_may_coexist_all(
                            fallback_conditions
                                .iter()
                                .map(|condition| Some(condition.as_str()))
                                .chain([query_condition, symbol.cfg_condition()]),
                        )
                })
                .collect::<Vec<_>>();
            if scoped_symbols.is_empty() {
                continue;
            }
            if scoped_symbols.iter().enumerate().any(|(index, candidate)| {
                scoped_symbols.iter().skip(index + 1).any(|other| {
                    SymbolIndexSupport::conditions_may_coexist_all(
                        fallback_conditions
                            .iter()
                            .map(|condition| Some(condition.as_str()))
                            .chain([
                                query_condition,
                                candidate.cfg_condition(),
                                other.cfg_condition(),
                            ]),
                    )
                })
            }) {
                return Err(());
            }
            let next_fallback =
                uncovered_condition(scoped_symbols.iter().map(|symbol| symbol.cfg_condition()));
            for symbol in scoped_symbols {
                if let Some(candidate) =
                    Self::module_type_candidate(index, module, symbol, &fallback_conditions)
                {
                    candidates.push(candidate);
                }
            }
            let Some(condition) = next_fallback else {
                break;
            };
            fallback_conditions.push(condition);
        }
        Ok(candidates)
    }

    fn module_type_candidate(
        index: &SymbolIndex,
        module: &ModuleNode,
        symbol: &SymbolRecord,
        fallback_conditions: &[String],
    ) -> Option<TypeDefinitionCandidate> {
        let mut conditions = fallback_conditions.to_vec();
        append_optional_condition(&mut conditions, symbol.cfg_condition());
        let definition = if symbol.kind() == SymbolKind::UseAlias {
            let target_path = symbol.target_path()?;
            let source_range = symbol.span().map(|span| span.byte_range());
            let resolution = index.resolve_path_at_in_namespace(
                module,
                target_path,
                source_range,
                PathNamespace::Type,
            );
            let ResolutionTarget::Definition(definition) = resolution.target() else {
                return None;
            };
            for alias in resolution.alias_definitions() {
                append_optional_condition(
                    &mut conditions,
                    index
                        .resolution_definition(*alias)
                        .and_then(DefinitionRecord::cfg_condition),
                );
            }
            *definition
        } else {
            symbol.definition_id()
        };
        Some(TypeDefinitionCandidate {
            definition,
            conditions,
        })
    }
}

fn append_optional_condition(conditions: &mut Vec<String>, condition: Option<&str>) {
    let Some(condition) = condition else {
        return;
    };
    if !conditions.iter().any(|existing| existing == condition) {
        conditions.push(condition.to_owned());
    }
}

fn uncovered_condition<'a>(
    conditions: impl IntoIterator<Item = Option<&'a str>>,
) -> Option<String> {
    let conditions = conditions.into_iter().collect::<Vec<_>>();
    if conditions.is_empty() || conditions.iter().any(Option::is_none) {
        return None;
    }
    let raw_conditions = conditions.into_iter().flatten().collect::<Vec<_>>();
    let Ok(parsed) = raw_conditions
        .iter()
        .map(|condition| CfgCondition::parse(condition))
        .collect::<Result<Vec<_>, _>>()
    else {
        return Some(format!("not(any({}))", raw_conditions.join(", ")));
    };
    match CfgCondition::any(parsed).negate() {
        CfgCondition::Constant(false) => None,
        condition => Some(condition.normalized()),
    }
}

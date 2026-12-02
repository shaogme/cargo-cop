use std::collections::BTreeMap;

use cop_syntax::{
    GenericArgumentSyntax, GenericParameterKind, PathSyntax, TypeSyntax, TypeSyntaxKind,
};

use crate::{
    facts::{AnalysisFacts, TypeAliasFact},
    module_graph::ModuleNode,
    symbol_index::{
        DefinitionId, ExternalItemKind, ResolutionTarget, SymbolIndexSupport, SymbolKind,
    },
};

#[derive(Clone)]
struct TypeOwnerView<'a> {
    syntax: &'a TypeSyntax,
    module: &'a ModuleNode,
    variables: BTreeMap<String, TypeOwnerView<'a>>,
    cfg_conditions: Vec<String>,
}

pub(super) struct AliasOwnerInput<'a> {
    pub(super) facts: &'a AnalysisFacts,
    pub(super) definition: DefinitionId,
    pub(super) syntax: &'a TypeSyntax,
    pub(super) module: &'a ModuleNode,
    pub(super) modules: &'a [ModuleNode],
    pub(super) implementation_condition: Option<&'a str>,
}

pub(super) struct AliasOwnerResult {
    pub(super) definition: DefinitionId,
    pub(super) conditions: Vec<String>,
    pub(super) inherent_nominal: bool,
}

pub(super) struct AliasOwnerResolver;

impl<'a> TypeOwnerView<'a> {
    fn root(syntax: &'a TypeSyntax, module: &'a ModuleNode) -> Self {
        Self {
            syntax,
            module,
            variables: BTreeMap::new(),
            cfg_conditions: Vec::new(),
        }
    }
}

impl AliasOwnerResolver {
    pub(super) fn nominal_type_owner_for_alias(
        input: AliasOwnerInput<'_>,
    ) -> Option<AliasOwnerResult> {
        let AliasOwnerInput {
            facts,
            definition,
            syntax,
            module,
            modules,
            implementation_condition,
        } = input;
        let alias = facts.type_alias(definition)?;
        let conditions = append_alias_condition(&[], alias.condition(), implementation_condition)?;
        let alias_module = modules.get(alias.module_id().index())?;
        let path = type_alias_use_path(syntax)?;
        let use_site = TypeOwnerView::root(syntax, module);
        let variables = bind_type_alias_arguments(alias, path, &use_site, alias_module)?;
        let mut visited = vec![definition];
        nominal_type_owner_inner(
            facts,
            TypeOwnerView {
                syntax: alias.right_hand_side(),
                module: alias_module,
                variables,
                cfg_conditions: conditions,
            },
            modules,
            implementation_condition,
            &mut visited,
        )
    }
}

fn append_alias_condition(
    conditions: &[String],
    next: Option<&str>,
    implementation_condition: Option<&str>,
) -> Option<Vec<String>> {
    if conditions.iter().any(|condition| {
        !SymbolIndexSupport::conditions_may_coexist(Some(condition), implementation_condition)
    }) {
        return None;
    }
    let mut result = conditions.to_vec();
    let Some(next) = next else {
        return Some(result);
    };
    if !SymbolIndexSupport::conditions_may_coexist(Some(next), implementation_condition)
        || conditions.iter().any(|condition| {
            !SymbolIndexSupport::conditions_may_coexist(Some(condition), Some(next))
        })
    {
        return None;
    }
    if !result.iter().any(|condition| condition == next) {
        result.push(next.to_owned());
    }
    Some(result)
}

fn merge_type_conditions(
    conditions: &[String],
    other: &[String],
    implementation_condition: Option<&str>,
) -> Option<Vec<String>> {
    let mut merged = conditions.to_vec();
    for condition in other {
        if !SymbolIndexSupport::conditions_may_coexist(Some(condition), implementation_condition)
            || merged.iter().any(|existing| {
                !SymbolIndexSupport::conditions_may_coexist(Some(existing), Some(condition))
            })
        {
            return None;
        }
        if !merged.contains(condition) {
            merged.push(condition.clone());
        }
    }
    Some(merged)
}

fn type_alias_use_path(syntax: &TypeSyntax) -> Option<&PathSyntax> {
    match syntax.kind() {
        TypeSyntaxKind::Path(path) if path.qualified_self().is_none() => Some(path),
        TypeSyntaxKind::Parenthesized(target) => type_alias_use_path(target),
        _ => None,
    }
}

fn nominal_type_owner_inner<'a>(
    facts: &'a AnalysisFacts,
    view: TypeOwnerView<'a>,
    modules: &'a [ModuleNode],
    implementation_condition: Option<&str>,
    visited: &mut Vec<DefinitionId>,
) -> Option<AliasOwnerResult> {
    match view.syntax.kind() {
        TypeSyntaxKind::Path(path) => {
            if path.qualified_self().is_some() {
                return None;
            }
            if let Some(name) = bare_type_parameter(path) {
                if let Some(replacement) = view.variables.get(name) {
                    let mut replacement = replacement.clone();
                    replacement.cfg_conditions = merge_type_conditions(
                        &replacement.cfg_conditions,
                        &view.cfg_conditions,
                        implementation_condition,
                    )?;
                    return nominal_type_owner_inner(
                        facts,
                        replacement,
                        modules,
                        implementation_condition,
                        visited,
                    );
                }
            }
            let reference = facts.reference_at(view.module, path.bounds())?;
            match reference.resolution().target() {
                ResolutionTarget::Definition(definition) => {
                    let record = facts.definition(*definition)?;
                    match record.kind() {
                        SymbolKind::Struct | SymbolKind::Enum | SymbolKind::Union => {
                            Some(AliasOwnerResult {
                                definition: *definition,
                                conditions: view.cfg_conditions,
                                inherent_nominal: true,
                            })
                        }
                        SymbolKind::TypeAlias => {
                            if visited.contains(definition) {
                                return None;
                            }
                            let alias = facts.type_alias(*definition)?;
                            let conditions = append_alias_condition(
                                &view.cfg_conditions,
                                alias.condition(),
                                implementation_condition,
                            )?;
                            let alias_module = modules.get(alias.module_id().index())?;
                            let variables =
                                bind_type_alias_arguments(alias, path, &view, alias_module)?;
                            visited.push(*definition);
                            let owner = nominal_type_owner_inner(
                                facts,
                                TypeOwnerView {
                                    syntax: alias.right_hand_side(),
                                    module: alias_module,
                                    variables,
                                    cfg_conditions: conditions,
                                },
                                modules,
                                implementation_condition,
                                visited,
                            );
                            visited.pop();
                            owner
                        }
                        _ => None,
                    }
                }
                ResolutionTarget::External
                    if reference
                        .resolution()
                        .external_item_identity()
                        .is_some_and(|item| {
                            item.kind() == ExternalItemKind::Type && item.is_fundamental()
                        }) =>
                {
                    let mut owner: Option<AliasOwnerResult> = None;
                    for argument in
                        path.segments()
                            .last()?
                            .arguments()
                            .iter()
                            .filter_map(|argument| match argument {
                                GenericArgumentSyntax::Type(ty) => Some(ty),
                                GenericArgumentSyntax::Lifetime(_)
                                | GenericArgumentSyntax::Const(_)
                                | GenericArgumentSyntax::AssociatedType { .. }
                                | GenericArgumentSyntax::AssociatedConst { .. } => None,
                            })
                    {
                        let candidate = nominal_type_owner_inner(
                            facts,
                            TypeOwnerView {
                                syntax: argument,
                                module: view.module,
                                variables: view.variables.clone(),
                                cfg_conditions: view.cfg_conditions.clone(),
                            },
                            modules,
                            implementation_condition,
                            visited,
                        )?;
                        match owner.as_mut() {
                            Some(existing) if existing.definition != candidate.definition => {
                                return None;
                            }
                            Some(existing) => {
                                existing.conditions = merge_type_conditions(
                                    &existing.conditions,
                                    &candidate.conditions,
                                    implementation_condition,
                                )?;
                            }
                            None => owner = Some(candidate),
                        }
                    }
                    owner.map(|mut owner| {
                        owner.inherent_nominal = false;
                        owner
                    })
                }
                _ => None,
            }
        }
        TypeSyntaxKind::Parenthesized(target) => nominal_type_owner_inner(
            facts,
            TypeOwnerView {
                syntax: target,
                module: view.module,
                variables: view.variables,
                cfg_conditions: view.cfg_conditions,
            },
            modules,
            implementation_condition,
            visited,
        ),
        TypeSyntaxKind::Reference { target, .. } => {
            let owner = nominal_type_owner_inner(
                facts,
                TypeOwnerView {
                    syntax: target,
                    module: view.module,
                    variables: view.variables,
                    cfg_conditions: view.cfg_conditions,
                },
                modules,
                implementation_condition,
                visited,
            )?;
            Some(AliasOwnerResult {
                inherent_nominal: false,
                ..owner
            })
        }
        _ => None,
    }
}

fn bare_type_parameter(path: &PathSyntax) -> Option<&str> {
    if path.has_leading_colon() || path.segments().len() != 1 {
        return None;
    }
    let segment = path.segments().first()?;
    segment.arguments().is_empty().then_some(segment.name())
}

fn bind_type_alias_arguments<'a>(
    alias: &'a TypeAliasFact,
    path: &'a PathSyntax,
    use_site: &TypeOwnerView<'a>,
    alias_module: &'a ModuleNode,
) -> Option<BTreeMap<String, TypeOwnerView<'a>>> {
    let arguments = path.segments().last()?.arguments();
    let mut argument_index = 0;
    let mut variables = BTreeMap::new();
    for parameter in alias.parameters() {
        match parameter.kind() {
            GenericParameterKind::Lifetime => {
                if matches!(
                    arguments.get(argument_index),
                    Some(GenericArgumentSyntax::Lifetime(_))
                ) {
                    argument_index += 1;
                }
            }
            GenericParameterKind::Type => match arguments.get(argument_index) {
                Some(GenericArgumentSyntax::Type(argument)) => {
                    argument_index += 1;
                    variables.insert(
                        parameter.name().to_owned(),
                        TypeOwnerView {
                            syntax: argument,
                            module: use_site.module,
                            variables: use_site.variables.clone(),
                            cfg_conditions: use_site.cfg_conditions.clone(),
                        },
                    );
                }
                None => {
                    let default = parameter.default_type()?;
                    variables.insert(
                        parameter.name().to_owned(),
                        TypeOwnerView {
                            syntax: default,
                            module: alias_module,
                            variables: variables.clone(),
                            cfg_conditions: use_site.cfg_conditions.clone(),
                        },
                    );
                }
                _ => return None,
            },
            GenericParameterKind::Const => match arguments.get(argument_index) {
                Some(GenericArgumentSyntax::Const(_)) => argument_index += 1,
                None => {
                    parameter.default_const()?;
                }
                _ => return None,
            },
        }
    }
    (argument_index == arguments.len()).then_some(variables)
}

use std::collections::BTreeSet;

use cop_cargo::{DependencyKind, WorkspaceDependencyProvider};
use cop_syntax::{
    AstNodeId, AttributeMeta, AttributeMetaArgument, AttributeMetaKind, ItemSyntaxKind,
    MacroInvocation,
};

use super::{
    availability::MacroAvailability,
    context::{ExternalMacroIdentity, MacroLookupContext},
};
use crate::{
    cfg_eval::{CfgDecision, CfgEvaluator},
    macro_resolver::index::{IndexedMacroUseKind, IndexedUse, MacroResolverIndex},
    ConfiguredNode,
};

pub struct ExternalMacroResolver;

impl ExternalMacroResolver {
    pub(super) fn imported_candidate_is_external(
        context: MacroLookupContext<'_>,
        usage: &IndexedUse,
        scope_chain: &[AstNodeId],
        name: &str,
    ) -> bool {
        Self::identity_for_use(context, usage, scope_chain, name).is_some()
    }

    pub fn resolve_call(
        context: MacroLookupContext<'_>,
        invocation: &MacroInvocation,
        scope_chain: &[AstNodeId],
    ) -> Option<ExternalMacroIdentity> {
        let segments = invocation
            .path()
            .segments()
            .iter()
            .map(|segment| Self::normalize(segment.name()).to_owned())
            .collect::<Vec<_>>();
        let qualified = segments.len() > 1 || invocation.path().has_leading_colon();
        if qualified {
            let root = segments.first()?;
            let (dependency, dependency_uncertain) =
                Self::dependency_for_root(context, scope_chain, root, &mut BTreeSet::new())?;
            let canonical_path = Self::canonical_path(&dependency, &segments);
            let mut identity = Self::identity_for_dependency(
                context,
                &dependency,
                canonical_path,
                segments.iter().skip(1).cloned().collect(),
            );
            identity.identity_uncertain |= dependency_uncertain;
            return Some(identity);
        }
        let name = segments.first()?;
        let mut candidates = Vec::new();
        for scope in scope_chain {
            let Some(entries) = context.index.scope(*scope) else {
                continue;
            };
            for usage in MacroResolverIndex::named_macro_imports(entries, name) {
                if MacroAvailability::availability(context, usage.node_id) == CfgDecision::False {
                    continue;
                }
                if let Some(candidate) = Self::identity_for_use(context, usage, scope_chain, name) {
                    candidates.push(candidate);
                }
            }
            for usage in &entries.glob_uses {
                if MacroAvailability::availability(context, usage.node_id) == CfgDecision::False {
                    continue;
                }
                if let Some(candidate) = Self::identity_for_use(context, usage, scope_chain, name) {
                    candidates.push(candidate);
                }
            }
        }
        if let Some(candidate) = Self::macro_use_identity(context, scope_chain, name) {
            candidates.push(candidate);
        }
        Self::unique_identity(candidates)
    }

    fn identity_for_use(
        context: MacroLookupContext<'_>,
        usage: &IndexedUse,
        scope_chain: &[AstNodeId],
        invocation_name: &str,
    ) -> Option<ExternalMacroIdentity> {
        let availability = MacroAvailability::availability(context, usage.node_id);
        if availability == CfgDecision::False {
            return None;
        }
        let path = usage.path.as_deref()?;
        let (dependency, dependency_uncertain) =
            Self::dependency_for_path(context, scope_chain, path, &mut BTreeSet::new())?;
        let path = path
            .iter()
            .filter(|segment| segment.as_str() != "::")
            .map(|segment| Self::normalize(segment).to_owned())
            .collect::<Vec<_>>();
        let canonical_path = if usage.is_glob {
            Self::canonical_path(
                &dependency,
                &[path.clone(), vec![invocation_name.to_owned()]].concat(),
            )
        } else {
            Self::canonical_path(&dependency, &path)
        };
        let requested_path = if usage.is_glob {
            [
                path.iter().skip(1).cloned().collect::<Vec<_>>(),
                vec![invocation_name.to_owned()],
            ]
            .concat()
        } else {
            path.into_iter().skip(1).collect()
        };
        let mut identity =
            Self::identity_for_dependency(context, &dependency, canonical_path, requested_path);
        identity.identity_uncertain |= availability != CfgDecision::True || dependency_uncertain;
        Some(identity)
    }

    fn macro_use_identity(
        context: MacroLookupContext<'_>,
        scope_chain: &[AstNodeId],
        name: &str,
    ) -> Option<ExternalMacroIdentity> {
        if let Some(candidate) = Self::macro_use_in_scope(context, scope_chain, name) {
            return Some(candidate);
        }
        if !context.module.macro_use_context() {
            return None;
        }
        let candidates = context
            .modules
            .iter()
            .filter(|module| {
                module.context_index() == context.module.context_index()
                    && context.module.namespace().starts_with(module.namespace())
                    && module.namespace().len() <= context.module.namespace().len()
            })
            .filter_map(|module| {
                let index = context.catalog.index(module.source_instance())?;
                let module_context = MacroLookupContext {
                    output: module.parse_output(),
                    index,
                    catalog: context.catalog,
                    configured_ast: module.configured_ast(),
                    module,
                    modules: context.modules,
                    no_std: context.no_std,
                    target: context.target,
                    call_condition: None,
                };
                Self::macro_use_in_scope(
                    module_context,
                    &index.scope_chain(module.scope_id()),
                    name,
                )
            })
            .collect::<Vec<_>>();
        Self::unique_identity(candidates)
    }

    fn macro_use_in_scope(
        context: MacroLookupContext<'_>,
        scope_chain: &[AstNodeId],
        name: &str,
    ) -> Option<ExternalMacroIdentity> {
        let mut candidates = Vec::new();
        for scope in scope_chain {
            let Some(entries) = context.index.scope(*scope) else {
                continue;
            };
            for imported in entries
                .macro_use_items
                .iter()
                .filter(|item| item.kind == IndexedMacroUseKind::ExternCrate)
            {
                let availability = MacroAvailability::availability(context, imported.node_id);
                if availability == CfgDecision::False {
                    continue;
                }
                let Some(configured) = context.configured_ast.node(imported.node_id) else {
                    continue;
                };
                let macro_use_decision =
                    Self::macro_use_attribute_decision(context, configured, name);
                if macro_use_decision == CfgDecision::False {
                    continue;
                }
                let Some(node) = context.output.node(imported.node_id) else {
                    continue;
                };
                let Some(ItemSyntaxKind::ExternCrate {
                    name: Some(crate_name),
                    alias,
                }) = node.item_syntax().map(|item| item.kind())
                else {
                    continue;
                };
                let crate_root = alias.as_deref().unwrap_or(crate_name);
                if context
                    .module
                    .workspace_macro_dependencies_for_alias(crate_root)
                    .is_empty()
                {
                    continue;
                }
                let mut identity = Self::identity_for_dependency(
                    context,
                    crate_root,
                    format!("external::{crate_root}::{name}"),
                    vec![name.to_owned()],
                );
                identity.identity_uncertain |=
                    availability != CfgDecision::True || macro_use_decision != CfgDecision::True;
                candidates.push(identity);
            }
        }
        Self::unique_identity(candidates)
    }

    fn macro_use_attribute_decision(
        context: MacroLookupContext<'_>,
        configured: &ConfiguredNode,
        name: &str,
    ) -> CfgDecision {
        let evaluator = CfgEvaluator::new(context.target);
        configured
            .attributes()
            .iter()
            .filter_map(|attribute| {
                Self::macro_use_meta_decision(attribute.meta(), name, &evaluator, 0)
            })
            .fold(CfgDecision::False, CfgDecision::or)
    }

    fn macro_use_meta_decision(
        meta: &AttributeMeta,
        name: &str,
        evaluator: &CfgEvaluator<'_>,
        depth: usize,
    ) -> Option<CfgDecision> {
        if depth > 16 {
            return Some(CfgDecision::Unknown);
        }
        match meta
            .path()
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice()
        {
            ["macro_use"] => match meta.kind() {
                AttributeMetaKind::Word => Some(CfgDecision::True),
                AttributeMetaKind::List(arguments) => Some(
                    if arguments.iter().any(|argument| {
                        argument.meta().is_some_and(|candidate| {
                            candidate.name().is_some_and(|n| Self::normalize(n) == name)
                        })
                    }) {
                        CfgDecision::True
                    } else {
                        CfgDecision::False
                    },
                ),
                AttributeMetaKind::NameValue(_) => Some(CfgDecision::Unknown),
            },
            ["cfg_attr"] => {
                let AttributeMetaKind::List(arguments) = meta.kind() else {
                    return Some(CfgDecision::Unknown);
                };
                let Some(predicate) = arguments.first() else {
                    return Some(CfgDecision::Unknown);
                };
                let predicate_decision = match predicate {
                    AttributeMetaArgument::Meta(predicate) => {
                        evaluator.evaluate_condition(&predicate.normalized())
                    }
                    AttributeMetaArgument::Value(_) => CfgDecision::Unknown,
                };
                let nested_decision = arguments
                    .iter()
                    .skip(1)
                    .filter_map(AttributeMetaArgument::meta)
                    .filter_map(|nested| {
                        Self::macro_use_meta_decision(nested, name, evaluator, depth + 1)
                    })
                    .fold(CfgDecision::False, CfgDecision::or);
                Some(predicate_decision.and(nested_decision))
            }
            _ => None,
        }
    }

    fn dependency_for_path(
        context: MacroLookupContext<'_>,
        scope_chain: &[AstNodeId],
        path: &[String],
        visited: &mut BTreeSet<String>,
    ) -> Option<(String, bool)> {
        let root = path.iter().find(|segment| segment.as_str() != "::")?;
        Self::dependency_for_root(context, scope_chain, root, visited)
    }

    fn dependency_for_root(
        context: MacroLookupContext<'_>,
        scope_chain: &[AstNodeId],
        root: &str,
        visited: &mut BTreeSet<String>,
    ) -> Option<(String, bool)> {
        if !visited.insert(root.to_owned()) {
            return None;
        }
        for scope in scope_chain {
            let Some(entries) = context.index.scope(*scope) else {
                continue;
            };
            let Some(shadows) = entries.root_shadows.get(root) else {
                continue;
            };
            let mut candidates = Vec::new();
            for shadow in shadows {
                let availability = MacroAvailability::availability(context, *shadow);
                if availability == CfgDecision::False {
                    continue;
                }
                let node = context.output.node(*shadow)?;
                match node.item_syntax().map(|item| item.kind()) {
                    Some(ItemSyntaxKind::ExternCrate {
                        name: Some(crate_name),
                        alias,
                    }) if alias.as_deref().unwrap_or(crate_name) == root => {
                        let alias = alias.as_deref().unwrap_or(crate_name);
                        if context
                            .module
                            .workspace_macro_dependencies_for_alias(alias)
                            .is_empty()
                        {
                            return None;
                        }
                        candidates.push((alias.to_owned(), availability != CfgDecision::True));
                    }
                    Some(ItemSyntaxKind::Use) => {
                        let usage = entries
                            .uses
                            .get(root)?
                            .iter()
                            .find(|usage| usage.node_id == *shadow)?;
                        let mut candidate_visited = visited.clone();
                        let (dependency, dependency_uncertain) = Self::dependency_for_path(
                            context,
                            scope_chain,
                            usage.path.as_deref()?,
                            &mut candidate_visited,
                        )?;
                        candidates.push((
                            dependency,
                            availability != CfgDecision::True || dependency_uncertain,
                        ));
                    }
                    _ => return None,
                }
            }
            return Self::unique_dependency(candidates);
        }
        (!context
            .module
            .workspace_macro_dependencies_for_alias(root)
            .is_empty())
        .then(|| (root.to_owned(), false))
    }

    fn unique_dependency(candidates: Vec<(String, bool)>) -> Option<(String, bool)> {
        let (first, _) = candidates.first()?;
        candidates
            .iter()
            .all(|(candidate, _)| candidate == first)
            .then(|| {
                (
                    first.clone(),
                    candidates.iter().any(|(_, uncertain)| *uncertain),
                )
            })
    }

    fn unique_identity(candidates: Vec<ExternalMacroIdentity>) -> Option<ExternalMacroIdentity> {
        let first = candidates.first()?.clone();
        let candidates_are_equal = candidates.iter().all(|candidate| candidate == &first);
        Some(ExternalMacroIdentity {
            identity_uncertain: first.identity_uncertain || !candidates_are_equal,
            ..first
        })
    }

    fn identity_for_dependency(
        context: MacroLookupContext<'_>,
        dependency_name: &str,
        canonical_path: String,
        requested_path: Vec<String>,
    ) -> ExternalMacroIdentity {
        let candidates = context
            .module
            .workspace_macro_dependency_entries()
            .filter(|candidate| candidate.dependency.rust_name() == dependency_name)
            .collect::<Vec<_>>();
        let first = candidates.first().copied();
        let package_name = first.map_or_else(
            || dependency_name.to_owned(),
            |candidate| candidate.dependency.package_name().to_owned(),
        );
        let provider = first.map_or(WorkspaceDependencyProvider::Unknown, |candidate| {
            candidate.provider.clone()
        });
        let dependency_declaration_id = if candidates.len() == 1 {
            first.map(|candidate| candidate.dependency.declaration_id().to_owned())
        } else {
            None
        };
        let dependency_key = if candidates.len() == 1 {
            first.map(|candidate| candidate.dependency.dependency_key().to_owned())
        } else {
            None
        };
        let dependency_kind = first.map_or_else(
            || DependencyKind::Other("unknown".to_owned()),
            |candidate| candidate.dependency.kind().clone(),
        );
        let target_condition =
            first.map_or(CfgDecision::Unknown, |candidate| candidate.target_condition);
        let provider_compilation_unit_id =
            first.and_then(|candidate| candidate.provider_compilation_unit_id.clone());
        let candidates_have_one_provider = first.is_some_and(|first| {
            candidates.iter().all(|candidate| {
                candidate.provider == first.provider
                    && candidate.target_condition == CfgDecision::True
                    && candidate.provider_compilation_unit_id == first.provider_compilation_unit_id
                    && candidate.dependency.package_name() == first.dependency.package_name()
                    && candidate.dependency.source() == first.dependency.source()
                    && candidate.dependency.package_path() == first.dependency.package_path()
                    && candidate.dependency.resolved_package()
                        == first.dependency.resolved_package()
            })
        });
        let identity_uncertain = !candidates_have_one_provider
            || target_condition == CfgDecision::Unknown
            || provider == WorkspaceDependencyProvider::Unknown
            || first.is_some_and(|candidate| {
                candidate.has_compilation_plan
                    && matches!(&provider, WorkspaceDependencyProvider::Selected { .. })
                    && provider_compilation_unit_id.is_none()
            });
        ExternalMacroIdentity {
            dependency: package_name,
            dependency_alias: dependency_name.to_owned(),
            dependency_declaration_id,
            dependency_key,
            canonical_path,
            provider,
            target_condition,
            dependency_kind,
            identity_uncertain,
            requested_path,
            provider_compilation_unit_id,
        }
    }

    fn canonical_path(dependency: &str, path: &[String]) -> String {
        format!("external::{dependency}::{}", path.join("::"))
    }

    fn normalize(name: &str) -> &str {
        name.strip_prefix("r#").unwrap_or(name)
    }
}

#[cfg(test)]
mod tests {
    use cop_cargo::{DependencyKind, WorkspaceDependencyProvider};

    use crate::cfg_eval::CfgDecision;

    use super::{ExternalMacroIdentity, ExternalMacroResolver};

    #[test]
    fn keeps_different_external_import_candidates_uncertain() {
        let identity = ExternalMacroResolver::unique_identity(vec![
            external_identity("base", "base-package"),
            external_identity("relay", "relay-package"),
        ])
        .expect("external candidates");

        assert!(identity.identity_uncertain);
    }

    fn external_identity(alias: &str, package_id: &str) -> ExternalMacroIdentity {
        ExternalMacroIdentity {
            dependency: package_id.to_owned(),
            dependency_alias: alias.to_owned(),
            dependency_declaration_id: Some(format!("{alias}-declaration")),
            dependency_key: Some(alias.to_owned()),
            canonical_path: format!("external::{alias}::check"),
            provider: WorkspaceDependencyProvider::Selected {
                package_id: package_id.to_owned(),
            },
            target_condition: CfgDecision::True,
            dependency_kind: DependencyKind::Normal,
            identity_uncertain: false,
            requested_path: vec!["check".to_owned()],
            provider_compilation_unit_id: Some(format!("{package_id}-unit")),
        }
    }
}

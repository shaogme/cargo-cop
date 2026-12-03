use std::collections::BTreeSet;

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
    macro_resolver::index::{IndexedMacroUseKind, IndexedUse},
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
            let dependency =
                Self::dependency_for_root(context, scope_chain, root, &mut BTreeSet::new())?;
            let canonical_path = Self::canonical_path(&dependency, &segments);
            return Some(ExternalMacroIdentity {
                dependency,
                canonical_path,
            });
        }
        let name = segments.first()?;
        let mut candidates = Vec::new();
        for scope in scope_chain {
            let Some(entries) = context.index.scope(*scope) else {
                continue;
            };
            for usage in entries.uses.get(name).into_iter().flatten() {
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
        let path = usage.path.as_deref()?;
        let dependency =
            Self::dependency_for_path(context, scope_chain, path, &mut BTreeSet::new())?;
        let path = path
            .iter()
            .filter(|segment| segment.as_str() != "::")
            .map(|segment| Self::normalize(segment).to_owned())
            .collect::<Vec<_>>();
        let canonical_path = if usage.is_glob {
            Self::canonical_path(
                &dependency,
                &[path, vec![invocation_name.to_owned()]].concat(),
            )
        } else {
            Self::canonical_path(&dependency, &path)
        };
        Some(ExternalMacroIdentity {
            dependency,
            canonical_path,
        })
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
                if MacroAvailability::availability(context, imported.node_id) == CfgDecision::False
                {
                    continue;
                }
                let Some(configured) = context.configured_ast.node(imported.node_id) else {
                    continue;
                };
                if !configured
                    .attribute_evaluation()
                    .has_active_attribute("macro_use")
                    || !Self::macro_use_attribute_selects(context, configured, name)
                {
                    continue;
                }
                let Some(node) = context.output.node(imported.node_id) else {
                    continue;
                };
                let Some(ItemSyntaxKind::ExternCrate {
                    name: Some(crate_name),
                    ..
                }) = node.item_syntax().map(|item| item.kind())
                else {
                    continue;
                };
                let Some(dependency) = context.module.macro_dependency_package(crate_name) else {
                    continue;
                };
                candidates.push(ExternalMacroIdentity {
                    dependency: dependency.to_owned(),
                    canonical_path: format!("external::{dependency}::{name}"),
                });
            }
        }
        Self::unique_identity(candidates)
    }

    fn macro_use_attribute_selects(
        context: MacroLookupContext<'_>,
        configured: &ConfiguredNode,
        name: &str,
    ) -> bool {
        let evaluator = CfgEvaluator::new(context.target);
        configured
            .attributes()
            .iter()
            .filter_map(|attribute| {
                Self::macro_use_meta_decision(attribute.meta(), name, &evaluator, 0)
            })
            .fold(CfgDecision::False, CfgDecision::or)
            != CfgDecision::False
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
    ) -> Option<String> {
        let root = path.iter().find(|segment| segment.as_str() != "::")?;
        Self::dependency_for_root(context, scope_chain, root, visited)
    }

    fn dependency_for_root(
        context: MacroLookupContext<'_>,
        scope_chain: &[AstNodeId],
        root: &str,
        visited: &mut BTreeSet<String>,
    ) -> Option<String> {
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
                if MacroAvailability::availability(context, *shadow) == CfgDecision::False {
                    continue;
                }
                let node = context.output.node(*shadow)?;
                match node.item_syntax().map(|item| item.kind()) {
                    Some(ItemSyntaxKind::ExternCrate {
                        name: Some(crate_name),
                        alias,
                    }) if alias.as_deref().unwrap_or(crate_name) == root => {
                        let dependency = context
                            .module
                            .macro_dependency_package(crate_name)?
                            .to_owned();
                        candidates.push(dependency);
                    }
                    Some(ItemSyntaxKind::Use) => {
                        let usage = entries
                            .uses
                            .get(root)?
                            .iter()
                            .find(|usage| usage.node_id == *shadow)?;
                        let mut candidate_visited = visited.clone();
                        candidates.push(Self::dependency_for_path(
                            context,
                            scope_chain,
                            usage.path.as_deref()?,
                            &mut candidate_visited,
                        )?);
                    }
                    _ => return None,
                }
            }
            return Self::unique_dependency(candidates);
        }
        context
            .module
            .macro_dependency_package(root)
            .map(str::to_owned)
    }

    fn unique_dependency(candidates: Vec<String>) -> Option<String> {
        let first = candidates.first()?.clone();
        candidates
            .iter()
            .all(|candidate| candidate == &first)
            .then_some(first)
    }

    fn unique_identity(candidates: Vec<ExternalMacroIdentity>) -> Option<ExternalMacroIdentity> {
        let first = candidates.first()?;
        candidates
            .iter()
            .all(|candidate| {
                candidate.dependency == first.dependency
                    && candidate.canonical_path == first.canonical_path
            })
            .then(|| ExternalMacroIdentity {
                dependency: first.dependency.clone(),
                canonical_path: first.canonical_path.clone(),
            })
    }

    fn canonical_path(dependency: &str, path: &[String]) -> String {
        format!("external::{dependency}::{}", path.join("::"))
    }

    fn normalize(name: &str) -> &str {
        name.strip_prefix("r#").unwrap_or(name)
    }
}

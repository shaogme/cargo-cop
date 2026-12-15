use std::collections::BTreeSet;

use cop_cfg::CfgCondition;
use cop_syntax::{AstNodeId, ItemSyntaxKind};

use super::context::MacroLookupContext;
use crate::{
    cfg_eval::{CfgDecision, CfgEvaluator},
    module_graph::ModuleNode,
    ConfiguredAst,
};

pub(super) struct MacroAvailability;

impl MacroAvailability {
    pub(super) fn availability(context: MacroLookupContext<'_>, id: AstNodeId) -> CfgDecision {
        let Some(node) = context.configured_ast.node(id) else {
            return CfgDecision::Unknown;
        };
        let decision = node.availability_decision();
        if decision != CfgDecision::Unknown {
            return decision;
        }
        let Some((call, candidate)) = context
            .call_condition
            .and_then(|condition| CfgCondition::parse(condition).ok())
            .zip(
                node.availability_condition()
                    .and_then(|condition| CfgCondition::parse(condition).ok()),
            )
        else {
            return decision;
        };
        let evaluator = CfgEvaluator::new(context.target);
        let without_candidate = CfgCondition::all([call.clone(), candidate.clone().negate()]);
        if evaluator.evaluate_condition(&without_candidate.normalized()) == CfgDecision::False {
            return CfgDecision::True;
        }
        let with_candidate = CfgCondition::all([call, candidate]);
        if evaluator.evaluate_condition(&with_candidate.normalized()) == CfgDecision::False {
            return CfgDecision::False;
        }
        decision
    }

    pub(super) fn module_for_invocation<'a>(
        modules: &'a [&ModuleNode],
        scopes: &BTreeSet<AstNodeId>,
    ) -> &'a ModuleNode {
        modules
            .iter()
            .filter(|candidate| scopes.contains(&candidate.scope_id()))
            .max_by_key(|candidate| candidate.namespace().len())
            .copied()
            .expect("macro invocation belongs to a module scope in its source instance")
    }

    pub(super) fn has_root_shadow(
        context: MacroLookupContext<'_>,
        configured_ast: &ConfiguredAst,
        module: &ModuleNode,
        scopes: &[AstNodeId],
        root: &str,
    ) -> bool {
        scopes.iter().any(|scope| {
            context
                .index
                .scope(*scope)
                .and_then(|entries| entries.root_shadows.get(root))
                .is_some_and(|candidates| {
                    candidates.iter().any(|candidate_id| {
                        if configured_ast
                            .node(*candidate_id)
                            .is_some_and(|configured| {
                                configured.availability_decision() == CfgDecision::False
                            })
                        {
                            return false;
                        }
                        let Some(node) = context.output.node(*candidate_id) else {
                            return false;
                        };
                        match node.item_syntax().map(|item| item.kind()) {
                            Some(ItemSyntaxKind::Module { name, .. }) => name == root,
                            Some(ItemSyntaxKind::Struct(Some(name)))
                            | Some(ItemSyntaxKind::Enum(Some(name)))
                            | Some(ItemSyntaxKind::Union(Some(name)))
                            | Some(ItemSyntaxKind::Trait(Some(name)))
                            | Some(ItemSyntaxKind::TypeAlias(Some(name))) => name == root,
                            Some(ItemSyntaxKind::ExternCrate { name, alias }) => {
                                alias.as_deref().or(name.as_deref()) == Some(root)
                                    && !name.as_deref().is_some_and(|name| {
                                        name == root
                                            || module
                                                .workspace_macro_dependencies_for_alias(root)
                                                .iter()
                                                .any(|dependency| {
                                                    dependency.dependency().package_name() == name
                                                })
                                    })
                            }
                            Some(ItemSyntaxKind::Use) => true,
                            _ => false,
                        }
                    })
                })
        })
    }

    pub(super) fn has_active_glob_import(
        context: MacroLookupContext<'_>,
        scopes: &[AstNodeId],
    ) -> bool {
        scopes.iter().any(|scope| {
            context.index.scope(*scope).is_some_and(|entries| {
                entries.glob_uses.iter().any(|usage| {
                    context
                        .configured_ast
                        .node(usage.node_id)
                        .is_none_or(|configured| {
                            configured.availability_decision() != CfgDecision::False
                        })
                })
            })
        })
    }

    pub(super) fn std_is_available(context: MacroLookupContext<'_>, scopes: &[AstNodeId]) -> bool {
        !context.no_std || Self::has_explicit_crate_import(context, scopes, "std", None)
    }

    pub(super) fn alloc_is_available(
        context: MacroLookupContext<'_>,
        scopes: &[AstNodeId],
    ) -> bool {
        Self::has_explicit_crate_import(context, scopes, "alloc", None)
    }

    pub(super) fn std_root_is_available(
        context: MacroLookupContext<'_>,
        scopes: &[AstNodeId],
    ) -> bool {
        !context.no_std || Self::has_explicit_crate_import(context, scopes, "std", Some("std"))
    }

    pub(super) fn alloc_root_is_available(
        context: MacroLookupContext<'_>,
        scopes: &[AstNodeId],
    ) -> bool {
        Self::has_explicit_crate_import(context, scopes, "alloc", Some("alloc"))
    }

    fn has_explicit_crate_import(
        context: MacroLookupContext<'_>,
        scopes: &[AstNodeId],
        crate_name: &str,
        root_name: Option<&str>,
    ) -> bool {
        let inherited_import = context.modules.iter().any(|candidate| {
            candidate.context_index() == context.module.context_index()
                && context
                    .module
                    .namespace()
                    .starts_with(candidate.namespace())
                && context
                    .catalog
                    .index(candidate.source_instance())
                    .and_then(|index| index.scope(candidate.scope_id()))
                    .is_some_and(|entries| {
                        entries.crate_imports.iter().any(|import| {
                            import.crate_name == crate_name
                                && root_name.is_none_or(|root| import.root_name == root)
                                && candidate.configured_ast().node(import.node_id).is_some_and(
                                    |configured| {
                                        configured.availability_decision() == CfgDecision::True
                                    },
                                )
                        })
                    })
        });
        let local_import = scopes.iter().any(|scope| {
            context.index.scope(*scope).is_some_and(|entries| {
                entries.crate_imports.iter().any(|import| {
                    import.crate_name == crate_name
                        && root_name.is_none_or(|root| import.root_name == root)
                        && context
                            .configured_ast
                            .node(import.node_id)
                            .is_some_and(|configured| {
                                configured.availability_decision() == CfgDecision::True
                            })
                })
            })
        });
        inherited_import || local_import
    }
}

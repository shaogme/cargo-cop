mod lookup;

pub use self::lookup::ResolvedMacroInput;

use std::collections::{BTreeMap, BTreeSet};

use cop_cargo::{TargetContext, WorkspaceDependencyProvider};
use cop_syntax::{AstNodeId, MacroInvocation, SyntaxNode};

use self::lookup::{
    ExternalMacroResolver, ImportedProfile, MacroLookupContext, MacroPathResolver,
    ResolvedMacroProfile,
};
use super::index::MacroResolverCatalog;
use crate::{
    analysis::{WorkspaceMacroLookup, WorkspaceMacroLookupRequest},
    cfg_eval::CfgDecision,
    module_graph::ModuleNode,
    ConfiguredNode, WorkspaceMacroCatalog,
};

#[derive(Clone, Copy)]
struct MacroProfileContext<'a> {
    lookup: MacroLookupContext<'a>,
}

pub(super) struct MacroProfileResolver;

impl MacroProfileResolver {
    pub(super) fn profile_bindings(
        instance_modules: &[&ModuleNode],
        modules: &[ModuleNode],
        catalog: &MacroResolverCatalog,
        target: &TargetContext,
        workspace_macro_catalog: Option<&WorkspaceMacroCatalog>,
    ) -> Vec<ResolvedMacroInput> {
        let Some(first_module) = instance_modules.first() else {
            return Vec::new();
        };
        let output = first_module.parse_output();
        let Some(index) = catalog.index(first_module.source_instance()) else {
            return Vec::new();
        };
        let mut imported_profiles = BTreeMap::new();
        index
            .macro_invocations()
            .iter()
            .filter_map(|node_id| {
                let node = output.node(*node_id)?;
                let invocation = node.macro_invocation()?;
                let scope_chain = index.scope_chain(node.id());
                let scopes = scope_chain.iter().copied().collect::<BTreeSet<_>>();
                let context_module =
                    MacroPathResolver::module_for_invocation(instance_modules, &scopes);
                let configured_ast = context_module.configured_ast();
                let no_std = modules.iter().any(|candidate| {
                    candidate.context_index() == context_module.context_index()
                        && candidate.is_crate_root()
                        && candidate.is_no_std()
                });
                let lookup = MacroLookupContext {
                    output,
                    index,
                    catalog,
                    configured_ast,
                    module: context_module,
                    modules,
                    no_std,
                    target,
                    call_condition: configured_ast
                        .node(node.id())
                        .and_then(ConfiguredNode::availability_condition),
                };
                if lookup
                    .configured_ast
                    .node(node.id())
                    .is_none_or(|configured| {
                        configured.availability_decision() == CfgDecision::False
                    })
                {
                    return None;
                }
                let context = MacroProfileContext { lookup };
                MacroPathResolver::resolve_local_macro(context.lookup, invocation, &scope_chain)
                    .map(|binding| {
                        MacroPathResolver::bind_local(
                            binding,
                            invocation.start()..invocation.end(),
                            invocation
                                .path()
                                .segments()
                                .last()
                                .map_or("", |segment| segment.name()),
                        )
                    })
                    .or_else(|| {
                        Self::resolve_profile(context, node, invocation, &mut imported_profiles)
                            .map(|profile| {
                                MacroPathResolver::bind(
                                    profile,
                                    invocation.start()..invocation.end(),
                                )
                            })
                    })
                    .or_else(|| {
                        ExternalMacroResolver::resolve_call(
                            context.lookup,
                            invocation,
                            &scope_chain,
                        )
                        .map(|external| {
                            let call = invocation.start()..invocation.end();
                            if let Some(dependency) =
                                MacroPathResolver::third_party_identity_unknown_dependency(
                                    context.lookup,
                                    &external.dependency_alias,
                                    &external.requested_path,
                                )
                            {
                                return MacroPathResolver::bind_third_party_identity_unknown(
                                    dependency,
                                    external.canonical_path,
                                    call,
                                );
                            }
                            let lookup = if external.identity_uncertain {
                                WorkspaceMacroLookup::Unknown
                            } else {
                                match &external.provider {
                                    WorkspaceDependencyProvider::Selected { package_id }
                                        if external.target_condition == CfgDecision::True =>
                                    {
                                        workspace_macro_catalog.map_or(
                                            WorkspaceMacroLookup::Unknown,
                                            |workspace_catalog| {
                                                workspace_catalog.lookup(
                                                    WorkspaceMacroLookupRequest {
                                                        package_id,
                                                        requested_path: &external.requested_path,
                                                        target_triple: target.target_triple(),
                                                        host_target: target.uses_host_target(),
                                                        compilation_unit_id: external
                                                            .provider_compilation_unit_id
                                                            .as_deref(),
                                                    },
                                                )
                                            },
                                        )
                                    }
                                    WorkspaceDependencyProvider::Unselected { .. }
                                    | WorkspaceDependencyProvider::NonWorkspace => {
                                        WorkspaceMacroLookup::Absent
                                    }
                                    WorkspaceDependencyProvider::Unknown
                                    | WorkspaceDependencyProvider::Selected { .. } => {
                                        WorkspaceMacroLookup::Unknown
                                    }
                                }
                            };
                            match lookup {
                                WorkspaceMacroLookup::Resolved { binding, stable_id } => {
                                    MacroPathResolver::bind_workspace(
                                        external.canonical_path,
                                        stable_id,
                                        binding,
                                        call,
                                    )
                                }
                                WorkspaceMacroLookup::Absent => {
                                    MacroPathResolver::bind_external_unavailable(
                                        external.dependency,
                                        external.canonical_path,
                                        call,
                                    )
                                }
                                WorkspaceMacroLookup::Ambiguous | WorkspaceMacroLookup::Unknown => {
                                    MacroPathResolver::bind_external_uncertain(
                                        external.dependency,
                                        external.canonical_path,
                                        call,
                                    )
                                }
                            }
                        })
                    })
            })
            .collect()
    }

    fn resolve_profile(
        context: MacroProfileContext<'_>,
        invocation_node: &SyntaxNode,
        invocation: &MacroInvocation,
        imported_profiles: &mut BTreeMap<
            AstNodeId,
            BTreeMap<(String, Option<String>), ImportedProfile>,
        >,
    ) -> Option<ResolvedMacroProfile> {
        let MacroLookupContext {
            output: _,
            configured_ast,
            module,
            ..
        } = context.lookup;
        let path = invocation.path();
        if path.qualified_self().is_some() || path.qualified_trait().is_some() {
            return None;
        }
        if configured_ast
            .node(invocation_node.id())
            .is_none_or(|configured| configured.availability_decision() == CfgDecision::False)
        {
            return None;
        }
        let path_name = path.segments().last()?.name();
        let name = path_name.strip_prefix("r#").unwrap_or(path_name);
        let scope_chain = context.lookup.index.scope_chain(invocation_node.id());
        let scopes = scope_chain.iter().copied().collect::<BTreeSet<_>>();
        if path.segments().len() > 1 || path.has_leading_colon() {
            return MacroPathResolver::resolve_path_profile(context.lookup, path, &scope_chain);
        }
        if context
            .lookup
            .index
            .inherited_macro_definitions()
            .contains(name)
        {
            return None;
        }
        if Self::has_visible_macro_definition(context.lookup, &scopes, name, invocation.start()) {
            return None;
        }

        let import_scope = scope_chain
            .first()
            .copied()
            .unwrap_or(context.lookup.module.scope_id());
        let imported = imported_profiles
            .entry(import_scope)
            .or_default()
            .entry((
                name.to_owned(),
                context.lookup.call_condition.map(str::to_owned),
            ))
            .or_insert_with(|| {
                MacroPathResolver::imported_profile(context.lookup, &scope_chain, name)
            })
            .clone();
        match imported {
            ImportedProfile::Resolved(profile) => return Some(*profile),
            ImportedProfile::Blocked => return None,
            ImportedProfile::Absent => {}
        }
        if MacroPathResolver::has_macro_use_import(
            context.lookup.index,
            configured_ast,
            &scope_chain,
            invocation.start(),
            module.macro_use_context(),
        ) {
            return None;
        }
        let no_implicit_prelude = module.no_implicit_prelude()
            || scopes.iter().any(|scope| {
                configured_ast.node(*scope).is_some_and(|configured| {
                    configured
                        .attribute_evaluation()
                        .has_active_attribute("no_implicit_prelude")
                })
            });
        MacroPathResolver::profile_for_prelude(context.lookup, name, no_implicit_prelude)
    }

    fn has_visible_macro_definition(
        context: MacroLookupContext<'_>,
        scopes: &BTreeSet<AstNodeId>,
        name: &str,
        invocation_start: usize,
    ) -> bool {
        scopes.iter().any(|scope| {
            context
                .index
                .scope(*scope)
                .and_then(|entries| entries.definitions.get(name))
                .is_some_and(|definitions| {
                    definitions.iter().any(|(start, definition_id)| {
                        *start < invocation_start
                            && MacroPathResolver::availability(context, *definition_id)
                                != CfgDecision::False
                    })
                })
        })
    }
}

mod lookup;

pub use self::lookup::ResolvedMacroInput;

use std::collections::{BTreeMap, BTreeSet};

use cop_cargo::{TargetContext, WorkspaceDependencyProvider};
use cop_syntax::{AstNodeId, MacroInvocation, MacroProfileBinding, SyntaxNode};

use self::lookup::{
    ExternalMacroResolver, ImportedProfile, MacroLookupContext, MacroPathResolver,
    ResolvedMacroProfile,
};
use super::{
    index::{MacroResolverCatalog, MacroResolverIndex},
    ExpansionMacroRequest,
};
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

#[derive(Clone, Copy)]
struct MacroInvocationSite<'a> {
    node: &'a SyntaxNode,
    source_offset: usize,
}

struct ExpansionCallContext<'a> {
    lookup: MacroLookupContext<'a>,
    invocation: &'a MacroInvocation,
    site: MacroInvocationSite<'a>,
    scope_chain: &'a [AstNodeId],
    workspace_macro_catalog: Option<&'a WorkspaceMacroCatalog>,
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
                let scope_chain = context.lookup.index.scope_chain(node.id());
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
                        Self::resolve_profile(
                            context,
                            MacroInvocationSite {
                                node,
                                source_offset: invocation.start(),
                            },
                            invocation,
                            &scope_chain,
                            &mut imported_profiles,
                        )
                        .map(|profile| {
                            MacroPathResolver::bind(profile, invocation.start()..invocation.end())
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

    pub(super) fn resolve_expansion_call(
        request: ExpansionMacroRequest<'_>,
    ) -> Option<MacroProfileBinding> {
        let ExpansionMacroRequest {
            module,
            callsite_node_id,
            virtual_node_id,
            virtual_output,
            virtual_configured,
            invocation,
            modules,
            target,
            workspace_macro_catalog,
        } = request;
        let catalog = MacroResolverCatalog::new(modules);
        let source_output = module.parse_output();
        let callsite_node = source_output.node(callsite_node_id)?;
        let callsite = module.configured_ast().node(callsite_node_id)?;
        if callsite.availability_decision() != CfgDecision::True {
            return None;
        }
        let no_std = modules.iter().any(|candidate| {
            candidate.context_index() == module.context_index()
                && candidate.is_crate_root()
                && candidate.is_no_std()
        });
        let mut virtual_index = MacroResolverIndex::default();
        for node in virtual_output.syntax_nodes() {
            virtual_index.add_node(virtual_output, node);
        }
        let virtual_node = virtual_output.node(virtual_node_id)?;
        let virtual_configured_node = virtual_configured.node(virtual_node_id)?;
        if virtual_configured_node.availability_decision() != CfgDecision::True {
            return None;
        }
        let virtual_condition = virtual_configured_node
            .availability_condition()
            .or(callsite.availability_condition());
        let virtual_lookup = MacroLookupContext {
            output: virtual_output,
            index: &virtual_index,
            catalog: &catalog,
            configured_ast: virtual_configured,
            module,
            modules,
            no_std,
            target,
            call_condition: virtual_condition,
        };
        let virtual_scope_chain = virtual_index.scope_chain(virtual_node_id);
        if let Some(binding) = Self::resolve_expansion_call_in_context(ExpansionCallContext {
            lookup: virtual_lookup,
            invocation,
            site: MacroInvocationSite {
                node: virtual_node,
                source_offset: virtual_node.start(),
            },
            scope_chain: &virtual_scope_chain,
            workspace_macro_catalog,
        }) {
            return Some(binding);
        }

        let index = module.configured_ast().macro_resolver_index();
        let source_lookup = MacroLookupContext {
            output: source_output,
            index,
            catalog: &catalog,
            configured_ast: module.configured_ast(),
            module,
            modules,
            no_std,
            target,
            call_condition: callsite.availability_condition(),
        };
        let source_scope_chain = index.scope_chain(callsite_node_id);
        Self::resolve_expansion_call_in_context(ExpansionCallContext {
            lookup: source_lookup,
            invocation,
            site: MacroInvocationSite {
                node: callsite_node,
                source_offset: callsite_node.start(),
            },
            scope_chain: &source_scope_chain,
            workspace_macro_catalog,
        })
    }

    fn resolve_expansion_call_in_context(
        context: ExpansionCallContext<'_>,
    ) -> Option<MacroProfileBinding> {
        let ExpansionCallContext {
            lookup,
            invocation,
            site,
            scope_chain,
            workspace_macro_catalog,
        } = context;
        let MacroInvocationSite {
            node,
            source_offset,
        } = site;
        if let Some(binding) = MacroPathResolver::resolve_local_expansion_call(
            lookup,
            invocation.path(),
            scope_chain,
            source_offset,
        ) {
            let name = invocation
                .path()
                .segments()
                .last()
                .map_or("", |segment| segment.name());
            return Some(
                MacroPathResolver::bind_local(binding, invocation.start()..invocation.end(), name)
                    .binding()
                    .clone(),
            );
        }
        let context = MacroProfileContext { lookup };
        let mut imported_profiles = BTreeMap::new();
        if let Some(profile) = Self::resolve_profile(
            context,
            MacroInvocationSite {
                node,
                source_offset,
            },
            invocation,
            scope_chain,
            &mut imported_profiles,
        ) {
            return Some(
                MacroPathResolver::bind(profile, invocation.start()..invocation.end())
                    .binding()
                    .clone(),
            );
        }
        let external = ExternalMacroResolver::resolve_call(lookup, invocation, scope_chain)?;
        let call = invocation.start()..invocation.end();
        if let Some(dependency) = MacroPathResolver::third_party_identity_unknown_dependency(
            lookup,
            &external.dependency_alias,
            &external.requested_path,
        ) {
            return Some(
                MacroPathResolver::bind_third_party_identity_unknown(
                    dependency,
                    external.canonical_path,
                    call,
                )
                .binding()
                .clone(),
            );
        }
        let workspace_lookup = if external.identity_uncertain {
            WorkspaceMacroLookup::Unknown
        } else {
            match &external.provider {
                WorkspaceDependencyProvider::Selected { package_id }
                    if external.target_condition == CfgDecision::True =>
                {
                    workspace_macro_catalog.map_or(WorkspaceMacroLookup::Unknown, |catalog| {
                        catalog.lookup(WorkspaceMacroLookupRequest {
                            package_id,
                            requested_path: &external.requested_path,
                            target_triple: lookup.target.target_triple(),
                            host_target: lookup.target.uses_host_target(),
                            compilation_unit_id: external.provider_compilation_unit_id.as_deref(),
                        })
                    })
                }
                WorkspaceDependencyProvider::Unselected { .. }
                | WorkspaceDependencyProvider::NonWorkspace => WorkspaceMacroLookup::Absent,
                WorkspaceDependencyProvider::Unknown
                | WorkspaceDependencyProvider::Selected { .. } => WorkspaceMacroLookup::Unknown,
            }
        };
        match workspace_lookup {
            WorkspaceMacroLookup::Resolved { binding, stable_id } => Some(
                MacroPathResolver::bind_workspace(
                    external.canonical_path,
                    stable_id,
                    binding,
                    call,
                )
                .binding()
                .clone(),
            ),
            WorkspaceMacroLookup::Absent => Some(
                MacroPathResolver::bind_external_unavailable(
                    external.dependency,
                    external.canonical_path,
                    call,
                )
                .binding()
                .clone(),
            ),
            WorkspaceMacroLookup::Ambiguous | WorkspaceMacroLookup::Unknown => Some(
                MacroPathResolver::bind_external_uncertain(
                    external.dependency,
                    external.canonical_path,
                    call,
                )
                .binding()
                .clone(),
            ),
        }
    }

    fn resolve_profile(
        context: MacroProfileContext<'_>,
        site: MacroInvocationSite<'_>,
        invocation: &MacroInvocation,
        scope_chain: &[AstNodeId],
        imported_profiles: &mut BTreeMap<
            AstNodeId,
            BTreeMap<(String, Option<String>), ImportedProfile>,
        >,
    ) -> Option<ResolvedMacroProfile> {
        let MacroInvocationSite {
            node: invocation_node,
            source_offset: invocation_start,
        } = site;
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
        let scopes = scope_chain.iter().copied().collect::<BTreeSet<_>>();
        if path.segments().len() > 1 || path.has_leading_colon() {
            return MacroPathResolver::resolve_path_profile(context.lookup, path, scope_chain);
        }
        if context
            .lookup
            .index
            .inherited_macro_definitions()
            .contains(name)
        {
            return None;
        }
        if Self::has_visible_macro_definition(context.lookup, &scopes, name, invocation_start) {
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
                MacroPathResolver::imported_profile(context.lookup, scope_chain, name)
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
            scope_chain,
            invocation_start,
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

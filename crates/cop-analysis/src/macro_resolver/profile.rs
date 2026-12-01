mod lookup;

use std::collections::{BTreeMap, BTreeSet};

use self::lookup::{ImportedProfile, MacroLookupContext, MacroPathResolver};

use cop_syntax::{AstNodeId, MacroInvocation, MacroSyntaxBinding, MacroSyntaxProfile, SyntaxNode};

use super::index::{MacroResolverCatalog, MacroResolverIndex};
use crate::{cfg_eval::CfgDecision, module_graph::ModuleNode, ConfiguredAst};

#[derive(Clone, Copy)]
struct MacroProfileContext<'a> {
    lookup: MacroLookupContext<'a>,
    no_std: bool,
    edition: &'a str,
}

pub(super) struct MacroProfileResolver;

impl MacroProfileResolver {
    pub(super) fn profile_bindings(
        instance_modules: &[&ModuleNode],
        modules: &[ModuleNode],
        catalog: &MacroResolverCatalog,
        edition: &str,
    ) -> Vec<MacroSyntaxBinding> {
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
                let scopes = index.scope_ids(node.id());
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
                };
                let context = MacroProfileContext {
                    lookup,
                    no_std,
                    edition,
                };
                Self::resolve_profile(context, node, invocation, &mut imported_profiles).map(
                    |profile| {
                        MacroSyntaxBinding::new(invocation.start()..invocation.end(), profile)
                    },
                )
            })
            .collect()
    }

    fn resolve_profile(
        context: MacroProfileContext<'_>,
        invocation_node: &SyntaxNode,
        invocation: &MacroInvocation,
        imported_profiles: &mut BTreeMap<(AstNodeId, String), ImportedProfile>,
    ) -> Option<MacroSyntaxProfile> {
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
            .is_none_or(|configured| configured.availability_decision() != CfgDecision::True)
        {
            return None;
        }
        let name = path.segments().last()?.name();
        let scope_chain = context.lookup.index.scope_chain(invocation_node.id());
        let scopes = scope_chain.iter().copied().collect::<BTreeSet<_>>();
        if path.segments().len() > 1 || path.has_leading_colon() {
            return MacroPathResolver::resolve_path_profile(context.lookup, path, &scope_chain)
                .map(|resolved| resolved.profile());
        }
        if context
            .lookup
            .index
            .inherited_macro_definitions()
            .contains(name)
        {
            return None;
        }
        if Self::has_visible_macro_definition(
            context.lookup.index,
            configured_ast,
            &scopes,
            name,
            invocation.start(),
        ) {
            return None;
        }

        let import_scope = scope_chain
            .first()
            .copied()
            .unwrap_or(context.lookup.module.scope_id());
        let imported = imported_profiles
            .entry((import_scope, name.to_owned()))
            .or_insert_with(|| {
                MacroPathResolver::imported_profile(context.lookup, &scope_chain, name)
            })
            .clone();
        match imported {
            ImportedProfile::Resolved(profile) => return Some(profile.profile()),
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
        MacroPathResolver::profile_for_prelude(
            name,
            context.edition,
            context.no_std,
            no_implicit_prelude,
        )
    }

    pub(super) fn has_visible_macro_definition(
        index: &MacroResolverIndex,
        configured_ast: &ConfiguredAst,
        scopes: &BTreeSet<AstNodeId>,
        name: &str,
        invocation_start: usize,
    ) -> bool {
        scopes.iter().any(|scope| {
            index
                .scope(*scope)
                .and_then(|entries| entries.definitions.get(name))
                .is_some_and(|definitions| {
                    definitions.iter().any(|(start, definition_id)| {
                        *start < invocation_start
                            && configured_ast
                                .node(*definition_id)
                                .is_none_or(|configured| {
                                    configured.availability_decision() != CfgDecision::False
                                })
                    })
                })
        })
    }
}

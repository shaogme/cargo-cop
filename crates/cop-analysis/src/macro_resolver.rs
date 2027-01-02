mod index;
mod profile;

pub use self::profile::ResolvedMacroInput;

pub(crate) use self::index::{MacroResolverCatalog, MacroResolverIndex};

use std::collections::BTreeSet;

use cop_cargo::TargetContext;
use cop_syntax::{AstNodeId, MacroInvocation, MacroProfileBinding, ParseOutput};

use crate::{
    cfg_eval::CfgDecision,
    macro_resolver::{index::IndexedMacroUseKind, profile::MacroProfileResolver},
    module_graph::ModuleNode,
    ConfiguredAst, WorkspaceMacroCatalog,
};

pub(crate) struct MacroResolver;

pub(crate) struct ExpansionMacroRequest<'a> {
    pub(crate) module: &'a ModuleNode,
    pub(crate) callsite_node_id: AstNodeId,
    pub(crate) virtual_node_id: AstNodeId,
    pub(crate) virtual_output: &'a ParseOutput,
    pub(crate) virtual_configured: &'a ConfiguredAst,
    pub(crate) invocation: &'a MacroInvocation,
    pub(crate) modules: &'a [ModuleNode],
    pub(crate) target: &'a TargetContext,
    pub(crate) workspace_macro_catalog: Option<&'a WorkspaceMacroCatalog>,
}

impl MacroResolver {
    pub(crate) fn profile_bindings(
        instance_modules: &[&ModuleNode],
        modules: &[ModuleNode],
        catalog: &MacroResolverCatalog,
        target: &TargetContext,
        workspace_macro_catalog: Option<&WorkspaceMacroCatalog>,
    ) -> Vec<ResolvedMacroInput> {
        MacroProfileResolver::profile_bindings(
            instance_modules,
            modules,
            catalog,
            target,
            workspace_macro_catalog,
        )
    }

    pub(crate) fn has_macro_use_import_for_module(
        index: &MacroResolverIndex,
        configured_ast: &ConfiguredAst,
        scope_id: AstNodeId,
        child_start: usize,
    ) -> bool {
        index.scope(scope_id).is_some_and(|entries| {
            entries.macro_use_items.iter().any(|item| {
                let declaration_is_visible = match item.kind {
                    IndexedMacroUseKind::ExternCrate => true,
                    IndexedMacroUseKind::Module => item.start < child_start,
                };
                declaration_is_visible
                    && Self::macro_use_item_is_active(configured_ast, item.node_id)
            })
        })
    }

    pub(crate) fn resolve_expansion_call(
        request: ExpansionMacroRequest<'_>,
    ) -> Option<MacroProfileBinding> {
        MacroProfileResolver::resolve_expansion_call(request)
    }

    pub(crate) fn macro_definitions_before(
        index: &MacroResolverIndex,
        configured_ast: &ConfiguredAst,
        scope_id: AstNodeId,
        declaration_start: usize,
    ) -> BTreeSet<String> {
        index
            .scope(scope_id)
            .into_iter()
            .flat_map(|entries| entries.definitions.iter())
            .filter(|(_, definitions)| {
                definitions.iter().any(|(start, node_id)| {
                    *start < declaration_start
                        && configured_ast.node(*node_id).is_none_or(|configured| {
                            configured.availability_decision() != CfgDecision::False
                        })
                })
            })
            .map(|(name, _)| name.clone())
            .collect()
    }

    fn macro_use_item_is_active(configured_ast: &ConfiguredAst, node_id: AstNodeId) -> bool {
        configured_ast.node(node_id).is_some_and(|configured| {
            configured.availability_decision() != CfgDecision::False
                && configured
                    .attribute_evaluation()
                    .has_active_attribute("macro_use")
        })
    }
}

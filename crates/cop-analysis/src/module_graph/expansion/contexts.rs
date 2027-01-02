use std::sync::Arc;

use cop_syntax::{
    AstNodeId, ItemSyntaxKind, MacroMatcherBinding, MacroProfileBinding, SourceFile, SyntaxNode,
};

use super::ExpansionRecord;
use crate::{
    analysis::WorkspaceMacroCatalog, macro_resolver::ResolvedMacroInput,
    symbol_index::SymbolIndexSupport, ExpansionLexicalScopeKind, ModuleNode,
};

pub(super) struct ExpansionContextResolver;

impl ExpansionContextResolver {
    pub(super) fn nested_macro_definition_source(
        binding: &MacroProfileBinding,
        module: &ModuleNode,
        all_modules: &[ModuleNode],
        all_expansions: &[ExpansionRecord],
        workspace_macro_catalog: Option<&WorkspaceMacroCatalog>,
    ) -> Option<Arc<SourceFile>> {
        if let Some(local) = binding.local_definition() {
            let definition = local.definition();
            if let Some(expansion_id) = definition.expansion_id() {
                return all_expansions
                    .iter()
                    .find(|expansion| expansion.id() == expansion_id)
                    .map(|expansion| Arc::new(expansion.virtual_source().source().clone()));
            }
            return all_modules
                .iter()
                .find(|candidate| {
                    candidate.source_instance() == definition.source_instance()
                        && candidate.context_index() == module.context_index()
                        && candidate.target_name() == module.target_name()
                })
                .map(|candidate| Arc::new(candidate.parse_output().source().clone()));
        }
        binding
            .matcher_definition()
            .and_then(MacroMatcherBinding::provider_context)
            .and_then(|provider| {
                workspace_macro_catalog.and_then(|catalog| {
                    catalog.provider_definition_source(provider.stable_identity())
                })
            })
    }

    pub(super) fn macro_definition_source(
        resolved: &ResolvedMacroInput,
        module: &ModuleNode,
        all_modules: &[ModuleNode],
        workspace_macro_catalog: Option<&WorkspaceMacroCatalog>,
    ) -> (Option<Arc<SourceFile>>, Option<String>) {
        if let Some(local) = resolved.binding().local_definition() {
            let definition = local.definition();
            if let Some(expansion_id) = definition.expansion_id() {
                return (None, Some(expansion_id.to_owned()));
            }
            let source = all_modules
                .iter()
                .find(|candidate| {
                    candidate.source_instance() == definition.source_instance()
                        && candidate.context_index() == module.context_index()
                        && candidate.target_name() == module.target_name()
                })
                .map(|candidate| Arc::new(candidate.parse_output().source().clone()));
            return (source, None);
        }
        let source = resolved
            .binding()
            .matcher_definition()
            .and_then(MacroMatcherBinding::provider_context)
            .and_then(|provider| {
                workspace_macro_catalog.and_then(|catalog| {
                    catalog.provider_definition_source(provider.stable_identity())
                })
            });
        (source, None)
    }

    pub(super) fn lexical_scope(
        module: &ModuleNode,
        scope_id: AstNodeId,
    ) -> (ExpansionLexicalScopeKind, Option<Vec<String>>) {
        if scope_id == module.scope_id() {
            return (ExpansionLexicalScopeKind::Module, None);
        }
        let output = module.parse_output();
        let Some(owner) = output
            .node(scope_id)
            .and_then(SyntaxNode::parent)
            .and_then(|owner_id| output.node(owner_id))
            .and_then(|owner| owner.item_syntax().map(|item| (owner, item)))
        else {
            return (ExpansionLexicalScopeKind::Block, None);
        };
        match owner.1.kind() {
            ItemSyntaxKind::Trait(Some(name)) => {
                let mut namespace = module.namespace().to_vec();
                namespace.push(name.clone());
                (ExpansionLexicalScopeKind::Associated, Some(namespace))
            }
            ItemSyntaxKind::Impl => {
                let namespace = owner
                    .0
                    .impl_syntax()
                    .and_then(|implementation| implementation.self_type())
                    .and_then(SymbolIndexSupport::type_path)
                    .map(|path| resolve_associated_namespace(module.namespace(), &path));
                (ExpansionLexicalScopeKind::Associated, namespace)
            }
            ItemSyntaxKind::ExternBlock { .. } => (ExpansionLexicalScopeKind::Foreign, None),
            _ => (ExpansionLexicalScopeKind::Block, None),
        }
    }
}

fn resolve_associated_namespace(namespace: &[String], path: &[String]) -> Vec<String> {
    let mut resolved = namespace.to_vec();
    let mut segment_start = 0;
    match path.first().map(String::as_str) {
        Some("::" | "crate") => {
            resolved.clear();
            segment_start = 1;
        }
        Some("self") => segment_start = 1,
        Some("super") => {
            while path
                .get(segment_start)
                .is_some_and(|segment| segment == "super")
            {
                resolved.pop();
                segment_start += 1;
            }
        }
        _ => {}
    }
    resolved.extend(path.iter().skip(segment_start).cloned());
    resolved
}

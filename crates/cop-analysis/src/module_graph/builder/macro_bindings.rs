use std::{collections::BTreeMap, path::Path, sync::Arc};

use cop_cargo::TargetContext;
use cop_i18n::RenderError;
use cop_syntax::{
    ItemSyntaxKind, LocalMacroBinding, MacroDefinition, MacroDefinitionId, ParseOptions,
    RustEdition, RustParser, SyntaxNode, SyntaxNodeKind,
};

use super::{ModuleScope, PreviousScope};
use crate::{
    cfg_eval::CfgDecision,
    macro_resolver::{MacroResolver, MacroResolverCatalog, ResolvedMacroInput},
    module_graph::ExpansionRecord,
    ConfiguredAst, ModuleNode, WorkspaceMacroCatalog,
};

pub(super) struct MacroBindingManager;

impl MacroBindingManager {
    pub(super) fn scope(node: &ModuleNode) -> ModuleScope {
        ModuleScope {
            file_path: node.file_path().to_path_buf(),
            module_dir: node.module_dir().map(Path::to_path_buf),
            namespace: node.namespace().to_vec(),
            declared_at: node.declared_at().cloned(),
            cfg_condition: node.cfg_condition().map(str::to_owned),
            source_cfg_condition: node.source_cfg_condition().map(str::to_owned),
            is_root: node.is_crate_root(),
            is_inline: node.is_inline(),
            active: !node.is_order_only(),
            no_implicit_prelude: node.no_implicit_prelude(),
            macro_use_context: node.macro_use_context(),
            inherited_macro_definitions: node.inherited_macro_definitions().clone(),
            source_instance: node.source_instance(),
            parent_source_instance: node.parent_source_instance(),
            expansion_origin: node.expansion_origin().cloned(),
            scope_id: node.scope_id(),
            source: node.parse_output_arc(),
        }
    }

    pub(super) fn resolve(
        nodes: &[ModuleNode],
        target: &TargetContext,
        workspace_macro_catalog: Option<&WorkspaceMacroCatalog>,
    ) -> BTreeMap<usize, Vec<ResolvedMacroInput>> {
        let catalog = MacroResolverCatalog::new(nodes);
        let mut instances = BTreeMap::<usize, Vec<usize>>::new();
        for (index, module) in nodes.iter().enumerate() {
            instances
                .entry(module.source_instance())
                .or_default()
                .push(index);
        }
        instances
            .iter()
            .map(|(instance, indices)| {
                let instance_modules = indices
                    .iter()
                    .map(|index| &nodes[*index])
                    .collect::<Vec<_>>();
                let bindings = MacroResolver::profile_bindings(
                    &instance_modules,
                    nodes,
                    &catalog,
                    target,
                    workspace_macro_catalog,
                );
                (*instance, bindings)
            })
            .collect()
    }

    pub(super) fn include_generated_definitions(
        mut bindings: BTreeMap<usize, Vec<ResolvedMacroInput>>,
        nodes: &[ModuleNode],
        expansions: &BTreeMap<String, ExpansionRecord>,
        target: &TargetContext,
    ) -> BTreeMap<usize, Vec<ResolvedMacroInput>> {
        let Some(edition) = RustEdition::parse(target.edition()) else {
            return bindings;
        };
        for module in nodes.iter().filter(|module| !module.is_order_only()) {
            let module_bindings = bindings.entry(module.source_instance()).or_default();
            for node in module.parse_output().syntax_nodes() {
                let Some(invocation) = node.macro_invocation() else {
                    continue;
                };
                if !Self::node_belongs_to_scope(module, node)
                    || invocation.path().segments().len() != 1
                    || invocation.path().has_leading_colon()
                    || module_bindings.iter().any(|binding| {
                        binding.binding().call_bounds() == (invocation.start()..invocation.end())
                    })
                {
                    continue;
                }
                let Some(name) = invocation
                    .path()
                    .segments()
                    .last()
                    .map(|segment| segment.name().strip_prefix("r#").unwrap_or(segment.name()))
                else {
                    continue;
                };
                if module
                    .configured_ast()
                    .node(node.id())
                    .is_none_or(|configured| {
                        configured.availability_decision() != CfgDecision::True
                    })
                {
                    continue;
                }
                let Some((expansion, definition)) = expansions
                    .values()
                    .filter(|expansion| {
                        expansion.context_index() == module.context_index()
                            && expansion.target_name() == module.target_name()
                            && expansion.module_namespace() == module.namespace()
                            && expansion.callsite().start().path() == module.file_path()
                            && expansion.callsite().end().byte_offset() <= invocation.start()
                            && Self::generated_definition_is_visible(expansion, module, node)
                    })
                    .filter_map(|expansion| {
                        Self::generated_definition(expansion, name)
                            .map(|definition| (expansion, definition))
                    })
                    .max_by_key(|(expansion, definition)| {
                        (
                            expansion.callsite().start().byte_offset(),
                            definition.start(),
                        )
                    })
                else {
                    continue;
                };
                let definition_id = MacroDefinitionId::generated(
                    module.source_instance(),
                    expansion.id(),
                    definition.start()..definition.end(),
                );
                let local = LocalMacroBinding::new(
                    definition_id,
                    definition.state(),
                    edition,
                    definition.arms().to_vec(),
                )
                .with_definition_crate_root(module.package_name());
                module_bindings.push(ResolvedMacroInput::generated_local(
                    local,
                    invocation.start()..invocation.end(),
                    expansion.id(),
                    name,
                ));
            }
            module_bindings.sort_by_key(|binding| binding.binding().call_bounds().start);
        }
        bindings
    }

    fn node_belongs_to_scope(module: &ModuleNode, node: &SyntaxNode) -> bool {
        let mut current = node.parent();
        while let Some(id) = current {
            if id == module.scope_id() {
                return true;
            }
            current = module.parse_output().node(id).and_then(SyntaxNode::parent);
        }
        false
    }

    fn generated_definition<'a>(
        expansion: &'a ExpansionRecord,
        name: &str,
    ) -> Option<&'a MacroDefinition> {
        let output = expansion.virtual_source();
        let root_scope = output
            .syntax_nodes()
            .iter()
            .find(|node| node.kind() == SyntaxNodeKind::Crate)?
            .id();
        output
            .projected_scope_children(root_scope)
            .into_iter()
            .filter_map(|node| {
                let item = node.item_syntax()?;
                let ItemSyntaxKind::MacroDefinition(definition) = item.kind() else {
                    return None;
                };
                let configured = expansion.virtual_configured().node(node.id())?;
                (configured.availability_decision() == CfgDecision::True
                    && definition.scope() == Some(root_scope)
                    && definition
                        .name()
                        .strip_prefix("r#")
                        .unwrap_or(definition.name())
                        == name)
                    .then_some(definition)
            })
            .max_by_key(|definition| definition.start())
    }

    fn generated_definition_is_visible(
        expansion: &ExpansionRecord,
        module: &ModuleNode,
        invocation: &SyntaxNode,
    ) -> bool {
        let scope = expansion.lexical_scope();
        if scope.source_instance() != module.source_instance() {
            return false;
        }
        if expansion.lexical_scope_is_module() {
            return scope.node_id() == module.scope_id().index();
        }
        let mut current = Some(invocation.id());
        while let Some(id) = current {
            if module
                .parse_output()
                .node(id)
                .is_some_and(|node| (node.start()..node.end()) == expansion.lexical_scope_bounds())
            {
                return true;
            }
            current = module.parse_output().node(id).and_then(SyntaxNode::parent);
        }
        false
    }

    pub(super) fn apply(
        nodes: &mut [ModuleNode],
        configured: &mut BTreeMap<usize, ConfiguredAst>,
        target: &TargetContext,
        applied: &BTreeMap<usize, Vec<ResolvedMacroInput>>,
        instance_bindings: &BTreeMap<usize, Vec<ResolvedMacroInput>>,
    ) -> Result<(), RenderError> {
        let mut instances = BTreeMap::<usize, Vec<usize>>::new();
        for (index, module) in nodes.iter().enumerate() {
            instances
                .entry(module.source_instance())
                .or_default()
                .push(index);
        }
        for (instance, indices) in instances {
            let first = &nodes[indices[0]];
            let bindings = instance_bindings
                .get(&instance)
                .cloned()
                .unwrap_or_default();
            if applied.get(&instance) == Some(&bindings)
                && first.configured_ast().resolved_macros() == bindings
            {
                continue;
            }
            let source = first.parse_output().source().clone();
            let output = Arc::new(RustParser::parse(
                source,
                ParseOptions::new(target.edition()).with_macro_input_bindings(
                    bindings
                        .iter()
                        .map(|resolved| resolved.binding().clone())
                        .collect(),
                ),
            )?);
            let mut configured_ast = ConfiguredAst::project(
                &output,
                target,
                first.source_cfg_condition(),
                first.macro_use_context(),
                first.inherited_macro_definitions().clone(),
            );
            configured_ast.set_resolved_macros(bindings);
            configured.insert(first.source_instance(), configured_ast.clone());
            for index in indices {
                let previous_scope = nodes[index]
                    .parse_output()
                    .node(nodes[index].scope_id())
                    .map(|node| PreviousScope {
                        kind: node.kind(),
                        bounds: node.start()..node.end(),
                    });
                let scope_id = previous_scope
                    .and_then(|previous| {
                        output
                            .syntax_nodes()
                            .iter()
                            .find(|node| {
                                node.kind() == previous.kind
                                    && (node.start()..node.end()) == previous.bounds
                            })
                            .map(SyntaxNode::id)
                    })
                    .unwrap_or(nodes[index].scope_id());
                nodes[index].update_syntax(scope_id, output.clone(), configured_ast.clone());
            }
        }
        Ok(())
    }
}

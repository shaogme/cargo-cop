use std::{collections::BTreeMap, path::Path, sync::Arc};

use cop_cargo::TargetContext;
use cop_i18n::RenderError;
use cop_syntax::{ParseOptions, RustParser, SyntaxNode};

use super::{ModuleScope, PreviousScope};
use crate::{
    macro_resolver::{MacroResolver, MacroResolverCatalog, ResolvedMacroInput},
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

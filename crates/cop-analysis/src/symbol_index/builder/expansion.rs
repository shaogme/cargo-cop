use cop_syntax::{AstNodeId, ForeignItemSyntaxKind, ItemSyntaxKind, SyntaxNode, SyntaxNodeKind};

use super::{
    support::ExpansionSymbolInput, SymbolIndexSupport, SymbolKind, SymbolRecord, SymbolRecordData,
    SymbolVisibility,
};
use crate::{cfg_eval::CfgDecision, module_graph::ExpansionRecord, use_leaf::UseLeaf};

pub(super) struct ExpansionSymbolCollector {
    symbols: Vec<SymbolRecord>,
}

impl ExpansionSymbolCollector {
    pub(super) fn collect_scope(
        expansion: &ExpansionRecord,
        scope_id: AstNodeId,
        namespace: &[String],
    ) -> Vec<SymbolRecord> {
        let mut collector = Self {
            symbols: Vec::new(),
        };
        collector.collect_expansion_items(expansion, scope_id, namespace);
        collector.symbols
    }

    pub(super) fn collect(expansion: &ExpansionRecord) -> Vec<SymbolRecord> {
        let mut collector = Self {
            symbols: Vec::new(),
        };
        let output = &expansion.virtual_source();
        let Some(root_scope) = output
            .syntax_nodes()
            .iter()
            .find(|node| node.kind() == SyntaxNodeKind::Crate)
            .map(SyntaxNode::id)
        else {
            return Vec::new();
        };
        collector.collect_expansion_items(expansion, root_scope, expansion.module_namespace());
        collector.symbols
    }

    pub(super) fn collect_associated(expansion: &ExpansionRecord) -> Vec<SymbolRecord> {
        let mut collector = Self {
            symbols: Vec::new(),
        };
        let Some(namespace) = expansion.associated_namespace() else {
            return Vec::new();
        };
        let output = expansion.virtual_source();
        let Some(root_scope) = output
            .syntax_nodes()
            .iter()
            .find(|node| node.kind() == SyntaxNodeKind::Crate)
            .map(SyntaxNode::id)
        else {
            return Vec::new();
        };
        for item in output.projected_scope_children(root_scope) {
            let Some(configured) = expansion.virtual_configured().node(item.id()) else {
                continue;
            };
            if configured.availability_decision() != CfgDecision::True {
                continue;
            }
            let Some(item_syntax) = item.item_syntax() else {
                continue;
            };
            let Some(name) = SymbolIndexSupport::associated_item_name(item_syntax.kind()) else {
                continue;
            };
            collector.push_expansion_symbol(ExpansionSymbolInput {
                name,
                kind: SymbolKind::AssociatedItem,
                visibility: SymbolIndexSupport::visibility(item_syntax.visibility().kind()),
                context_index: expansion.context_index(),
                target_name: expansion.target_name().to_owned(),
                namespace: namespace.to_vec(),
                target_namespace: None,
                target_path: None,
                external_crate: None,
                file_path: expansion.callsite().start().path().to_path_buf(),
                cfg_condition: configured
                    .availability_condition()
                    .map(str::to_owned)
                    .or_else(|| expansion.effective_cfg().map(str::to_owned)),
                expansion_id: expansion.id().to_owned(),
                resolution_offset: expansion.callsite().start().byte_offset(),
            });
        }
        collector.symbols
    }

    fn collect_expansion_items(
        &mut self,
        expansion: &ExpansionRecord,
        scope_id: AstNodeId,
        namespace: &[String],
    ) {
        let output = &expansion.virtual_source();
        for item in output.projected_scope_children(scope_id) {
            let Some(configured) = expansion.virtual_configured().node(item.id()) else {
                continue;
            };
            if configured.availability_decision() != CfgDecision::True {
                continue;
            }
            let Some(item_syntax) = item.item_syntax() else {
                continue;
            };
            let condition = configured
                .availability_condition()
                .map(str::to_owned)
                .or_else(|| expansion.effective_cfg().map(str::to_owned));
            match item_syntax.kind() {
                ItemSyntaxKind::Module { name, inline } => {
                    let mut child_namespace = namespace.to_vec();
                    child_namespace.push(name.clone());
                    self.push_expansion_symbol(ExpansionSymbolInput {
                        name: name.clone(),
                        kind: SymbolKind::Module,
                        visibility: SymbolIndexSupport::visibility(item_syntax.visibility().kind()),
                        context_index: expansion.context_index(),
                        target_name: expansion.target_name().to_owned(),
                        namespace: namespace.to_vec(),
                        target_namespace: Some(child_namespace.clone()),
                        target_path: None,
                        external_crate: None,
                        file_path: expansion.callsite().start().path().to_path_buf(),
                        cfg_condition: condition,
                        expansion_id: expansion.id().to_owned(),
                        resolution_offset: expansion.callsite().start().byte_offset(),
                    });
                    if *inline {
                        if let Some(child_scope) = item
                            .children()
                            .iter()
                            .filter_map(|id| output.node(*id))
                            .find(|node| node.kind() == SyntaxNodeKind::Scope)
                        {
                            self.collect_expansion_items(
                                expansion,
                                child_scope.id(),
                                &child_namespace,
                            );
                        }
                    }
                }
                ItemSyntaxKind::Use => {
                    self.collect_expansion_use_symbols(expansion, item, scope_id, namespace);
                }
                ItemSyntaxKind::ExternCrate {
                    name: Some(crate_name),
                    alias,
                } => {
                    self.push_expansion_symbol(ExpansionSymbolInput {
                        name: alias.as_deref().unwrap_or(crate_name).to_owned(),
                        kind: SymbolKind::ExternalCrate,
                        visibility: SymbolIndexSupport::visibility(item_syntax.visibility().kind()),
                        context_index: expansion.context_index(),
                        target_name: expansion.target_name().to_owned(),
                        namespace: namespace.to_vec(),
                        target_namespace: None,
                        target_path: None,
                        external_crate: Some(crate_name.clone()),
                        file_path: expansion.callsite().start().path().to_path_buf(),
                        cfg_condition: condition,
                        expansion_id: expansion.id().to_owned(),
                        resolution_offset: expansion.callsite().start().byte_offset(),
                    });
                }
                ItemSyntaxKind::ExternBlock { .. } => {
                    self.collect_expansion_foreign_items(expansion, item, namespace);
                }
                ItemSyntaxKind::Impl => {
                    self.collect_expansion_impl_items(expansion, item, namespace);
                }
                kind => {
                    let Some((name, symbol_kind)) = SymbolIndexSupport::named_item(kind) else {
                        continue;
                    };
                    let target_path = if matches!(kind, ItemSyntaxKind::TypeAlias(_)) {
                        item.children()
                            .iter()
                            .filter_map(|child| output.node(*child))
                            .filter_map(SyntaxNode::type_syntax)
                            .find_map(SymbolIndexSupport::type_path)
                    } else {
                        None
                    };
                    let target_namespace =
                        SymbolIndexSupport::associated_namespace(kind, namespace, &name);
                    self.push_expansion_symbol(ExpansionSymbolInput {
                        name: name.clone(),
                        kind: symbol_kind,
                        visibility: SymbolIndexSupport::visibility(item_syntax.visibility().kind()),
                        context_index: expansion.context_index(),
                        target_name: expansion.target_name().to_owned(),
                        namespace: namespace.to_vec(),
                        target_namespace,
                        target_path,
                        external_crate: None,
                        file_path: expansion.callsite().start().path().to_path_buf(),
                        cfg_condition: condition,
                        expansion_id: expansion.id().to_owned(),
                        resolution_offset: expansion.callsite().start().byte_offset(),
                    });
                    if matches!(kind, ItemSyntaxKind::Trait(_)) {
                        let mut associated_namespace = namespace.to_vec();
                        associated_namespace.push(name);
                        self.collect_expansion_associated_items(
                            expansion,
                            item,
                            &associated_namespace,
                        );
                    }
                }
            }
        }
    }

    fn collect_expansion_foreign_items(
        &mut self,
        expansion: &ExpansionRecord,
        item: &SyntaxNode,
        namespace: &[String],
    ) {
        let mut pending = item.children().to_vec();
        while let Some(id) = pending.pop() {
            let Some(node) = expansion.virtual_source().node(id) else {
                continue;
            };
            pending.extend(node.children().iter().copied());
            let Some(foreign) = node.foreign_item_syntax() else {
                continue;
            };
            let (name, kind) = match foreign.kind() {
                ForeignItemSyntaxKind::Function {
                    name: Some(name), ..
                } => (name, SymbolKind::Function),
                ForeignItemSyntaxKind::Static {
                    name: Some(name), ..
                } => (name, SymbolKind::Static),
                _ => continue,
            };
            let condition = expansion
                .virtual_configured()
                .node(node.id())
                .and_then(|configured| configured.availability_condition())
                .map(str::to_owned)
                .or_else(|| expansion.effective_cfg().map(str::to_owned));
            self.push_expansion_symbol(ExpansionSymbolInput {
                name: name.clone(),
                kind,
                visibility: SymbolIndexSupport::visibility(foreign.visibility().kind()),
                context_index: expansion.context_index(),
                target_name: expansion.target_name().to_owned(),
                namespace: namespace.to_vec(),
                target_namespace: None,
                target_path: None,
                external_crate: None,
                file_path: expansion.callsite().start().path().to_path_buf(),
                cfg_condition: condition,
                expansion_id: expansion.id().to_owned(),
                resolution_offset: expansion.callsite().start().byte_offset(),
            });
        }
    }

    fn collect_expansion_impl_items(
        &mut self,
        expansion: &ExpansionRecord,
        item: &SyntaxNode,
        namespace: &[String],
    ) {
        let Some(owner_path) = item
            .impl_syntax()
            .and_then(|implementation| implementation.self_type())
            .and_then(SymbolIndexSupport::type_path)
        else {
            return;
        };
        let associated_namespace = impl_owner_namespace(namespace, &owner_path);
        self.collect_expansion_associated_items(expansion, item, &associated_namespace);
    }

    fn collect_expansion_associated_items(
        &mut self,
        expansion: &ExpansionRecord,
        owner: &SyntaxNode,
        namespace: &[String],
    ) {
        let Some(scope) = owner
            .children()
            .iter()
            .filter_map(|id| expansion.virtual_source().node(*id))
            .find(|node| node.kind() == SyntaxNodeKind::Scope)
        else {
            return;
        };
        for item in expansion
            .virtual_source()
            .projected_scope_children(scope.id())
        {
            let Some(configured) = expansion.virtual_configured().node(item.id()) else {
                continue;
            };
            if configured.availability_decision() != CfgDecision::True {
                continue;
            }
            let Some(item_syntax) = item.item_syntax() else {
                continue;
            };
            let Some(name) = SymbolIndexSupport::associated_item_name(item_syntax.kind()) else {
                continue;
            };
            self.push_expansion_symbol(ExpansionSymbolInput {
                name,
                kind: SymbolKind::AssociatedItem,
                visibility: SymbolIndexSupport::visibility(item_syntax.visibility().kind()),
                context_index: expansion.context_index(),
                target_name: expansion.target_name().to_owned(),
                namespace: namespace.to_vec(),
                target_namespace: None,
                target_path: None,
                external_crate: None,
                file_path: expansion.callsite().start().path().to_path_buf(),
                cfg_condition: configured
                    .availability_condition()
                    .map(str::to_owned)
                    .or_else(|| expansion.effective_cfg().map(str::to_owned)),
                expansion_id: expansion.id().to_owned(),
                resolution_offset: expansion.callsite().start().byte_offset(),
            });
        }
    }

    fn collect_expansion_use_symbols(
        &mut self,
        expansion: &ExpansionRecord,
        item: &SyntaxNode,
        scope_id: AstNodeId,
        namespace: &[String],
    ) {
        let mut pending = item.children().to_vec();
        while let Some(id) = pending.pop() {
            let Some(node) = expansion.virtual_source().node(id) else {
                continue;
            };
            pending.extend(node.children().iter().copied());
            let Some(leaf) = UseLeaf::project(expansion.virtual_source(), node) else {
                continue;
            };
            let Some(root_item) = leaf.root_item_in_scope(expansion.virtual_source(), scope_id)
            else {
                continue;
            };
            let Some((name, path)) = leaf.into_binding() else {
                continue;
            };
            let root_syntax = root_item.item_syntax();
            let cfg_condition = expansion
                .virtual_configured()
                .node(node.id())
                .and_then(|configured| configured.availability_condition())
                .map(str::to_owned)
                .or_else(|| expansion.effective_cfg().map(str::to_owned));
            self.push_expansion_symbol(ExpansionSymbolInput {
                name,
                kind: SymbolKind::UseAlias,
                visibility: root_syntax.map_or(SymbolVisibility::Private, |syntax| {
                    SymbolIndexSupport::visibility(syntax.visibility().kind())
                }),
                context_index: expansion.context_index(),
                target_name: expansion.target_name().to_owned(),
                namespace: namespace.to_vec(),
                target_namespace: None,
                target_path: Some(path),
                external_crate: None,
                file_path: expansion.callsite().start().path().to_path_buf(),
                cfg_condition,
                expansion_id: expansion.id().to_owned(),
                resolution_offset: expansion.callsite().start().byte_offset(),
            });
        }
    }

    fn push_expansion_symbol(&mut self, input: ExpansionSymbolInput) {
        let symbol = SymbolRecord::new(SymbolRecordData {
            name: input.name,
            kind: input.kind,
            visibility: input.visibility,
            context_index: input.context_index,
            target_name: input.target_name,
            namespace: input.namespace,
            target_namespace: input.target_namespace,
            target_path: input.target_path,
            external_crate: input.external_crate,
            file_path: input.file_path,
            span: None,
            cfg_condition: input.cfg_condition,
        })
        .into_resolution_overlay(input.expansion_id, input.resolution_offset);
        self.symbols.push(symbol);
    }
}

fn impl_owner_namespace(namespace: &[String], path: &[String]) -> Vec<String> {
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

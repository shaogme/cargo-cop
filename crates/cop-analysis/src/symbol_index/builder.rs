mod support;

use std::{
    collections::{BTreeMap, BTreeSet},
    mem,
};

use cop_cargo::SelectedPackage;
use cop_syntax::{AstNodeId, ForeignItemSyntaxKind, ItemSyntaxKind, SyntaxNode, SyntaxNodeKind};

use crate::{
    cfg_eval::CfgDecision,
    module_graph::{ExpansionRecord, ModuleNode},
    use_leaf::UseLeaf,
};

use self::support::{
    ExpansionSymbolInput, NodeSymbolRecord, PendingAssociatedSymbol, PreludeConfigurationBuilder,
    ProviderRootKey, SymbolIndexBuilderSupport,
};
use super::{
    definition::LexicalDefinitionData, LexicalDefinitionRecord, PathNamespace,
    ProviderExpansionRebase, ResolutionTarget, SymbolIndex, SymbolIndexSupport, SymbolKind,
    SymbolRecord, SymbolRecordData, SymbolVisibility,
};

pub(crate) struct SymbolIndexBuilder {
    index: SymbolIndex,
    module_conditions: BTreeMap<(usize, Vec<String>), Option<String>>,
    pending_associated: Vec<PendingAssociatedSymbol>,
}

impl SymbolIndexBuilder {
    pub(crate) fn build(
        package: &SelectedPackage,
        modules: &[ModuleNode],
        expansions: &[ExpansionRecord],
    ) -> SymbolIndex {
        let mut builder = Self::new(package, modules);
        for (module_index, module) in modules.iter().enumerate() {
            builder.begin_module();
            for node in module.parse_output().syntax_nodes() {
                builder.visit_node(module_index, module, node);
            }
            builder.finish_module(module);
        }
        builder.finish_with_expansions(modules, expansions)
    }

    pub(crate) fn new(package: &SelectedPackage, modules: &[ModuleNode]) -> Self {
        let mut builder = Self {
            index: SymbolIndex::default(),
            module_conditions: BTreeMap::new(),
            pending_associated: Vec::new(),
        };
        for module in modules {
            builder.module_conditions.insert(
                (module.context_index(), module.namespace().to_vec()),
                module.cfg_condition().map(str::to_owned),
            );
            if module.no_implicit_prelude() {
                builder.index.add_no_implicit_prelude_scope(
                    module.context_index(),
                    module.namespace().to_vec(),
                );
            }
        }
        PreludeConfigurationBuilder::apply(&mut builder.index, package, modules);
        builder
    }

    pub(crate) fn begin_module(&mut self) {
        self.index.local_bindings_mut().begin_module();
    }

    pub(crate) fn visit_node(
        &mut self,
        module_index: usize,
        module: &ModuleNode,
        node: &SyntaxNode,
    ) {
        self.index.local_bindings_mut().visit_node(module, node);
        if !SymbolIndexBuilderSupport::belongs_to_module_scope(module, node)
            || !SymbolIndexBuilderSupport::node_is_enabled(module, node)
        {
            return;
        }
        if node.parent() == Some(module.scope_id()) {
            self.collect_root_item(module, node);
        }
        if node.kind() == SyntaxNodeKind::ForeignItem {
            self.collect_foreign_item(module, node);
        }
        if let Some(item) = node.item_syntax() {
            self.collect_associated_item(module_index, module, node, item.kind());
        }
        if node.use_tree().is_some() {
            self.collect_use_tree(module, node);
        }
    }

    pub(crate) fn finish_module(&mut self, module: &ModuleNode) {
        self.index.local_bindings_mut().finish_module(module);
    }

    pub(crate) fn finish_with_expansions(
        mut self,
        modules: &[ModuleNode],
        expansions: &[ExpansionRecord],
    ) -> SymbolIndex {
        self.index.sort_and_assign_definition_ids();
        for pending in mem::take(&mut self.pending_associated) {
            let Some(module) = modules.get(pending.module_index) else {
                continue;
            };
            let resolution = self.index.resolve_path_at_in_namespace(
                module,
                &pending.owner_path,
                Some(pending.owner_bounds.clone()),
                PathNamespace::Type,
            );
            let owner = match resolution.target() {
                ResolutionTarget::Definition(definition) => self
                    .index
                    .resolution_definition(*definition)
                    .filter(|record| {
                        record.module_symbol().is_some()
                            && matches!(
                                record.kind(),
                                SymbolKind::Struct
                                    | SymbolKind::Enum
                                    | SymbolKind::Union
                                    | SymbolKind::Trait
                            )
                    })
                    .map(|record| record.name().to_owned()),
                _ => None,
            };
            let Some(owner) = owner else {
                continue;
            };
            let mut namespace = module.namespace().to_vec();
            namespace.push(owner);
            self.index.push_symbol(SymbolRecord::new(SymbolRecordData {
                name: pending.name,
                kind: SymbolKind::AssociatedItem,
                visibility: pending.visibility,
                context_index: pending.context_index,
                target_name: pending.target_name,
                namespace,
                target_namespace: None,
                target_path: None,
                external_crate: None,
                file_path: pending.file_path,
                span: pending.span,
                cfg_condition: pending.cfg_condition,
            }));
        }
        self.index.sort_and_assign_definition_ids();
        let mut ordered = expansions.iter().collect::<Vec<_>>();
        ordered.sort_by(|left, right| left.id.cmp(&right.id));
        let mut added_provider_roots = BTreeSet::new();
        for expansion in ordered {
            if !expansion.lexical_scope_is_module {
                self.collect_local_expansion_definitions(expansion);
                continue;
            }
            if expansion
                .provider_resolution_root
                .as_ref()
                .is_some_and(|root| {
                    added_provider_roots.insert(ProviderRootKey {
                        context_index: expansion.context_index,
                        namespace: expansion.module_namespace.clone(),
                        root: root.clone(),
                    })
                })
            {
                self.add_provider_resolution_symbols(expansion);
            }
            self.collect_expansion_scope(expansion);
        }
        self.index
    }

    fn collect_local_expansion_definitions(&mut self, expansion: &ExpansionRecord) {
        let output = &expansion.virtual_source;
        let Some(root_scope) = output
            .syntax_nodes()
            .iter()
            .find(|node| node.kind() == SyntaxNodeKind::Crate)
            .map(SyntaxNode::id)
        else {
            return;
        };
        let declaration =
            expansion.callsite.start().byte_offset()..expansion.callsite.end().byte_offset();
        for item in output.projected_scope_children(root_scope) {
            let Some(configured) = expansion.virtual_configured.node(item.id()) else {
                continue;
            };
            if configured.availability_decision() != CfgDecision::True {
                continue;
            }
            let Some(item_syntax) = item.item_syntax() else {
                continue;
            };
            let kind = item_syntax.kind();
            let Some((name, symbol_kind)) = SymbolIndexSupport::named_item(kind) else {
                continue;
            };
            if !matches!(
                symbol_kind,
                SymbolKind::Struct | SymbolKind::Enum | SymbolKind::Union | SymbolKind::Trait
            ) {
                continue;
            }
            let definition = LexicalDefinitionRecord::new(LexicalDefinitionData {
                context_index: expansion.context_index,
                module_namespace: expansion.module_namespace.clone(),
                target_name: expansion.target_name.clone(),
                file_path: expansion.callsite.start().path().to_path_buf(),
                node_id: expansion.callsite_node_id,
                name,
                kind: symbol_kind,
                declaration: declaration.clone(),
                scope: expansion.lexical_scope_bounds.clone(),
                visible_from: declaration.end,
                cfg_condition: configured
                    .availability_condition()
                    .map(str::to_owned)
                    .or_else(|| expansion.effective_cfg.clone()),
                target_path: None,
                resolution_overlay_id: Some(expansion.id.clone()),
            });
            self.index.push_resolution_lexical(definition);
        }
    }

    fn add_provider_resolution_symbols(&mut self, expansion: &ExpansionRecord) {
        let Some(resolution_root) = expansion.provider_resolution_root.as_deref() else {
            return;
        };
        let callsite_path = expansion.callsite.start().path().to_path_buf();
        let resolution_offset = expansion.callsite.start().byte_offset();
        let mut provider_namespace = expansion.module_namespace.clone();
        provider_namespace.push(resolution_root.to_owned());
        let mut target_namespace = expansion.module_namespace.clone();
        target_namespace.push(resolution_root.to_owned());
        let root = SymbolRecord::new(SymbolRecordData {
            name: resolution_root.to_owned(),
            kind: SymbolKind::Module,
            visibility: SymbolVisibility::Public,
            context_index: expansion.context_index,
            target_name: expansion.target_name.clone(),
            namespace: expansion.module_namespace.clone(),
            target_namespace: Some(target_namespace),
            target_path: None,
            external_crate: None,
            file_path: callsite_path,
            span: None,
            cfg_condition: expansion.effective_cfg.clone(),
        })
        .into_resolution_overlay(expansion.id.clone(), resolution_offset);
        self.index.push_resolution_symbol(root);
        for provider_symbol in &expansion.provider_resolution_symbols {
            let symbol = provider_symbol.rebase_provider_for_expansion(ProviderExpansionRebase {
                context_index: expansion.context_index,
                target_name: &expansion.target_name,
                provider_namespace: &provider_namespace,
                resolution_root,
                expansion_id: &expansion.id,
                resolution_offset,
            });
            self.index.push_resolution_symbol(symbol);
        }
    }

    fn collect_expansion_scope(&mut self, expansion: &ExpansionRecord) {
        let output = &expansion.virtual_source;
        let Some(root_scope) = output
            .syntax_nodes()
            .iter()
            .find(|node| node.kind() == SyntaxNodeKind::Crate)
            .map(SyntaxNode::id)
        else {
            return;
        };
        self.collect_expansion_items(expansion, root_scope, &expansion.module_namespace);
    }

    fn collect_expansion_items(
        &mut self,
        expansion: &ExpansionRecord,
        scope_id: AstNodeId,
        namespace: &[String],
    ) {
        let output = &expansion.virtual_source;
        for item in output.projected_scope_children(scope_id) {
            let Some(configured) = expansion.virtual_configured.node(item.id()) else {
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
                .or_else(|| expansion.effective_cfg.clone());
            match item_syntax.kind() {
                ItemSyntaxKind::Module { name, inline } => {
                    let mut child_namespace = namespace.to_vec();
                    child_namespace.push(name.clone());
                    self.push_expansion_symbol(ExpansionSymbolInput {
                        name: name.clone(),
                        kind: SymbolKind::Module,
                        visibility: SymbolIndexSupport::visibility(item_syntax.visibility().kind()),
                        context_index: expansion.context_index,
                        target_name: expansion.target_name.clone(),
                        namespace: namespace.to_vec(),
                        target_namespace: Some(child_namespace.clone()),
                        target_path: None,
                        external_crate: None,
                        file_path: expansion.callsite.start().path().to_path_buf(),
                        cfg_condition: condition,
                        expansion_id: expansion.id.clone(),
                        resolution_offset: expansion.callsite.start().byte_offset(),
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
                        name,
                        kind: symbol_kind,
                        visibility: SymbolIndexSupport::visibility(item_syntax.visibility().kind()),
                        context_index: expansion.context_index,
                        target_name: expansion.target_name.clone(),
                        namespace: namespace.to_vec(),
                        target_namespace,
                        target_path,
                        external_crate: None,
                        file_path: expansion.callsite.start().path().to_path_buf(),
                        cfg_condition: condition,
                        expansion_id: expansion.id.clone(),
                        resolution_offset: expansion.callsite.start().byte_offset(),
                    });
                }
            }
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
            let Some(node) = expansion.virtual_source.node(id) else {
                continue;
            };
            pending.extend(node.children().iter().copied());
            let Some(leaf) = UseLeaf::project(&expansion.virtual_source, node) else {
                continue;
            };
            let Some(root_item) = leaf.root_item_in_scope(&expansion.virtual_source, scope_id)
            else {
                continue;
            };
            let Some((name, path)) = leaf.into_binding() else {
                continue;
            };
            let root_syntax = root_item.item_syntax();
            let cfg_condition = expansion
                .virtual_configured
                .node(node.id())
                .and_then(|configured| configured.availability_condition())
                .map(str::to_owned)
                .or_else(|| expansion.effective_cfg.clone());
            self.push_expansion_symbol(ExpansionSymbolInput {
                name,
                kind: SymbolKind::UseAlias,
                visibility: root_syntax.map_or(SymbolVisibility::Private, |syntax| {
                    SymbolIndexSupport::visibility(syntax.visibility().kind())
                }),
                context_index: expansion.context_index,
                target_name: expansion.target_name.clone(),
                namespace: namespace.to_vec(),
                target_namespace: None,
                target_path: Some(path),
                external_crate: None,
                file_path: expansion.callsite.start().path().to_path_buf(),
                cfg_condition,
                expansion_id: expansion.id.clone(),
                resolution_offset: expansion.callsite.start().byte_offset(),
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
        self.index.push_resolution_symbol(symbol);
    }

    fn collect_root_item(&mut self, module: &ModuleNode, node: &SyntaxNode) {
        let Some(item) = node.item_syntax() else {
            return;
        };
        let item_cfg = SymbolIndexBuilderSupport::configured_condition(module, node);
        match item.kind() {
            ItemSyntaxKind::Module { name, .. } => {
                let mut target_namespace = module.namespace().to_vec();
                target_namespace.push(name.to_owned());
                let cfg_condition = self
                    .module_conditions
                    .get(&(module.context_index(), target_namespace.clone()))
                    .cloned()
                    .flatten()
                    .or(item_cfg);
                self.push_node_symbol(
                    module,
                    node,
                    NodeSymbolRecord {
                        name: name.to_owned(),
                        kind: SymbolKind::Module,
                        visibility: SymbolIndexSupport::visibility(item.visibility().kind()),
                        target_namespace: Some(target_namespace),
                        target_path: None,
                        external_crate: None,
                        cfg_condition,
                    },
                );
            }
            ItemSyntaxKind::ExternCrate { name, alias } => {
                if let Some(crate_name) = name {
                    let local_name = alias.as_deref().unwrap_or(crate_name);
                    self.push_node_symbol(
                        module,
                        node,
                        NodeSymbolRecord {
                            name: local_name.to_owned(),
                            kind: SymbolKind::ExternalCrate,
                            visibility: SymbolIndexSupport::visibility(item.visibility().kind()),
                            target_namespace: None,
                            target_path: None,
                            external_crate: Some(crate_name.to_owned()),
                            cfg_condition: item_cfg,
                        },
                    );
                }
            }
            ItemSyntaxKind::Use | ItemSyntaxKind::ExternBlock { .. } => {}
            kind => {
                if let Some((name, symbol_kind)) = SymbolIndexSupport::named_item(kind) {
                    let target_namespace =
                        SymbolIndexSupport::associated_namespace(kind, module.namespace(), &name);
                    let target_path = if matches!(kind, ItemSyntaxKind::TypeAlias(_)) {
                        node.children()
                            .iter()
                            .filter_map(|child| module.parse_output().node(*child))
                            .filter_map(SyntaxNode::type_syntax)
                            .find_map(SymbolIndexSupport::type_path)
                    } else {
                        None
                    };
                    self.push_node_symbol(
                        module,
                        node,
                        NodeSymbolRecord {
                            name,
                            kind: symbol_kind,
                            visibility: SymbolIndexSupport::visibility(item.visibility().kind()),
                            target_namespace,
                            target_path,
                            external_crate: None,
                            cfg_condition: item_cfg,
                        },
                    );
                }
            }
        }
    }

    fn collect_use_tree(&mut self, module: &ModuleNode, node: &SyntaxNode) {
        let Some(leaf) = UseLeaf::project(module.parse_output(), node) else {
            return;
        };
        let Some(root_item) = leaf.module_item(module) else {
            return;
        };
        let Some((name, path)) = leaf.into_binding() else {
            return;
        };
        let Some(root_data) = root_item.item_syntax() else {
            return;
        };
        let cfg_condition = module
            .configured_ast()
            .node(node.id())
            .and_then(|configured| configured.availability_condition())
            .map(str::to_owned)
            .or_else(|| SymbolIndexBuilderSupport::configured_condition(module, root_item));
        self.push_node_symbol(
            module,
            node,
            NodeSymbolRecord {
                name,
                kind: SymbolKind::UseAlias,
                visibility: SymbolIndexSupport::visibility(root_data.visibility().kind()),
                target_namespace: None,
                target_path: Some(path),
                external_crate: None,
                cfg_condition,
            },
        );
    }

    fn collect_associated_item(
        &mut self,
        module_index: usize,
        module: &ModuleNode,
        node: &SyntaxNode,
        kind: &ItemSyntaxKind,
    ) {
        let output = module.parse_output();
        let Some(scope) = node.parent().and_then(|id| output.node(id)) else {
            return;
        };
        if scope.kind() != SyntaxNodeKind::Scope {
            return;
        }
        let Some(owner) = scope.parent().and_then(|id| output.node(id)) else {
            return;
        };
        let Some(owner_item) = owner.item_syntax() else {
            return;
        };
        let Some(name) = SymbolIndexSupport::associated_item_name(kind) else {
            return;
        };
        let Some(configured) = module.configured_ast().node(node.id()) else {
            return;
        };
        if configured.availability_decision() == CfgDecision::False {
            return;
        }
        let cfg_condition = configured
            .availability_condition()
            .map(str::to_owned)
            .or_else(|| module.cfg_condition().map(str::to_owned));
        match owner_item.kind() {
            ItemSyntaxKind::Trait(Some(owner_name)) => {
                if owner.parent() != Some(module.scope_id()) {
                    return;
                }
                let mut namespace = module.namespace().to_vec();
                namespace.push(owner_name.to_owned());
                self.push_node_symbol(
                    module,
                    node,
                    NodeSymbolRecord {
                        name,
                        kind: SymbolKind::AssociatedItem,
                        visibility: SymbolIndexSupport::visibility(
                            node.item_syntax().unwrap().visibility().kind(),
                        ),
                        target_namespace: None,
                        target_path: None,
                        external_crate: None,
                        cfg_condition,
                    },
                );
                if let Some(symbol) = self.index.last_symbol_mut() {
                    symbol.namespace = namespace;
                }
            }
            ItemSyntaxKind::Impl => {
                let Some(implementation) = owner.impl_syntax() else {
                    return;
                };
                let Some(target) = implementation.self_type() else {
                    return;
                };
                let Some(owner_path) = SymbolIndexSupport::type_path(target) else {
                    return;
                };
                let visibility = node
                    .item_syntax()
                    .map(|item| SymbolIndexSupport::visibility(item.visibility().kind()))
                    .unwrap_or(SymbolVisibility::Private);
                self.pending_associated.push(PendingAssociatedSymbol {
                    module_index,
                    owner_path,
                    owner_bounds: target.bounds(),
                    name,
                    visibility,
                    context_index: module.context_index(),
                    target_name: module.target_name().to_owned(),
                    file_path: module.file_path().to_path_buf(),
                    span: module
                        .parse_output()
                        .source()
                        .span(node.start(), node.end())
                        .ok(),
                    cfg_condition,
                });
            }
            _ => {}
        }
    }

    fn collect_foreign_item(&mut self, module: &ModuleNode, node: &SyntaxNode) {
        let output = module.parse_output();
        let Some(scope) = node.parent().and_then(|id| output.node(id)) else {
            return;
        };
        let Some(owner) = scope.parent().and_then(|id| output.node(id)) else {
            return;
        };
        if owner.parent() != Some(module.scope_id())
            || !owner
                .item_syntax()
                .is_some_and(|item| matches!(item.kind(), ItemSyntaxKind::ExternBlock { .. }))
        {
            return;
        }
        let Some(data) = node.foreign_item_syntax() else {
            return;
        };
        let (name, kind) = match data.kind() {
            ForeignItemSyntaxKind::Function {
                name: Some(name), ..
            } => (name.clone(), SymbolKind::Function),
            ForeignItemSyntaxKind::Static {
                name: Some(name), ..
            } => (name.clone(), SymbolKind::Static),
            _ => return,
        };
        let cfg_condition = module
            .configured_ast()
            .node(node.id())
            .and_then(|configured| configured.availability_condition())
            .map(str::to_owned)
            .or_else(|| SymbolIndexBuilderSupport::configured_condition(module, owner));
        self.push_node_symbol(
            module,
            node,
            NodeSymbolRecord {
                name,
                kind,
                visibility: SymbolIndexSupport::visibility(data.visibility().kind()),
                target_namespace: None,
                target_path: None,
                external_crate: None,
                cfg_condition,
            },
        );
    }

    fn push_node_symbol(
        &mut self,
        module: &ModuleNode,
        node: &SyntaxNode,
        symbol: NodeSymbolRecord,
    ) {
        self.index.push_symbol(SymbolRecord::new(SymbolRecordData {
            name: symbol.name,
            kind: symbol.kind,
            visibility: symbol.visibility,
            context_index: module.context_index(),
            target_name: module.target_name().to_owned(),
            namespace: module.namespace().to_vec(),
            target_namespace: symbol.target_namespace,
            target_path: symbol.target_path,
            external_crate: symbol.external_crate,
            file_path: module.file_path().to_path_buf(),
            span: module
                .parse_output()
                .source()
                .span(node.start(), node.end())
                .ok(),
            cfg_condition: symbol.cfg_condition,
        }));
    }
}

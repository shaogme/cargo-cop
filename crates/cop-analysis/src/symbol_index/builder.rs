mod expansion;
mod support;

use std::{
    collections::{BTreeMap, BTreeSet},
    mem,
    ops::Range,
};

use cop_cargo::SelectedPackage;
use cop_syntax::{AstNodeId, ForeignItemSyntaxKind, ItemSyntaxKind, SyntaxNode, SyntaxNodeKind};

use crate::{
    cfg_eval::CfgDecision,
    module_graph::{ExpansionLexicalScopeKind, ExpansionRecord, ModuleNode},
    use_leaf::UseLeaf,
};

use self::{
    expansion::ExpansionSymbolCollector,
    support::{
        NodeSymbolRecord, PendingAssociatedSymbol, PreludeConfigurationBuilder, ProviderRootKey,
        SymbolIndexBuilderSupport,
    },
};
use super::{
    definition::LexicalDefinitionData, local_bindings::LocalBindingData, LexicalDefinitionRecord,
    PathNamespace, ProviderExpansionRebase, ResolutionTarget, SymbolIndex, SymbolIndexSupport,
    SymbolKind, SymbolRecord, SymbolRecordData, SymbolVisibility,
};

pub(crate) struct SymbolIndexBuilder {
    index: SymbolIndex,
    module_conditions: BTreeMap<(usize, Vec<String>), Option<String>>,
    pending_associated: Vec<PendingAssociatedSymbol>,
}

struct LocalExpansionScope {
    root_scope: AstNodeId,
    bounds: Range<usize>,
    visible_from: usize,
    virtual_scope: bool,
}

struct LocalExpansionDefinition {
    name: String,
    kind: SymbolKind,
    target_path: Option<Vec<String>>,
    target_namespace: Option<Vec<String>>,
    declaration: Range<usize>,
    scope: Range<usize>,
    visible_from: usize,
    virtual_scope: bool,
    cfg_condition: Option<String>,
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
        ordered.sort_by(|left, right| left.id().cmp(right.id()));
        let mut added_provider_roots = BTreeSet::new();
        for expansion in ordered {
            self.collect_nested_expansion_definitions(expansion);
            match expansion.lexical_scope_kind() {
                ExpansionLexicalScopeKind::Block => {
                    self.collect_local_expansion_definitions(expansion);
                    continue;
                }
                ExpansionLexicalScopeKind::Associated => {
                    for symbol in ExpansionSymbolCollector::collect_associated(expansion) {
                        self.index.push_resolution_symbol(symbol);
                    }
                    continue;
                }
                ExpansionLexicalScopeKind::Module | ExpansionLexicalScopeKind::Foreign => {}
            }
            if expansion.provider_resolution_root().is_some_and(|root| {
                added_provider_roots.insert(ProviderRootKey {
                    context_index: expansion.context_index(),
                    namespace: expansion.module_namespace().to_vec(),
                    root: root.to_owned(),
                })
            }) {
                self.add_provider_resolution_symbols(expansion);
            }
            for symbol in ExpansionSymbolCollector::collect(expansion) {
                self.index.push_resolution_symbol(symbol);
            }
        }
        self.index
    }

    fn collect_local_expansion_definitions(&mut self, expansion: &ExpansionRecord) {
        let output = &expansion.virtual_source();
        let Some(root_scope) = output
            .syntax_nodes()
            .iter()
            .find(|node| node.kind() == SyntaxNodeKind::Crate)
            .map(SyntaxNode::id)
        else {
            return;
        };
        let declaration =
            expansion.callsite().start().byte_offset()..expansion.callsite().end().byte_offset();
        let scope = LocalExpansionScope {
            root_scope,
            bounds: expansion.lexical_scope_bounds(),
            visible_from: declaration.start,
            virtual_scope: false,
        };
        self.collect_local_expansion_scope(expansion, root_scope, &scope);
    }

    fn collect_nested_expansion_definitions(&mut self, expansion: &ExpansionRecord) {
        let output = &expansion.virtual_source();
        for block in output
            .syntax_nodes()
            .iter()
            .filter(|node| node.kind() == SyntaxNodeKind::Block)
        {
            let scope = LocalExpansionScope {
                root_scope: block.id(),
                bounds: block.start()..block.end(),
                visible_from: block.start(),
                virtual_scope: true,
            };
            self.collect_local_expansion_scope(expansion, block.id(), &scope);
        }
    }

    fn collect_local_expansion_scope(
        &mut self,
        expansion: &ExpansionRecord,
        root_scope: AstNodeId,
        scope: &LocalExpansionScope,
    ) {
        let output = expansion.virtual_source();
        let callsite_declaration =
            expansion.callsite().start().byte_offset()..expansion.callsite().end().byte_offset();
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
            let kind = item_syntax.kind();
            let cfg_condition = configured
                .availability_condition()
                .map(str::to_owned)
                .or_else(|| expansion.effective_cfg().map(str::to_owned));
            match kind {
                ItemSyntaxKind::Use => {
                    self.collect_local_expansion_use_definitions(
                        expansion,
                        item,
                        scope,
                        cfg_condition,
                    );
                    continue;
                }
                ItemSyntaxKind::ExternCrate {
                    name: Some(crate_name),
                    alias,
                } => {
                    let name = alias.as_deref().unwrap_or(crate_name).to_owned();
                    self.push_local_expansion_definition(
                        expansion,
                        item,
                        LocalExpansionDefinition {
                            name,
                            kind: SymbolKind::ExternalCrate,
                            target_path: Some(vec![crate_name.clone()]),
                            target_namespace: None,
                            declaration: callsite_declaration.clone(),
                            scope: scope.bounds.clone(),
                            visible_from: scope.visible_from,
                            virtual_scope: scope.virtual_scope,
                            cfg_condition,
                        },
                    );
                    continue;
                }
                ItemSyntaxKind::Module { name, .. } => {
                    let Some(target_namespace) = expansion.local_module_namespace(item.id()) else {
                        continue;
                    };
                    self.push_local_expansion_definition(
                        expansion,
                        item,
                        LocalExpansionDefinition {
                            name: name.clone(),
                            kind: SymbolKind::Module,
                            target_path: None,
                            target_namespace: Some(target_namespace.clone()),
                            declaration: callsite_declaration.clone(),
                            scope: scope.bounds.clone(),
                            visible_from: scope.visible_from,
                            virtual_scope: scope.virtual_scope,
                            cfg_condition,
                        },
                    );
                    if let Some(module_scope) = item
                        .children()
                        .iter()
                        .filter_map(|id| output.node(*id))
                        .find(|node| node.kind() == SyntaxNodeKind::Scope)
                    {
                        for symbol in ExpansionSymbolCollector::collect_scope(
                            expansion,
                            module_scope.id(),
                            &target_namespace,
                        ) {
                            self.index.push_resolution_symbol(symbol);
                        }
                    }
                    continue;
                }
                _ => {}
            }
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
            self.push_local_expansion_definition(
                expansion,
                item,
                LocalExpansionDefinition {
                    name,
                    kind: symbol_kind,
                    target_path,
                    target_namespace: None,
                    declaration: callsite_declaration.clone(),
                    scope: scope.bounds.clone(),
                    visible_from: scope.visible_from,
                    virtual_scope: scope.virtual_scope,
                    cfg_condition,
                },
            );
        }
    }

    fn collect_local_expansion_use_definitions(
        &mut self,
        expansion: &ExpansionRecord,
        item: &SyntaxNode,
        scope: &LocalExpansionScope,
        condition: Option<String>,
    ) {
        let output = expansion.virtual_source();
        let callsite_declaration =
            expansion.callsite().start().byte_offset()..expansion.callsite().end().byte_offset();
        let mut pending = item.children().to_vec();
        while let Some(id) = pending.pop() {
            let Some(node) = output.node(id) else {
                continue;
            };
            pending.extend(node.children().iter().copied());
            let Some(leaf) = UseLeaf::project(output, node) else {
                continue;
            };
            if leaf.root_item_in_scope(output, scope.root_scope).is_none() {
                continue;
            }
            let Some((name, target_path)) = leaf.into_binding() else {
                continue;
            };
            let leaf_condition = expansion
                .virtual_configured()
                .node(node.id())
                .and_then(|configured| configured.availability_condition())
                .map(str::to_owned)
                .or_else(|| condition.clone());
            self.index
                .local_bindings_mut()
                .push_resolution_binding(LocalBindingData {
                    context_index: expansion.context_index(),
                    namespace: expansion.module_namespace_for_node(node.id()),
                    name: name.clone(),
                    target_path: Some(target_path.clone()),
                    scope: scope.bounds.clone(),
                    visible_from: scope.visible_from,
                    condition: leaf_condition.clone(),
                });
            self.push_local_expansion_definition(
                expansion,
                node,
                LocalExpansionDefinition {
                    name,
                    kind: SymbolKind::UseAlias,
                    target_path: Some(target_path),
                    target_namespace: None,
                    declaration: callsite_declaration.clone(),
                    scope: scope.bounds.clone(),
                    visible_from: scope.visible_from,
                    virtual_scope: scope.virtual_scope,
                    cfg_condition: leaf_condition,
                },
            );
        }
    }

    fn push_local_expansion_definition(
        &mut self,
        expansion: &ExpansionRecord,
        node: &SyntaxNode,
        definition: LocalExpansionDefinition,
    ) {
        let LocalExpansionDefinition {
            name,
            kind,
            target_path,
            target_namespace,
            declaration,
            scope,
            visible_from,
            virtual_scope,
            cfg_condition,
        } = definition;
        let definition = LexicalDefinitionRecord::new(LexicalDefinitionData {
            context_index: expansion.context_index(),
            module_namespace: expansion.module_namespace_for_node(node.id()),
            target_name: expansion.target_name().to_owned(),
            file_path: expansion.callsite().start().path().to_path_buf(),
            node_id: node.id(),
            name,
            kind,
            declaration: declaration.clone(),
            resolution_anchor: if virtual_scope {
                node.start()
            } else {
                visible_from
            },
            scope,
            visible_from,
            cfg_condition,
            target_path,
            target_namespace,
            resolution_overlay_id: Some(expansion.id().to_owned()),
            virtual_scope,
        });
        self.index.push_resolution_lexical(definition);
    }

    fn add_provider_resolution_symbols(&mut self, expansion: &ExpansionRecord) {
        let Some(resolution_root) = expansion.provider_resolution_root() else {
            return;
        };
        let callsite_path = expansion.callsite().start().path().to_path_buf();
        let resolution_offset = expansion.callsite().start().byte_offset();
        let mut provider_namespace = expansion.module_namespace().to_vec();
        provider_namespace.push(resolution_root.to_owned());
        let mut target_namespace = expansion.module_namespace().to_vec();
        target_namespace.push(resolution_root.to_owned());
        let root = SymbolRecord::new(SymbolRecordData {
            name: resolution_root.to_owned(),
            kind: SymbolKind::Module,
            visibility: SymbolVisibility::Public,
            context_index: expansion.context_index(),
            target_name: expansion.target_name().to_owned(),
            namespace: expansion.module_namespace().to_vec(),
            target_namespace: Some(target_namespace),
            target_path: None,
            external_crate: None,
            file_path: callsite_path,
            span: None,
            cfg_condition: expansion.effective_cfg().map(str::to_owned),
        })
        .into_resolution_overlay(expansion.id().to_owned(), resolution_offset);
        self.index.push_resolution_symbol(root);
        for provider_symbol in expansion.provider_resolution_symbols() {
            let symbol = provider_symbol.rebase_provider_for_expansion(ProviderExpansionRebase {
                context_index: expansion.context_index(),
                target_name: expansion.target_name(),
                provider_namespace: &provider_namespace,
                resolution_root,
                expansion_id: expansion.id(),
                resolution_offset,
            });
            self.index.push_resolution_symbol(symbol);
        }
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

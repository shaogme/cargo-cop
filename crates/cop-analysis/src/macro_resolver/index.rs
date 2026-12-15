use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use cop_syntax::{AstNodeId, ItemSyntaxKind, ParseOutput, SyntaxNode, SyntaxNodeKind};

use crate::{module_graph::ModuleNode, use_leaf::UseLeaf};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct IndexedUse {
    pub(super) node_id: AstNodeId,
    pub(super) path: Option<Vec<String>>,
    pub(super) is_glob: bool,
    pub(super) type_only: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum IndexedMacroUseKind {
    ExternCrate,
    Module,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct IndexedMacroUse {
    pub(super) node_id: AstNodeId,
    pub(super) start: usize,
    pub(super) kind: IndexedMacroUseKind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct IndexedCrateImport {
    pub(super) node_id: AstNodeId,
    pub(super) crate_name: String,
    pub(super) root_name: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct ScopeMacroIndex {
    pub(super) definitions: BTreeMap<String, Vec<(usize, AstNodeId)>>,
    pub(super) root_shadows: BTreeMap<String, Vec<AstNodeId>>,
    pub(super) uses: BTreeMap<String, Vec<IndexedUse>>,
    pub(super) glob_uses: Vec<IndexedUse>,
    pub(super) macro_use_items: Vec<IndexedMacroUse>,
    pub(super) crate_imports: Vec<IndexedCrateImport>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct MacroResolverIndex {
    node_scopes: BTreeMap<AstNodeId, Option<AstNodeId>>,
    macro_input_descendants: BTreeSet<AstNodeId>,
    scope_parents: BTreeMap<AstNodeId, Option<AstNodeId>>,
    scopes: BTreeMap<AstNodeId, ScopeMacroIndex>,
    macro_invocations: Vec<AstNodeId>,
    inherited_macro_use: bool,
    inherited_macro_definitions: BTreeSet<String>,
}

pub(crate) struct MacroResolverCatalog {
    indexes: BTreeMap<usize, Arc<MacroResolverIndex>>,
}

impl MacroResolverCatalog {
    pub(crate) fn new(modules: &[ModuleNode]) -> Self {
        let mut indexes = BTreeMap::new();
        for module in modules {
            indexes
                .entry(module.source_instance())
                .or_insert_with(|| Arc::clone(module.configured_ast().macro_resolver_index()));
        }
        Self { indexes }
    }

    pub(super) fn index(&self, source_instance: usize) -> Option<&MacroResolverIndex> {
        self.indexes.get(&source_instance).map(Arc::as_ref)
    }
}

impl MacroResolverIndex {
    pub(crate) fn set_inherited_macro_use(&mut self, inherited_macro_use: bool) {
        self.inherited_macro_use = inherited_macro_use;
    }

    pub(crate) fn set_inherited_macro_definitions(
        &mut self,
        inherited_macro_definitions: BTreeSet<String>,
    ) {
        self.inherited_macro_definitions = inherited_macro_definitions;
    }

    pub(super) fn inherited_macro_definitions(&self) -> &BTreeSet<String> {
        &self.inherited_macro_definitions
    }

    pub(crate) fn add_node(&mut self, output: &ParseOutput, node: &SyntaxNode) {
        let inside_macro_input = node.parent().is_some_and(|parent| {
            self.macro_input_descendants.contains(&parent)
                || output
                    .node(parent)
                    .is_some_and(|parent_node| parent_node.kind() == SyntaxNodeKind::MacroInput)
        });
        let is_macro_input = node.kind() == SyntaxNodeKind::MacroInput;
        if inside_macro_input || is_macro_input {
            self.macro_input_descendants.insert(node.id());
        }
        let parent_scope = node
            .parent()
            .and_then(|parent| self.node_scopes.get(&parent).copied().flatten());
        let is_scope = !inside_macro_input
            && matches!(
                node.kind(),
                SyntaxNodeKind::Scope | SyntaxNodeKind::Crate | SyntaxNodeKind::Block
            );
        let nearest_scope = if is_scope {
            Some(node.id())
        } else {
            parent_scope
        };
        self.node_scopes.insert(node.id(), nearest_scope);
        if is_scope {
            self.scope_parents.insert(node.id(), parent_scope);
            self.scopes.entry(node.id()).or_default();
        }
        if node.macro_invocation().is_some() {
            self.macro_invocations.push(node.id());
        }
        if inside_macro_input || is_macro_input {
            return;
        }
        let Some(scope) = nearest_scope else {
            return;
        };
        let entries = self.scopes.entry(scope).or_default();
        if let Some(ItemSyntaxKind::MacroDefinition(definition)) =
            node.item_syntax().map(|item| item.kind())
        {
            entries
                .definitions
                .entry(Self::identifier_name(definition.name()).to_owned())
                .or_default()
                .push((definition.start(), node.id()));
        }
        if let Some(item) = node.item_syntax() {
            match item.kind() {
                ItemSyntaxKind::Module { name, .. } => {
                    entries
                        .root_shadows
                        .entry(name.clone())
                        .or_default()
                        .push(node.id());
                    if Self::could_have_macro_use(node) {
                        entries.macro_use_items.push(IndexedMacroUse {
                            node_id: node.id(),
                            start: node.start(),
                            kind: IndexedMacroUseKind::Module,
                        });
                    }
                }
                ItemSyntaxKind::Struct(Some(name))
                | ItemSyntaxKind::Enum(Some(name))
                | ItemSyntaxKind::Union(Some(name))
                | ItemSyntaxKind::Trait(Some(name))
                | ItemSyntaxKind::TypeAlias(Some(name)) => {
                    entries
                        .root_shadows
                        .entry(name.clone())
                        .or_default()
                        .push(node.id());
                }
                ItemSyntaxKind::ExternCrate { name, alias } => {
                    let root = alias.as_deref().or(name.as_deref());
                    if let Some(root) = root {
                        entries
                            .root_shadows
                            .entry(root.to_owned())
                            .or_default()
                            .push(node.id());
                    }
                    if let Some(crate_name) = name
                        .as_deref()
                        .filter(|name| matches!(*name, "std" | "alloc"))
                    {
                        let root_name = alias.as_deref().unwrap_or(crate_name);
                        entries.crate_imports.push(IndexedCrateImport {
                            node_id: node.id(),
                            crate_name: crate_name.to_owned(),
                            root_name: root_name.to_owned(),
                        });
                    }
                    if Self::could_have_macro_use(node) {
                        entries.macro_use_items.push(IndexedMacroUse {
                            node_id: node.id(),
                            start: node.start(),
                            kind: IndexedMacroUseKind::ExternCrate,
                        });
                    }
                }
                _ => {}
            }
        }
        let Some(leaf) = UseLeaf::project(output, node) else {
            return;
        };
        if leaf.is_glob() {
            entries.glob_uses.push(IndexedUse {
                node_id: node.id(),
                path: Some(leaf.into_path()),
                is_glob: true,
                type_only: false,
            });
        } else {
            // A grouped `self` is a possible module prefix, never an unqualified macro.
            let type_only = leaf.is_self_import();
            if let Some((name, path)) = leaf.into_binding() {
                entries
                    .root_shadows
                    .entry(name.clone())
                    .or_default()
                    .push(node.id());
                entries.uses.entry(name).or_default().push(IndexedUse {
                    node_id: node.id(),
                    path: Some(path),
                    is_glob: false,
                    type_only,
                });
            }
        }
    }

    pub(super) fn named_macro_imports<'a>(
        entries: &'a ScopeMacroIndex,
        name: &str,
    ) -> impl Iterator<Item = &'a IndexedUse> {
        entries
            .uses
            .get(name)
            .into_iter()
            .flatten()
            .filter(|usage| !usage.type_only)
    }

    pub(crate) fn macro_invocations(&self) -> &[AstNodeId] {
        &self.macro_invocations
    }

    pub(super) fn scope_chain(&self, node_id: AstNodeId) -> Vec<AstNodeId> {
        let mut chain = Vec::new();
        let mut current = self.node_scopes.get(&node_id).copied().flatten();
        while let Some(scope) = current {
            chain.push(scope);
            current = self.scope_parents.get(&scope).copied().flatten();
        }
        chain
    }

    pub(super) fn scope(&self, scope_id: AstNodeId) -> Option<&ScopeMacroIndex> {
        self.scopes.get(&scope_id)
    }

    fn could_have_macro_use(node: &SyntaxNode) -> bool {
        node.attributes().iter().any(|attribute| {
            let path = attribute
                .meta()
                .path()
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>();
            path == ["macro_use"] || path == ["cfg_attr"]
        })
    }

    fn identifier_name(name: &str) -> &str {
        name.strip_prefix("r#").unwrap_or(name)
    }
}

#[cfg(test)]
mod tests {
    use cop_syntax::{ParseOptions, RustParser, SourceFile, SyntaxNodeKind};

    use super::{MacroResolverIndex, ScopeMacroIndex};

    fn imports(text: &str) -> ScopeMacroIndex {
        let output =
            RustParser::parse(SourceFile::new("src/lib.rs", text), ParseOptions::default())
                .expect("render parser diagnostics");
        assert!(output.issues().is_empty(), "{text}");
        let mut index = MacroResolverIndex::default();
        for node in output.syntax_nodes() {
            index.add_node(&output, node);
        }
        let root = output
            .syntax_nodes()
            .iter()
            .find(|node| node.kind() == SyntaxNodeKind::Crate)
            .expect("crate root");
        index.scope(root.id()).expect("root scope").clone()
    }

    #[test]
    fn grouped_and_direct_globs_index_the_same_path_but_no_named_candidates() {
        for text in [
            "use core::option::Option::*;",
            "use core::option::Option::{*};",
            "use core::{option::{Option::{{*}}}};",
        ] {
            let entries = imports(text);
            assert!(entries.uses.is_empty());
            assert!(entries.root_shadows.is_empty());
            assert_eq!(entries.glob_uses.len(), 1);
            assert_eq!(
                entries.glob_uses[0].path.as_ref().expect("path"),
                &["core", "option", "Option"]
            );
        }
    }

    #[test]
    fn self_binds_a_prefix_but_is_not_a_bare_macro_candidate() {
        let entries =
            imports("pub use crate::{empty::{}, hidden as _, r#type::{self as Alias, *, call}};");
        assert_eq!(
            entries
                .root_shadows
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["Alias", "call"]
        );
        assert_eq!(
            entries.uses["Alias"][0].path.as_ref().expect("module path"),
            &["crate", "r#type"]
        );
        assert_eq!(
            entries.glob_uses[0].path.as_ref().expect("glob path"),
            &["crate", "r#type"]
        );
        assert_eq!(
            MacroResolverIndex::named_macro_imports(&entries, "Alias").count(),
            0
        );
        assert_eq!(
            MacroResolverIndex::named_macro_imports(&entries, "call").count(),
            1
        );
    }
}

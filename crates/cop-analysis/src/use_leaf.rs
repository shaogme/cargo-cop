use std::ops::Range;

use cop_syntax::{
    AstNodeId, ItemSyntaxKind, ParseOutput, SyntaxNode, SyntaxNodeKind, UseTreeSyntaxData,
};

use crate::ModuleNode;

/// A leaf has a local source span but an effective path assembled from its ancestors.
/// Only leaves need a path: in particular, an empty group is never an import.
pub(crate) struct UseLeaf<'a> {
    node: &'a SyntaxNode,
    tree: &'a UseTreeSyntaxData,
    path: Vec<String>,
}

impl<'a> UseLeaf<'a> {
    pub(crate) fn project(output: &ParseOutput, node: &'a SyntaxNode) -> Option<Self> {
        let tree = node.use_tree().filter(|tree| tree.is_import_leaf())?;
        let mut path = Vec::new();
        let mut current = node;
        while let Some(part) = current.use_tree() {
            path.extend(part.path().iter().rev().cloned());
            if part.is_absolute() {
                break;
            }
            current = output.node(current.parent()?)?;
        }
        path.reverse();
        Some(Self { node, tree, path })
    }

    pub(crate) fn module_item<'m>(&self, module: &'m ModuleNode) -> Option<&'m SyntaxNode> {
        let output = module.parse_output();
        self.root_item_in_scope(output, module.scope_id())
    }

    pub(crate) fn root_item_in_scope<'o>(
        &self,
        output: &'o ParseOutput,
        scope_id: AstNodeId,
    ) -> Option<&'o SyntaxNode> {
        let mut current = self.node.parent();
        while let Some(id) = current {
            let ancestor = output.node(id)?;
            if ancestor.kind() == SyntaxNodeKind::UseTree {
                current = ancestor.parent();
                continue;
            }
            if ancestor
                .item_syntax()
                .is_some_and(|item| matches!(item.kind(), ItemSyntaxKind::Use))
                && ancestor.parent() == Some(scope_id)
            {
                return Some(ancestor);
            }
            return None;
        }
        None
    }

    pub(crate) fn id(&self) -> AstNodeId {
        self.node.id()
    }

    pub(crate) fn bounds(&self) -> Range<usize> {
        self.node.start()..self.node.end()
    }

    pub(crate) fn is_glob(&self) -> bool {
        self.tree.is_glob()
    }

    pub(crate) fn alias(&self) -> Option<&'a str> {
        self.tree.alias()
    }

    pub(crate) fn is_self_import(&self) -> bool {
        !self.is_glob() && self.path.last().is_some_and(|name| name == "self")
    }

    /// A `self` leaf binds its prefix; a `self` prefix on a glob remains part of its path.
    pub(crate) fn binding_name(&self) -> Option<&str> {
        if self.is_glob() || self.alias() == Some("_") {
            return None;
        }
        if let Some(alias) = self.alias() {
            return Some(alias);
        }
        let target = if self.is_self_import() {
            self.path.split_last()?.1
        } else {
            &self.path
        };
        target
            .last()
            .map(String::as_str)
            .filter(|name| *name != "::")
    }

    pub(crate) fn into_path(self) -> Vec<String> {
        self.path
    }

    pub(crate) fn into_binding(mut self) -> Option<(String, Vec<String>)> {
        let name = self.binding_name()?.to_owned();
        if self.is_self_import() {
            self.path.pop();
        }
        Some((name, self.path))
    }
}

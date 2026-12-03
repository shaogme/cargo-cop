use cop_syntax::{ItemSyntaxKind, ParseOutput, SyntaxNode, VisibilityKind};

use crate::{cfg_eval::CfgDecision, module_graph::ModuleNode};

use super::context::MacroLookupContext;

pub(super) struct MacroVisibility;

impl MacroVisibility {
    pub(super) fn module_path_is_accessible(
        context: MacroLookupContext<'_>,
        namespace: &[String],
    ) -> bool {
        for depth in 1..=namespace.len() {
            let prefix = &namespace[..depth];
            let Some(module) = context.modules.iter().find(|candidate| {
                candidate.context_index() == context.module.context_index()
                    && candidate.namespace() == prefix
            }) else {
                return false;
            };
            let Some(declaration_span) = module.declared_at() else {
                return false;
            };
            let Some(parent) = context.modules.iter().find(|candidate| {
                candidate.context_index() == module.context_index()
                    && candidate.namespace() == module.parent_namespace()
                    && candidate.parse_output().source().path() == declaration_span.path()
            }) else {
                return false;
            };
            let declaration_range = declaration_span.byte_range();
            let Some(declaration) = parent.parse_output().syntax_nodes().iter().find(|node| {
                (node.start()..node.end()) == declaration_range
                    && matches!(
                        node.item_syntax().map(|item| item.kind()),
                        Some(ItemSyntaxKind::Module { .. })
                    )
            }) else {
                return false;
            };
            let Some(configured) = parent.configured_ast().node(declaration.id()) else {
                return false;
            };
            if configured.availability_decision() != CfgDecision::True {
                return false;
            }
            let Some(item) = declaration.item_syntax() else {
                return false;
            };
            let Some(visibility_scope) =
                Self::visibility_scope(item.visibility().kind(), parent.namespace())
            else {
                return false;
            };
            if !context.module.namespace().starts_with(&visibility_scope) {
                return false;
            }
        }
        true
    }

    pub(super) fn is_reexport_accessible(
        caller: MacroLookupContext<'_>,
        declaring_module: &ModuleNode,
        output: &ParseOutput,
        node: &SyntaxNode,
    ) -> bool {
        let mut current = node.parent();
        while let Some(id) = current {
            let Some(parent) = output.node(id) else {
                return false;
            };
            if let Some(item) = parent.item_syntax() {
                if !matches!(item.kind(), ItemSyntaxKind::Use) {
                    return false;
                }
                let Some(visibility_scope) =
                    Self::visibility_scope(item.visibility().kind(), declaring_module.namespace())
                else {
                    return false;
                };
                return caller.module.namespace().starts_with(&visibility_scope);
            }
            current = parent.parent();
        }
        false
    }

    fn visibility_scope(
        visibility: &VisibilityKind,
        parent_namespace: &[String],
    ) -> Option<Vec<String>> {
        match visibility {
            VisibilityKind::Public => Some(Vec::new()),
            VisibilityKind::Private | VisibilityKind::RestrictedSelf => {
                Some(parent_namespace.to_vec())
            }
            VisibilityKind::Restricted(path) if path == "(crate)" => Some(Vec::new()),
            VisibilityKind::RestrictedSuper => {
                let mut scope = parent_namespace.to_vec();
                scope.pop()?;
                Some(scope)
            }
            VisibilityKind::RestrictedIn(path) => {
                let path = path.strip_prefix("(in ")?.strip_suffix(')')?;
                Self::restricted_visibility_scope(path, parent_namespace)
            }
            VisibilityKind::Restricted(_) => None,
        }
    }

    fn restricted_visibility_scope(path: &str, parent_namespace: &[String]) -> Option<Vec<String>> {
        let segments = path.split("::").collect::<Vec<_>>();
        let first = *segments.first()?;
        let (mut scope, tail) = match first {
            "crate" => (Vec::new(), 1),
            "self" => (parent_namespace.to_vec(), 1),
            "super" => {
                let mut scope = parent_namespace.to_vec();
                let mut index = 0;
                while segments.get(index) == Some(&"super") {
                    scope.pop()?;
                    index += 1;
                }
                (scope, index)
            }
            _ => return None,
        };
        scope.extend(segments.into_iter().skip(tail).map(str::to_owned));
        Some(scope)
    }
}

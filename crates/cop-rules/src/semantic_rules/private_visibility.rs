use cop_analysis::{AnalysisSnapshot, ItemKindFact, ModuleNode, SymbolVisibility};
use cop_i18n::{t, RenderError};
use cop_model::{Diagnostic, RuleId};
use cop_syntax::{
    ForeignItemSyntaxKind, ItemSyntaxKind, SyntaxNode, SyntaxNodeKind, VisibilityKind,
};

use crate::support::{RuleDiagnosticAdapter, RuleReport};

pub(super) struct PrivateVisibilityRules;

impl PrivateVisibilityRules {
    pub(super) fn private_constants(
        module: &ModuleNode,
        snapshot: &AnalysisSnapshot,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
    ) -> Result<(), RenderError> {
        if let Some(syntax) = snapshot.facts().syntax_for_module(module) {
            for item in syntax.scopes().iter().flat_map(|scope| scope.items()) {
                let bounds = item.bounds();
                if item.kind() != &ItemKindFact::Constant
                    || !item.is_enabled()
                    || matches!(item.visibility(), SymbolVisibility::Private)
                    || !module.configured_ast().is_supported_range(
                        module.parse_output(),
                        bounds.start,
                        bounds.end,
                    )
                {
                    continue;
                }
                adapter.push(
                    module,
                    diagnostics,
                    RuleReport::new(
                        RuleId::PrivateConstants,
                        t!("rule.private_constant")?,
                        Some(bounds),
                    ),
                );
            }
        }
        for node in module
            .parse_output()
            .syntax_nodes()
            .iter()
            .filter(|node| node.kind() == SyntaxNodeKind::LocalItem)
        {
            let Some(item) = node.item_syntax() else {
                continue;
            };
            if !matches!(item.kind(), ItemSyntaxKind::Constant(_))
                || matches!(item.visibility().kind(), VisibilityKind::Private)
                || !node_belongs_to_module_scope(module, node)
                || !module
                    .configured_ast()
                    .is_enabled_range(node.start(), node.end())
                || !module.configured_ast().is_supported_range(
                    module.parse_output(),
                    node.start(),
                    node.end(),
                )
            {
                continue;
            }
            adapter.push(
                module,
                diagnostics,
                RuleReport::new(
                    RuleId::PrivateConstants,
                    t!("rule.private_constant")?,
                    Some(node.start()..node.end()),
                ),
            );
        }
        Ok(())
    }

    pub(super) fn private_statics(
        module: &ModuleNode,
        snapshot: &AnalysisSnapshot,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
    ) -> Result<(), RenderError> {
        if let Some(syntax) = snapshot.facts().syntax_for_module(module) {
            for item in syntax.scopes().iter().flat_map(|scope| scope.items()) {
                let bounds = item.bounds();
                if item.kind() != &ItemKindFact::Static
                    || !item.is_enabled()
                    || matches!(item.visibility(), SymbolVisibility::Private)
                    || !module.configured_ast().is_supported_range(
                        module.parse_output(),
                        bounds.start,
                        bounds.end,
                    )
                {
                    continue;
                }
                adapter.push(
                    module,
                    diagnostics,
                    RuleReport::new(
                        RuleId::PrivateStatics,
                        t!("rule.private_static")?,
                        Some(bounds),
                    ),
                );
            }
        }
        for node in module.parse_output().syntax_nodes().iter().filter(|node| {
            matches!(
                node.kind(),
                SyntaxNodeKind::LocalItem | SyntaxNodeKind::ForeignItem
            )
        }) {
            let (is_static, visibility) = if node.kind() == SyntaxNodeKind::LocalItem {
                let Some(item) = node.item_syntax() else {
                    continue;
                };
                (
                    matches!(item.kind(), ItemSyntaxKind::Static(_)),
                    item.visibility().kind(),
                )
            } else {
                let Some(item) = node.foreign_item_syntax() else {
                    continue;
                };
                (
                    matches!(item.kind(), ForeignItemSyntaxKind::Static { .. }),
                    item.visibility().kind(),
                )
            };
            if !is_static
                || matches!(visibility, VisibilityKind::Private)
                || !node_belongs_to_module_scope(module, node)
                || !module
                    .configured_ast()
                    .is_enabled_range(node.start(), node.end())
                || !module.configured_ast().is_supported_range(
                    module.parse_output(),
                    node.start(),
                    node.end(),
                )
            {
                continue;
            }
            adapter.push(
                module,
                diagnostics,
                RuleReport::new(
                    RuleId::PrivateStatics,
                    t!("rule.private_static")?,
                    Some(node.start()..node.end()),
                ),
            );
        }
        Ok(())
    }
}

fn node_belongs_to_module_scope(module: &ModuleNode, node: &SyntaxNode) -> bool {
    let output = module.parse_output();
    let scope = module.scope_range();
    let mut current = node.parent();
    while let Some(id) = current {
        let Some(ancestor) = output.node(id) else {
            return false;
        };
        if matches!(
            ancestor.kind(),
            SyntaxNodeKind::MacroInput
                | SyntaxNodeKind::MacroCapture
                | SyntaxNodeKind::MacroLiteral
        ) || id != node.id() && ancestor.kind() == SyntaxNodeKind::MacroDefinition
        {
            return false;
        }
        if ancestor
            .item_syntax()
            .is_some_and(|item| matches!(item.kind(), ItemSyntaxKind::Module { .. }))
        {
            return ancestor
                .children()
                .iter()
                .filter_map(|child| output.node(*child))
                .any(|child| child.start() == scope.start && child.end() == scope.end);
        }
        current = ancestor.parent();
    }
    scope.start <= node.start() && node.end() <= scope.end
}

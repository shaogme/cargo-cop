use crate::{
    AstNodeId, CoverageStatus, ItemSyntaxKind, ParseIssueCode, ParseOutput, SyntaxNode,
    SyntaxNodeKind,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ItemExpansionCoverage {
    Complete,
    Invalid,
    Unsupported,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ItemExpansion {
    output: ParseOutput,
    items: Vec<AstNodeId>,
    coverage: ItemExpansionCoverage,
}

impl ItemExpansion {
    pub(crate) fn new(output: ParseOutput) -> Self {
        let items = output
            .syntax_nodes()
            .iter()
            .filter(|node| {
                node.parent().is_some_and(|parent| {
                    output
                        .node(parent)
                        .is_some_and(|parent| parent.kind() == SyntaxNodeKind::Crate)
                })
            })
            .filter(|node| node.item_syntax().is_some())
            .map(SyntaxNode::id)
            .collect::<Vec<_>>();
        let coverage = Self::classify_coverage(&output);
        Self {
            output,
            items,
            coverage,
        }
    }

    fn classify_coverage(output: &ParseOutput) -> ItemExpansionCoverage {
        if output
            .issues()
            .iter()
            .any(|issue| matches!(issue.code(), ParseIssueCode::UnsupportedSyntax(_)))
        {
            return ItemExpansionCoverage::Unsupported;
        }
        if !output.issues().is_empty() {
            return ItemExpansionCoverage::Invalid;
        }
        if output.coverage() == CoverageStatus::Incomplete
            || output.syntax_nodes().iter().any(|node| {
                node.coverage() == CoverageStatus::Incomplete
                    || matches!(
                        node.item_syntax().map(|item| item.kind()),
                        Some(ItemSyntaxKind::Other)
                    )
                    || (node.kind() == SyntaxNodeKind::Opaque
                        && !Self::is_expected_macro_opaque(output, node))
            })
        {
            return ItemExpansionCoverage::Unsupported;
        }
        ItemExpansionCoverage::Complete
    }

    fn is_expected_macro_opaque(output: &ParseOutput, node: &SyntaxNode) -> bool {
        let mut parent = node.parent();
        while let Some(id) = parent {
            let Some(ancestor) = output.node(id) else {
                return false;
            };
            if matches!(
                ancestor.kind(),
                SyntaxNodeKind::Macro | SyntaxNodeKind::MacroDefinition
            ) {
                return true;
            }
            if ancestor.item_syntax().is_some() {
                return false;
            }
            parent = ancestor.parent();
        }
        false
    }

    pub fn output(&self) -> &ParseOutput {
        &self.output
    }

    pub fn into_output(self) -> ParseOutput {
        self.output
    }

    pub fn items(&self) -> &[AstNodeId] {
        &self.items
    }

    pub fn item_count(&self) -> usize {
        self.output
            .syntax_nodes()
            .iter()
            .filter(|node| node.item_syntax().is_some())
            .count()
    }

    pub fn coverage(&self) -> ItemExpansionCoverage {
        self.coverage
    }

    pub fn is_complete(&self) -> bool {
        self.coverage == ItemExpansionCoverage::Complete
    }
}

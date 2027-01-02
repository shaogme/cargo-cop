use std::{ops::Range, sync::Arc};

use cop_syntax::{
    AstNodeId, ItemSyntaxKind, LocalMacroBinding, MacroDefinition, MacroDefinitionId,
    MacroMatcherBinding, MacroProfileBinding, ParseOutput, RustEdition, SourceFile, SyntaxNode,
    SyntaxNodeKind,
};

use super::{super::MacroExpansionCollector, NestedMacroResolver};
use crate::{CfgDecision, ConfiguredAst};

pub(super) struct GeneratedMacroProgram {
    pub(super) call_bounds: Range<usize>,
    pub(super) replacement_bounds: Range<usize>,
    pub(super) binding: MacroMatcherBinding,
    pub(super) definition_source: Option<Arc<SourceFile>>,
}

pub(super) struct GeneratedMacroBindings {
    pub(super) profiles: Vec<MacroProfileBinding>,
    pub(super) programs: Vec<GeneratedMacroProgram>,
    pub(super) limited: bool,
}

struct GeneratedMacroDefinition<'a> {
    definition: &'a MacroDefinition,
    availability: CfgDecision,
}

pub(super) struct GeneratedMacroBindingCollector;

impl GeneratedMacroBindingCollector {
    pub(super) fn collect(
        output: &ParseOutput,
        configured: &ConfiguredAst,
        edition: RustEdition,
        definition_crate_root: &str,
        macro_resolver: &NestedMacroResolver<'_>,
    ) -> GeneratedMacroBindings {
        let definitions = output
            .syntax_nodes()
            .iter()
            .filter_map(|node| {
                let item = node.item_syntax()?;
                let ItemSyntaxKind::MacroDefinition(definition) = item.kind() else {
                    return None;
                };
                let configured_node = configured.node(node.id())?;
                Some(GeneratedMacroDefinition {
                    definition,
                    availability: configured_node.availability_decision(),
                })
            })
            .collect::<Vec<_>>();
        let mut result = GeneratedMacroBindings {
            profiles: Vec::new(),
            programs: Vec::new(),
            limited: false,
        };
        for node in output.syntax_nodes() {
            let (invocation, expression_statement) =
                match node.item_syntax().map(|item| item.kind()) {
                    Some(ItemSyntaxKind::Macro(invocation)) => (Some(invocation), false),
                    _ if MacroExpansionCollector::is_foreign_macro_invocation(output, node) => {
                        (node.macro_invocation(), false)
                    }
                    _ if Self::is_nested_block_macro_invocation(output, node) => {
                        (node.macro_invocation(), true)
                    }
                    _ => (None, false),
                };
            let Some(invocation) = invocation else {
                continue;
            };
            let Some(configured_node) = configured.node(node.id()) else {
                result.limited = true;
                continue;
            };
            match configured_node.availability_decision() {
                CfgDecision::False => continue,
                CfgDecision::Unknown => {
                    result.limited = true;
                    continue;
                }
                CfgDecision::True => {}
            }
            let selected = if let Some(segment) = invocation.path().segments().last().filter(|_| {
                invocation.path().segments().len() == 1 && !invocation.path().has_leading_colon()
            }) {
                let name = segment.name().strip_prefix("r#").unwrap_or(segment.name());
                let Some(scopes) = Self::scope_chain(output, node) else {
                    result.limited = true;
                    continue;
                };
                let mut selected = None;
                for (depth, scope_id) in scopes.iter().enumerate() {
                    let visibility_start = if depth == 0 {
                        invocation.start()
                    } else {
                        let Some(child_scope) = output.node(scopes[depth - 1]) else {
                            result.limited = true;
                            break;
                        };
                        child_scope.start()
                    };
                    let mut available = definitions
                        .iter()
                        .filter(|candidate| {
                            candidate.definition.scope() == Some(*scope_id)
                                && candidate
                                    .definition
                                    .name()
                                    .strip_prefix("r#")
                                    .unwrap_or(candidate.definition.name())
                                    == name
                                && candidate.definition.end() <= visibility_start
                        })
                        .collect::<Vec<_>>();
                    if available
                        .iter()
                        .any(|candidate| candidate.availability == CfgDecision::Unknown)
                    {
                        result.limited = true;
                        break;
                    }
                    available.retain(|candidate| candidate.availability == CfgDecision::True);
                    available.sort_by_key(|candidate| candidate.definition.start());
                    if let Some(candidate) = available.pop() {
                        selected = Some(candidate.definition);
                        break;
                    }
                }
                selected
            } else {
                None
            };
            let (binding, definition_source) = if let Some(definition) = selected {
                (
                    MacroProfileBinding::local_matcher(
                        invocation.start()..invocation.end(),
                        LocalMacroBinding::new(
                            MacroDefinitionId::new(0, definition.start()..definition.end()),
                            definition.state(),
                            edition,
                            definition.arms().to_vec(),
                        )
                        .with_definition_crate_root(definition_crate_root),
                    ),
                    Some(Arc::new(output.source().clone())),
                )
            } else if let Some(binding) = macro_resolver(output, configured, node.id(), invocation)
            {
                if binding.profile.local_definition().is_none()
                    && binding.profile.matcher_definition().is_none()
                {
                    if expression_statement {
                        continue;
                    }
                    result.limited = true;
                    continue;
                }
                (binding.profile, binding.definition_source)
            } else {
                if expression_statement {
                    continue;
                }
                result.limited = true;
                continue;
            };
            let matcher = binding
                .local_definition()
                .map(LocalMacroBinding::matcher_binding)
                .or_else(|| binding.matcher_definition().cloned());
            let Some(matcher) = matcher else {
                result.limited = true;
                continue;
            };
            let replacement_bounds = if expression_statement {
                let Some(statement) = node
                    .parent()
                    .and_then(|id| output.node(id))
                    .and_then(SyntaxNode::parent)
                    .and_then(|id| output.node(id))
                else {
                    result.limited = true;
                    continue;
                };
                statement.start()..statement.end()
            } else {
                invocation.start()..invocation.end()
            };
            result.profiles.push(binding.clone());
            result.programs.push(GeneratedMacroProgram {
                call_bounds: invocation.start()..invocation.end(),
                replacement_bounds,
                binding: matcher,
                definition_source,
            });
        }
        result
    }

    fn is_nested_block_macro_invocation(output: &ParseOutput, node: &SyntaxNode) -> bool {
        if node.kind() != SyntaxNodeKind::Macro {
            return false;
        }
        let Some(expression) = node.parent().and_then(|id| output.node(id)) else {
            return false;
        };
        let Some(statement) = expression.parent().and_then(|id| output.node(id)) else {
            return false;
        };
        let Some(block) = statement.parent().and_then(|id| output.node(id)) else {
            return false;
        };
        expression.kind() == SyntaxNodeKind::Expression
            && statement.kind() == SyntaxNodeKind::Statement
            && block.kind() == SyntaxNodeKind::Block
    }

    fn scope_chain(output: &ParseOutput, node: &SyntaxNode) -> Option<Vec<AstNodeId>> {
        let mut scopes = Vec::new();
        let mut current = node.parent();
        while let Some(id) = current {
            let parent = output.node(id)?;
            if matches!(
                parent.kind(),
                SyntaxNodeKind::Crate | SyntaxNodeKind::Scope | SyntaxNodeKind::Block
            ) {
                scopes.push(id);
            }
            current = parent.parent();
        }
        (!scopes.is_empty()).then_some(scopes)
    }
}

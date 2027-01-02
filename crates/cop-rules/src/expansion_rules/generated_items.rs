use std::ops::Range;

use cop_analysis::{
    AnalysisSnapshot, CfgDecision, ExpansionPathResolutionQuery, ExpansionRecord, ModuleNode,
    PathNamespace, ResolutionTarget,
};
use cop_i18n::{t, RenderError};
use cop_model::{Diagnostic, RuleId};
use cop_syntax::{
    ExpressionSyntaxKind, ItemSyntaxKind, MacroTokenTree, MacroTranscriberElement, ParseOutput,
    SyntaxNode, SyntaxNodeKind, TokenKind, TypeSyntaxKind, VisibilityKind,
};

use super::provenance::GeneratedDiagnosticSourceMap;
use crate::support::RuleDiagnosticAdapter;

struct ShapeDiagnosticContext<'a, 's, 'c> {
    source_map: &'a GeneratedDiagnosticSourceMap<'s>,
    module: &'a ModuleNode,
    diagnostics: &'a mut Vec<Diagnostic>,
    adapter: &'a RuleDiagnosticAdapter<'c>,
}

pub(super) struct GeneratedItemRules;

impl GeneratedItemRules {
    pub(super) fn macro_may_reference(expansion: &ExpansionRecord, name: &str) -> bool {
        let name = name.strip_prefix("r#").unwrap_or(name);
        let output = expansion.virtual_source();
        output.syntax_nodes().iter().any(|node| {
            let Some(invocation) = node.macro_invocation() else {
                return false;
            };
            if expansion
                .virtual_configured()
                .node(node.id())
                .is_none_or(|configured| configured.availability_decision() != CfgDecision::True)
            {
                return false;
            }
            if macro_token_trees_contain_name(invocation.input().trees(), name) {
                return true;
            }
            let Some(macro_name) = invocation
                .path()
                .segments()
                .last()
                .map(|segment| segment.name().strip_prefix("r#").unwrap_or(segment.name()))
            else {
                return false;
            };
            output.syntax_nodes().iter().any(|definition_node| {
                let Some(ItemSyntaxKind::MacroDefinition(definition)) =
                    definition_node.item_syntax().map(|item| item.kind())
                else {
                    return false;
                };
                definition
                    .name()
                    .strip_prefix("r#")
                    .unwrap_or(definition.name())
                    == macro_name
                    && definition
                        .arms()
                        .iter()
                        .any(|arm| transcriber_contains_name(arm.transcriber(), name))
            })
        })
    }

    pub(super) fn globs(
        snapshot: &AnalysisSnapshot,
        expansion: &ExpansionRecord,
        module: &ModuleNode,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
    ) -> Result<(), RenderError> {
        let source_map = GeneratedDiagnosticSourceMap::new(snapshot, expansion);
        for node in expansion.virtual_source().syntax_nodes() {
            let Some(tree) = node.use_tree() else {
                continue;
            };
            if !tree.is_glob()
                || expansion
                    .virtual_configured()
                    .node(node.id())
                    .is_none_or(|configured| {
                        configured.availability_decision() != CfgDecision::True
                    })
            {
                continue;
            }
            let path = tree.path().join("::");
            adapter.push(
                module,
                diagnostics,
                source_map.report(
                    RuleId::NoGlobImports,
                    t!(name: "rule.no_glob_imports", args: { path: path.as_str() })?,
                    node.start()..node.end(),
                ),
            );
        }
        Ok(())
    }

    pub(super) fn shapes(
        snapshot: &AnalysisSnapshot,
        expansion: &ExpansionRecord,
        module: &ModuleNode,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
    ) -> Result<(), RenderError> {
        let source_map = GeneratedDiagnosticSourceMap::new(snapshot, expansion);
        let mut report_context = ShapeDiagnosticContext {
            source_map: &source_map,
            module,
            diagnostics,
            adapter,
        };
        for node in expansion.virtual_source().syntax_nodes() {
            if expansion
                .virtual_configured()
                .node(node.id())
                .is_none_or(|configured| configured.availability_decision() != CfgDecision::True)
            {
                continue;
            }
            if let Some(item) = node.item_syntax() {
                if let ItemSyntaxKind::Function {
                    has_extern_modifier,
                    ..
                } = item.kind()
                {
                    let parameter_count = node
                        .children()
                        .iter()
                        .filter_map(|id| expansion.virtual_source().node(*id))
                        .filter(|parameter| {
                            parameter.kind() == SyntaxNodeKind::Parameter
                                && expansion
                                    .virtual_configured()
                                    .node(parameter.id())
                                    .is_some_and(|configured| {
                                        configured.availability_decision() == CfgDecision::True
                                    })
                        })
                        .count();
                    if parameter_count > 5 && !has_extern_modifier {
                        report_context.adapter.push(
                            report_context.module,
                            report_context.diagnostics,
                            report_context.source_map.report(
                                RuleId::ParameterLimit,
                                t!(name: "rule.function_parameter_limit", args: { actual: parameter_count as i64, maximum: 5 })?,
                                node.start()..node.end(),
                            ),
                        );
                    }
                }
            }
            if let Some(ty) = node.type_syntax() {
                if let TypeSyntaxKind::Tuple(elements) = ty.kind() {
                    Self::tuple_diagnostic(
                        elements.len(),
                        node.start()..node.end(),
                        &mut report_context,
                    )?;
                }
            }
            if let Some(expression) = node.expression_syntax() {
                match expression.kind() {
                    ExpressionSyntaxKind::Closure { parameters, .. } => {
                        if parameters.len() > 5 {
                            adapter.push(
                                report_context.module,
                                report_context.diagnostics,
                                report_context.source_map.report(
                                    RuleId::ParameterLimit,
                                    t!(name: "rule.closure_parameter_limit", args: { actual: parameters.len() as i64, maximum: 5 })?,
                                    node.start()..node.end(),
                                ),
                            );
                        }
                    }
                    ExpressionSyntaxKind::Tuple(members) => {
                        Self::tuple_diagnostic(
                            members.len(),
                            node.start()..node.end(),
                            &mut report_context,
                        )?;
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn tuple_diagnostic(
        actual: usize,
        bounds: Range<usize>,
        context: &mut ShapeDiagnosticContext<'_, '_, '_>,
    ) -> Result<(), RenderError> {
        if actual > 2 {
            context.adapter.push(
                context.module,
                context.diagnostics,
                context.source_map.report(
                    RuleId::TupleArity,
                    t!(name: "rule.tuple_arity", args: { actual: actual as i64, maximum: 2 })?,
                    bounds,
                ),
            );
        }
        Ok(())
    }

    pub(super) fn behavior_fields(
        snapshot: &AnalysisSnapshot,
        expansion: &ExpansionRecord,
        module: &ModuleNode,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
    ) -> Result<(), RenderError> {
        let source_map = GeneratedDiagnosticSourceMap::new(snapshot, expansion);
        for node in expansion.virtual_source().syntax_nodes() {
            let Some(item) = node.item_syntax() else {
                continue;
            };
            let Some(name) = behavior_type_name(item.kind()) else {
                continue;
            };
            if expansion
                .virtual_configured()
                .node(node.id())
                .is_none_or(|configured| configured.availability_decision() != CfgDecision::True)
            {
                continue;
            }
            let namespace = expansion.module_namespace_for_node(node.id());
            let resolution_module = module.with_resolution_namespace(&namespace);
            let source_range = Some(node.start()..node.start());
            let fallback_source_range = Some(
                expansion.callsite().start().byte_offset()
                    ..expansion.callsite().start().byte_offset(),
            );
            let condition = expansion
                .virtual_configured()
                .node(node.id())
                .and_then(|configured| configured.availability_condition())
                .or(expansion.effective_cfg());
            let resolution = snapshot
                .symbols()
                .resolve_path_at_in_namespace_for_expansion(ExpansionPathResolutionQuery {
                    module: &resolution_module,
                    path: &[name.to_owned()],
                    source_range,
                    fallback_source_range,
                    path_namespace: PathNamespace::Type,
                    query_condition: condition,
                    expansion_id: expansion.id(),
                });
            let ResolutionTarget::Definition(definition) = resolution.target() else {
                continue;
            };
            if !snapshot.facts().has_impl_for(*definition, condition) {
                continue;
            }
            for field in Self::descendants(node, expansion) {
                if field.kind() != SyntaxNodeKind::Field
                    || field
                        .field_visibility()
                        .is_none_or(|visibility| is_private(visibility.kind()))
                    || expansion
                        .virtual_configured()
                        .node(field.id())
                        .is_none_or(|configured| {
                            configured.availability_decision() != CfgDecision::True
                        })
                {
                    continue;
                }
                adapter.push(
                    module,
                    diagnostics,
                    source_map.report(
                        RuleId::PrivateFieldsForBehaviorTypes,
                        t!(name: "rule.private_fields_for_behavior_type", args: { name: name })?,
                        field.start()..field.end(),
                    ),
                );
            }
        }
        Ok(())
    }

    fn descendants<'a>(
        node: &'a SyntaxNode,
        expansion: &'a ExpansionRecord,
    ) -> Vec<&'a SyntaxNode> {
        let mut result = Vec::new();
        let mut pending = node.children().to_vec();
        while let Some(id) = pending.pop() {
            let Some(child) = expansion.virtual_source().node(id) else {
                continue;
            };
            pending.extend(child.children().iter().copied());
            result.push(child);
        }
        result
    }

    pub(super) fn is_module_item(node: &SyntaxNode, output: &ParseOutput) -> bool {
        let Some(parent_id) = node.parent() else {
            return false;
        };
        let Some(parent) = output.node(parent_id) else {
            return false;
        };
        if parent.kind() != SyntaxNodeKind::Scope && parent.kind() != SyntaxNodeKind::Crate {
            return false;
        }
        parent.parent().is_none_or(|owner_id| {
            output.node(owner_id).is_some_and(|owner| {
                owner.kind() == SyntaxNodeKind::Crate
                    || owner
                        .item_syntax()
                        .is_some_and(|item| matches!(item.kind(), ItemSyntaxKind::Module { .. }))
            })
        })
    }

    pub(super) fn is_child_module_scope(
        node: &SyntaxNode,
        output: &ParseOutput,
        module: &ModuleNode,
    ) -> bool {
        let Some(parent_id) = node.parent() else {
            return false;
        };
        let Some(scope) = output.node(parent_id) else {
            return false;
        };
        if scope.parent().is_some_and(|owner_id| {
            output.node(owner_id).is_some_and(|owner| {
                owner
                    .item_syntax()
                    .is_some_and(|item| matches!(item.kind(), ItemSyntaxKind::Module { .. }))
            })
        }) {
            return true;
        }
        !module.is_crate_root()
    }
}

fn macro_token_trees_contain_name(trees: &[MacroTokenTree], name: &str) -> bool {
    trees.iter().any(|tree| match tree {
        MacroTokenTree::Leaf { kind, .. } => token_kind_is_name(kind, name),
        MacroTokenTree::Group { children, .. } => macro_token_trees_contain_name(children, name),
    })
}

fn transcriber_contains_name(elements: &[MacroTranscriberElement], name: &str) -> bool {
    elements.iter().any(|element| match element {
        MacroTranscriberElement::Token(token) => token_kind_is_name(token.kind(), name),
        MacroTranscriberElement::Group { elements, .. }
        | MacroTranscriberElement::Repetition { elements, .. } => {
            transcriber_contains_name(elements, name)
        }
        MacroTranscriberElement::Metavariable { .. }
        | MacroTranscriberElement::DollarCrate { .. } => false,
    })
}

fn token_kind_is_name(kind: &TokenKind, name: &str) -> bool {
    matches!(
        kind,
        TokenKind::Identifier(candidate) | TokenKind::WeakKeyword(candidate)
            if candidate.strip_prefix("r#").unwrap_or(candidate) == name
    )
}

fn behavior_type_name(kind: &ItemSyntaxKind) -> Option<&str> {
    match kind {
        ItemSyntaxKind::Struct(Some(name))
        | ItemSyntaxKind::Enum(Some(name))
        | ItemSyntaxKind::Union(Some(name)) => Some(name),
        _ => None,
    }
}

fn is_private(visibility: &VisibilityKind) -> bool {
    matches!(visibility, VisibilityKind::Private)
}

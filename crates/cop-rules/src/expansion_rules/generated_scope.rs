mod imports;

use std::ops::Range;

use cop_analysis::{
    AnalysisReference, AnalysisSnapshot, CfgDecision, ExpansionLexicalScopeKind, ExpansionRecord,
    ModuleNode, ReferenceKind, ResolutionTarget, SymbolKind, SymbolRecord, SymbolVisibility,
};
use cop_i18n::{t, PluralCount, RenderError};
use cop_model::{Diagnostic, RuleId};
use cop_syntax::{
    Delimiter, ItemSyntaxKind, ParseOutput, SyntaxNode, SyntaxNodeKind, TokenKind, TriviaKind,
};

use self::imports::GeneratedImportRules;
use super::provenance::GeneratedDiagnosticSourceMap;
use crate::support::{RuleDiagnosticAdapter, SyntaxSupport};

pub(super) struct GeneratedScopeRules;

pub(super) struct ScopeRuleContext<'a, 'c> {
    pub(super) snapshot: &'a AnalysisSnapshot,
    pub(super) expansion: &'a ExpansionRecord,
    pub(super) module: &'a ModuleNode,
    pub(super) diagnostics: &'a mut Vec<Diagnostic>,
    pub(super) adapter: &'a RuleDiagnosticAdapter<'c>,
    pub(super) source_map: GeneratedDiagnosticSourceMap<'a>,
}

impl GeneratedScopeRules {
    pub(super) fn run(
        snapshot: &AnalysisSnapshot,
        expansion: &ExpansionRecord,
        module: &ModuleNode,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
    ) -> Result<(), RenderError> {
        let mut context = ScopeRuleContext {
            snapshot,
            expansion,
            module,
            diagnostics,
            adapter,
            source_map: GeneratedDiagnosticSourceMap::new(snapshot, expansion),
        };
        Self::generated_references(&mut context)?;
        Self::generated_scope_rules(&mut context)
    }

    fn generated_scope_rules(context: &mut ScopeRuleContext<'_, '_>) -> Result<(), RenderError> {
        let expansion = context.expansion;
        let output = expansion.virtual_source();
        Self::generated_cfg_inside_use_tree(context)?;
        for scope in output.syntax_nodes().iter().filter(|node| {
            matches!(
                node.kind(),
                SyntaxNodeKind::Crate | SyntaxNodeKind::Scope | SyntaxNodeKind::Block
            )
        }) {
            let children = output.projected_scope_children(scope.id());
            Self::generated_module_declaration_rules(context, scope, &children)?;
            GeneratedImportRules::run(context, &children)?;
            Self::generated_scope_spacing(context, &children, scope)?;
            Self::generated_item_trivia(context, &children, scope)?;
        }
        Ok(())
    }

    fn generated_cfg_inside_use_tree(
        context: &mut ScopeRuleContext<'_, '_>,
    ) -> Result<(), RenderError> {
        let output = context.expansion.virtual_source();
        for node in output
            .syntax_nodes()
            .iter()
            .filter(|node| node.kind() == SyntaxNodeKind::UseTree)
        {
            let Some(configured) = context.expansion.virtual_configured().node(node.id()) else {
                continue;
            };
            if configured.availability_decision() == CfgDecision::False
                || !context.expansion.virtual_configured().is_supported_range(
                    output,
                    node.start(),
                    node.end(),
                )
            {
                continue;
            }
            for attribute in node
                .attributes()
                .iter()
                .filter(|attribute| attribute.path() == ["cfg"])
            {
                context.adapter.push(
                    context.module,
                    context.diagnostics,
                    context.source_map.report(
                        RuleId::CfgInsideUseTree,
                        t!("rule.cfg_inside_use_tree")?,
                        attribute.start()..attribute.end(),
                    ),
                );
            }
        }
        Ok(())
    }

    fn generated_module_declaration_rules(
        context: &mut ScopeRuleContext<'_, '_>,
        scope: &SyntaxNode,
        children: &[&SyntaxNode],
    ) -> Result<(), RenderError> {
        if !is_module_scope(context.expansion.virtual_source(), scope) {
            return Ok(());
        }
        let mut preceding_non_extern_crates = Vec::<Option<String>>::new();
        let mut preceding_non_modules = Vec::<Option<String>>::new();
        for item in children {
            let Some(configured) = context.expansion.virtual_configured().node(item.id()) else {
                continue;
            };
            if configured.availability_decision() != CfgDecision::True {
                continue;
            }
            let condition = configured
                .availability_condition()
                .map(str::to_owned)
                .or_else(|| context.expansion.effective_cfg().map(str::to_owned));
            match item.item_syntax().map(|syntax| syntax.kind()) {
                Some(ItemSyntaxKind::ExternCrate { .. }) => {
                    if preceding_non_extern_crates.iter().any(|previous| {
                        SyntaxSupport::conditions_may_coexist(
                            condition.as_deref(),
                            previous.as_deref(),
                        )
                    }) {
                        context.adapter.push(
                            context.module,
                            context.diagnostics,
                            context.source_map.report(
                                RuleId::ExternCrateAtScopeStart,
                                t!("rule.extern_crate_at_scope_start")?,
                                item.start()..item.end(),
                            ),
                        );
                    }
                }
                Some(ItemSyntaxKind::Module { inline: false, .. }) => {
                    if preceding_non_modules.iter().any(|previous| {
                        SyntaxSupport::conditions_may_coexist(
                            condition.as_deref(),
                            previous.as_deref(),
                        )
                    }) {
                        context.adapter.push(
                            context.module,
                            context.diagnostics,
                            context.source_map.report(
                                RuleId::OutOfLineModulesAtScopeStart,
                                t!("rule.out_of_line_modules_at_scope_start")?,
                                item.start()..item.end(),
                            ),
                        );
                    }
                    preceding_non_extern_crates.push(condition);
                }
                Some(ItemSyntaxKind::Module { inline: true, .. }) => {
                    preceding_non_extern_crates.push(condition.clone());
                    preceding_non_modules.push(condition);
                }
                _ => {
                    preceding_non_extern_crates.push(condition.clone());
                    preceding_non_modules.push(condition);
                }
            }
        }
        Ok(())
    }

    fn generated_scope_spacing(
        context: &mut ScopeRuleContext<'_, '_>,
        children: &[&SyntaxNode],
        _scope: &SyntaxNode,
    ) -> Result<(), RenderError> {
        let expansion = context.expansion;
        for pair in children.windows(2) {
            let (Some(previous), Some(current)) = (pair[0].item_syntax(), pair[1].item_syntax())
            else {
                continue;
            };
            let (Some(previous_cfg), Some(current_cfg)) = (
                expansion.virtual_configured().node(pair[0].id()),
                expansion.virtual_configured().node(pair[1].id()),
            ) else {
                continue;
            };
            if previous_cfg.availability_decision() != CfgDecision::True
                || current_cfg.availability_decision() != CfgDecision::True
                || !SyntaxSupport::conditions_may_coexist(
                    previous_cfg.availability_condition(),
                    current_cfg.availability_condition(),
                )
            {
                continue;
            }
            let Some(expected) = SyntaxSupport::expected_spacing_blank_lines_for_kinds(
                previous.kind(),
                current.kind(),
            ) else {
                continue;
            };
            let actual = SyntaxSupport::blank_lines_between(
                expansion.virtual_source(),
                pair[0].end(),
                pair[1].start(),
            );
            if !expected.contains(&actual) {
                let message = if expected.start() == expected.end() {
                    t!(name: "rule.item_spacing", args: { expected: *expected.start() as i64, actual: PluralCount::new(actual as u64) })?
                } else {
                    t!(name: "rule.item_spacing_maximum", args: { maximum: *expected.end() as i64, actual: PluralCount::new(actual as u64) })?
                };
                context.adapter.push(
                    context.module,
                    context.diagnostics,
                    context
                        .source_map
                        .report(RuleId::ItemSpacing, message, pair[1].start()..pair[1].end())
                        .with_cfg_condition(
                            current_cfg.availability_condition().map(str::to_owned),
                        ),
                );
            }
        }
        Ok(())
    }

    fn generated_item_trivia(
        context: &mut ScopeRuleContext<'_, '_>,
        children: &[&SyntaxNode],
        scope: &SyntaxNode,
    ) -> Result<(), RenderError> {
        let expansion = context.expansion;
        let output = expansion.virtual_source();
        let Some(mut gap_start) = scope_content_start(output, scope) else {
            return Ok(());
        };
        for item in children {
            if item.item_syntax().is_none() {
                gap_start = item.end();
                continue;
            }
            let Some(configured) = expansion.virtual_configured().node(item.id()) else {
                gap_start = item.end();
                continue;
            };
            if configured.availability_decision() == CfgDecision::False {
                gap_start = item.end();
                continue;
            }
            let Some(header_start) = generated_item_header_start(output, item) else {
                gap_start = item.end();
                continue;
            };
            if header_start < gap_start {
                gap_start = item.end();
                continue;
            }
            if has_trivia_order_inversion(output, gap_start..header_start, item) {
                context.adapter.push(
                    context.module,
                    context.diagnostics,
                    context
                        .source_map
                        .report(
                            RuleId::ItemTriviaOrder,
                            t!("rule.item_trivia_order")?,
                            item.start()..item.end(),
                        )
                        .with_cfg_condition(configured.availability_condition().map(str::to_owned)),
                );
            }
            gap_start = item.end();
        }
        Ok(())
    }

    fn generated_references(context: &mut ScopeRuleContext<'_, '_>) -> Result<(), RenderError> {
        let snapshot = context.snapshot;
        let expansion = context.expansion;
        let module = context.module;
        let references = snapshot
            .facts()
            .references_for_module(module)
            .filter(|reference| reference.expansion_id() == Some(expansion.id()))
            .collect::<Vec<_>>();
        for reference in references {
            Self::generated_qualified_path(context, reference)?;
            Self::generated_parent_private_path(context, reference)?;
            Self::generated_declaration_order(context, reference)?;
        }
        Ok(())
    }

    fn generated_qualified_path(
        context: &mut ScopeRuleContext<'_, '_>,
        reference: &AnalysisReference,
    ) -> Result<(), RenderError> {
        if reference.kind() == ReferenceKind::Use || reference.segments().len() < 2 {
            return Ok(());
        }
        let segments = reference.segments();
        let explicitly_scoped = segments
            .first()
            .is_some_and(|segment| matches!(segment.as_str(), "crate" | "self" | "super"));
        let is_external_qualified = reference.resolution().root().external_crate().is_some()
            && reference.resolution().is_external_crate_qualifier();
        if !explicitly_scoped && !is_external_qualified {
            return Ok(());
        }
        let path = generated_path_label(segments);
        context.adapter.push(
            context.module,
            context.diagnostics,
            context.source_map.report(
                RuleId::NoInlineQualifiedPath,
                t!(name: "rule.no_inline_qualified_path", args: { path: path.as_str() })?,
                reference.bounds(),
            ),
        );
        Ok(())
    }

    fn generated_parent_private_path(
        context: &mut ScopeRuleContext<'_, '_>,
        reference: &AnalysisReference,
    ) -> Result<(), RenderError> {
        let module = context.module;
        let snapshot = context.snapshot;
        let diagnostics = &mut *context.diagnostics;
        let adapter = context.adapter;
        let namespace = context
            .expansion
            .module_namespace_for_range(reference.bounds());
        if namespace.is_empty() || reference.is_glob() {
            return Ok(());
        }
        let ResolutionTarget::Definition(definition) = reference.resolution().target() else {
            return Ok(());
        };
        let Some(symbol) = snapshot
            .facts()
            .resolution_definition(*definition)
            .and_then(|definition| definition.module_symbol())
        else {
            return Ok(());
        };
        if !matches!(symbol.visibility(), SymbolVisibility::Private)
            || symbol.namespace().len() >= namespace.len()
            || !namespace.starts_with(symbol.namespace())
        {
            return Ok(());
        }
        let ancestor = symbol.namespace().join("::");
        adapter.push(
            module,
            diagnostics,
            context.source_map.report(
                RuleId::NoParentPrivateDependency,
                t!(name: "rule.no_parent_private_path", args: { ancestor: ancestor.as_str(), item: symbol.name() })?,
                reference.bounds(),
            ),
        );
        Ok(())
    }

    fn generated_declaration_order(
        context: &mut ScopeRuleContext<'_, '_>,
        reference: &AnalysisReference,
    ) -> Result<(), RenderError> {
        let expansion = context.expansion;
        let module = context.module;
        let snapshot = context.snapshot;
        let diagnostics = &mut *context.diagnostics;
        let adapter = context.adapter;
        let namespace = expansion.module_namespace_for_range(reference.bounds());
        let module_scope = expansion.lexical_scope_kind() == ExpansionLexicalScopeKind::Module
            || (expansion.lexical_scope_kind() == ExpansionLexicalScopeKind::Block
                && namespace.len() > expansion.module_namespace().len()
                && namespace.starts_with(expansion.module_namespace()));
        if !module_scope
            || !(matches!(reference.kind(), ReferenceKind::Path | ReferenceKind::Call)
                || (reference.kind() == ReferenceKind::Use && !reference.is_glob()))
        {
            return Ok(());
        }
        let ResolutionTarget::Definition(definition) = reference.resolution().target() else {
            return Ok(());
        };
        let Some(symbol) = snapshot
            .facts()
            .resolution_definition(*definition)
            .and_then(|definition| definition.module_symbol())
            .filter(|symbol| {
                symbol.namespace() == namespace
                    && symbol.file_path() == module.file_path()
                    && matches!(
                        symbol.kind(),
                        SymbolKind::Struct
                            | SymbolKind::Enum
                            | SymbolKind::Union
                            | SymbolKind::TypeAlias
                            | SymbolKind::Trait
                            | SymbolKind::Constant
                            | SymbolKind::Static
                    )
                    && SyntaxSupport::conditions_may_coexist(
                        reference.condition(),
                        symbol.cfg_condition(),
                    )
            })
        else {
            return Ok(());
        };
        let declaration = symbol
            .span()
            .map(|span| (span.byte_range(), None))
            .or_else(|| generated_declaration(snapshot, symbol));
        let Some((declaration, owner_expansion)) = declaration else {
            return Ok(());
        };
        let declaration_precedes_reference = match owner_expansion {
            Some(owner_expansion) if owner_expansion.id() == expansion.id() => {
                reference.bounds().start >= declaration.start
            }
            Some(owner_expansion) => {
                expansion.callsite().start().byte_offset()
                    >= owner_expansion.callsite().start().byte_offset()
            }
            None => expansion.callsite().start().byte_offset() >= declaration.start,
        };
        if declaration_precedes_reference {
            return Ok(());
        }
        adapter.push(
            module,
            diagnostics,
            context.source_map.report(
                RuleId::DeclarationBeforeUse,
                t!(name: "rule.declaration_before_use", args: { name: symbol.name() })?,
                reference.bounds(),
            ),
        );
        Ok(())
    }
}

fn generated_declaration<'a>(
    snapshot: &'a AnalysisSnapshot,
    symbol: &SymbolRecord,
) -> Option<(Range<usize>, Option<&'a ExpansionRecord>)> {
    let expansion_id = symbol.resolution_overlay_id()?;
    let expansion = snapshot
        .expansions()
        .iter()
        .find(|candidate| candidate.id() == expansion_id)?;
    let node = expansion
        .virtual_source()
        .syntax_nodes()
        .iter()
        .filter(|node| {
            node.item_syntax().is_some_and(|item| {
                matches!(
                    (symbol.kind(), item.kind()),
                    (SymbolKind::Struct, ItemSyntaxKind::Struct(Some(name)))
                        | (SymbolKind::Enum, ItemSyntaxKind::Enum(Some(name)))
                        | (SymbolKind::Union, ItemSyntaxKind::Union(Some(name)))
                        | (SymbolKind::TypeAlias, ItemSyntaxKind::TypeAlias(Some(name)))
                        | (SymbolKind::Trait, ItemSyntaxKind::Trait(Some(name)))
                        | (SymbolKind::Constant, ItemSyntaxKind::Constant(Some(name)))
                        | (SymbolKind::Static, ItemSyntaxKind::Static(Some(name)))
                        if name == symbol.name()
                )
            }) && expansion.module_namespace_for_node(node.id()) == symbol.namespace()
        })
        .min_by_key(|node| node.end().saturating_sub(node.start()))?;
    Some((node.start()..node.end(), Some(expansion)))
}

fn is_module_scope(output: &ParseOutput, scope: &SyntaxNode) -> bool {
    scope.kind() == SyntaxNodeKind::Crate
        || scope
            .parent()
            .and_then(|id| output.node(id))
            .and_then(SyntaxNode::item_syntax)
            .is_some_and(|item| matches!(item.kind(), ItemSyntaxKind::Module { inline: true, .. }))
}

fn scope_content_start(output: &ParseOutput, scope: &SyntaxNode) -> Option<usize> {
    if scope.kind() == SyntaxNodeKind::Crate {
        return Some(scope.start());
    }
    output
        .tokens()
        .iter()
        .find(|token| {
            token.start() == scope.start()
                && matches!(token.kind(), TokenKind::OpenDelimiter(Delimiter::Brace))
        })
        .map(|token| token.end())
}

fn generated_item_header_start(output: &ParseOutput, item: &SyntaxNode) -> Option<usize> {
    let mut last_attribute_end = None;
    for attribute in item
        .attributes()
        .iter()
        .filter(|attribute| !attribute.is_inner())
    {
        if attribute.start() < item.start()
            || attribute.start() >= attribute.end()
            || attribute.end() > item.end()
            || last_attribute_end.is_some_and(|previous| attribute.start() < previous)
        {
            return None;
        }
        last_attribute_end = Some(attribute.end());
    }
    let Some(last_attribute_end) = last_attribute_end else {
        return Some(item.start());
    };
    output
        .tokens()
        .iter()
        .find(|token| token.start() >= last_attribute_end && token.end() <= item.end())
        .map(|token| token.start())
}

fn has_trivia_order_inversion(output: &ParseOutput, gap: Range<usize>, item: &SyntaxNode) -> bool {
    if gap.start >= gap.end {
        return false;
    }
    let attributes = item
        .attributes()
        .iter()
        .filter(|attribute| !attribute.is_inner())
        .map(|attribute| attribute.start()..attribute.end())
        .collect::<Vec<_>>();
    let mut events = Vec::<(usize, u8)>::new();
    let mut comments = Vec::new();
    for trivia in output
        .tokens()
        .iter()
        .flat_map(|token| token.leading_trivia())
        .chain(output.trailing_trivia())
    {
        if matches!(
            trivia.kind(),
            TriviaKind::LineComment | TriviaKind::BlockComment | TriviaKind::OuterDocComment
        ) {
            let bounds = trivia.start()..trivia.end();
            if ranges_overlap(&bounds, &gap) {
                comments.push(bounds.clone());
                if !attributes
                    .iter()
                    .any(|attribute| ranges_overlap(attribute, &bounds))
                {
                    events.push((bounds.start, 1));
                }
            }
        }
    }
    events.extend(
        attributes
            .iter()
            .filter(|attribute| ranges_overlap(attribute, &gap))
            .map(|attribute| (attribute.start, 2)),
    );
    let Some((first_line, _)) = output.source().line_column(gap.start) else {
        return false;
    };
    let Some((last_line, _)) = output.source().line_column(gap.end) else {
        return false;
    };
    for line in first_line..=last_line {
        let Some(bounds) = output.source().line_range(line) else {
            continue;
        };
        if bounds.start < gap.start || bounds.end > gap.end {
            continue;
        }
        let Some(text) = output.source().slice(bounds.start, bounds.end) else {
            continue;
        };
        let contains_non_separator = comments
            .iter()
            .chain(attributes.iter())
            .any(|range| ranges_overlap(&bounds, range));
        if text.chars().all(char::is_whitespace) && !contains_non_separator {
            events.push((bounds.start, 0));
        }
    }
    events.sort_unstable();
    let mut highest_rank = 0;
    for (_, rank) in events {
        if rank < highest_rank {
            return true;
        }
        highest_rank = highest_rank.max(rank);
    }
    false
}

fn ranges_overlap(left: &Range<usize>, right: &Range<usize>) -> bool {
    left.start < right.end && right.start < left.end
}

fn generated_path_label(segments: &[String]) -> String {
    if segments.first().is_some_and(|segment| segment == "::") {
        format!("::{}", segments[1..].join("::"))
    } else {
        segments.join("::")
    }
}

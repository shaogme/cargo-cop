use std::{collections::BTreeSet, ops::Range};

use crate::support::{RuleDiagnosticAdapter, RuleReport, SyntaxSupport};
use cop_analysis::{
    AnalysisReference, AnalysisSnapshot, CfgCondition, ConfiguredAst, ModuleNode, ReferenceKind,
    ResolutionTarget, ShapeParameterFact, SymbolKind, SyntaxShapeKind,
};
use cop_config::ResolvedConfig;
use cop_i18n::{t, RenderError};
use cop_model::{Diagnostic, RuleId};
use cop_syntax::{
    Delimiter, ItemSyntaxKind, ParseIssue, ParseOutput, SyntaxNode, SyntaxNodeKind, TokenKind,
    TriviaKind, VisibilityKind,
};

pub(super) struct SyntaxRuleSet;

enum ScopeEntry<'a> {
    Node(&'a SyntaxNode),
    Issue(&'a ParseIssue),
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum SeparatorEventKind {
    BlankLine,
    Comment,
    Attribute,
}

struct SeparatorEvent {
    kind: SeparatorEventKind,
    bounds: Range<usize>,
}

struct ItemSeparatorInput<'a> {
    module: &'a ModuleNode,
    gap_start: usize,
    current: &'a SyntaxNode,
    excluded_ranges: &'a [Range<usize>],
}

impl ScopeEntry<'_> {
    fn bounds(&self) -> Range<usize> {
        match self {
            Self::Node(node) => node.start()..node.end(),
            Self::Issue(issue) => issue.start()..issue.end(),
        }
    }

    fn node(&self) -> Option<&SyntaxNode> {
        match self {
            Self::Node(node) => Some(node),
            Self::Issue(_) => None,
        }
    }
}

impl SeparatorEventKind {
    fn rank(self) -> u8 {
        match self {
            Self::BlankLine => 0,
            Self::Comment => 1,
            Self::Attribute => 2,
        }
    }
}

impl SyntaxRuleSet {
    pub(super) fn run(
        snapshot: &AnalysisSnapshot,
        configuration: &ResolvedConfig,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<(), RenderError> {
        let adapter = RuleDiagnosticAdapter::new(configuration);
        for module in snapshot.modules() {
            if module.is_order_only() {
                continue;
            }
            Self::lint_relaxation(module, diagnostics, &adapter)?;
            Self::no_pub_in_visibility(module, diagnostics, &adapter)?;
            Self::item_trivia_order(module, diagnostics, &adapter)?;
            Self::syntax_shapes(module, snapshot, diagnostics, &adapter)?;
            Self::declaration_order(module, snapshot, diagnostics, &adapter)?;
        }
        Ok(())
    }

    fn item_trivia_order(
        module: &ModuleNode,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
    ) -> Result<(), RenderError> {
        let output = module.parse_output();
        let Some(root_scope_id) = module
            .source_item_nodes()
            .first()
            .and_then(|item| item.parent())
        else {
            return Ok(());
        };
        let Some(root_scope) = output.node(root_scope_id) else {
            return Ok(());
        };

        let mut checked_scopes = BTreeSet::from([root_scope_id]);
        Self::check_sibling_scope(module, root_scope, diagnostics, adapter)?;
        let mut pending = output
            .projected_scope_children(root_scope_id)
            .iter()
            .map(|node| node.id())
            .rev()
            .collect::<Vec<_>>();
        while let Some(node_id) = pending.pop() {
            let Some(node) = output.node(node_id) else {
                continue;
            };
            if node
                .item_syntax()
                .is_some_and(|item| matches!(item.kind(), ItemSyntaxKind::Module { .. }))
                || matches!(
                    node.kind(),
                    SyntaxNodeKind::Macro
                        | SyntaxNodeKind::MacroDefinition
                        | SyntaxNodeKind::MacroInput
                        | SyntaxNodeKind::MacroCapture
                        | SyntaxNodeKind::MacroLiteral
                        | SyntaxNodeKind::CfgSelectBranch
                )
            {
                continue;
            }

            let is_associated_scope = node.kind() == SyntaxNodeKind::Scope
                && node
                    .parent()
                    .and_then(|parent| output.node(parent))
                    .and_then(SyntaxNode::item_syntax)
                    .is_some_and(|item| {
                        matches!(
                            item.kind(),
                            ItemSyntaxKind::Trait(_)
                                | ItemSyntaxKind::Impl
                                | ItemSyntaxKind::ExternBlock { .. }
                        )
                    });
            if (node.kind() == SyntaxNodeKind::Block || is_associated_scope)
                && checked_scopes.insert(node.id())
            {
                Self::check_sibling_scope(module, node, diagnostics, adapter)?;
                pending.extend(
                    output
                        .projected_scope_children(node.id())
                        .iter()
                        .map(|child| child.id())
                        .rev(),
                );
            } else {
                pending.extend(node.children().iter().rev().copied());
            }
        }
        Ok(())
    }

    fn check_sibling_scope(
        module: &ModuleNode,
        scope: &SyntaxNode,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
    ) -> Result<(), RenderError> {
        let output = module.parse_output();
        let mut entries = output
            .projected_scope_children(scope.id())
            .into_iter()
            .map(ScopeEntry::Node)
            .collect::<Vec<_>>();
        let child_bounds = entries
            .iter()
            .filter_map(ScopeEntry::node)
            .map(|node| node.start()..node.end())
            .collect::<Vec<_>>();
        entries.extend(
            output
                .issues()
                .iter()
                .filter(|issue| issue.source_node_id() == Some(scope.id()))
                .filter(|issue| {
                    !child_bounds
                        .iter()
                        .any(|bounds| bounds.start <= issue.start() && issue.end() <= bounds.end)
                })
                .map(ScopeEntry::Issue),
        );
        entries.sort_by_key(|entry| {
            let bounds = entry.bounds();
            (bounds.start, bounds.end)
        });

        if let Some(current) = entries.first().and_then(ScopeEntry::node) {
            if is_sibling_item(current) {
                Self::check_scope_start(module, scope, current, diagnostics, adapter)?;
            }
        }

        for pair in entries.windows(2) {
            let (Some(previous), Some(current)) = (pair[0].node(), pair[1].node()) else {
                continue;
            };
            if !is_sibling_item(previous) || !is_sibling_item(current) {
                continue;
            }
            Self::check_sibling_pair(module, previous, current, diagnostics, adapter)?;
        }
        Ok(())
    }

    fn check_sibling_pair(
        module: &ModuleNode,
        previous: &SyntaxNode,
        current: &SyntaxNode,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
    ) -> Result<(), RenderError> {
        let configured = module.configured_ast();
        let output = module.parse_output();
        if !configured.is_enabled_range(previous.start(), previous.end())
            || !configured.is_enabled_range(current.start(), current.end())
            || !item_range_is_supported(configured, output, previous)
            || !SyntaxSupport::conditions_may_coexist(
                configured.condition_for_span(previous.start(), previous.end()),
                configured.condition_for_span(current.start(), current.end()),
            )
        {
            return Ok(());
        }
        Self::check_item_separator(
            ItemSeparatorInput {
                module,
                gap_start: previous.end(),
                current,
                excluded_ranges: &[],
            },
            diagnostics,
            adapter,
        )
    }

    fn check_scope_start(
        module: &ModuleNode,
        scope: &SyntaxNode,
        current: &SyntaxNode,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
    ) -> Result<(), RenderError> {
        let output = module.parse_output();
        let Some(gap_start) = scope_content_start(output, scope) else {
            return Ok(());
        };
        let Some(header_start) = item_header_start(module, current) else {
            return Ok(());
        };
        let mut excluded_ranges = scope
            .attributes()
            .iter()
            .filter(|attribute| attribute.is_inner() && attribute.end() <= current.start())
            .map(|attribute| attribute.start()..attribute.end())
            .collect::<Vec<_>>();
        excluded_ranges.extend(
            output
                .tokens()
                .iter()
                .flat_map(|token| token.leading_trivia())
                .chain(output.trailing_trivia())
                .filter(|trivia| trivia.kind() == TriviaKind::InnerDocComment)
                .filter(|trivia| trivia.start() >= gap_start && trivia.end() <= header_start)
                .map(|trivia| trivia.start()..trivia.end()),
        );
        Self::check_item_separator(
            ItemSeparatorInput {
                module,
                gap_start,
                current,
                excluded_ranges: &excluded_ranges,
            },
            diagnostics,
            adapter,
        )
    }

    fn check_item_separator(
        input: ItemSeparatorInput<'_>,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
    ) -> Result<(), RenderError> {
        let ItemSeparatorInput {
            module,
            gap_start,
            current,
            excluded_ranges,
        } = input;
        let configured = module.configured_ast();
        let output = module.parse_output();
        if !configured.is_enabled_range(current.start(), current.end())
            || !item_range_is_supported(configured, output, current)
        {
            return Ok(());
        }
        let Some(header_start) = item_header_start(module, current) else {
            return Ok(());
        };
        if gap_start > header_start
            || !configured.is_supported_range(output, gap_start, header_start)
        {
            return Ok(());
        }

        let outer_attributes = current
            .attributes()
            .iter()
            .filter(|attribute| !attribute.is_inner())
            .map(|attribute| attribute.start()..attribute.end())
            .collect::<Vec<_>>();
        if outer_attributes
            .iter()
            .chain(excluded_ranges)
            .any(|bounds| bounds.start < gap_start || bounds.end > header_start)
        {
            return Ok(());
        }
        let non_separator_ranges = outer_attributes
            .iter()
            .cloned()
            .chain(excluded_ranges.iter().cloned())
            .collect::<Vec<_>>();
        let events = separator_events(
            module,
            gap_start..header_start,
            &outer_attributes,
            &non_separator_ranges,
        );
        let Some(event) = first_inversion_event(&events) else {
            return Ok(());
        };
        let bounds = if output
            .source()
            .span(event.bounds.start, event.bounds.end)
            .is_ok()
        {
            event.bounds.clone()
        } else {
            header_start..header_start
        };
        adapter.push(
            module,
            diagnostics,
            RuleReport::new(
                RuleId::ItemTriviaOrder,
                t!("rule.item_trivia_order")?,
                Some(bounds),
            ),
        );
        Ok(())
    }

    fn no_pub_in_visibility(
        module: &ModuleNode,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
    ) -> Result<(), RenderError> {
        let output = module.parse_output();
        let mut pending = module
            .source_item_nodes()
            .into_iter()
            .map(|node| node.id())
            .collect::<Vec<_>>();
        while let Some(node_id) = pending.pop() {
            let Some(node) = output.node(node_id) else {
                continue;
            };
            let visibility = node
                .item_syntax()
                .map(|item| item.visibility())
                .or_else(|| node.foreign_item_syntax().map(|item| item.visibility()))
                .or_else(|| node.field_visibility());
            if let Some(visibility) = visibility {
                if matches!(visibility.kind(), VisibilityKind::RestrictedIn(_)) {
                    adapter.push(
                        module,
                        diagnostics,
                        RuleReport::new(
                            RuleId::NoPubInVisibility,
                            t!("rule.no_pub_in_visibility")?,
                            Some(visibility.start()..visibility.end()),
                        ),
                    );
                }
            }
            if matches!(
                node.kind(),
                SyntaxNodeKind::MacroInput
                    | SyntaxNodeKind::MacroCapture
                    | SyntaxNodeKind::MacroLiteral
                    | SyntaxNodeKind::MacroDefinition
            ) {
                continue;
            }
            if node.item_syntax().is_some_and(|item| {
                matches!(item.kind(), ItemSyntaxKind::Module { inline: true, .. })
            }) {
                continue;
            }
            pending.extend(node.children().iter().copied());
        }
        Ok(())
    }

    fn lint_relaxation(
        module: &ModuleNode,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
    ) -> Result<(), RenderError> {
        for attribute in module.lint_relaxations() {
            adapter.push(
                module,
                diagnostics,
                RuleReport::new(
                    RuleId::NoLintRelaxation,
                    t!("rule.no_lint_relaxation")?,
                    Some(attribute.start()..attribute.end()),
                )
                .with_cfg_condition(attribute.condition().map(str::to_owned)),
            );
        }
        Ok(())
    }

    fn syntax_shapes(
        module: &ModuleNode,
        snapshot: &AnalysisSnapshot,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
    ) -> Result<(), RenderError> {
        let Some(syntax) = snapshot.facts().syntax_for_module(module) else {
            return Ok(());
        };
        for shape in syntax.shapes() {
            let bounds = shape.bounds();
            match shape.kind() {
                SyntaxShapeKind::ClosureParameters(parameters) => {
                    let parameter_count = parameters
                        .iter()
                        .filter(|parameter| parameter.is_enabled())
                        .count();
                    if parameter_count > 5 {
                        adapter.push(
                            module,
                            diagnostics,
                            RuleReport::new(
                                RuleId::ParameterLimit,
                                t!(name: "rule.closure_parameter_limit", args: { actual: parameter_count as i64, maximum: 5 })?,
                                Some(bounds),
                            )
                            .with_cfg_condition(closure_parameter_condition(parameters)),
                        );
                    }
                }
                SyntaxShapeKind::TupleArity(arity) => {
                    if *arity > 2 {
                        adapter.push(
                            module,
                            diagnostics,
                            RuleReport::new(
                                RuleId::TupleArity,
                                t!(name: "rule.tuple_arity", args: { actual: *arity as i64, maximum: 2 })?,
                                Some(bounds),
                            ),
                        );
                    }
                }
                SyntaxShapeKind::FunctionParameters {
                    parameter_count,
                    has_extern_modifier,
                } => {
                    if *parameter_count > 5 && !has_extern_modifier {
                        adapter.push(
                            module,
                            diagnostics,
                            RuleReport::new(
                                RuleId::ParameterLimit,
                                t!(name: "rule.function_parameter_limit", args: { actual: *parameter_count as i64, maximum: 5 })?,
                                Some(bounds),
                            ),
                        );
                    }
                }
            }
        }
        Ok(())
    }

    fn declaration_order(
        module: &ModuleNode,
        snapshot: &AnalysisSnapshot,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
    ) -> Result<(), RenderError> {
        for reference in snapshot
            .facts()
            .references_for_module(module)
            .filter(|reference| reference.expansion_id().is_none())
        {
            if matches!(reference.kind(), ReferenceKind::Path | ReferenceKind::Call)
                || (reference.kind() == ReferenceKind::Use && !reference.is_glob())
            {
                check_ordered_path(reference, module, snapshot, diagnostics, adapter)?;
            }
        }
        Ok(())
    }
}

fn is_sibling_item(node: &SyntaxNode) -> bool {
    !node
        .item_syntax()
        .is_some_and(|item| matches!(item.kind(), ItemSyntaxKind::Use))
        && (node.item_syntax().is_some() || node.foreign_item_syntax().is_some())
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

fn item_range_is_supported(
    configured: &ConfiguredAst,
    output: &ParseOutput,
    node: &SyntaxNode,
) -> bool {
    matches!(
        node.kind(),
        SyntaxNodeKind::Macro | SyntaxNodeKind::MacroDefinition
    ) || configured.is_supported_range(output, node.start(), node.end())
}

fn item_header_start(module: &ModuleNode, node: &SyntaxNode) -> Option<usize> {
    let mut last_attribute_end = None;
    for attribute in node
        .attributes()
        .iter()
        .filter(|attribute| !attribute.is_inner())
    {
        let start = attribute.start();
        let end = attribute.end();
        if start < node.start()
            || start >= end
            || end > node.end()
            || last_attribute_end.is_some_and(|previous_end| start < previous_end)
            || !module
                .configured_ast()
                .is_supported_range(module.parse_output(), start, end)
        {
            return None;
        }
        last_attribute_end = Some(end);
    }
    let Some(last_attribute_end) = last_attribute_end else {
        return Some(node.start());
    };
    module
        .parse_output()
        .tokens()
        .iter()
        .find(|token| token.start() >= last_attribute_end && token.end() <= node.end())
        .map(|token| token.start())
}

fn separator_events(
    module: &ModuleNode,
    gap: Range<usize>,
    attributes: &[Range<usize>],
    non_separator_ranges: &[Range<usize>],
) -> Vec<SeparatorEvent> {
    let output = module.parse_output();
    let mut occupied_comment_ranges = Vec::new();
    let mut separator_comment_ranges = Vec::new();
    for trivia in output
        .tokens()
        .iter()
        .flat_map(|token| token.leading_trivia())
        .chain(output.trailing_trivia())
    {
        if is_comment_trivia(trivia.kind()) {
            let bounds = trivia.start()..trivia.end();
            if ranges_overlap(&bounds, &gap) {
                occupied_comment_ranges.push(bounds.clone());
                if !non_separator_ranges
                    .iter()
                    .any(|range| ranges_overlap(range, &bounds))
                {
                    separator_comment_ranges.push(bounds);
                }
            }
        }
    }

    let mut events = separator_comment_ranges
        .iter()
        .cloned()
        .map(|bounds| SeparatorEvent {
            kind: SeparatorEventKind::Comment,
            bounds,
        })
        .chain(attributes.iter().cloned().map(|bounds| SeparatorEvent {
            kind: SeparatorEventKind::Attribute,
            bounds,
        }))
        .collect::<Vec<_>>();
    let Some((first_line, _)) = output.source().line_column(gap.start) else {
        return events;
    };
    let Some((last_line, _)) = output.source().line_column(gap.end) else {
        return events;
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
        let contains_nontrivia = occupied_comment_ranges
            .iter()
            .chain(non_separator_ranges.iter())
            .any(|trivia| physical_line_overlaps(&bounds, trivia));
        if text.chars().all(char::is_whitespace) && !contains_nontrivia {
            events.push(SeparatorEvent {
                kind: SeparatorEventKind::BlankLine,
                bounds: bounds.start..bounds.start,
            });
        }
    }
    events.sort_by_key(|event| (event.bounds.start, event.kind.rank()));
    events
}

fn is_comment_trivia(kind: TriviaKind) -> bool {
    matches!(
        kind,
        TriviaKind::LineComment
            | TriviaKind::BlockComment
            | TriviaKind::InnerDocComment
            | TriviaKind::OuterDocComment
    )
}

fn first_inversion_event(events: &[SeparatorEvent]) -> Option<&SeparatorEvent> {
    let mut highest_rank = 0;
    for event in events {
        let rank = event.kind.rank();
        if rank < highest_rank {
            return Some(event);
        }
        highest_rank = highest_rank.max(rank);
    }
    None
}

fn physical_line_overlaps(line: &Range<usize>, trivia: &Range<usize>) -> bool {
    if line.is_empty() {
        trivia.start <= line.start && line.start < trivia.end
    } else {
        ranges_overlap(line, trivia)
    }
}

fn ranges_overlap(left: &Range<usize>, right: &Range<usize>) -> bool {
    left.start < right.end && right.start < left.end
}

fn closure_parameter_condition(parameters: &[ShapeParameterFact]) -> Option<String> {
    let mut unconditional = 0usize;
    let mut conditions = Vec::new();
    for parameter in parameters {
        if !parameter.is_enabled() {
            continue;
        }
        match parameter.condition() {
            Some(condition) => conditions.push(CfgCondition::parse(condition).ok()?),
            None => unconditional += 1,
        }
    }
    let required = 6usize.saturating_sub(unconditional);
    if required == 0 {
        return None;
    }
    if conditions.len() < required || conditions.len() > 12 {
        return None;
    }
    let mut at_least = vec![CfgCondition::any([]); required + 1];
    at_least[0] = CfgCondition::all([]);
    for condition in conditions {
        for count in (1..=required).rev() {
            at_least[count] = CfgCondition::any([
                at_least[count].clone(),
                CfgCondition::all([at_least[count - 1].clone(), condition.clone()]),
            ]);
        }
    }
    at_least.get(required).map(CfgCondition::normalized)
}

fn check_ordered_path(
    reference: &AnalysisReference,
    module: &ModuleNode,
    snapshot: &AnalysisSnapshot,
    diagnostics: &mut Vec<Diagnostic>,
    adapter: &RuleDiagnosticAdapter<'_>,
) -> Result<(), RenderError> {
    let bounds = reference.bounds();
    if !module
        .configured_ast()
        .is_enabled_range(bounds.start, bounds.end)
        || !module.configured_ast().is_supported_range(
            module.parse_output(),
            bounds.start,
            bounds.end,
        )
    {
        return Ok(());
    }
    let reference_condition = reference.condition();
    let resolution = reference.resolution();
    let ResolutionTarget::Definition(definition) = resolution.target() else {
        return Ok(());
    };
    let Some(symbol) = snapshot
        .facts()
        .definition(*definition)
        .and_then(|definition| definition.module_symbol())
        .filter(|symbol| {
            symbol.namespace() == module.namespace()
                && symbol.file_path() == module.file_path()
                && is_ordered_declaration(symbol.kind())
                && SyntaxSupport::conditions_may_coexist(
                    reference_condition,
                    symbol.cfg_condition(),
                )
        })
    else {
        return Ok(());
    };
    let Some(declaration_span) = symbol.span() else {
        return Ok(());
    };
    if bounds.start >= declaration_span.byte_range().start {
        return Ok(());
    }
    if snapshot
        .facts()
        .is_closed_declaration_cycle_reference(reference.id())
    {
        return Ok(());
    }
    adapter.push(
        module,
        diagnostics,
        RuleReport::new(
            RuleId::DeclarationBeforeUse,
            t!(name: "rule.declaration_before_use", args: { name: symbol.name() })?,
            Some(bounds),
        ),
    );
    Ok(())
}

fn is_ordered_declaration(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Struct
            | SymbolKind::Enum
            | SymbolKind::Union
            | SymbolKind::TypeAlias
            | SymbolKind::Trait
            | SymbolKind::Constant
            | SymbolKind::Static
    )
}

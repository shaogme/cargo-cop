use std::{cmp::Reverse, collections::BTreeSet, ops::Range, sync::Arc};

use cop_cargo::TargetContext;
use cop_i18n::RenderError;
use cop_syntax::{
    AstNodeId, CoverageStatus, ItemSyntaxKind, LocalMacroBinding, MacroDefinition,
    MacroDefinitionArm, MacroDefinitionId, MacroExpander, MacroExpansion, MacroExpansionToken,
    MacroProfileBinding, MacroTokenProvenance, MacroTranscriberElement, ParseOptions, ParseOutput,
    RustEdition, RustParser, SourceFile, SyntaxNode, SyntaxNodeKind,
};

use crate::{CfgDecision, ConfiguredAst};

const NESTED_EXPANSION_CHAIN_LIMIT: usize = 32;

const NESTED_EXPANSION_CALL_LIMIT: usize = 512;
const NESTED_EXPANSION_OUTPUT_LIMIT: usize = 1_000_000;

pub(super) struct NestedExpansionBudget {
    output_bytes: usize,
    output_tokens: usize,
    operations: usize,
}

impl NestedExpansionBudget {
    pub(super) fn new(output_bytes: usize, output_tokens: usize, operations: usize) -> Self {
        Self {
            output_bytes,
            output_tokens,
            operations,
        }
    }

    fn allows(&self, output_bytes: usize, output_tokens: usize, operations: usize) -> bool {
        output_bytes <= self.output_bytes
            && output_tokens <= self.output_tokens
            && operations <= self.operations
    }
}

pub(super) struct NestedExpansionContext<'a> {
    target: &'a TargetContext,
    cfg_condition: Option<&'a str>,
    macro_use_context: bool,
    inherited_macro_definitions: BTreeSet<String>,
    budget: NestedExpansionBudget,
}

impl<'a> NestedExpansionContext<'a> {
    pub(super) fn new(
        target: &'a TargetContext,
        cfg_condition: Option<&'a str>,
        macro_use_context: bool,
        inherited_macro_definitions: BTreeSet<String>,
        budget: NestedExpansionBudget,
    ) -> Self {
        Self {
            target,
            cfg_condition,
            macro_use_context,
            inherited_macro_definitions,
            budget,
        }
    }
}

pub(super) struct NestedExpansionResult {
    output: Arc<ParseOutput>,
    limited: bool,
    token_count: usize,
    operation_count: usize,
    output_bytes: usize,
    token_provenance: Vec<MacroExpansionToken>,
}

struct NestedExpansionMetrics {
    limited: bool,
    token_count: usize,
    operation_count: usize,
    output_bytes: usize,
}

impl NestedExpansionMetrics {
    fn new(limited: bool, token_count: usize, operation_count: usize, output_bytes: usize) -> Self {
        Self {
            limited,
            token_count,
            operation_count,
            output_bytes,
        }
    }
}

impl NestedExpansionResult {
    fn new(
        output: Arc<ParseOutput>,
        metrics: NestedExpansionMetrics,
        token_provenance: Vec<MacroExpansionToken>,
    ) -> Self {
        Self {
            output,
            limited: metrics.limited,
            token_count: metrics.token_count,
            operation_count: metrics.operation_count,
            output_bytes: metrics.output_bytes,
            token_provenance,
        }
    }

    pub(super) fn output(&self) -> &Arc<ParseOutput> {
        &self.output
    }

    pub(super) fn is_limited(&self) -> bool {
        self.limited
    }

    pub(super) fn token_count(&self) -> usize {
        self.token_count
    }

    pub(super) fn operation_count(&self) -> usize {
        self.operation_count
    }

    pub(super) fn output_bytes(&self) -> usize {
        self.output_bytes
    }

    pub(super) fn token_provenance(&self) -> &[MacroExpansionToken] {
        &self.token_provenance
    }
}

struct GeneratedMacroProgram {
    call_bounds: Range<usize>,
    binding: LocalMacroBinding,
}

struct GeneratedMacroBindings {
    profiles: Vec<MacroProfileBinding>,
    programs: Vec<GeneratedMacroProgram>,
    limited: bool,
}

struct GeneratedMacroDefinition<'a> {
    definition: &'a MacroDefinition,
    availability: CfgDecision,
}

struct NestedReplacement {
    bounds: Range<usize>,
    expansion: MacroExpansion,
}

pub(super) struct NestedMacroExpander;

impl NestedMacroExpander {
    pub(super) const fn chain_limit() -> usize {
        NESTED_EXPANSION_CHAIN_LIMIT
    }

    pub(super) fn expand(
        mut output: Arc<ParseOutput>,
        mut token_provenance: Vec<MacroExpansionToken>,
        context: NestedExpansionContext<'_>,
    ) -> Result<NestedExpansionResult, RenderError> {
        let Some(edition) = RustEdition::parse(context.target.edition()) else {
            return Ok(NestedExpansionResult::new(
                output,
                NestedExpansionMetrics::new(true, 0, 0, 0),
                token_provenance,
            ));
        };
        let mut expanded_calls = 0_usize;
        let mut output_bytes = output.source().len();
        let mut nested_output_bytes = 0_usize;
        let mut token_count = 0_usize;
        let mut operation_count = 0_usize;
        for _ in 0..NESTED_EXPANSION_CHAIN_LIMIT {
            operation_count = operation_count.saturating_add(output.syntax_nodes().len());
            if !context
                .budget
                .allows(nested_output_bytes, token_count, operation_count)
            {
                return Ok(NestedExpansionResult::new(
                    output,
                    NestedExpansionMetrics::new(
                        true,
                        token_count,
                        operation_count,
                        nested_output_bytes,
                    ),
                    token_provenance,
                ));
            }
            let configured = ConfiguredAst::project(
                &output,
                context.target,
                context.cfg_condition,
                context.macro_use_context,
                context.inherited_macro_definitions.clone(),
            );
            let bindings = Self::generated_macro_bindings(&output, &configured, edition);
            if bindings.limited {
                return Ok(NestedExpansionResult::new(
                    output,
                    NestedExpansionMetrics::new(
                        true,
                        token_count,
                        operation_count,
                        nested_output_bytes,
                    ),
                    token_provenance,
                ));
            }
            if bindings.programs.is_empty() {
                return Ok(NestedExpansionResult::new(
                    output,
                    NestedExpansionMetrics::new(
                        false,
                        token_count,
                        operation_count,
                        nested_output_bytes,
                    ),
                    token_provenance,
                ));
            }
            expanded_calls = expanded_calls.saturating_add(bindings.programs.len());
            operation_count = operation_count.saturating_add(bindings.programs.len());
            if expanded_calls > NESTED_EXPANSION_CALL_LIMIT
                || !context
                    .budget
                    .allows(nested_output_bytes, token_count, operation_count)
            {
                return Ok(NestedExpansionResult::new(
                    output,
                    NestedExpansionMetrics::new(
                        true,
                        token_count,
                        operation_count,
                        nested_output_bytes,
                    ),
                    token_provenance,
                ));
            }
            let bound_output = Arc::new(RustParser::parse_structure_with_macro_input_bindings(
                output.source().clone(),
                ParseOptions::new(edition.as_str()),
                bindings.profiles.clone(),
            )?);
            operation_count = operation_count.saturating_add(
                bound_output
                    .syntax_nodes()
                    .len()
                    .saturating_mul(bindings.programs.len()),
            );
            if !Self::structure_is_supported(&bound_output)
                || !context
                    .budget
                    .allows(nested_output_bytes, token_count, operation_count)
            {
                return Ok(NestedExpansionResult::new(
                    output,
                    NestedExpansionMetrics::new(
                        true,
                        token_count,
                        operation_count,
                        nested_output_bytes,
                    ),
                    token_provenance,
                ));
            }
            let mut replacements = Vec::new();
            for program in bindings.programs {
                let Some(invocation) = bound_output
                    .syntax_nodes()
                    .iter()
                    .filter_map(SyntaxNode::macro_invocation)
                    .find(|invocation| {
                        invocation.start() == program.call_bounds.start
                            && invocation.end() == program.call_bounds.end
                    })
                else {
                    return Ok(NestedExpansionResult::new(
                        output,
                        NestedExpansionMetrics::new(
                            true,
                            token_count,
                            operation_count,
                            nested_output_bytes,
                        ),
                        token_provenance,
                    ));
                };
                let expansion = match MacroExpander::expand(
                    &program.binding.matcher_binding(),
                    invocation.input(),
                    bound_output.source(),
                    Some("crate"),
                ) {
                    Ok(expansion) => expansion,
                    Err(_) => {
                        return Ok(NestedExpansionResult::new(
                            output,
                            NestedExpansionMetrics::new(
                                true,
                                token_count,
                                operation_count,
                                nested_output_bytes,
                            ),
                            token_provenance,
                        ));
                    }
                };
                token_count = token_count.saturating_add(expansion.tokens().len());
                operation_count = operation_count.saturating_add(expansion.operation_count());
                output_bytes = output_bytes.saturating_add(expansion.text().len());
                nested_output_bytes = nested_output_bytes.saturating_add(expansion.text().len());
                if output_bytes > NESTED_EXPANSION_OUTPUT_LIMIT
                    || !context
                        .budget
                        .allows(nested_output_bytes, token_count, operation_count)
                {
                    return Ok(NestedExpansionResult::new(
                        output,
                        NestedExpansionMetrics::new(
                            true,
                            token_count,
                            operation_count,
                            nested_output_bytes,
                        ),
                        token_provenance,
                    ));
                }
                replacements.push(NestedReplacement {
                    bounds: program.call_bounds,
                    expansion,
                });
            }
            if !Self::replacements_are_disjoint(&mut replacements) {
                return Ok(NestedExpansionResult::new(
                    output,
                    NestedExpansionMetrics::new(
                        true,
                        token_count,
                        operation_count,
                        nested_output_bytes,
                    ),
                    token_provenance,
                ));
            }
            replacements.sort_by_key(|replacement| Reverse(replacement.bounds.start));
            let mut source_text = bound_output.source().text().to_owned();
            for replacement in &replacements {
                source_text.replace_range(replacement.bounds.clone(), replacement.expansion.text());
            }
            token_provenance = Self::compose_token_provenance(&token_provenance, &replacements);
            output = Arc::new(RustParser::parse_structure(
                SourceFile::new(output.source().path().to_path_buf(), source_text),
                ParseOptions::new(edition.as_str()),
            )?);
            operation_count = operation_count.saturating_add(output.syntax_nodes().len());
            if !Self::structure_is_supported(&output)
                || !context
                    .budget
                    .allows(nested_output_bytes, token_count, operation_count)
            {
                return Ok(NestedExpansionResult::new(
                    output,
                    NestedExpansionMetrics::new(
                        true,
                        token_count,
                        operation_count,
                        nested_output_bytes,
                    ),
                    token_provenance,
                ));
            }
        }
        operation_count = operation_count.saturating_add(output.syntax_nodes().len());
        let configured = ConfiguredAst::project(
            &output,
            context.target,
            context.cfg_condition,
            context.macro_use_context,
            context.inherited_macro_definitions,
        );
        let bindings = Self::generated_macro_bindings(&output, &configured, edition);
        operation_count = operation_count.saturating_add(bindings.programs.len());
        let limited = !bindings.programs.is_empty()
            || !context
                .budget
                .allows(nested_output_bytes, token_count, operation_count);
        Ok(NestedExpansionResult::new(
            output,
            NestedExpansionMetrics::new(limited, token_count, operation_count, nested_output_bytes),
            token_provenance,
        ))
    }

    fn replacements_are_disjoint(replacements: &mut [NestedReplacement]) -> bool {
        replacements.sort_by_key(|replacement| replacement.bounds.start);
        replacements
            .windows(2)
            .all(|pair| pair[0].bounds.end <= pair[1].bounds.start)
    }

    fn compose_token_provenance(
        current: &[MacroExpansionToken],
        replacements: &[NestedReplacement],
    ) -> Vec<MacroExpansionToken> {
        let mut composed = current
            .iter()
            .filter_map(|token| {
                let bounds = token.output_bounds();
                let covered = replacements
                    .iter()
                    .any(|replacement| Self::range_is_replaced(&bounds, &replacement.bounds));
                if covered {
                    return None;
                }
                let shift = replacements
                    .iter()
                    .filter(|replacement| replacement.bounds.end <= bounds.start)
                    .map(Self::replacement_shift)
                    .sum::<isize>();
                Some(token.rebase(
                    bounds.start.saturating_add_signed(shift)
                        ..bounds.end.saturating_add_signed(shift),
                    token.provenance().clone(),
                ))
            })
            .collect::<Vec<_>>();
        for replacement in replacements {
            let shift = replacements
                .iter()
                .filter(|previous| previous.bounds.start < replacement.bounds.start)
                .map(Self::replacement_shift)
                .sum::<isize>();
            let base = replacement.bounds.start.saturating_add_signed(shift);
            composed.extend(replacement.expansion.tokens().iter().map(|token| {
                let bounds = token.output_bounds();
                token.rebase(
                    base.saturating_add(bounds.start)..base.saturating_add(bounds.end),
                    Self::map_nested_provenance(token.provenance(), current),
                )
            }));
        }
        composed.sort_by_key(|token| token.output_bounds().start);
        composed
    }

    fn replacement_shift(replacement: &NestedReplacement) -> isize {
        replacement.expansion.text().len() as isize
            - replacement
                .bounds
                .end
                .saturating_sub(replacement.bounds.start) as isize
    }

    fn range_is_replaced(bounds: &Range<usize>, replacement: &Range<usize>) -> bool {
        if bounds.is_empty() {
            replacement.start <= bounds.start && bounds.start <= replacement.end
        } else {
            bounds.start < replacement.end && replacement.start < bounds.end
        }
    }

    fn map_nested_provenance(
        provenance: &MacroTokenProvenance,
        current: &[MacroExpansionToken],
    ) -> MacroTokenProvenance {
        let Some(source_bounds) = Self::provenance_source_bounds(provenance) else {
            return provenance.clone();
        };
        let mut origins = Vec::new();
        for token in current {
            if Self::range_is_replaced(&token.output_bounds(), source_bounds) {
                Self::append_origin(&mut origins, token.provenance());
            }
        }
        match origins.len() {
            0 => provenance.clone(),
            1 => origins.pop().expect("one provenance origin was collected"),
            _ => MacroTokenProvenance::Composite { origins },
        }
    }

    fn provenance_source_bounds(provenance: &MacroTokenProvenance) -> Option<&Range<usize>> {
        match provenance {
            MacroTokenProvenance::Definition(bounds)
            | MacroTokenProvenance::Invocation(bounds)
            | MacroTokenProvenance::DefinitionCrate { bounds, .. } => Some(bounds),
            MacroTokenProvenance::Composite { .. } => None,
        }
    }

    fn append_origin(origins: &mut Vec<MacroTokenProvenance>, provenance: &MacroTokenProvenance) {
        match provenance {
            MacroTokenProvenance::Composite { origins: nested } => {
                for origin in nested {
                    Self::append_origin(origins, origin);
                }
            }
            _ if !origins.contains(provenance) => origins.push(provenance.clone()),
            _ => {}
        }
    }

    pub(super) fn structure_is_supported(output: &ParseOutput) -> bool {
        output.issues().is_empty()
            && output.syntax_nodes().iter().all(|node| {
                let expected_macro_input = node
                    .parent()
                    .is_some_and(|parent| Self::is_inside_macro_item(output, parent));
                (node.kind() != SyntaxNodeKind::Opaque || expected_macro_input)
                    && node.coverage() != CoverageStatus::Incomplete
            })
    }

    fn is_inside_macro_item(output: &ParseOutput, mut node_id: AstNodeId) -> bool {
        while let Some(node) = output.node(node_id) {
            if node.item_syntax().is_some_and(|item| {
                matches!(
                    item.kind(),
                    ItemSyntaxKind::Macro(_) | ItemSyntaxKind::MacroDefinition(_)
                )
            }) {
                return true;
            }
            let Some(parent) = node.parent() else {
                return false;
            };
            node_id = parent;
        }
        false
    }

    fn generated_macro_bindings(
        output: &ParseOutput,
        configured: &ConfiguredAst,
        edition: RustEdition,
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
            let Some(ItemSyntaxKind::Macro(invocation)) =
                node.item_syntax().map(|item| item.kind())
            else {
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
            let Some(segment) = invocation.path().segments().last() else {
                result.limited = true;
                continue;
            };
            if invocation.path().segments().len() != 1 || invocation.path().has_leading_colon() {
                result.limited = true;
                continue;
            }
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
            let Some(definition) = selected else {
                result.limited = true;
                continue;
            };
            if Self::transcriber_contains_definition_crate(definition.arms()) {
                result.limited = true;
                continue;
            }
            let binding = LocalMacroBinding::new(
                MacroDefinitionId::new(0, definition.start()..definition.end()),
                definition.state(),
                edition,
                definition.arms().to_vec(),
            );
            result.profiles.push(MacroProfileBinding::local_matcher(
                invocation.start()..invocation.end(),
                binding.clone(),
            ));
            result.programs.push(GeneratedMacroProgram {
                call_bounds: invocation.start()..invocation.end(),
                binding,
            });
        }
        result
    }

    fn transcriber_contains_definition_crate(arms: &[MacroDefinitionArm]) -> bool {
        arms.iter()
            .any(|arm| Self::transcriber_elements_contain_definition_crate(arm.transcriber()))
    }

    fn transcriber_elements_contain_definition_crate(elements: &[MacroTranscriberElement]) -> bool {
        elements.iter().any(|element| match element {
            MacroTranscriberElement::DollarCrate { .. } => true,
            MacroTranscriberElement::Group { elements, .. }
            | MacroTranscriberElement::Repetition { elements, .. } => {
                Self::transcriber_elements_contain_definition_crate(elements)
            }
            MacroTranscriberElement::Token(_) | MacroTranscriberElement::Metavariable { .. } => {
                false
            }
        })
    }

    fn scope_chain(output: &ParseOutput, node: &SyntaxNode) -> Option<Vec<AstNodeId>> {
        let mut scopes = Vec::new();
        let mut current = node.parent();
        while let Some(id) = current {
            let parent = output.node(id)?;
            if matches!(parent.kind(), SyntaxNodeKind::Crate | SyntaxNodeKind::Scope) {
                scopes.push(id);
            }
            current = parent.parent();
        }
        (!scopes.is_empty()).then_some(scopes)
    }
}

#[cfg(test)]
fn expand_macro(source: &SourceFile, name: &str) -> (Range<usize>, MacroExpansion) {
    let structure = RustParser::parse_structure(source.clone(), ParseOptions::new("2021"))
        .expect("parse macro source");
    let definition = structure
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.item_syntax())
        .find_map(|item| match item.kind() {
            ItemSyntaxKind::MacroDefinition(definition) if definition.name() == name => {
                Some(definition.clone())
            }
            _ => None,
        })
        .expect("macro definition");
    let call = structure
        .syntax_nodes()
        .iter()
        .filter_map(SyntaxNode::macro_invocation)
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|segment| segment.name() == name)
        })
        .expect("macro call");
    let binding = LocalMacroBinding::new(
        MacroDefinitionId::new(0, definition.start()..definition.end()),
        definition.state(),
        RustEdition::E2021,
        definition.matcher_program().to_vec(),
    );
    let parsed = RustParser::parse(
        source.clone(),
        ParseOptions::new("2021").with_macro_input_bindings(vec![
            MacroProfileBinding::local_matcher(call.start()..call.end(), binding.clone()),
        ]),
    )
    .expect("parse bound macro input");
    let invocation = parsed
        .syntax_nodes()
        .iter()
        .filter_map(SyntaxNode::macro_invocation)
        .find(|invocation| invocation.start() == call.start())
        .expect("bound macro invocation");
    let expansion = MacroExpander::expand(
        &binding.matcher_binding(),
        invocation.input(),
        source,
        Some("fixture"),
    )
    .expect("expand macro call");
    (call.start()..call.end(), expansion)
}

#[cfg(test)]
#[test]
fn nested_replacement_provenance_tracks_the_final_virtual_source() {
    let original_source = SourceFile::new(
        "src/lib.rs",
        "macro_rules! emit { () => { macro_rules! inner { () => { struct Nested; }; } inner!(); struct After; }; } emit!();",
    );
    let (_, initial) = expand_macro(&original_source, "emit");
    let intermediate_text = initial.text().to_owned();
    let intermediate_source = SourceFile::new("<macro-expansion>", intermediate_text.clone());
    let (call_bounds, nested) = expand_macro(&intermediate_source, "inner");
    let replacements = [NestedReplacement {
        bounds: call_bounds.clone(),
        expansion: nested,
    }];
    let token_provenance =
        NestedMacroExpander::compose_token_provenance(initial.tokens(), &replacements);
    let mut final_text = intermediate_text;
    final_text.replace_range(call_bounds, replacements[0].expansion.text());

    for token in &token_provenance {
        assert_eq!(
            final_text.get(token.output_bounds()),
            Some(token.text()),
            "token range must address its text in the final virtual source"
        );
    }
    let nested_name = token_provenance
        .iter()
        .find(|token| token.text() == "Nested")
        .expect("nested expansion token");
    let MacroTokenProvenance::Definition(origin) = nested_name.provenance() else {
        panic!("nested token should map to its original definition token");
    };
    assert_eq!(original_source.text().get(origin.clone()), Some("Nested"));
}

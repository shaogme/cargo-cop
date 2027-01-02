mod generated_macros;

use std::{cmp::Reverse, collections::BTreeSet, ops::Range, sync::Arc};

use cop_cargo::TargetContext;
use cop_i18n::RenderError;
use cop_syntax::{
    AstNodeId, MacroExpander, MacroExpansion, MacroExpansionToken, MacroInvocation,
    MacroProfileBinding, MacroTokenProvenance, ParseOptions, ParseOutput, RustEdition, RustParser,
    SourceFile, SyntaxNode,
};

use crate::ConfiguredAst;
use generated_macros::GeneratedMacroBindingCollector;

#[cfg(test)]
use cop_syntax::{ItemSyntaxKind, LocalMacroBinding, MacroDefinitionId};

const NESTED_EXPANSION_CHAIN_LIMIT: usize = 32;

const NESTED_EXPANSION_CALL_LIMIT: usize = 512;
const NESTED_EXPANSION_OUTPUT_LIMIT: usize = 1_000_000;

pub(super) struct NestedMacroBinding {
    profile: MacroProfileBinding,
    definition_source: Option<Arc<SourceFile>>,
}

impl NestedMacroBinding {
    pub(super) fn new(
        profile: MacroProfileBinding,
        definition_source: Option<Arc<SourceFile>>,
    ) -> Self {
        Self {
            profile,
            definition_source,
        }
    }
}

pub(super) type NestedMacroResolver<'a> = dyn Fn(&ParseOutput, &ConfiguredAst, AstNodeId, &MacroInvocation) -> Option<NestedMacroBinding>
    + 'a;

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
    definition_crate_root: &'a str,
    cfg_condition: Option<&'a str>,
    macro_use_context: bool,
    inherited_macro_definitions: BTreeSet<String>,
    budget: NestedExpansionBudget,
    macro_resolver: &'a NestedMacroResolver<'a>,
}

pub(super) struct NestedExpansionContextData<'a> {
    pub(super) target: &'a TargetContext,
    pub(super) definition_crate_root: &'a str,
    pub(super) cfg_condition: Option<&'a str>,
    pub(super) macro_use_context: bool,
    pub(super) inherited_macro_definitions: BTreeSet<String>,
    pub(super) budget: NestedExpansionBudget,
    pub(super) macro_resolver: &'a NestedMacroResolver<'a>,
}

impl<'a> NestedExpansionContext<'a> {
    pub(super) fn new(data: NestedExpansionContextData<'a>) -> Self {
        Self {
            target: data.target,
            definition_crate_root: data.definition_crate_root,
            cfg_condition: data.cfg_condition,
            macro_use_context: data.macro_use_context,
            inherited_macro_definitions: data.inherited_macro_definitions,
            budget: data.budget,
            macro_resolver: data.macro_resolver,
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

struct NestedReplacement {
    bounds: Range<usize>,
    expansion: MacroExpansion,
    definition_source: Option<Arc<SourceFile>>,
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
            let bindings = GeneratedMacroBindingCollector::collect(
                &output,
                &configured,
                edition,
                context.definition_crate_root,
                context.macro_resolver,
            );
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
            let parsed_bound_output = RustParser::parse_item_expansion_with_macro_input_bindings(
                output.source().clone(),
                ParseOptions::new(edition.as_str()),
                bindings.profiles.clone(),
            )?;
            if !parsed_bound_output.is_complete() {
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
            let bound_output = Arc::new(parsed_bound_output.into_output());
            operation_count = operation_count.saturating_add(
                bound_output
                    .syntax_nodes()
                    .len()
                    .saturating_mul(bindings.programs.len()),
            );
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
            let mut replacements = Vec::new();
            for program in bindings.programs {
                let Some(invocation) = bound_output
                    .syntax_nodes()
                    .iter()
                    .filter_map(SyntaxNode::macro_invocation)
                    .find(|invocation| invocation.start() == program.call_bounds.start)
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
                let definition_source = program.definition_source;
                let matcher = program.binding;
                let mut expansion = match MacroExpander::expand(
                    &matcher,
                    invocation.input(),
                    bound_output.source(),
                    matcher.definition_crate_root(),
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
                let uses_definition_crate = expansion.tokens().iter().any(|token| {
                    matches!(
                        token.provenance(),
                        MacroTokenProvenance::DefinitionCrate { .. }
                    )
                });
                if uses_definition_crate {
                    let Some(root) = matcher.definition_crate_root() else {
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
                    expansion.resolve_definition_crate(root);
                }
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
                    bounds: program.replacement_bounds,
                    expansion,
                    definition_source,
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
            token_provenance =
                Self::compose_token_provenance(&token_provenance, &replacements, output.source());
            let parsed_output = RustParser::parse_item_expansion(
                SourceFile::new(output.source().path().to_path_buf(), source_text),
                ParseOptions::new(edition.as_str()),
            )?;
            if !parsed_output.is_complete() {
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
            output = Arc::new(parsed_output.into_output());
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
        }
        operation_count = operation_count.saturating_add(output.syntax_nodes().len());
        let configured = ConfiguredAst::project(
            &output,
            context.target,
            context.cfg_condition,
            context.macro_use_context,
            context.inherited_macro_definitions,
        );
        let bindings = GeneratedMacroBindingCollector::collect(
            &output,
            &configured,
            edition,
            context.definition_crate_root,
            context.macro_resolver,
        );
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
        current_source: &SourceFile,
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
                    Self::map_nested_provenance(
                        token.provenance(),
                        current,
                        current_source,
                        replacement.definition_source.as_ref(),
                    ),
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
        current_source: &SourceFile,
        definition_source: Option<&Arc<SourceFile>>,
    ) -> MacroTokenProvenance {
        match provenance {
            MacroTokenProvenance::Definition(bounds)
            | MacroTokenProvenance::DefinitionCrate { bounds, .. } => {
                MacroTokenProvenance::DefinitionSource {
                    bounds: bounds.clone(),
                    source: definition_source.cloned(),
                }
            }
            MacroTokenProvenance::Invocation(bounds) => {
                Self::origins_for_current_range(bounds, current)
            }
            MacroTokenProvenance::DefinitionSource { bounds, source }
                if source
                    .as_deref()
                    .is_some_and(|source| source.path() == current_source.path()) =>
            {
                Self::origins_for_current_range(bounds, current)
            }
            MacroTokenProvenance::DefinitionSource { .. } => provenance.clone(),
            MacroTokenProvenance::Composite { origins } => MacroTokenProvenance::Composite {
                origins: origins
                    .iter()
                    .map(|origin| {
                        Self::map_nested_provenance(
                            origin,
                            current,
                            current_source,
                            definition_source,
                        )
                    })
                    .collect(),
            },
        }
    }

    fn origins_for_current_range(
        bounds: &Range<usize>,
        current: &[MacroExpansionToken],
    ) -> MacroTokenProvenance {
        let mut origins = Vec::new();
        for token in current {
            if Self::range_is_replaced(&token.output_bounds(), bounds) {
                Self::append_origin(&mut origins, token.provenance());
            }
        }
        match origins.len() {
            0 => MacroTokenProvenance::Composite { origins },
            1 => origins.pop().expect("one provenance origin was collected"),
            _ => MacroTokenProvenance::Composite { origins },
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
        definition_source: Some(Arc::new(intermediate_source.clone())),
    }];
    let token_provenance = NestedMacroExpander::compose_token_provenance(
        initial.tokens(),
        &replacements,
        &intermediate_source,
    );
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

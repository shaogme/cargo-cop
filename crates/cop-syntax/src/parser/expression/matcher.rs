mod fragments;

use std::{collections::BTreeMap, ops::Range};

use self::fragments::{FragmentInput, MacroFragmentParser};

use super::matcher_definition::{MatcherDefinitionParser, ParsedMatcher};
use crate::{
    ast::{
        MacroCapture, MacroCaptureCoverage, MacroCaptureOccurrence, MacroDefinitionArm,
        MacroDefinitionState, MacroFragmentSpecifier, MacroMatcherElement, MacroMatcherOutcome,
        MacroRepetitionOperator, MacroTokenTree,
    },
    Delimiter, RustEdition, SourceFile, Token, TokenKind,
};

const MATCH_OPERATION_BUDGET: usize = 100_000;
const MATCH_NESTING_LIMIT: usize = 128;

#[derive(Debug)]
struct CaptureData {
    fragment: MacroFragmentSpecifier,
    occurrences: Vec<MacroCaptureOccurrence>,
}

struct CaptureUndo {
    name: String,
    previous_length: usize,
    existed: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum SequenceResult {
    Matched(usize),
    Mismatch,
    Ambiguous,
    Unsupported {
        name: String,
        fragment: MacroFragmentSpecifier,
        bounds: Range<usize>,
    },
    BudgetExceeded,
}

#[derive(Clone, Copy)]
struct MatchBudget {
    remaining: usize,
}

struct MatchState<'a> {
    captures: &'a mut BTreeMap<String, CaptureData>,
    capture_log: &'a mut Vec<CaptureUndo>,
    repetition_path: &'a [usize],
    budget: &'a mut MatchBudget,
    input: &'a FragmentInput<'a>,
    scope_bounds: Range<usize>,
    depth: usize,
}

struct SequenceMatch<'a> {
    matcher: &'a [MacroMatcherElement],
    trees: &'a [MacroTokenTree],
    input_index: usize,
    complete_sequence: bool,
    minimum_end: Option<usize>,
}

struct SeparatorProbe<'a> {
    elements: &'a [MacroMatcherElement],
    suffix: &'a [MacroMatcherElement],
    separator: &'a MacroMatcherElement,
    trees: &'a [MacroTokenTree],
    separator_index: usize,
}

pub(super) struct MatcherInvocation<'a> {
    pub(super) arms: &'a [MacroDefinitionArm],
    pub(super) trees: &'a [MacroTokenTree],
    pub(super) source: &'a SourceFile,
    pub(super) tokens: &'a [Token],
    pub(super) input_bounds: Range<usize>,
    pub(super) edition: RustEdition,
}

pub(super) struct LocalMatcher;

impl LocalMatcher {
    pub(super) fn parse(
        tokens: &[Token],
        start: usize,
        end: usize,
        edition: Option<RustEdition>,
    ) -> ParsedMatcher {
        MatcherDefinitionParser::parse(tokens, start, end, edition)
    }

    pub(super) fn match_arms(invocation: MatcherInvocation<'_>) -> MacroMatcherOutcome {
        let MatcherInvocation {
            arms,
            trees,
            source,
            tokens,
            input_bounds,
            edition,
        } = invocation;
        let matcher_source = FragmentInput::new(source, tokens, edition);
        let mut budget = MatchBudget {
            remaining: MATCH_OPERATION_BUDGET,
        };
        for (arm_index, arm) in arms.iter().enumerate() {
            if arm.matcher_state() != MacroDefinitionState::Usable {
                return MacroMatcherOutcome::DefinitionUnavailable(arm.matcher_state());
            }
            let mut captures = BTreeMap::new();
            let mut capture_log = Vec::new();
            let mut state = MatchState {
                captures: &mut captures,
                capture_log: &mut capture_log,
                repetition_path: &[],
                budget: &mut budget,
                input: &matcher_source,
                scope_bounds: input_bounds.clone(),
                depth: 0,
            };
            match Self::match_sequence(arm.matcher(), trees, 0, true, &mut state) {
                SequenceResult::Matched(end) if end == trees.len() => {
                    Self::ensure_capture_entries(arm.matcher(), &mut captures);
                    let captures = captures
                        .into_iter()
                        .map(|(name, capture)| {
                            MacroCapture::new(name, capture.fragment, capture.occurrences)
                        })
                        .collect();
                    return MacroMatcherOutcome::Matched {
                        arm_index,
                        captures,
                        capture_coverage: MacroCaptureCoverage::Complete,
                    };
                }
                SequenceResult::Matched(_) | SequenceResult::Mismatch => {}
                SequenceResult::Ambiguous => return MacroMatcherOutcome::Ambiguous,
                SequenceResult::Unsupported {
                    name,
                    fragment,
                    bounds,
                } => {
                    return MacroMatcherOutcome::MatcherLimited {
                        name,
                        fragment,
                        bounds,
                    };
                }
                SequenceResult::BudgetExceeded => return MacroMatcherOutcome::BudgetExceeded,
            }
        }
        MacroMatcherOutcome::NoArm
    }

    fn ensure_capture_entries(
        matcher: &[MacroMatcherElement],
        captures: &mut BTreeMap<String, CaptureData>,
    ) {
        for element in matcher {
            match element {
                MacroMatcherElement::Metavariable { name, fragment, .. } => {
                    captures.entry(name.clone()).or_insert_with(|| CaptureData {
                        fragment: *fragment,
                        occurrences: Vec::new(),
                    });
                }
                MacroMatcherElement::Group { elements, .. }
                | MacroMatcherElement::Repetition { elements, .. } => {
                    Self::ensure_capture_entries(elements, captures);
                }
                MacroMatcherElement::Token { .. } => {}
            }
        }
    }

    fn match_sequence(
        matcher: &[MacroMatcherElement],
        trees: &[MacroTokenTree],
        input_index: usize,
        complete_sequence: bool,
        state: &mut MatchState<'_>,
    ) -> SequenceResult {
        Self::match_sequence_until(
            SequenceMatch {
                matcher,
                trees,
                input_index,
                complete_sequence,
                minimum_end: None,
            },
            state,
        )
    }

    fn match_sequence_until(
        sequence: SequenceMatch<'_>,
        state: &mut MatchState<'_>,
    ) -> SequenceResult {
        let SequenceMatch {
            matcher,
            trees,
            mut input_index,
            complete_sequence,
            minimum_end,
        } = sequence;
        if state.depth > MATCH_NESTING_LIMIT {
            return SequenceResult::BudgetExceeded;
        }
        for (matcher_index, element) in matcher.iter().enumerate() {
            if minimum_end.is_some_and(|end| input_index >= end) {
                return SequenceResult::Matched(input_index);
            }
            if state.budget.remaining == 0 {
                return SequenceResult::BudgetExceeded;
            }
            state.budget.remaining -= 1;
            match element {
                MacroMatcherElement::Token { kind, bounds } => {
                    let Some(token) = trees.get(input_index) else {
                        return SequenceResult::Mismatch;
                    };
                    if !Self::token_matches(kind, bounds, token, state.input.source()) {
                        return SequenceResult::Mismatch;
                    }
                    input_index += 1;
                }
                MacroMatcherElement::Group {
                    delimiter,
                    elements,
                    ..
                } => {
                    let Some(tree) = trees.get(input_index) else {
                        return SequenceResult::Mismatch;
                    };
                    if tree.delimiter() != Some(*delimiter) {
                        return SequenceResult::Mismatch;
                    }
                    let mut nested_state = MatchState {
                        captures: &mut *state.captures,
                        capture_log: &mut *state.capture_log,
                        repetition_path: state.repetition_path,
                        budget: &mut *state.budget,
                        input: state.input,
                        scope_bounds: tree.bounds(),
                        depth: state.depth + 1,
                    };
                    match Self::match_sequence(
                        elements,
                        tree.children(),
                        0,
                        true,
                        &mut nested_state,
                    ) {
                        SequenceResult::Matched(end) if end == tree.children().len() => {
                            input_index += 1;
                        }
                        other => return other,
                    }
                }
                MacroMatcherElement::Metavariable { name, fragment, .. } => {
                    if trees.get(input_index).is_none()
                        && *fragment != MacroFragmentSpecifier::Visibility
                    {
                        return SequenceResult::Mismatch;
                    }
                    let parsed_capture = MacroFragmentParser::capture_end(
                        *fragment,
                        trees,
                        input_index,
                        state.input,
                        &state.scope_bounds,
                    );
                    let mut capture_coverage = if MacroFragmentParser::invalid_block_fragment(
                        *fragment,
                        trees,
                        input_index,
                    ) {
                        MacroCaptureCoverage::Invalid
                    } else {
                        MacroCaptureCoverage::Complete
                    };
                    let end = match parsed_capture {
                        Some((end, boundary_coverage)) => {
                            capture_coverage = MacroFragmentParser::combine_coverage(
                                capture_coverage,
                                boundary_coverage,
                            );
                            end
                        }
                        None if complete_sequence
                            && matcher_index + 1 == matcher.len()
                            && MacroFragmentParser::supports_tail_fallback(*fragment)
                            && !MacroFragmentParser::cannot_start_with(
                                *fragment,
                                trees.get(input_index),
                            ) =>
                        {
                            capture_coverage =
                                if MacroFragmentParser::invalid_for_definition_edition(
                                    *fragment,
                                    trees,
                                    input_index,
                                    state.input.edition(),
                                ) {
                                    MacroCaptureCoverage::Invalid
                                } else {
                                    MacroCaptureCoverage::Unsupported
                                };
                            trees.len()
                        }
                        None => {
                            if MacroFragmentParser::cannot_start_with(
                                *fragment,
                                trees.get(input_index),
                            ) {
                                return SequenceResult::Mismatch;
                            }
                            if !MacroFragmentParser::requires_parser_boundary(*fragment) {
                                return SequenceResult::Mismatch;
                            }
                            return SequenceResult::Unsupported {
                                name: name.clone(),
                                fragment: *fragment,
                                bounds: MacroFragmentParser::capture_bounds(
                                    trees,
                                    input_index,
                                    input_index.saturating_add(1).min(trees.len()),
                                    state.input.tokens(),
                                    &state.scope_bounds,
                                ),
                            };
                        }
                    };
                    let bounds = MacroFragmentParser::capture_bounds(
                        trees,
                        input_index,
                        end,
                        state.input.tokens(),
                        &state.scope_bounds,
                    );
                    if state
                        .captures
                        .get(name)
                        .is_some_and(|capture| capture.fragment != *fragment)
                    {
                        return SequenceResult::Mismatch;
                    }
                    let previous_length = state
                        .captures
                        .get(name)
                        .map_or(0, |capture| capture.occurrences.len());
                    let existed = state.captures.contains_key(name);
                    state.capture_log.push(CaptureUndo {
                        name: name.clone(),
                        previous_length,
                        existed,
                    });
                    let capture =
                        state
                            .captures
                            .entry(name.clone())
                            .or_insert_with(|| CaptureData {
                                fragment: *fragment,
                                occurrences: Vec::new(),
                            });
                    capture.occurrences.push(MacroCaptureOccurrence::new(
                        state.repetition_path.to_vec(),
                        bounds,
                        capture_coverage,
                    ));
                    input_index = end;
                }
                MacroMatcherElement::Repetition {
                    elements,
                    separator,
                    operator,
                    ..
                } => {
                    let suffix = matcher.get(matcher_index + 1..).unwrap_or_default();
                    let min_count = usize::from(*operator == MacroRepetitionOperator::OneOrMore);
                    if *operator == MacroRepetitionOperator::ZeroOrOne {
                        if !suffix.is_empty()
                            && Self::first_sequence_matches(
                                elements,
                                trees,
                                input_index,
                                state.input.source(),
                            )
                            && Self::first_sequence_matches(
                                suffix,
                                trees,
                                input_index,
                                state.input.source(),
                            )
                        {
                            return SequenceResult::Ambiguous;
                        }
                        let checkpoint = state.capture_log.len();
                        let path = state
                            .repetition_path
                            .iter()
                            .copied()
                            .chain([0])
                            .collect::<Vec<_>>();
                        let mut repeat_state = MatchState {
                            captures: &mut *state.captures,
                            capture_log: &mut *state.capture_log,
                            repetition_path: &path,
                            budget: &mut *state.budget,
                            input: state.input,
                            scope_bounds: state.scope_bounds.clone(),
                            depth: state.depth + 1,
                        };
                        match Self::match_sequence_until(
                            SequenceMatch {
                                matcher: elements,
                                trees,
                                input_index,
                                complete_sequence: false,
                                minimum_end,
                            },
                            &mut repeat_state,
                        ) {
                            SequenceResult::Matched(end) if end > input_index => {
                                input_index = end;
                            }
                            SequenceResult::Matched(_) | SequenceResult::Mismatch => {
                                Self::rollback_captures(
                                    state.captures,
                                    state.capture_log,
                                    checkpoint,
                                );
                            }
                            unsupported @ SequenceResult::Unsupported { .. } => {
                                return unsupported;
                            }
                            other => return other,
                        }
                        continue;
                    }
                    let mut count = 0;
                    let mut pending_separator_start = None;
                    loop {
                        if !suffix.is_empty()
                            && Self::first_sequence_matches(
                                elements,
                                trees,
                                input_index,
                                state.input.source(),
                            )
                            && Self::first_sequence_matches(
                                suffix,
                                trees,
                                input_index,
                                state.input.source(),
                            )
                        {
                            return SequenceResult::Ambiguous;
                        }
                        let checkpoint = state.capture_log.len();
                        let path = state
                            .repetition_path
                            .iter()
                            .copied()
                            .chain([count])
                            .collect::<Vec<_>>();
                        let mut repeat_state = MatchState {
                            captures: &mut *state.captures,
                            capture_log: &mut *state.capture_log,
                            repetition_path: &path,
                            budget: &mut *state.budget,
                            input: state.input,
                            scope_bounds: state.scope_bounds.clone(),
                            depth: state.depth + 1,
                        };
                        match Self::match_sequence_until(
                            SequenceMatch {
                                matcher: elements,
                                trees,
                                input_index,
                                complete_sequence: false,
                                minimum_end,
                            },
                            &mut repeat_state,
                        ) {
                            SequenceResult::Matched(end) if end > input_index => {
                                pending_separator_start = None;
                                input_index = end;
                                count += 1;
                                if minimum_end.is_some_and(|minimum| input_index >= minimum) {
                                    return SequenceResult::Matched(input_index);
                                }
                                if let Some(separator) = separator {
                                    match Self::separator_suffix_ambiguity(
                                        SeparatorProbe {
                                            elements,
                                            suffix,
                                            separator,
                                            trees,
                                            separator_index: input_index,
                                        },
                                        state,
                                    ) {
                                        Ok(true) => return SequenceResult::Ambiguous,
                                        Ok(false) => {}
                                        Err(result) => return result,
                                    }
                                    if !MacroFragmentParser::tree_matches_element(
                                        trees.get(input_index),
                                        separator,
                                        state.input.source(),
                                    ) {
                                        break;
                                    }
                                    pending_separator_start = Some(input_index);
                                    input_index += 1;
                                }
                            }
                            SequenceResult::Matched(_) | SequenceResult::Mismatch => {
                                Self::rollback_captures(
                                    state.captures,
                                    state.capture_log,
                                    checkpoint,
                                );
                                if let Some(separator_start) = pending_separator_start.take() {
                                    input_index = separator_start;
                                }
                                break;
                            }
                            unsupported @ SequenceResult::Unsupported { .. } => {
                                return unsupported;
                            }
                            other => return other,
                        }
                    }
                    if count < min_count {
                        return SequenceResult::Mismatch;
                    }
                }
            }
        }
        SequenceResult::Matched(input_index)
    }

    fn rollback_captures(
        captures: &mut BTreeMap<String, CaptureData>,
        capture_log: &mut Vec<CaptureUndo>,
        checkpoint: usize,
    ) {
        while capture_log.len() > checkpoint {
            let Some(undo) = capture_log.pop() else {
                break;
            };
            if undo.existed {
                if let Some(capture) = captures.get_mut(&undo.name) {
                    capture.occurrences.truncate(undo.previous_length);
                }
            } else {
                captures.remove(&undo.name);
            }
        }
    }

    fn separator_suffix_ambiguity(
        probe: SeparatorProbe<'_>,
        state: &mut MatchState<'_>,
    ) -> Result<bool, SequenceResult> {
        let SeparatorProbe {
            elements,
            suffix,
            separator,
            trees,
            separator_index,
        } = probe;
        if suffix.is_empty()
            || !MacroFragmentParser::tree_matches_element(
                trees.get(separator_index),
                separator,
                state.input.source(),
            )
        {
            return Ok(false);
        }
        let next_index = separator_index.saturating_add(1);
        if trees.get(next_index).is_none() {
            return Ok(false);
        }
        let minimum_end = next_index.saturating_add(1);
        let next_repetition_item =
            Self::probe_sequence_until(elements, trees, next_index, minimum_end, state)?;
        if !next_repetition_item {
            return Ok(false);
        }
        Self::probe_sequence_until(suffix, trees, separator_index, minimum_end, state)
    }

    fn probe_sequence_until(
        matcher: &[MacroMatcherElement],
        trees: &[MacroTokenTree],
        input_index: usize,
        minimum_end: usize,
        state: &mut MatchState<'_>,
    ) -> Result<bool, SequenceResult> {
        let mut captures = BTreeMap::new();
        let mut capture_log = Vec::new();
        let mut probe_state = MatchState {
            captures: &mut captures,
            capture_log: &mut capture_log,
            repetition_path: state.repetition_path,
            budget: &mut *state.budget,
            input: state.input,
            scope_bounds: state.scope_bounds.clone(),
            depth: state.depth,
        };
        match Self::match_sequence_until(
            SequenceMatch {
                matcher,
                trees,
                input_index,
                complete_sequence: false,
                minimum_end: Some(minimum_end),
            },
            &mut probe_state,
        ) {
            SequenceResult::Matched(end) => Ok(end >= minimum_end),
            SequenceResult::Ambiguous => Err(SequenceResult::Ambiguous),
            SequenceResult::BudgetExceeded => Err(SequenceResult::BudgetExceeded),
            SequenceResult::Mismatch | SequenceResult::Unsupported { .. } => Ok(false),
        }
    }

    fn first_sequence_matches(
        matcher: &[MacroMatcherElement],
        trees: &[MacroTokenTree],
        input_index: usize,
        source: &SourceFile,
    ) -> bool {
        let Some((first, rest)) = matcher.split_first() else {
            return false;
        };
        Self::element_matches(first, trees, input_index, source)
            || (matches!(
                first,
                MacroMatcherElement::Repetition {
                    operator: MacroRepetitionOperator::ZeroOrMore
                        | MacroRepetitionOperator::ZeroOrOne,
                    ..
                }
            ) && Self::first_sequence_matches(rest, trees, input_index, source))
    }

    fn element_matches(
        element: &MacroMatcherElement,
        trees: &[MacroTokenTree],
        input_index: usize,
        source: &SourceFile,
    ) -> bool {
        let tree = trees.get(input_index);
        match (tree, element) {
            (
                Some(tree),
                MacroMatcherElement::Token {
                    kind: expected,
                    bounds,
                },
            ) => Self::token_matches(expected, bounds, tree, source),
            (
                Some(MacroTokenTree::Group { delimiter, .. }),
                MacroMatcherElement::Group {
                    delimiter: expected,
                    ..
                },
            ) => delimiter == expected,
            (Some(tree), MacroMatcherElement::Metavariable { fragment, .. }) => match fragment {
                MacroFragmentSpecifier::TokenTree => true,
                MacroFragmentSpecifier::Block => tree.delimiter() == Some(Delimiter::Brace),
                MacroFragmentSpecifier::Ident => {
                    MacroFragmentParser::ident_fragment_end(trees, input_index).is_some()
                }
                MacroFragmentSpecifier::Lifetime => {
                    matches!(tree.kind(), Some(TokenKind::Lifetime(_)))
                }
                MacroFragmentSpecifier::Literal => {
                    MacroFragmentParser::literal_fragment_end(trees, input_index).is_some()
                }
                _ => !MacroFragmentParser::cannot_start_with(*fragment, Some(tree)),
            },
            (Some(_), MacroMatcherElement::Repetition { elements, .. }) => elements
                .first()
                .is_some_and(|element| Self::element_matches(element, trees, input_index, source)),
            _ => false,
        }
    }

    fn token_matches(
        expected_kind: &TokenKind,
        expected_bounds: &Range<usize>,
        tree: &MacroTokenTree,
        source: &SourceFile,
    ) -> bool {
        if tree.kind() != Some(expected_kind) {
            return false;
        }
        let expected_text = source.slice(expected_bounds.start, expected_bounds.end);
        let actual_bounds = tree.bounds();
        expected_text.is_some()
            && expected_text == source.slice(actual_bounds.start, actual_bounds.end)
    }
}

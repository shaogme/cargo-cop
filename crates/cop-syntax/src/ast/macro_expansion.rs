use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::Arc,
};

use crate::{
    MacroCapture, MacroCaptureCoverage, MacroDefinitionState, MacroInput, MacroInputParseResult,
    MacroMatcherBinding, MacroMatcherOutcome, MacroRepetitionOperator, MacroTranscriberElement,
    SourceFile,
};

const EXPANSION_OPERATION_BUDGET: usize = 100_000;
const EXPANSION_DEPTH_LIMIT: usize = 128;
const EXPANSION_TOKEN_LIMIT: usize = 20_000;
const EXPANSION_BYTE_LIMIT: usize = 1_000_000;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MacroExpansionFailure {
    InputUnavailable,
    NoMatchingArm,
    AmbiguousMatcher,
    MatcherIncomplete,
    CaptureUnsupported,
    CaptureInvalid,
    InvalidRepetition,
    InvalidTranscriber,
    UnsupportedTranscriber,
    OutputBudgetExceeded,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MacroTokenProvenance {
    Definition(Range<usize>),
    DefinitionSource {
        bounds: Range<usize>,
        source: Option<Arc<SourceFile>>,
    },
    Invocation(Range<usize>),
    DefinitionCrate {
        bounds: Range<usize>,
        crate_root: Option<String>,
    },
    Composite {
        origins: Vec<MacroTokenProvenance>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MacroExpansionToken {
    text: String,
    output_bounds: Range<usize>,
    provenance: MacroTokenProvenance,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MacroExpansion {
    text: String,
    selected_arm: usize,
    tokens: Vec<MacroExpansionToken>,
    operation_count: usize,
}

struct ExpansionState<'a> {
    source_text: &'a str,
    captures: BTreeMap<&'a str, &'a MacroCapture>,
    crate_root: Option<String>,
    text: String,
    tokens: Vec<MacroExpansionToken>,
    operations_left: usize,
    operation_count: usize,
}

struct ExpansionRequest<'a> {
    elements: &'a [MacroTranscriberElement],
    repetition_path: &'a mut Vec<usize>,
    depth: usize,
}

struct MatchedMacroInput<'a> {
    arm_index: usize,
    captures: &'a [MacroCapture],
    capture_coverage: MacroCaptureCoverage,
}

pub struct MacroExpander;

impl MacroExpansionToken {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn output_bounds(&self) -> Range<usize> {
        self.output_bounds.clone()
    }

    pub fn provenance(&self) -> &MacroTokenProvenance {
        &self.provenance
    }

    pub fn rebase(&self, output_bounds: Range<usize>, provenance: MacroTokenProvenance) -> Self {
        Self {
            text: self.text.clone(),
            output_bounds,
            provenance,
        }
    }
}

impl MacroExpansion {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn selected_arm(&self) -> usize {
        self.selected_arm
    }

    pub fn tokens(&self) -> &[MacroExpansionToken] {
        &self.tokens
    }

    pub fn tokens_for_output_range(&self, bounds: Range<usize>) -> Vec<&MacroExpansionToken> {
        self.tokens
            .iter()
            .filter(|token| {
                let token_bounds = token.output_bounds();
                if bounds.is_empty() {
                    token_bounds.start <= bounds.start && bounds.start <= token_bounds.end
                } else {
                    token_bounds.start < bounds.end && bounds.start < token_bounds.end
                }
            })
            .collect()
    }

    pub fn operation_count(&self) -> usize {
        self.operation_count
    }

    pub fn resolve_definition_crate(&mut self, resolution_root: &str) {
        let mut shift = 0isize;
        for token in &mut self.tokens {
            let MacroTokenProvenance::DefinitionCrate { .. } = &token.provenance else {
                continue;
            };
            let start = token.output_bounds.start;
            let end = token.output_bounds.end;
            let adjusted_start = start.saturating_add_signed(shift);
            let adjusted_end = end.saturating_add_signed(shift);
            self.text
                .replace_range(adjusted_start..adjusted_end, resolution_root);
            shift += resolution_root.len() as isize - (end - start) as isize;
            token.output_bounds = adjusted_start..adjusted_start + resolution_root.len();
            token.text = resolution_root.to_owned();
        }
    }
}

impl MacroExpander {
    pub fn expand(
        binding: &MacroMatcherBinding,
        input: &MacroInput,
        call_source: &SourceFile,
        definition_crate_root: Option<&str>,
    ) -> Result<MacroExpansion, MacroExpansionFailure> {
        match binding.state() {
            MacroDefinitionState::Invalid => {
                return Err(MacroExpansionFailure::InvalidTranscriber);
            }
            MacroDefinitionState::Incomplete => {
                return Err(MacroExpansionFailure::UnsupportedTranscriber);
            }
            MacroDefinitionState::Usable | MacroDefinitionState::Unsupported => {}
        }
        let matched = match input.status() {
            MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                arm_index,
                captures,
                capture_coverage,
            }) => MatchedMacroInput {
                arm_index: *arm_index,
                captures,
                capture_coverage: *capture_coverage,
            },
            MacroInputParseResult::Matcher(MacroMatcherOutcome::NoArm) => {
                return Err(MacroExpansionFailure::NoMatchingArm);
            }
            MacroInputParseResult::Matcher(MacroMatcherOutcome::Ambiguous) => {
                return Err(MacroExpansionFailure::AmbiguousMatcher);
            }
            MacroInputParseResult::Matcher(MacroMatcherOutcome::MatcherLimited { .. }) => {
                return Err(MacroExpansionFailure::MatcherIncomplete);
            }
            MacroInputParseResult::Matcher(MacroMatcherOutcome::BudgetExceeded) => {
                return Err(MacroExpansionFailure::OutputBudgetExceeded);
            }
            MacroInputParseResult::Matcher(MacroMatcherOutcome::InputMalformed)
            | MacroInputParseResult::Matcher(MacroMatcherOutcome::IdentityUncertain)
            | MacroInputParseResult::Matcher(MacroMatcherOutcome::DefinitionUnavailable(_)) => {
                return Err(MacroExpansionFailure::InputUnavailable);
            }
            _ => return Err(MacroExpansionFailure::InputUnavailable),
        };
        match matched.capture_coverage {
            MacroCaptureCoverage::Complete => {}
            MacroCaptureCoverage::Unsupported => {
                return Err(MacroExpansionFailure::CaptureUnsupported);
            }
            MacroCaptureCoverage::Invalid => return Err(MacroExpansionFailure::CaptureInvalid),
        }
        let arm = binding
            .arms()
            .get(matched.arm_index)
            .ok_or(MacroExpansionFailure::InputUnavailable)?;
        match arm.transcriber_state() {
            MacroDefinitionState::Usable => {}
            MacroDefinitionState::Unsupported | MacroDefinitionState::Incomplete => {
                return Err(MacroExpansionFailure::UnsupportedTranscriber);
            }
            MacroDefinitionState::Invalid => {
                return Err(MacroExpansionFailure::InvalidTranscriber);
            }
        }
        let mut state = ExpansionState {
            source_text: call_source.text(),
            captures: matched
                .captures
                .iter()
                .map(|capture| (capture.name(), capture))
                .collect(),
            crate_root: definition_crate_root.map(str::to_owned),
            text: String::new(),
            tokens: Vec::new(),
            operations_left: EXPANSION_OPERATION_BUDGET,
            operation_count: 0,
        };
        let mut repetition_path = Vec::new();
        state.emit_sequence(ExpansionRequest {
            elements: arm.transcriber(),
            repetition_path: &mut repetition_path,
            depth: 0,
        })?;
        Ok(MacroExpansion {
            text: state.text,
            selected_arm: matched.arm_index,
            tokens: state.tokens,
            operation_count: state.operation_count,
        })
    }
}

impl ExpansionState<'_> {
    fn emit_sequence(
        &mut self,
        request: ExpansionRequest<'_>,
    ) -> Result<(), MacroExpansionFailure> {
        if request.depth > EXPANSION_DEPTH_LIMIT {
            return Err(MacroExpansionFailure::OutputBudgetExceeded);
        }
        for element in request.elements {
            self.consume_operation()?;
            match element {
                MacroTranscriberElement::Token(token) => self.emit_definition_token(
                    token.text(),
                    token.leading_trivia(),
                    token.bounds(),
                )?,
                MacroTranscriberElement::Group {
                    open,
                    close,
                    elements,
                    ..
                } => {
                    self.emit_definition_token(open.text(), open.leading_trivia(), open.bounds())?;
                    self.emit_sequence(ExpansionRequest {
                        elements,
                        repetition_path: request.repetition_path,
                        depth: request.depth + 1,
                    })?;
                    self.emit_definition_token(
                        close.text(),
                        close.leading_trivia(),
                        close.bounds(),
                    )?;
                }
                MacroTranscriberElement::Metavariable { name, .. } => {
                    self.emit_capture(name, request.repetition_path)?;
                }
                MacroTranscriberElement::DollarCrate { bounds } => {
                    self.emit_token(
                        "$crate",
                        "",
                        MacroTokenProvenance::DefinitionCrate {
                            bounds: bounds.clone(),
                            crate_root: self.crate_root.clone(),
                        },
                    )?;
                }
                MacroTranscriberElement::Repetition {
                    elements,
                    separator,
                    operator,
                    ..
                } => {
                    let repetition_count =
                        self.repetition_count(elements, request.repetition_path)?;
                    match operator {
                        MacroRepetitionOperator::OneOrMore if repetition_count == 0 => {
                            return Err(MacroExpansionFailure::InvalidRepetition);
                        }
                        MacroRepetitionOperator::ZeroOrOne if repetition_count > 1 => {
                            return Err(MacroExpansionFailure::InvalidRepetition);
                        }
                        _ => {}
                    }
                    for index in 0..repetition_count {
                        if index > 0 {
                            if let Some(separator) = separator {
                                self.emit_definition_token(
                                    separator.text(),
                                    separator.leading_trivia(),
                                    separator.bounds(),
                                )?;
                            }
                        }
                        request.repetition_path.push(index);
                        self.emit_sequence(ExpansionRequest {
                            elements,
                            repetition_path: request.repetition_path,
                            depth: request.depth + 1,
                        })?;
                        request.repetition_path.pop();
                    }
                }
            }
        }
        Ok(())
    }

    fn emit_capture(
        &mut self,
        name: &str,
        repetition_path: &[usize],
    ) -> Result<(), MacroExpansionFailure> {
        let capture = self
            .captures
            .get(name)
            .ok_or(MacroExpansionFailure::CaptureInvalid)?;
        let occurrence = capture
            .occurrences()
            .iter()
            .find(|occurrence| occurrence.repetition_path() == repetition_path)
            .ok_or(MacroExpansionFailure::InvalidRepetition)?;
        let bounds = occurrence.bounds();
        let text = self
            .source_text
            .get(bounds.clone())
            .ok_or(MacroExpansionFailure::CaptureInvalid)?;
        self.emit_token(text, "", MacroTokenProvenance::Invocation(bounds))
    }

    fn repetition_count(
        &self,
        elements: &[MacroTranscriberElement],
        repetition_path: &[usize],
    ) -> Result<usize, MacroExpansionFailure> {
        let mut names = BTreeSet::new();
        Self::collect_repetition_names(elements, &mut names);
        if names.is_empty() {
            return Err(MacroExpansionFailure::InvalidRepetition);
        }
        let mut expected = None;
        for name in names {
            let capture = self
                .captures
                .get(name.as_str())
                .ok_or(MacroExpansionFailure::CaptureInvalid)?;
            let indices = capture
                .occurrences()
                .iter()
                .filter_map(|occurrence| {
                    let path = occurrence.repetition_path();
                    (path.starts_with(repetition_path) && path.len() > repetition_path.len())
                        .then(|| path[repetition_path.len()])
                })
                .collect::<BTreeSet<_>>();
            if let Some(previous) = &expected {
                if previous != &indices {
                    return Err(MacroExpansionFailure::InvalidRepetition);
                }
            } else {
                expected = Some(indices);
            }
        }
        let indices = expected.ok_or(MacroExpansionFailure::InvalidRepetition)?;
        if indices.iter().copied().ne(0..indices.len()) {
            return Err(MacroExpansionFailure::InvalidRepetition);
        }
        Ok(indices.len())
    }

    fn collect_repetition_names(
        elements: &[MacroTranscriberElement],
        names: &mut BTreeSet<String>,
    ) {
        for element in elements {
            match element {
                MacroTranscriberElement::Metavariable { name, .. } => {
                    names.insert(name.clone());
                }
                MacroTranscriberElement::Group { elements, .. }
                | MacroTranscriberElement::Repetition { elements, .. } => {
                    Self::collect_repetition_names(elements, names);
                }
                MacroTranscriberElement::Token(_) | MacroTranscriberElement::DollarCrate { .. } => {
                }
            }
        }
    }

    fn emit_definition_token(
        &mut self,
        text: &str,
        leading_trivia: &str,
        bounds: Range<usize>,
    ) -> Result<(), MacroExpansionFailure> {
        self.emit_token(
            text,
            leading_trivia,
            MacroTokenProvenance::Definition(bounds),
        )
    }

    fn emit_token(
        &mut self,
        token_text: &str,
        leading_trivia: &str,
        provenance: MacroTokenProvenance,
    ) -> Result<(), MacroExpansionFailure> {
        self.consume_operation()?;
        if self.tokens.len() >= EXPANSION_TOKEN_LIMIT {
            return Err(MacroExpansionFailure::OutputBudgetExceeded);
        }
        if !leading_trivia.is_empty() {
            self.text.push_str(leading_trivia);
        } else if !token_text.is_empty()
            && !self.text.is_empty()
            && !self.text.chars().last().is_some_and(char::is_whitespace)
        {
            self.text.push(' ');
        }
        let start = self.text.len();
        self.text.push_str(token_text);
        if self.text.len() > EXPANSION_BYTE_LIMIT {
            return Err(MacroExpansionFailure::OutputBudgetExceeded);
        }
        self.tokens.push(MacroExpansionToken {
            text: token_text.to_owned(),
            output_bounds: start..self.text.len(),
            provenance,
        });
        Ok(())
    }

    fn consume_operation(&mut self) -> Result<(), MacroExpansionFailure> {
        if self.operations_left == 0 {
            return Err(MacroExpansionFailure::OutputBudgetExceeded);
        }
        self.operations_left -= 1;
        self.operation_count += 1;
        Ok(())
    }
}

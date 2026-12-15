use cop_cfg::CfgExpression;
use cop_i18n::t;
use std::ops::Range;

use crate::{
    ast::{
        AstFactory, CfgCandidate, CoverageStatus, MacroAnalysisCoverage, MacroInputParseResult,
        ParseIssue, ParseIssueCode,
    },
    parser::{
        expression::{
            macro_profiles::{FragmentKind, ParsedMacroProfile},
            pratt::PrattParser,
        },
        patterns::PatternParser,
        token_cursor::TokenCursor,
        types::TypeParser,
    },
    recovery::Recovery,
    MacroInputLimit, MacroParserProfile, MacroProfileBinding, SourceFile, Token,
};

pub(super) struct MacroInputAnalysis;

impl MacroInputAnalysis {
    pub(super) fn profile_binding(
        bindings: &[MacroProfileBinding],
        call_start: usize,
        call_end: usize,
    ) -> Option<&MacroProfileBinding> {
        bindings
            .iter()
            .find(|binding| binding.call_bounds() == (call_start..call_end))
    }

    pub(super) fn report_unparsed(
        status: &MacroInputParseResult,
        input: Range<usize>,
        issues: &mut Vec<ParseIssue>,
    ) {
        let (code, message) = match status {
            MacroInputParseResult::InvalidGrammar => (
                ParseIssueCode::InvalidMacroGrammar,
                t!("syntax.macro_invalid_grammar"),
            ),
            MacroInputParseResult::Limited(MacroInputLimit::AssemblyOperand) => (
                ParseIssueCode::UnsupportedAssemblyOperand,
                t!("syntax.macro_assembly_operand_unsupported"),
            ),
            MacroInputParseResult::Limited(MacroInputLimit::CompilerVersion) => (
                ParseIssueCode::UnavailableMacroPath,
                t!("syntax.macro_path_unavailable_version"),
            ),
            MacroInputParseResult::Limited(MacroInputLimit::Target) => (
                ParseIssueCode::UnavailableMacroPath,
                t!("syntax.macro_path_unavailable_target"),
            ),
            MacroInputParseResult::Limited(MacroInputLimit::DependencyFeatureUnavailable) => (
                ParseIssueCode::UnavailableMacroPath,
                t!("syntax.macro_feature_unavailable"),
            ),
            MacroInputParseResult::Limited(MacroInputLimit::UnsupportedFragment) => (
                ParseIssueCode::UnsupportedMacroFragment,
                t!("syntax.macro_fragment_unsupported"),
            ),
            MacroInputParseResult::Limited(MacroInputLimit::UnsupportedVersion) => (
                ParseIssueCode::UnsupportedMacroFragment,
                t!("syntax.macro_version_unsupported"),
            ),
            MacroInputParseResult::ThirdPartyIdentityUnknown { .. }
            | MacroInputParseResult::Limited(MacroInputLimit::DependencyIdentity) => {
                (ParseIssueCode::OpaqueMacroInput, t!("syntax.macro_opaque"))
            }
            _ => (ParseIssueCode::OpaqueMacroInput, t!("syntax.macro_opaque")),
        };
        issues.push(AstFactory::macro_input_issue(code, input, message));
    }

    pub(super) fn unparsed_status(binding: Option<&MacroProfileBinding>) -> MacroInputParseResult {
        match binding {
            None => MacroInputParseResult::Unbound,
            Some(binding) if binding.external_dependency().is_some() => {
                let dependency = binding
                    .external_dependency()
                    .expect("external dependency was checked")
                    .to_owned();
                if binding.external_identity_is_uncertain() {
                    MacroInputParseResult::ExternalIdentityUncertain { dependency }
                } else {
                    MacroInputParseResult::ExternalDefinitionUnavailable { dependency }
                }
            }
            Some(binding) if binding.third_party_identity_unknown_dependency().is_some() => {
                MacroInputParseResult::ThirdPartyIdentityUnknown {
                    dependency: binding
                        .third_party_identity_unknown_dependency()
                        .expect("third-party identity was checked")
                        .to_owned(),
                }
            }
            Some(binding) => match binding.limit() {
                Some(limit) => MacroInputParseResult::Limited(limit),
                None if matches!(binding.grammar(), MacroParserProfile::Assembly(_)) => {
                    MacroInputParseResult::Limited(MacroInputLimit::AssemblyOperand)
                }
                None => MacroInputParseResult::InvalidGrammar,
            },
        }
    }

    pub(super) fn parsed_status(grammar: MacroParserProfile) -> MacroInputParseResult {
        MacroInputParseResult::Parsed(grammar)
    }

    pub(super) fn analysis_coverage(
        binding: Option<&MacroProfileBinding>,
        parser_limits: Vec<MacroInputLimit>,
    ) -> MacroAnalysisCoverage {
        let mut limits = binding
            .map(MacroProfileBinding::coverage_limits)
            .unwrap_or_default()
            .to_vec();
        if let Some(limit) = binding.and_then(MacroProfileBinding::limit) {
            if !limits.contains(&limit) {
                limits.push(limit);
            }
        }
        if binding
            .and_then(MacroProfileBinding::third_party_identity_unknown_dependency)
            .is_some()
            && !limits.contains(&MacroInputLimit::DependencyIdentity)
        {
            limits.push(MacroInputLimit::DependencyIdentity);
        }
        for limit in parser_limits {
            if !limits.contains(&limit) {
                limits.push(limit);
            }
        }
        if limits.is_empty() {
            MacroAnalysisCoverage::Complete
        } else {
            MacroAnalysisCoverage::Limited(limits)
        }
    }

    pub(super) fn parsed_coverage_status(coverage: &MacroAnalysisCoverage) -> CoverageStatus {
        if Self::unmodeled_effects(coverage).next().is_none() {
            CoverageStatus::Complete
        } else {
            CoverageStatus::Partial
        }
    }

    fn unmodeled_effects(
        coverage: &MacroAnalysisCoverage,
    ) -> impl Iterator<Item = MacroInputLimit> + '_ {
        let limits: &[_] = match coverage {
            MacroAnalysisCoverage::Complete => &[],
            MacroAnalysisCoverage::Limited(limits) => limits,
        };
        // File contents are not Rust syntax in include_str!/include_bytes!.
        // Source expansion (include!) has a distinct effect and diagnostic.
        limits
            .iter()
            .copied()
            .filter(|limit| *limit != MacroInputLimit::FileRead)
    }

    pub(super) fn report_parsed_coverage(
        bounds: Range<usize>,
        coverage: &MacroAnalysisCoverage,
        issues: &mut Vec<ParseIssue>,
    ) {
        let mut effects = Self::unmodeled_effects(coverage);
        let Some(first) = effects.next() else {
            return;
        };
        // include! already reports a dynamic source input.
        if first == MacroInputLimit::SourceExpansion {
            return;
        }
        let message = match (first, effects.next()) {
            (MacroInputLimit::LocalBinding, None) => t!("syntax.macro_expansion_binding"),
            (MacroInputLimit::ControlFlow, None) => t!("syntax.macro_expansion_branches"),
            (MacroInputLimit::FeatureVariant, None) => t!("syntax.macro_feature_unknown"),
            _ => t!("syntax.macro_expansion_limited"),
        };
        issues.push(AstFactory::macro_input_issue(
            ParseIssueCode::MacroExpansionLimited,
            bounds,
            message,
        ));
    }

    pub(super) fn cfg_candidate(
        grammar: Option<MacroParserProfile>,
        input: &Range<usize>,
        tokens: &[Token],
        source: &SourceFile,
    ) -> Option<CfgCandidate> {
        if grammar != Some(MacroParserProfile::Cfg) {
            return None;
        }
        let (input_start, input_end) =
            Self::input_bounds(tokens, input).unwrap_or((input.start, input.end));
        let Some(token_range) = Self::full_input_token_range(tokens, input) else {
            return Some(CfgCandidate::new(
                None,
                input_start..input_end,
                Some(input_start),
            ));
        };
        let Some(open) = tokens.get(token_range.start) else {
            return Some(CfgCandidate::new(
                None,
                input_start..input_end,
                Some(input_start),
            ));
        };
        let Some(close) = token_range
            .end
            .checked_sub(1)
            .and_then(|index| tokens.get(index))
        else {
            return Some(CfgCandidate::new(
                None,
                input_start..input_end,
                Some(input_start),
            ));
        };
        let predicate_start = open.end();
        let predicate_end = token_range
            .end
            .checked_sub(2)
            .filter(|index| *index > token_range.start)
            .and_then(|index| tokens.get(index))
            .filter(|token| Recovery::is_punctuation(token, ","))
            .map_or(close.start(), Token::start);
        let predicate_source = source.slice(predicate_start, predicate_end)?;
        match CfgExpression::parse_predicate_at(predicate_source, predicate_start) {
            Ok(predicate) => {
                let predicate_bounds = predicate.source_range();
                Some(CfgCandidate::new(Some(predicate), predicate_bounds, None))
            }
            Err(error) => {
                let start = error.offset().min(predicate_end);
                let end = start.saturating_add(1).min(predicate_end);
                Some(CfgCandidate::new(None, start..end, Some(error.offset())))
            }
        }
    }

    fn full_input_token_range(tokens: &[Token], input: &Range<usize>) -> Option<Range<usize>> {
        let start = tokens
            .iter()
            .position(|token| token.start() == input.start)?;
        let end = tokens
            .iter()
            .enumerate()
            .skip(start)
            .find(|(_, token)| token.end() == input.end)
            .map(|(index, _)| index + 1)?;
        (start < end).then_some(start..end)
    }

    fn input_bounds(tokens: &[Token], input: &Range<usize>) -> Option<(usize, usize)> {
        let range = Self::full_input_token_range(tokens, input)?;
        let start = tokens.get(range.start)?.end();
        let end = range
            .end
            .checked_sub(1)
            .and_then(|index| tokens.get(index))?
            .start();
        Some((start, end))
    }

    pub(super) fn validate_fragments(
        profile: &ParsedMacroProfile,
        source: &SourceFile,
        tokens: &[Token],
    ) -> bool {
        profile
            .fragments
            .iter()
            .all(|fragment| match fragment.kind {
                FragmentKind::Literal => true,
                FragmentKind::Expression => {
                    PrattParser::parse_complete(source, tokens, fragment.token_range.clone())
                        .is_ok()
                }
                FragmentKind::Pattern => {
                    PatternParser::parse_binding_range(tokens, fragment.token_range.clone()).is_ok()
                }
                FragmentKind::Type => {
                    TokenCursor::from_token_range(tokens, fragment.token_range.clone()).is_some_and(
                        |mut cursor| TypeParser::parse(&mut cursor).is_ok() && cursor.is_empty(),
                    )
                }
            })
    }
}

mod assembly;
mod builtins;
mod third_party;

pub(super) use super::pratt::PrattParser;

use std::ops::Range;

use crate::{
    ast::{FieldPathSyntax, PathSyntax, TypeSyntax},
    parser::token_cursor::TokenCursor,
    recovery::Recovery,
    MacroInputLimit, MacroParserProfile, RustEdition, SourceFile, Token, TokenKind,
};

use self::assembly::AssemblyMacroParser;

#[derive(Clone, Copy)]
pub(super) enum FragmentKind {
    Expression,
    Pattern,
    Literal,
    Type,
}

pub(super) struct MacroFragment {
    pub(super) kind: FragmentKind,
    pub(super) token_range: Range<usize>,
}

pub(super) struct OffsetOfSyntax {
    pub(super) type_syntax: TypeSyntax,
    pub(super) field_path: FieldPathSyntax,
}

pub(super) struct ParsedMacroProfile {
    pub(super) fragments: Vec<MacroFragment>,
    pub(super) select_arms: Vec<Range<usize>>,
    pub(super) offset_of: Option<Box<OffsetOfSyntax>>,
    pub(super) coverage_limits: Vec<MacroInputLimit>,
}

pub(super) enum MacroProfileParseOutcome {
    Parsed(ParsedMacroProfile),
    InvalidGrammar,
    InvalidGrammarAt(Range<usize>),
    Limited(MacroInputLimit),
}

pub(super) struct MacroSyntaxParseContext<'a> {
    pub(super) source: &'a SourceFile,
    pub(super) edition: Option<RustEdition>,
}

pub(super) struct MacroSyntaxParser;

impl MacroSyntaxParser {
    pub(super) fn parse(
        key: Option<MacroParserProfile>,
        path: &PathSyntax,
        input: &Range<usize>,
        tokens: &[Token],
        context: MacroSyntaxParseContext<'_>,
    ) -> MacroProfileParseOutcome {
        let Some(profile) = key else {
            return MacroProfileParseOutcome::InvalidGrammar;
        };
        if let MacroParserProfile::Log(log_profile) = profile {
            let Some(_) = path.segments().last() else {
                return MacroProfileParseOutcome::InvalidGrammar;
            };
            let Some(range) = Self::input_token_range(tokens, input) else {
                return MacroProfileParseOutcome::InvalidGrammar;
            };
            return match third_party::ThirdPartyMacroParser::parse_log(
                context.source,
                tokens,
                range,
                log_profile,
            ) {
                Ok(Some(parsed)) => MacroProfileParseOutcome::Parsed(parsed),
                Ok(None) => MacroProfileParseOutcome::InvalidGrammar,
                Err(limit) => MacroProfileParseOutcome::Limited(limit),
            };
        }
        if let MacroParserProfile::Tokio(profile) = profile {
            let Some(range) = Self::input_token_range(tokens, input) else {
                return MacroProfileParseOutcome::InvalidGrammar;
            };
            return third_party::ThirdPartyMacroParser::parse_tokio(
                context.source,
                tokens,
                range,
                profile,
            );
        }
        match Self::parse_non_log(profile, path, input, tokens, context) {
            Some(parsed) => MacroProfileParseOutcome::Parsed(parsed),
            None => MacroProfileParseOutcome::InvalidGrammar,
        }
    }

    fn parse_non_log(
        profile: MacroParserProfile,
        path: &PathSyntax,
        input: &Range<usize>,
        tokens: &[Token],
        context: MacroSyntaxParseContext<'_>,
    ) -> Option<ParsedMacroProfile> {
        let _ = path.segments().last()?;
        let range = Self::input_token_range(tokens, input)?;
        match profile {
            MacroParserProfile::Log(_) => None,
            MacroParserProfile::Tracing(profile) => {
                third_party::ThirdPartyMacroParser::parse_tracing(tokens, range, profile)
            }
            MacroParserProfile::Anyhow(profile) => {
                third_party::ThirdPartyMacroParser::parse_anyhow(
                    context.source,
                    tokens,
                    range,
                    profile,
                )
            }
            MacroParserProfile::Assembly(kind) => {
                let ranges = AssemblyMacroParser::parse(kind, tokens, range)?;
                Some(ParsedMacroProfile {
                    fragments: ranges.into_iter().map(Self::expression_fragment).collect(),
                    select_arms: Vec::new(),
                    offset_of: None,
                    coverage_limits: Vec::new(),
                })
            }
            profile => builtins::BuiltinMacroParser::parse(profile, context, tokens, range),
        }
    }

    pub(super) fn expressions(
        source: &SourceFile,
        tokens: &[Token],
        range: Range<usize>,
    ) -> Option<Vec<Range<usize>>> {
        let mut cursor = TokenCursor::from_token_range(tokens, range)?;
        let mut arguments = Vec::new();
        while !cursor.is_empty() {
            let start = cursor.index();
            PrattParser::parse_prefix(source, &mut cursor).ok()?;
            arguments.push(start..cursor.index());
            if !cursor.is_empty() && !cursor.consume_punctuation(",") {
                return None;
            }
        }
        Some(arguments)
    }

    pub(super) fn input_token_range(
        tokens: &[Token],
        input: &Range<usize>,
    ) -> Option<Range<usize>> {
        let start = tokens
            .iter()
            .position(|token| token.start() == input.start)?;
        let end = tokens
            .iter()
            .enumerate()
            .skip(start)
            .find(|(_, token)| token.end() == input.end)
            .map(|(index, _)| index + 1)?;
        (start + 1 < end).then_some(start + 1..end - 1)
    }

    pub(super) fn split_top_level(
        tokens: &[Token],
        range: Range<usize>,
        punctuation: &str,
    ) -> Vec<Range<usize>> {
        let mut segments = Vec::new();
        let mut segment_start = range.start;
        let mut index = range.start;
        let mut generic_depth = 0usize;
        while index < range.end {
            if generic_depth > 0 {
                if Self::is_angle_open(&tokens[index]) {
                    generic_depth += 1;
                } else if let Some(closes) = Self::angle_close_count(&tokens[index]) {
                    generic_depth = generic_depth.saturating_sub(closes);
                }
                index += 1;
                continue;
            }
            if Self::is_closure_start(tokens, range.start, segment_start, index) {
                if let Some(close) = Self::closure_parameter_end(tokens, range.end, index) {
                    index = close + 1;
                    continue;
                }
            }
            if matches!(tokens[index].kind(), TokenKind::OpenDelimiter(_)) {
                if let Some(close) =
                    Recovery::matching_delimiter(tokens, index).filter(|close| *close < range.end)
                {
                    index = close + 1;
                    continue;
                }
            }
            if Self::is_turbofish_angle_open(tokens, range.start, index) {
                generic_depth = 1;
                index += 1;
                continue;
            }
            if Recovery::is_punctuation(&tokens[index], punctuation) {
                segments.push(segment_start..index);
                segment_start = index + 1;
            }
            index += 1;
        }
        if segment_start < range.end {
            segments.push(segment_start..range.end);
        }
        segments
    }

    fn is_closure_start(
        tokens: &[Token],
        range_start: usize,
        segment_start: usize,
        index: usize,
    ) -> bool {
        if !Recovery::is_punctuation(&tokens[index], "|") {
            return false;
        }
        if index == range_start || index == segment_start {
            return true;
        }
        let previous = &tokens[index - 1];
        matches!(
            previous.kind(),
            TokenKind::Punctuation(punctuation)
                if matches!(
                    punctuation.as_str(),
                    "=" | "=>" | "," | ";" | ":" | "+" | "-" | "*" | "/" | "&&" | "||" | "!" | "?"
                )
        ) || matches!(
            previous.kind().word(),
            Some("move" | "async" | "return" | "break" | "yield")
        )
    }

    fn closure_parameter_end(tokens: &[Token], range_end: usize, start: usize) -> Option<usize> {
        let mut index = start + 1;
        while index < range_end {
            if matches!(tokens[index].kind(), TokenKind::OpenDelimiter(_)) {
                if let Some(close) =
                    Recovery::matching_delimiter(tokens, index).filter(|close| *close < range_end)
                {
                    index = close + 1;
                    continue;
                }
            }
            if Recovery::is_punctuation(&tokens[index], "|") {
                return Some(index);
            }
            index += 1;
        }
        None
    }

    pub(super) fn top_level_punctuation(
        tokens: &[Token],
        range: Range<usize>,
        punctuation: &str,
    ) -> Option<usize> {
        let mut index = range.start;
        let mut generic_depth = 0usize;
        while index < range.end {
            if generic_depth > 0 {
                if Self::is_angle_open(&tokens[index]) {
                    generic_depth += 1;
                } else if let Some(closes) = Self::angle_close_count(&tokens[index]) {
                    generic_depth = generic_depth.saturating_sub(closes);
                }
                index += 1;
                continue;
            }
            if matches!(tokens[index].kind(), TokenKind::OpenDelimiter(_)) {
                if let Some(close) =
                    Recovery::matching_delimiter(tokens, index).filter(|close| *close < range.end)
                {
                    index = close + 1;
                    continue;
                }
            }
            if Self::is_turbofish_angle_open(tokens, range.start, index) {
                generic_depth = 1;
                index += 1;
                continue;
            }
            if Recovery::is_punctuation(&tokens[index], punctuation) {
                return Some(index);
            }
            index += 1;
        }
        None
    }

    fn is_turbofish_angle_open(tokens: &[Token], range_start: usize, index: usize) -> bool {
        index > range_start
            && Self::is_angle_open(&tokens[index])
            && Recovery::is_punctuation(&tokens[index - 1], "::")
    }

    fn is_angle_open(token: &Token) -> bool {
        Recovery::is_punctuation(token, "<")
    }

    fn angle_close_count(token: &Token) -> Option<usize> {
        match token.kind() {
            TokenKind::Punctuation(value) if value == ">" => Some(1),
            TokenKind::Punctuation(value) if value == ">>" => Some(2),
            _ => None,
        }
    }

    pub(super) fn top_level_identifier(
        tokens: &[Token],
        range: Range<usize>,
        identifier: &str,
    ) -> Option<usize> {
        let mut index = range.start;
        while index < range.end {
            if matches!(tokens[index].kind(), TokenKind::OpenDelimiter(_)) {
                if let Some(close) =
                    Recovery::matching_delimiter(tokens, index).filter(|close| *close < range.end)
                {
                    index = close + 1;
                    continue;
                }
            }
            if tokens[index].kind().word() == Some(identifier) {
                return Some(index);
            }
            index += 1;
        }
        None
    }

    pub(super) fn byte_bounds(tokens: &[Token], range: Range<usize>) -> Range<usize> {
        let start = tokens.get(range.start).map_or(0, Token::start);
        let end = range
            .end
            .checked_sub(1)
            .and_then(|index| tokens.get(index))
            .map_or(start, Token::end);
        start..end
    }

    pub(super) fn is_identifier(token: &Token, expected: &str) -> bool {
        matches!(
            token.kind(),
            TokenKind::Identifier(name)
                | TokenKind::EditionKeyword(name)
                | TokenKind::ReservedKeyword(name)
                | TokenKind::WeakKeyword(name)
                if name == expected
        )
    }

    pub(super) fn literal_fragment(token_range: Range<usize>) -> MacroFragment {
        MacroFragment {
            kind: FragmentKind::Literal,
            token_range,
        }
    }

    pub(super) fn expression_fragment(token_range: Range<usize>) -> MacroFragment {
        MacroFragment {
            kind: FragmentKind::Expression,
            token_range,
        }
    }
}

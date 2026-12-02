mod assembly;

use std::ops::Range;

use crate::{
    ast::{FieldPathSegmentKind, FieldPathSegmentSyntax, FieldPathSyntax, PathSyntax, TypeSyntax},
    parser::{token_cursor::TokenCursor, types::TypeParser},
    recovery::Recovery,
    Delimiter, LiteralKind, MacroSyntaxProfile, RustEdition, SourceFile, Token, TokenKind,
};

use self::assembly::AssemblyMacroParser;

#[derive(Clone, Copy)]
pub(super) enum FragmentKind {
    Expression,
    Pattern,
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
    pub(super) offset_of: Option<OffsetOfSyntax>,
}

pub(super) struct MacroSyntaxParseContext<'a> {
    pub(super) source: &'a SourceFile,
    pub(super) edition: Option<RustEdition>,
}

pub(super) struct MacroSyntaxParser;

impl MacroSyntaxParser {
    pub(super) fn parse(
        key: Option<MacroSyntaxProfile>,
        path: &PathSyntax,
        input: &Range<usize>,
        tokens: &[Token],
        context: MacroSyntaxParseContext<'_>,
    ) -> Option<ParsedMacroProfile> {
        let _ = path.segments().last()?;
        let range = Self::input_token_range(tokens, input)?;
        let fragments = match key? {
            MacroSyntaxProfile::Assert => Self::assert_profile(tokens, range, 1),
            MacroSyntaxProfile::AssertEq | MacroSyntaxProfile::AssertNe => {
                Self::assert_profile(tokens, range, 2)
            }
            MacroSyntaxProfile::Matches => Self::matches_profile(tokens, range),
            MacroSyntaxProfile::Format => Self::format_profile(tokens, range, false),
            MacroSyntaxProfile::FormatLine => Self::format_line_profile(tokens, range),
            MacroSyntaxProfile::Panic => Self::panic_profile(tokens, range, context.edition),
            MacroSyntaxProfile::Write => Self::format_profile(tokens, range, true),
            MacroSyntaxProfile::Error => Self::error_profile(tokens, range),
            MacroSyntaxProfile::Vec => Self::vec_profile(tokens, range),
            MacroSyntaxProfile::Env => Self::env_profile(tokens, range),
            MacroSyntaxProfile::Json => Self::json_profile(tokens, range),
            MacroSyntaxProfile::StaticLoader => Self::static_loader_profile(tokens, range),
            MacroSyntaxProfile::SingleExpression => Self::single_expression_profile(tokens, range),
            MacroSyntaxProfile::StringLiteral => Self::string_literal_profile(tokens, range),
            MacroSyntaxProfile::OffsetOf => {
                return Self::offset_of_profile(tokens, range, context.source).map(|offset_of| {
                    ParsedMacroProfile {
                        fragments: Vec::new(),
                        offset_of: Some(offset_of),
                    }
                })
            }
            MacroSyntaxProfile::Assembly(kind) => {
                let ranges = AssemblyMacroParser::parse(kind, tokens, range)?;
                return Some(ParsedMacroProfile {
                    fragments: ranges.into_iter().map(Self::expression_fragment).collect(),
                    offset_of: None,
                });
            }
        }?;
        Some(ParsedMacroProfile {
            fragments,
            offset_of: None,
        })
    }

    fn single_expression_profile(
        tokens: &[Token],
        range: Range<usize>,
    ) -> Option<Vec<MacroFragment>> {
        if range.is_empty() || Self::top_level_punctuation(tokens, range.clone(), ",").is_some() {
            return None;
        }
        Some(vec![Self::expression_fragment(range)])
    }

    fn string_literal_profile(tokens: &[Token], range: Range<usize>) -> Option<Vec<MacroFragment>> {
        let literal = tokens.get(range.start)?;
        if !matches!(literal.kind(), TokenKind::Literal(LiteralKind::String)) {
            return None;
        }
        match range.len() {
            1 => Some(Vec::new()),
            2 if Recovery::is_punctuation(tokens.get(range.start + 1)?, ",") => Some(Vec::new()),
            _ => None,
        }
    }

    fn offset_of_profile(
        tokens: &[Token],
        range: Range<usize>,
        source: &SourceFile,
    ) -> Option<OffsetOfSyntax> {
        let mut cursor = TokenCursor::from_token_range(tokens, range)?;
        let type_syntax = TypeParser::parse(&mut cursor).ok()?;
        if !cursor.consume_punctuation(",") {
            return None;
        }
        let mut segments = vec![Self::field_path_segment(&mut cursor, source)?];
        while cursor.consume_punctuation(".") {
            segments.push(Self::field_path_segment(&mut cursor, source)?);
        }
        if cursor.consume_punctuation(",") && !cursor.is_empty() {
            return None;
        }
        if !cursor.is_empty() {
            return None;
        }
        let bounds = segments.first()?.bounds().start..segments.last()?.bounds().end;
        Some(OffsetOfSyntax {
            type_syntax,
            field_path: FieldPathSyntax::new(segments, bounds),
        })
    }

    fn field_path_segment(
        cursor: &mut TokenCursor<'_>,
        source: &SourceFile,
    ) -> Option<FieldPathSegmentSyntax> {
        let token = cursor.peek()?;
        let kind = match token.kind() {
            TokenKind::Identifier(name) => FieldPathSegmentKind::Named(name.clone()),
            TokenKind::Literal(LiteralKind::Number) => {
                let spelling = token.text(source);
                if !spelling
                    .chars()
                    .all(|character| character.is_ascii_digit() || character == '_')
                {
                    return None;
                }
                let digits = spelling.replace('_', "");
                if digits.is_empty() {
                    return None;
                }
                FieldPathSegmentKind::TupleIndex(digits.parse().ok()?)
            }
            _ => return None,
        };
        let bounds = token.start()..token.end();
        cursor.consume()?;
        Some(FieldPathSegmentSyntax::new(kind, bounds))
    }

    fn input_token_range(tokens: &[Token], input: &Range<usize>) -> Option<Range<usize>> {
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

    fn split_top_level(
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

    fn top_level_punctuation(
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

    fn top_level_identifier(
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
            if matches!(tokens[index].kind(), TokenKind::Identifier(value) if value == identifier) {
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

    fn static_loader_profile(tokens: &[Token], range: Range<usize>) -> Option<Vec<MacroFragment>> {
        let equal = Self::top_level_punctuation(tokens, range.clone(), "=")?;
        if equal != range.start + 2
            || !Self::is_identifier(&tokens[range.start], "static")
            || !matches!(tokens[range.start + 1].kind(), TokenKind::Identifier(_))
            || equal + 1 >= range.end
            || !matches!(
                tokens[equal + 1].kind(),
                TokenKind::OpenDelimiter(Delimiter::Brace)
            )
            || Recovery::matching_delimiter(tokens, equal + 1) != Some(range.end - 1)
        {
            return None;
        }
        let fields = Self::split_top_level(tokens, equal + 2..range.end - 1, ",");
        let mut fragments = Vec::new();
        for field in fields {
            let colon = Self::top_level_punctuation(tokens, field.clone(), ":")?;
            if colon != field.start + 1
                || !matches!(tokens[field.start].kind(), TokenKind::Identifier(_))
                || colon + 1 >= field.end
            {
                return None;
            }
            fragments.push(Self::expression_fragment(colon + 1..field.end));
        }
        Some(fragments)
    }

    fn is_identifier(token: &Token, expected: &str) -> bool {
        matches!(
            token.kind(),
            TokenKind::Identifier(name)
                | TokenKind::EditionKeyword(name)
                | TokenKind::ReservedKeyword(name)
                | TokenKind::WeakKeyword(name)
                if name == expected
        )
    }

    fn assert_profile(
        tokens: &[Token],
        range: Range<usize>,
        required: usize,
    ) -> Option<Vec<MacroFragment>> {
        let arguments = Self::split_top_level(tokens, range, ",");
        if arguments.len() < required {
            return None;
        }
        let mut fragments = arguments
            .iter()
            .take(required)
            .map(|argument| Self::expression_fragment(argument.clone()))
            .collect::<Vec<_>>();
        if arguments.len() > required {
            fragments.extend(Self::format_tail(tokens, &arguments[required..])?);
        }
        Some(fragments)
    }

    fn matches_profile(tokens: &[Token], range: Range<usize>) -> Option<Vec<MacroFragment>> {
        let arguments = Self::split_top_level(tokens, range, ",");
        if arguments.len() != 2 {
            return None;
        }
        let guard = Self::top_level_identifier(tokens, arguments[1].clone(), "if");
        let pattern_end = guard.unwrap_or(arguments[1].end);
        if arguments[1].start == pattern_end {
            return None;
        }
        let mut fragments = vec![
            Self::expression_fragment(arguments[0].clone()),
            MacroFragment {
                kind: FragmentKind::Pattern,
                token_range: arguments[1].start..pattern_end,
            },
        ];
        if let Some(guard_index) = guard {
            if guard_index + 1 >= arguments[1].end {
                return None;
            }
            fragments.push(Self::expression_fragment(guard_index + 1..arguments[1].end));
        }
        Some(fragments)
    }

    fn format_profile(
        tokens: &[Token],
        range: Range<usize>,
        has_target: bool,
    ) -> Option<Vec<MacroFragment>> {
        let mut arguments = Self::split_top_level(tokens, range.clone(), ",");
        if has_target {
            if arguments.len() < 2 {
                return None;
            }
        } else if arguments.is_empty() {
            return None;
        }
        let mut fragments = Vec::new();
        if has_target {
            fragments.push(Self::expression_fragment(arguments.remove(0)));
        }
        fragments.extend(Self::format_tail(tokens, &arguments)?);
        Some(fragments)
    }

    fn format_line_profile(tokens: &[Token], range: Range<usize>) -> Option<Vec<MacroFragment>> {
        if range.is_empty() {
            return Some(Vec::new());
        }
        Self::format_profile(tokens, range, false)
    }

    fn panic_profile(
        tokens: &[Token],
        range: Range<usize>,
        edition: Option<RustEdition>,
    ) -> Option<Vec<MacroFragment>> {
        if range.is_empty() {
            return Some(Vec::new());
        }
        let arguments = Self::split_top_level(tokens, range.clone(), ",");
        if arguments.len() == 1 && !matches!(edition, Some(RustEdition::E2021 | RustEdition::E2024))
        {
            return Some(vec![Self::expression_fragment(arguments[0].clone())]);
        }
        Self::format_profile(tokens, range, false)
    }

    fn error_profile(tokens: &[Token], range: Range<usize>) -> Option<Vec<MacroFragment>> {
        let mut arguments = Self::split_top_level(tokens, range.clone(), ",");
        if arguments.first().is_some_and(|argument| {
            Self::top_level_punctuation(tokens, argument.clone(), ":").is_some()
        }) {
            let target = arguments.first()?.clone();
            let colon = Self::top_level_punctuation(tokens, target.clone(), ":")?;
            if colon + 1 >= target.end {
                return None;
            }
            let target_value = colon + 1..target.end;
            arguments.remove(0);
            if arguments.is_empty() {
                return None;
            }
            let mut fragments = vec![Self::expression_fragment(target_value)];
            fragments.extend(Self::format_tail(tokens, &arguments)?);
            return Some(fragments);
        }
        Self::format_profile(tokens, range, false)
    }

    fn vec_profile(tokens: &[Token], range: Range<usize>) -> Option<Vec<MacroFragment>> {
        let arguments = Self::split_top_level(tokens, range.clone(), ",");
        if arguments.len() == 1 {
            if let Some(separator) = Self::top_level_punctuation(tokens, arguments[0].clone(), ";")
            {
                if separator == arguments[0].start || separator + 1 >= arguments[0].end {
                    return None;
                }
                return Some(vec![
                    Self::expression_fragment(arguments[0].start..separator),
                    Self::expression_fragment(separator + 1..arguments[0].end),
                ]);
            }
        }
        if arguments.is_empty() {
            return Some(Vec::new());
        }
        Some(
            arguments
                .into_iter()
                .map(Self::expression_fragment)
                .collect(),
        )
    }

    fn env_profile(tokens: &[Token], range: Range<usize>) -> Option<Vec<MacroFragment>> {
        let arguments = Self::split_top_level(tokens, range, ",");
        if !(1..=2).contains(&arguments.len())
            || arguments.iter().any(|argument| {
                argument.end != argument.start + 1
                    || !matches!(
                        tokens[argument.start].kind(),
                        TokenKind::Literal(LiteralKind::String)
                    )
            })
        {
            return None;
        }
        Some(Vec::new())
    }

    fn json_profile(tokens: &[Token], range: Range<usize>) -> Option<Vec<MacroFragment>> {
        let mut fragments = Vec::new();
        Self::collect_json_value(tokens, range, &mut fragments).then_some(fragments)
    }

    fn collect_json_value(
        tokens: &[Token],
        range: Range<usize>,
        fragments: &mut Vec<MacroFragment>,
    ) -> bool {
        if range.is_empty() {
            return false;
        }
        if range.end == range.start + 1 {
            let token = &tokens[range.start];
            if matches!(token.kind(), TokenKind::Identifier(value) if value == "null") {
                return true;
            }
            if matches!(token.kind(), TokenKind::Literal(_))
                || Self::is_identifier(token, "true")
                || Self::is_identifier(token, "false")
            {
                fragments.push(Self::expression_fragment(range));
                return true;
            }
        }
        if matches!(tokens[range.start].kind(), TokenKind::OpenDelimiter(_))
            && Recovery::matching_delimiter(tokens, range.start) == Some(range.end - 1)
        {
            match tokens[range.start].kind() {
                TokenKind::OpenDelimiter(Delimiter::Brace) => {
                    let fields = Self::split_top_level(tokens, range.start + 1..range.end - 1, ",");
                    for field in fields {
                        let Some(colon) = Self::top_level_punctuation(tokens, field.clone(), ":")
                        else {
                            return false;
                        };
                        if colon == field.start || colon + 1 >= field.end {
                            return false;
                        }
                        if !Self::collect_json_value(tokens, colon + 1..field.end, fragments) {
                            return false;
                        }
                    }
                    return true;
                }
                TokenKind::OpenDelimiter(Delimiter::Bracket) => {
                    let values = Self::split_top_level(tokens, range.start + 1..range.end - 1, ",");
                    return values
                        .into_iter()
                        .all(|value| Self::collect_json_value(tokens, value, fragments));
                }
                TokenKind::OpenDelimiter(Delimiter::Parenthesis) => {}
                _ => return false,
            }
        }
        fragments.push(Self::expression_fragment(range));
        true
    }

    fn format_tail(tokens: &[Token], arguments: &[Range<usize>]) -> Option<Vec<MacroFragment>> {
        let format = arguments.first()?;
        if format.end != format.start + 1
            || !matches!(
                tokens[format.start].kind(),
                TokenKind::Literal(LiteralKind::String)
            )
        {
            return None;
        }
        arguments
            .iter()
            .skip(1)
            .map(|argument| Self::named_argument(tokens, argument.clone()))
            .collect()
    }

    fn named_argument(tokens: &[Token], range: Range<usize>) -> Option<MacroFragment> {
        if let Some(equal) = Self::top_level_punctuation(tokens, range.clone(), "=") {
            if equal == range.start || equal + 1 >= range.end {
                return None;
            }
            return Some(Self::expression_fragment(equal + 1..range.end));
        }
        Some(Self::expression_fragment(range))
    }

    fn expression_fragment(token_range: Range<usize>) -> MacroFragment {
        MacroFragment {
            kind: FragmentKind::Expression,
            token_range,
        }
    }
}

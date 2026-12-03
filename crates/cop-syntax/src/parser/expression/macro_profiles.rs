mod assembly;

use std::ops::Range;

use crate::{
    ast::{FieldPathSegmentKind, FieldPathSegmentSyntax, FieldPathSyntax, PathSyntax, TypeSyntax},
    parser::{token_cursor::TokenCursor, types::TypeParser},
    recovery::Recovery,
    Delimiter, LiteralKind, MacroGrammar, RustEdition, SourceFile, Token, TokenKind,
};

use self::assembly::AssemblyMacroParser;
use super::pratt::PrattParser;

#[derive(Clone, Copy)]
pub(super) enum FragmentKind {
    Expression,
    Pattern,
    Literal,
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
        key: Option<MacroGrammar>,
        path: &PathSyntax,
        input: &Range<usize>,
        tokens: &[Token],
        context: MacroSyntaxParseContext<'_>,
    ) -> Option<ParsedMacroProfile> {
        let _ = path.segments().last()?;
        let range = Self::input_token_range(tokens, input)?;
        let fragments = match key? {
            MacroGrammar::Assert => Self::assert_profile(context, tokens, range, 1),
            MacroGrammar::AssertEq | MacroGrammar::AssertNe => {
                Self::assert_profile(context, tokens, range, 2)
            }
            MacroGrammar::Matches => Self::matches_profile(context.source, tokens, range, false),
            MacroGrammar::AssertMatches => {
                Self::matches_profile(context.source, tokens, range, true)
            }
            MacroGrammar::Format => Self::format_profile(context.source, tokens, range, false),
            MacroGrammar::FormatLine => Self::format_line_profile(context.source, tokens, range),
            MacroGrammar::Panic => Self::panic_profile(context, tokens, range),
            MacroGrammar::Cfg | MacroGrammar::CfgSelect | MacroGrammar::ThreadLocal => None,
            MacroGrammar::Tokens => Some(Vec::new()),
            MacroGrammar::Empty => range.is_empty().then(Vec::new),
            MacroGrammar::Expressions => Some(
                Self::expressions(context.source, tokens, range)?
                    .into_iter()
                    .map(Self::expression_fragment)
                    .collect(),
            ),
            MacroGrammar::Literals => Self::literal_list(tokens, range),
            MacroGrammar::Include | MacroGrammar::SingleTrailing => {
                let arguments = Self::expressions(context.source, tokens, range)?;
                (arguments.len() == 1)
                    .then(|| vec![Self::expression_fragment(arguments[0].clone())])
            }
            MacroGrammar::Unreachable => Self::panic_profile(context, tokens, range),
            MacroGrammar::WriteLine => {
                let arguments = Self::expressions(context.source, tokens, range.clone())?;
                if arguments.len() == 1 {
                    Some(vec![Self::expression_fragment(arguments[0].clone())])
                } else {
                    Self::format_profile(context.source, tokens, range, true)
                }
            }
            MacroGrammar::Write => Self::format_profile(context.source, tokens, range, true),
            MacroGrammar::Error => Self::error_profile(context.source, tokens, range),
            MacroGrammar::Vec => Self::vec_profile(context.source, tokens, range),
            MacroGrammar::Env => Self::env_profile(tokens, range),
            MacroGrammar::Json => Self::json_profile(tokens, range),
            MacroGrammar::StaticLoader => Self::static_loader_profile(tokens, range),
            MacroGrammar::SingleExpression => {
                (!range.is_empty()).then(|| vec![Self::expression_fragment(range)])
            }
            MacroGrammar::StringLiteral => Self::string_literal_profile(tokens, range),
            MacroGrammar::OffsetOf => {
                return Self::offset_of_profile(tokens, range, context.source).map(|offset_of| {
                    ParsedMacroProfile {
                        fragments: Vec::new(),
                        offset_of: Some(offset_of),
                    }
                })
            }
            MacroGrammar::Assembly(kind) => {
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

    fn expressions(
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

    fn string_literal_profile(tokens: &[Token], range: Range<usize>) -> Option<Vec<MacroFragment>> {
        let literal = tokens.get(range.start)?;
        if !matches!(literal.kind(), TokenKind::Literal(LiteralKind::String)) {
            return None;
        }
        match range.len() {
            1 => Some(vec![Self::literal_fragment(range)]),
            2 if Recovery::is_punctuation(tokens.get(range.start + 1)?, ",") => {
                Some(vec![Self::literal_fragment(range.start..range.start + 1)])
            }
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
        context: MacroSyntaxParseContext<'_>,
        tokens: &[Token],
        range: Range<usize>,
        required: usize,
    ) -> Option<Vec<MacroFragment>> {
        let arguments = Self::expressions(context.source, tokens, range)?;
        if arguments.len() < required {
            return None;
        }
        let mut fragments = arguments
            .iter()
            .take(required)
            .map(|argument| Self::expression_fragment(argument.clone()))
            .collect::<Vec<_>>();
        if arguments.len() > required {
            let tail = &arguments[required..];
            if tail.len() == 1
                && !matches!(
                    context.edition,
                    Some(RustEdition::E2021 | RustEdition::E2024)
                )
            {
                fragments.push(Self::expression_fragment(tail[0].clone()));
            } else {
                fragments.extend(Self::format_tail(tokens, tail)?);
            }
        }
        Some(fragments)
    }

    fn matches_profile(
        source: &SourceFile,
        tokens: &[Token],
        range: Range<usize>,
        message: bool,
    ) -> Option<Vec<MacroFragment>> {
        let mut cursor = TokenCursor::from_token_range(tokens, range.clone())?;
        PrattParser::parse_prefix(source, &mut cursor).ok()?;
        let expression = range.start..cursor.index();
        if !cursor.consume_punctuation(",") {
            return None;
        }
        let start = cursor.index();
        let separator =
            Self::top_level_punctuation(tokens, start..range.end, ",").unwrap_or(range.end);
        let guard = Self::top_level_identifier(tokens, start..separator, "if");
        let pattern_end = guard.unwrap_or(separator);
        if start == pattern_end {
            return None;
        }
        let mut fragments = vec![
            Self::expression_fragment(expression),
            MacroFragment {
                kind: FragmentKind::Pattern,
                token_range: start..pattern_end,
            },
        ];
        let mut tail_start = separator;
        if let Some(guard) = guard {
            let mut cursor = TokenCursor::from_token_range(tokens, guard + 1..range.end)?;
            PrattParser::parse_prefix(source, &mut cursor).ok()?;
            tail_start = cursor.index();
            fragments.push(Self::expression_fragment(guard + 1..tail_start));
        }
        if tail_start < range.end {
            if !Recovery::is_punctuation(&tokens[tail_start], ",") {
                return None;
            }
            let tail = Self::expressions(source, tokens, tail_start + 1..range.end)?;
            if !tail.is_empty() {
                if !message {
                    return None;
                }
                fragments.extend(Self::format_tail(tokens, &tail)?);
            }
        }
        Some(fragments)
    }

    fn literal_list(tokens: &[Token], range: Range<usize>) -> Option<Vec<MacroFragment>> {
        Self::split_top_level(tokens, range, ",")
            .into_iter()
            .map(|part| {
                let is_literal = match &tokens[part.clone()] {
                    [literal] => {
                        matches!(
                            literal.kind(),
                            TokenKind::Literal(
                                LiteralKind::Number | LiteralKind::String | LiteralKind::Character
                            )
                        ) || Self::is_identifier(literal, "true")
                            || Self::is_identifier(literal, "false")
                    }
                    [minus, number] => {
                        Recovery::is_punctuation(minus, "-")
                            && matches!(number.kind(), TokenKind::Literal(LiteralKind::Number))
                    }
                    _ => false,
                };
                is_literal.then(|| Self::literal_fragment(part))
            })
            .collect()
    }

    fn format_profile(
        source: &SourceFile,
        tokens: &[Token],
        range: Range<usize>,
        has_target: bool,
    ) -> Option<Vec<MacroFragment>> {
        let mut arguments = Self::expressions(source, tokens, range)?;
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

    fn format_line_profile(
        source: &SourceFile,
        tokens: &[Token],
        range: Range<usize>,
    ) -> Option<Vec<MacroFragment>> {
        if range.is_empty() {
            return Some(Vec::new());
        }
        Self::format_profile(source, tokens, range, false)
    }

    fn panic_profile(
        context: MacroSyntaxParseContext<'_>,
        tokens: &[Token],
        range: Range<usize>,
    ) -> Option<Vec<MacroFragment>> {
        if range.is_empty() {
            return Some(Vec::new());
        }
        let arguments = Self::expressions(context.source, tokens, range)?;
        if arguments.len() == 1
            && !matches!(
                context.edition,
                Some(RustEdition::E2021 | RustEdition::E2024)
            )
        {
            return Some(vec![Self::expression_fragment(arguments[0].clone())]);
        }
        Self::format_tail(tokens, &arguments)
    }

    fn error_profile(
        source: &SourceFile,
        tokens: &[Token],
        range: Range<usize>,
    ) -> Option<Vec<MacroFragment>> {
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
        Self::format_profile(source, tokens, range, false)
    }

    fn vec_profile(
        source: &SourceFile,
        tokens: &[Token],
        range: Range<usize>,
    ) -> Option<Vec<MacroFragment>> {
        if let Some(separator) = Self::top_level_punctuation(tokens, range.clone(), ";") {
            return Some(vec![
                Self::expression_fragment(range.start..separator),
                Self::expression_fragment(separator + 1..range.end),
            ]);
        }
        Some(
            Self::expressions(source, tokens, range)?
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
        Some(arguments.into_iter().map(Self::literal_fragment).collect())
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
        let mut fragments = vec![Self::literal_fragment(format.clone())];
        for argument in &arguments[1..] {
            fragments.push(Self::named_argument(tokens, argument.clone())?);
        }
        Some(fragments)
    }

    fn named_argument(tokens: &[Token], range: Range<usize>) -> Option<MacroFragment> {
        if let Some(equal) = Self::top_level_punctuation(tokens, range.clone(), "=") {
            if equal == range.start + 1
                && equal + 1 < range.end
                && matches!(tokens[range.start].kind(), TokenKind::Identifier(_))
            {
                return Some(Self::expression_fragment(equal + 1..range.end));
            }
        }
        Some(Self::expression_fragment(range))
    }

    fn literal_fragment(token_range: Range<usize>) -> MacroFragment {
        MacroFragment {
            kind: FragmentKind::Literal,
            token_range,
        }
    }

    fn expression_fragment(token_range: Range<usize>) -> MacroFragment {
        MacroFragment {
            kind: FragmentKind::Expression,
            token_range,
        }
    }
}

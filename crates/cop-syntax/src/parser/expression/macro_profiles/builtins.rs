use std::ops::Range;

use crate::{
    ast::{FieldPathSegmentKind, FieldPathSegmentSyntax, FieldPathSyntax},
    parser::{token_cursor::TokenCursor, types::TypeParser},
    recovery::Recovery,
    Delimiter, LiteralKind, MacroParserProfile, RustEdition, SourceFile, Token, TokenKind,
};

use super::{
    FragmentKind, MacroFragment, MacroSyntaxParseContext, MacroSyntaxParser, OffsetOfSyntax,
    ParsedMacroProfile, PrattParser,
};

pub(super) struct BuiltinMacroParser;

impl BuiltinMacroParser {
    pub(super) fn parse(
        profile: MacroParserProfile,
        context: MacroSyntaxParseContext<'_>,
        tokens: &[Token],
        range: Range<usize>,
    ) -> Option<ParsedMacroProfile> {
        let fragments = match profile {
            MacroParserProfile::Assert => Self::assert_profile(context, tokens, range, 1),
            MacroParserProfile::AssertEq | MacroParserProfile::AssertNe => {
                Self::assert_profile(context, tokens, range, 2)
            }
            MacroParserProfile::Matches => {
                Self::matches_profile(context.source, tokens, range, false)
            }
            MacroParserProfile::AssertMatches => {
                Self::matches_profile(context.source, tokens, range, true)
            }
            MacroParserProfile::Format => {
                Self::format_profile(context.source, tokens, range, false)
            }
            MacroParserProfile::FormatLine => {
                Self::format_line_profile(context.source, tokens, range)
            }
            MacroParserProfile::Panic | MacroParserProfile::Unreachable => {
                Self::panic_profile(context, tokens, range)
            }
            MacroParserProfile::Cfg
            | MacroParserProfile::CfgSelect
            | MacroParserProfile::ThreadLocal => return None,
            MacroParserProfile::Tokens => Some(Vec::new()),
            MacroParserProfile::Empty => range.is_empty().then(Vec::new),
            MacroParserProfile::Expressions => Some(
                MacroSyntaxParser::expressions(context.source, tokens, range)?
                    .into_iter()
                    .map(MacroSyntaxParser::expression_fragment)
                    .collect(),
            ),
            MacroParserProfile::Literals => Self::literal_list(tokens, range),
            MacroParserProfile::Include | MacroParserProfile::SingleTrailing => {
                let arguments = MacroSyntaxParser::expressions(context.source, tokens, range)?;
                (arguments.len() == 1)
                    .then(|| vec![MacroSyntaxParser::expression_fragment(arguments[0].clone())])
            }
            MacroParserProfile::WriteLine => {
                let arguments =
                    MacroSyntaxParser::expressions(context.source, tokens, range.clone())?;
                if arguments.len() == 1 {
                    Some(vec![MacroSyntaxParser::expression_fragment(
                        arguments[0].clone(),
                    )])
                } else {
                    Self::format_profile(context.source, tokens, range, true)
                }
            }
            MacroParserProfile::Write => Self::format_profile(context.source, tokens, range, true),
            MacroParserProfile::Error => Self::error_profile(context.source, tokens, range),
            MacroParserProfile::Vec => Self::vec_profile(context.source, tokens, range),
            MacroParserProfile::Env => Self::env_profile(tokens, range),
            MacroParserProfile::Json => Self::json_profile(tokens, range),
            MacroParserProfile::StaticLoader => Self::static_loader_profile(tokens, range),
            MacroParserProfile::SingleExpression => {
                (!range.is_empty()).then(|| vec![MacroSyntaxParser::expression_fragment(range)])
            }
            MacroParserProfile::StringLiteral => Self::string_literal_profile(tokens, range),
            MacroParserProfile::OffsetOf => {
                let offset_of = Self::offset_of_profile(tokens, range, context.source)?;
                return Some(ParsedMacroProfile {
                    fragments: Vec::new(),
                    select_arms: Vec::new(),
                    offset_of: Some(Box::new(offset_of)),
                    coverage_limits: Vec::new(),
                });
            }
            MacroParserProfile::Log(_)
            | MacroParserProfile::Tracing(_)
            | MacroParserProfile::Anyhow(_)
            | MacroParserProfile::Tokio(_)
            | MacroParserProfile::Assembly(_) => return None,
        }?;
        Some(ParsedMacroProfile {
            fragments,
            select_arms: Vec::new(),
            offset_of: None,
            coverage_limits: Vec::new(),
        })
    }

    fn string_literal_profile(tokens: &[Token], range: Range<usize>) -> Option<Vec<MacroFragment>> {
        let literal = tokens.get(range.start)?;
        if !matches!(literal.kind(), TokenKind::Literal(LiteralKind::String)) {
            return None;
        }
        match range.len() {
            1 => Some(vec![MacroSyntaxParser::literal_fragment(range)]),
            2 if Recovery::is_punctuation(tokens.get(range.start + 1)?, ",") => {
                Some(vec![MacroSyntaxParser::literal_fragment(
                    range.start..range.start + 1,
                )])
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

    fn static_loader_profile(tokens: &[Token], range: Range<usize>) -> Option<Vec<MacroFragment>> {
        let equal = MacroSyntaxParser::top_level_punctuation(tokens, range.clone(), "=")?;
        if equal != range.start + 2
            || !MacroSyntaxParser::is_identifier(&tokens[range.start], "static")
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
        let fields = MacroSyntaxParser::split_top_level(tokens, equal + 2..range.end - 1, ",");
        let mut fragments = Vec::new();
        for field in fields {
            let colon = MacroSyntaxParser::top_level_punctuation(tokens, field.clone(), ":")?;
            if colon != field.start + 1
                || !matches!(tokens[field.start].kind(), TokenKind::Identifier(_))
                || colon + 1 >= field.end
            {
                return None;
            }
            fragments.push(MacroSyntaxParser::expression_fragment(colon + 1..field.end));
        }
        Some(fragments)
    }

    fn assert_profile(
        context: MacroSyntaxParseContext<'_>,
        tokens: &[Token],
        range: Range<usize>,
        required: usize,
    ) -> Option<Vec<MacroFragment>> {
        let arguments = MacroSyntaxParser::expressions(context.source, tokens, range)?;
        if arguments.len() < required {
            return None;
        }
        let mut fragments = arguments
            .iter()
            .take(required)
            .map(|argument| MacroSyntaxParser::expression_fragment(argument.clone()))
            .collect::<Vec<_>>();
        if arguments.len() > required {
            let tail = &arguments[required..];
            if tail.len() == 1
                && !matches!(
                    context.edition,
                    Some(RustEdition::E2021 | RustEdition::E2024)
                )
            {
                fragments.push(MacroSyntaxParser::expression_fragment(tail[0].clone()));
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
        let separator = MacroSyntaxParser::top_level_punctuation(tokens, start..range.end, ",")
            .unwrap_or(range.end);
        let guard = MacroSyntaxParser::top_level_identifier(tokens, start..separator, "if");
        let pattern_end = guard.unwrap_or(separator);
        if start == pattern_end {
            return None;
        }
        let mut fragments = vec![
            MacroSyntaxParser::expression_fragment(expression),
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
            fragments.push(MacroSyntaxParser::expression_fragment(
                guard + 1..tail_start,
            ));
        }
        if tail_start < range.end {
            if !Recovery::is_punctuation(&tokens[tail_start], ",") {
                return None;
            }
            let tail = MacroSyntaxParser::expressions(source, tokens, tail_start + 1..range.end)?;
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
        MacroSyntaxParser::split_top_level(tokens, range, ",")
            .into_iter()
            .map(|part| {
                let is_literal = match &tokens[part.clone()] {
                    [literal] => {
                        matches!(
                            literal.kind(),
                            TokenKind::Literal(
                                LiteralKind::Number | LiteralKind::String | LiteralKind::Character
                            )
                        ) || MacroSyntaxParser::is_identifier(literal, "true")
                            || MacroSyntaxParser::is_identifier(literal, "false")
                    }
                    [minus, number] => {
                        Recovery::is_punctuation(minus, "-")
                            && matches!(number.kind(), TokenKind::Literal(LiteralKind::Number))
                    }
                    _ => false,
                };
                is_literal.then(|| MacroSyntaxParser::literal_fragment(part))
            })
            .collect()
    }

    fn format_profile(
        source: &SourceFile,
        tokens: &[Token],
        range: Range<usize>,
        has_target: bool,
    ) -> Option<Vec<MacroFragment>> {
        let mut arguments = MacroSyntaxParser::expressions(source, tokens, range)?;
        if has_target {
            if arguments.len() < 2 {
                return None;
            }
        } else if arguments.is_empty() {
            return None;
        }
        let mut fragments = Vec::new();
        if has_target {
            fragments.push(MacroSyntaxParser::expression_fragment(arguments.remove(0)));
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
        let arguments = MacroSyntaxParser::expressions(context.source, tokens, range)?;
        if arguments.len() == 1
            && !matches!(
                context.edition,
                Some(RustEdition::E2021 | RustEdition::E2024)
            )
        {
            return Some(vec![MacroSyntaxParser::expression_fragment(
                arguments[0].clone(),
            )]);
        }
        Self::format_tail(tokens, &arguments)
    }

    fn error_profile(
        source: &SourceFile,
        tokens: &[Token],
        range: Range<usize>,
    ) -> Option<Vec<MacroFragment>> {
        let mut arguments = MacroSyntaxParser::split_top_level(tokens, range.clone(), ",");
        if arguments.first().is_some_and(|argument| {
            MacroSyntaxParser::top_level_punctuation(tokens, argument.clone(), ":").is_some()
        }) {
            let target = arguments.first()?.clone();
            let colon = MacroSyntaxParser::top_level_punctuation(tokens, target.clone(), ":")?;
            if colon + 1 >= target.end {
                return None;
            }
            let target_value = colon + 1..target.end;
            arguments.remove(0);
            if arguments.is_empty() {
                return None;
            }
            let mut fragments = vec![MacroSyntaxParser::expression_fragment(target_value)];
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
        if let Some(separator) =
            MacroSyntaxParser::top_level_punctuation(tokens, range.clone(), ";")
        {
            return Some(vec![
                MacroSyntaxParser::expression_fragment(range.start..separator),
                MacroSyntaxParser::expression_fragment(separator + 1..range.end),
            ]);
        }
        Some(
            MacroSyntaxParser::expressions(source, tokens, range)?
                .into_iter()
                .map(MacroSyntaxParser::expression_fragment)
                .collect(),
        )
    }

    fn env_profile(tokens: &[Token], range: Range<usize>) -> Option<Vec<MacroFragment>> {
        let arguments = MacroSyntaxParser::split_top_level(tokens, range, ",");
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
        Some(
            arguments
                .into_iter()
                .map(MacroSyntaxParser::literal_fragment)
                .collect(),
        )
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
                || MacroSyntaxParser::is_identifier(token, "true")
                || MacroSyntaxParser::is_identifier(token, "false")
            {
                fragments.push(MacroSyntaxParser::expression_fragment(range));
                return true;
            }
        }
        if matches!(tokens[range.start].kind(), TokenKind::OpenDelimiter(_))
            && Recovery::matching_delimiter(tokens, range.start) == Some(range.end - 1)
        {
            match tokens[range.start].kind() {
                TokenKind::OpenDelimiter(Delimiter::Brace) => {
                    let fields = MacroSyntaxParser::split_top_level(
                        tokens,
                        range.start + 1..range.end - 1,
                        ",",
                    );
                    for field in fields {
                        let Some(colon) =
                            MacroSyntaxParser::top_level_punctuation(tokens, field.clone(), ":")
                        else {
                            return false;
                        };
                        if colon == field.start || colon + 1 >= field.end {
                            return false;
                        }
                        let key = field.start..colon;
                        if !Self::is_string_key(tokens, key.clone()) {
                            fragments.push(MacroSyntaxParser::expression_fragment(key));
                        }
                        if !Self::collect_json_value(tokens, colon + 1..field.end, fragments) {
                            return false;
                        }
                    }
                    return true;
                }
                TokenKind::OpenDelimiter(Delimiter::Bracket) => {
                    let values = MacroSyntaxParser::split_top_level(
                        tokens,
                        range.start + 1..range.end - 1,
                        ",",
                    );
                    return values
                        .into_iter()
                        .all(|value| Self::collect_json_value(tokens, value, fragments));
                }
                TokenKind::OpenDelimiter(Delimiter::Parenthesis) => {}
                _ => return false,
            }
        }
        fragments.push(MacroSyntaxParser::expression_fragment(range));
        true
    }

    fn is_string_key(tokens: &[Token], range: Range<usize>) -> bool {
        range.len() == 1
            && matches!(
                tokens[range.start].kind(),
                TokenKind::Literal(LiteralKind::String)
            )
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
        let mut fragments = vec![MacroSyntaxParser::literal_fragment(format.clone())];
        for argument in &arguments[1..] {
            fragments.push(Self::named_argument(tokens, argument.clone())?);
        }
        Some(fragments)
    }

    fn named_argument(tokens: &[Token], range: Range<usize>) -> Option<MacroFragment> {
        if let Some(equal) = MacroSyntaxParser::top_level_punctuation(tokens, range.clone(), "=") {
            if equal == range.start + 1
                && equal + 1 < range.end
                && matches!(tokens[range.start].kind(), TokenKind::Identifier(_))
            {
                return Some(MacroSyntaxParser::expression_fragment(equal + 1..range.end));
            }
        }
        Some(MacroSyntaxParser::expression_fragment(range))
    }
}

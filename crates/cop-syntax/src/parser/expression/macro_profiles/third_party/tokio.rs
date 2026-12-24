use std::ops::Range;

use crate::{
    ast::TokioMacroProfile,
    parser::{
        patterns::{PatternParseContext, PatternParser},
        token_cursor::TokenCursor,
    },
    recovery::Recovery,
    Delimiter, MacroInputLimit, SourceFile, Token, TokenKind,
};

use super::super::{
    FragmentKind, MacroFragment, MacroProfileParseOutcome, MacroSyntaxParser, ParsedMacroProfile,
    PrattParser,
};

pub(super) struct TokioMacroParser;

enum SelectFailure {
    Invalid(Option<Range<usize>>),
    UnsupportedFragment,
}

impl SelectFailure {
    fn at(cursor: &TokenCursor<'_>) -> Self {
        Self::Invalid(cursor.peek().map(|token| token.start()..token.end()))
    }

    fn into_profile_outcome(self) -> MacroProfileParseOutcome {
        match self {
            Self::Invalid(Some(bounds)) => MacroProfileParseOutcome::InvalidGrammarAt(bounds),
            Self::Invalid(None) => MacroProfileParseOutcome::InvalidGrammar,
            Self::UnsupportedFragment => {
                MacroProfileParseOutcome::Limited(MacroInputLimit::UnsupportedFragment)
            }
        }
    }
}

impl TokioMacroParser {
    pub(super) fn parse_tokio(
        source: &SourceFile,
        tokens: &[Token],
        range: Range<usize>,
        profile: TokioMacroProfile,
    ) -> MacroProfileParseOutcome {
        use MacroProfileParseOutcome::{InvalidGrammar, Limited, Parsed};

        let parsed = match profile {
            TokioMacroProfile::Join | TokioMacroProfile::TryJoin => {
                let Some(mut cursor) = TokenCursor::from_token_range(tokens, range) else {
                    return InvalidGrammar;
                };
                Self::consume_biased(&mut cursor);
                let mut expressions = Vec::new();
                while !cursor.is_empty() {
                    let start = cursor.index();
                    if cursor.at_punctuation(",") {
                        return InvalidGrammar;
                    }
                    if PrattParser::parse_prefix(source, &mut cursor).is_err() {
                        return Limited(MacroInputLimit::UnsupportedFragment);
                    }
                    expressions.push(MacroSyntaxParser::expression_fragment(
                        start..cursor.index(),
                    ));
                    if !cursor.is_empty() && !cursor.consume_punctuation(",") {
                        return InvalidGrammar;
                    }
                }
                Some(Self::parsed(expressions, Vec::new()))
            }
            TokioMacroProfile::Select => {
                return Self::parse_tokio_select(source, tokens, range, false)
            }
            TokioMacroProfile::SelectCfg => {
                return Self::parse_tokio_select(source, tokens, range, true)
            }
            TokioMacroProfile::Pin => Self::parse_tokio_pin(source, tokens, range),
            TokioMacroProfile::TaskLocal => Self::parse_tokio_task_local(tokens, range),
        };
        parsed.map_or(InvalidGrammar, Parsed)
    }

    fn consume_biased(cursor: &mut TokenCursor<'_>) {
        let start = cursor.checkpoint();
        if cursor.consume_identifier("biased") && !cursor.consume_punctuation(";") {
            cursor.restore(start);
        }
    }

    fn expression(
        source: &SourceFile,
        cursor: &mut TokenCursor<'_>,
    ) -> Result<MacroFragment, SelectFailure> {
        if cursor.is_empty() || cursor.at_punctuation("=>") || cursor.at_punctuation(",") {
            return Err(SelectFailure::at(cursor));
        }
        let start = cursor.index();
        PrattParser::parse_prefix(source, cursor)
            .map_err(|_| SelectFailure::UnsupportedFragment)?;
        Ok(MacroSyntaxParser::expression_fragment(
            start..cursor.index(),
        ))
    }

    fn parse_tokio_select(
        source: &SourceFile,
        tokens: &[Token],
        range: Range<usize>,
        supports_cfg_arms: bool,
    ) -> MacroProfileParseOutcome {
        Self::select_fragments(source, tokens, range, supports_cfg_arms).map_or_else(
            SelectFailure::into_profile_outcome,
            MacroProfileParseOutcome::Parsed,
        )
    }

    fn select_fragments(
        source: &SourceFile,
        tokens: &[Token],
        range: Range<usize>,
        supports_cfg_arms: bool,
    ) -> Result<ParsedMacroProfile, SelectFailure> {
        let mut cursor =
            TokenCursor::from_token_range(tokens, range).ok_or(SelectFailure::Invalid(None))?;
        Self::consume_biased(&mut cursor);
        if cursor.is_empty() {
            return Err(SelectFailure::at(&cursor));
        }
        let mut fragments = Vec::new();
        let mut select_arms = Vec::new();
        while !cursor.is_empty() {
            let arm_start = fragments.len();
            if cursor.at_punctuation("#") {
                if !supports_cfg_arms {
                    return Err(SelectFailure::at(&cursor));
                }
                Self::consume_cfg_attribute(&mut cursor)?;
            }
            if cursor.consume_identifier("else") {
                if !cursor.consume_punctuation("=>") {
                    return Err(SelectFailure::at(&cursor));
                }
                fragments.push(Self::expression(source, &mut cursor)?);
                cursor.consume_punctuation(",");
                if !cursor.is_empty() {
                    return Err(SelectFailure::at(&cursor));
                }
                select_arms.push(arm_start..fragments.len());
                break;
            }
            if [",", "=", "."]
                .iter()
                .any(|token| cursor.at_punctuation(token))
            {
                return Err(SelectFailure::at(&cursor));
            }
            // The audited Tokio release normalizes at most 64 poll arms.
            if select_arms.len() >= 64 {
                return Err(SelectFailure::at(&cursor));
            }
            let pattern_start = cursor.index();
            PatternParser::parse_prefix(&mut cursor, true, PatternParseContext::Bounded)
                .map_err(|_| SelectFailure::UnsupportedFragment)?;
            let pattern_end = cursor.index();
            if !cursor.consume_punctuation("=") {
                return Err(SelectFailure::at(&cursor));
            }
            fragments.push(MacroFragment {
                kind: FragmentKind::Pattern,
                token_range: pattern_start..pattern_end,
            });
            fragments.push(Self::expression(source, &mut cursor)?);
            if cursor.consume_punctuation(",") {
                if !cursor.consume_identifier("if") {
                    return Err(SelectFailure::at(&cursor));
                }
                fragments.push(Self::expression(source, &mut cursor)?);
            }
            if !cursor.consume_punctuation("=>") {
                return Err(SelectFailure::at(&cursor));
            }
            if cursor.at_open_delimiter(Delimiter::Brace) {
                // Tokio's block rules precede its expression rules. Only a bare
                // brace group can omit the comma in front of the next arm.
                let range = cursor
                    .skip_delimited_group()
                    .ok_or(SelectFailure::Invalid(None))?;
                fragments.push(MacroSyntaxParser::expression_fragment(range));
                cursor.consume_punctuation(",");
            } else {
                fragments.push(Self::expression(source, &mut cursor)?);
                if !cursor.is_empty() && !cursor.consume_punctuation(",") {
                    return Err(SelectFailure::at(&cursor));
                }
            }
            select_arms.push(arm_start..fragments.len());
        }
        Ok(ParsedMacroProfile {
            fragments,
            select_arms,
            offset_of: None,
            coverage_limits: vec![MacroInputLimit::ControlFlow],
        })
    }

    fn consume_cfg_attribute(cursor: &mut TokenCursor<'_>) -> Result<(), SelectFailure> {
        let attribute_start = cursor.index();
        if !cursor.consume_punctuation("#") {
            return Err(SelectFailure::at(cursor));
        }
        let Some(attribute_range) = cursor.skip_delimited_group() else {
            return Err(SelectFailure::at(cursor));
        };
        let Some(attribute_name) = cursor.tokens().get(attribute_range.start + 1) else {
            return Err(SelectFailure::at(cursor));
        };
        let group_start = attribute_range.start + 2;
        let Some(group_end) = Recovery::matching_delimiter(cursor.tokens(), group_start) else {
            return Err(SelectFailure::at(cursor));
        };
        let valid_cfg_attribute = MacroSyntaxParser::is_identifier(attribute_name, "cfg")
            && matches!(
                cursor.tokens().get(group_start).map(Token::kind),
                Some(TokenKind::OpenDelimiter(Delimiter::Parenthesis))
            )
            && group_end + 1 == attribute_range.end - 1;
        if valid_cfg_attribute {
            Ok(())
        } else {
            Err(SelectFailure::Invalid(Some(
                cursor.tokens()[attribute_start].start()
                    ..cursor.tokens()[attribute_range.end - 1].end(),
            )))
        }
    }

    fn parse_tokio_pin(
        source: &SourceFile,
        tokens: &[Token],
        range: Range<usize>,
    ) -> Option<ParsedMacroProfile> {
        if range.is_empty() {
            return Some(Self::parsed(
                Vec::new(),
                vec![MacroInputLimit::LocalBinding],
            ));
        }
        if tokens
            .get(range.start)
            .is_some_and(|token| MacroSyntaxParser::is_identifier(token, "let"))
        {
            let statements = MacroSyntaxParser::split_top_level(tokens, range.clone(), ";");
            let trailing_semicolon =
                range.end > range.start && Recovery::is_punctuation(&tokens[range.end - 1], ";");
            let separator_count =
                statements.len().saturating_sub(1) + if trailing_semicolon { 1 } else { 0 };
            if statements.is_empty() || separator_count != statements.len() {
                return None;
            }
            let mut fragments = Vec::new();
            for statement in statements {
                if !MacroSyntaxParser::is_identifier(&tokens[statement.start], "let") {
                    return None;
                }
                let equal =
                    MacroSyntaxParser::top_level_punctuation(tokens, statement.clone(), "=")?;
                if equal <= statement.start + 1 || equal + 1 >= statement.end {
                    return None;
                }
                let binding = statement.start + 1..equal;
                if binding.len() != 1
                    || !matches!(tokens[binding.start].kind(), TokenKind::Identifier(_))
                {
                    return None;
                }
                let initializer = equal + 1..statement.end;
                if PrattParser::parse_complete(source, tokens, initializer.clone()).is_err() {
                    return None;
                }
                fragments.push(MacroSyntaxParser::expression_fragment(initializer));
            }
            return Some(Self::parsed(fragments, vec![MacroInputLimit::LocalBinding]));
        }
        let names = MacroSyntaxParser::split_top_level(tokens, range, ",");
        if names.is_empty()
            || tokens
                .get(names.last()?.end)
                .is_some_and(|token| Recovery::is_punctuation(token, ","))
            || names.iter().any(|name| {
                name.len() != 1 || !matches!(tokens[name.start].kind(), TokenKind::Identifier(_))
            })
        {
            return None;
        }
        Some(Self::parsed(
            names
                .into_iter()
                .map(MacroSyntaxParser::expression_fragment)
                .collect(),
            vec![MacroInputLimit::LocalBinding],
        ))
    }

    fn parse_tokio_task_local(tokens: &[Token], range: Range<usize>) -> Option<ParsedMacroProfile> {
        if range.is_empty() {
            return Some(Self::parsed(
                Vec::new(),
                vec![MacroInputLimit::GeneratedDeclaration],
            ));
        }
        let declarations = MacroSyntaxParser::split_top_level(tokens, range, ";");
        let mut fragments = Vec::new();
        for declaration in declarations {
            let mut start = declaration.start;
            while start < declaration.end {
                if Recovery::is_punctuation(&tokens[start], "#") {
                    if !matches!(
                        tokens.get(start + 1)?.kind(),
                        TokenKind::OpenDelimiter(Delimiter::Bracket)
                    ) || Recovery::matching_delimiter(tokens, start + 1)
                        .is_none_or(|close| close >= declaration.end)
                    {
                        return None;
                    }
                    start = Recovery::matching_delimiter(tokens, start + 1)? + 1;
                } else {
                    break;
                }
            }
            if tokens
                .get(start)
                .is_some_and(|token| MacroSyntaxParser::is_identifier(token, "pub"))
            {
                start += 1;
                if matches!(
                    tokens.get(start).map(Token::kind),
                    Some(TokenKind::OpenDelimiter(Delimiter::Parenthesis))
                ) {
                    start = Recovery::matching_delimiter(tokens, start)? + 1;
                }
            }
            if !tokens
                .get(start)
                .is_some_and(|token| MacroSyntaxParser::is_identifier(token, "static"))
            {
                return None;
            }
            start += 1;
            if !matches!(tokens.get(start)?.kind(), TokenKind::Identifier(_)) {
                return None;
            }
            start += 1;
            if !Recovery::is_punctuation(tokens.get(start)?, ":") || start + 1 >= declaration.end {
                return None;
            }
            fragments.push(MacroSyntaxParser::literal_fragment(start - 1..start));
            fragments.push(MacroFragment {
                kind: FragmentKind::Type,
                token_range: start + 1..declaration.end,
            });
        }
        Some(Self::parsed(
            fragments,
            vec![MacroInputLimit::GeneratedDeclaration],
        ))
    }

    fn parsed(
        fragments: Vec<MacroFragment>,
        coverage_limits: Vec<MacroInputLimit>,
    ) -> ParsedMacroProfile {
        ParsedMacroProfile {
            fragments,
            select_arms: Vec::new(),
            offset_of: None,
            coverage_limits,
        }
    }
}

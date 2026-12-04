use std::ops::Range;

use crate::{
    ast::TokioMacroProfile, parser::token_cursor::TokenCursor, recovery::Recovery, Delimiter,
    MacroInputLimit, SourceFile, Token, TokenKind,
};

use super::super::{
    FragmentKind, MacroFragment, MacroSyntaxParser, ParsedMacroProfile, PrattParser,
};

pub(super) struct TokioMacroParser;

impl TokioMacroParser {
    pub(super) fn parse_tokio(
        source: &SourceFile,
        tokens: &[Token],
        range: Range<usize>,
        profile: TokioMacroProfile,
    ) -> Option<ParsedMacroProfile> {
        match profile {
            TokioMacroProfile::Join | TokioMacroProfile::TryJoin => {
                Self::parse_tokio_join(source, tokens, range)
            }
            TokioMacroProfile::Select => Self::parse_tokio_select(source, tokens, range),
            TokioMacroProfile::Pin => Self::parse_tokio_pin(source, tokens, range),
            TokioMacroProfile::TaskLocal => Self::parse_tokio_task_local(tokens, range),
        }
    }

    fn parse_tokio_join(
        source: &SourceFile,
        tokens: &[Token],
        mut range: Range<usize>,
    ) -> Option<ParsedMacroProfile> {
        if tokens
            .get(range.start)
            .is_some_and(|token| MacroSyntaxParser::is_identifier(token, "biased"))
        {
            if !Recovery::is_punctuation(tokens.get(range.start + 1)?, ";") {
                return None;
            }
            range.start += 2;
        }
        let expressions = MacroSyntaxParser::expressions(source, tokens, range)?;
        if expressions.is_empty() {
            return None;
        }
        Some(Self::parsed(
            expressions
                .into_iter()
                .map(MacroSyntaxParser::expression_fragment)
                .collect(),
            Vec::new(),
        ))
    }

    fn parse_tokio_select(
        source: &SourceFile,
        tokens: &[Token],
        mut range: Range<usize>,
    ) -> Option<ParsedMacroProfile> {
        if tokens
            .get(range.start)
            .is_some_and(|token| MacroSyntaxParser::is_identifier(token, "biased"))
        {
            if !Recovery::is_punctuation(tokens.get(range.start + 1)?, ";") {
                return None;
            }
            range.start += 2;
        }
        let branches = Self::select_branches(tokens, range);
        if branches.is_empty() {
            return None;
        }
        let mut fragments = Vec::new();
        let mut saw_else = false;
        for (index, branch) in branches.iter().cloned().enumerate() {
            let arrow = MacroSyntaxParser::top_level_punctuation(tokens, branch.clone(), "=>")?;
            if arrow + 1 >= branch.end {
                return None;
            }
            if branch.start + 1 == arrow
                && MacroSyntaxParser::is_identifier(&tokens[branch.start], "else")
            {
                if saw_else || index + 1 != branches.len() {
                    return None;
                }
                saw_else = true;
            } else {
                if saw_else {
                    return None;
                }
                let equal =
                    MacroSyntaxParser::top_level_punctuation(tokens, branch.start..arrow, "=")?;
                if equal == branch.start || equal + 1 >= arrow {
                    return None;
                }
                fragments.push(MacroFragment {
                    kind: FragmentKind::Pattern,
                    token_range: branch.start..equal,
                });
                let future_range = equal + 1..arrow;
                let mut cursor = TokenCursor::from_token_range(tokens, future_range.clone())?;
                PrattParser::parse_prefix(source, &mut cursor).ok()?;
                let future_end = cursor.index();
                fragments.push(MacroSyntaxParser::expression_fragment(
                    future_range.start..future_end,
                ));
                if future_end < future_range.end {
                    let guard_start = if Recovery::is_punctuation(&tokens[future_end], ",") {
                        future_end + 1
                    } else {
                        future_end
                    };
                    if guard_start >= future_range.end
                        || !MacroSyntaxParser::is_identifier(&tokens[guard_start], "if")
                    {
                        return None;
                    }
                    let condition = guard_start + 1..future_range.end;
                    if condition.is_empty() {
                        return None;
                    }
                    fragments.push(MacroSyntaxParser::expression_fragment(condition));
                }
            }
            fragments.push(MacroSyntaxParser::expression_fragment(
                arrow + 1..branch.end,
            ));
        }
        let coverage = vec![MacroInputLimit::LocalBinding, MacroInputLimit::ControlFlow];
        Some(Self::parsed(fragments, coverage))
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

    fn select_branches(tokens: &[Token], range: Range<usize>) -> Vec<Range<usize>> {
        let segments = MacroSyntaxParser::split_top_level(tokens, range, ",");
        let mut branches: Vec<Range<usize>> = Vec::new();
        for segment in segments {
            if tokens
                .get(segment.start)
                .is_some_and(|token| MacroSyntaxParser::is_identifier(token, "if"))
            {
                if let Some(previous) = branches.last_mut() {
                    previous.end = segment.end;
                    continue;
                }
            }
            branches.push(segment);
        }
        branches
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
            offset_of: None,
            coverage_limits,
        }
    }
}

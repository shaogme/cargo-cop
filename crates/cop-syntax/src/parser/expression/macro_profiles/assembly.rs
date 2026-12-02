use std::ops::Range;

use crate::{
    parser::{path::PathParser, token_cursor::TokenCursor},
    recovery::Recovery,
    AssemblyMacroKind, Delimiter, LiteralKind, Token, TokenKind,
};

pub(super) struct AssemblyMacroParser;

impl AssemblyMacroParser {
    pub(super) fn parse(
        _kind: AssemblyMacroKind,
        tokens: &[Token],
        range: Range<usize>,
    ) -> Option<Vec<Range<usize>>> {
        let operands = Self::split_operands(tokens, range)?;
        let template_count = operands
            .iter()
            .take_while(|operand| Self::is_template(tokens, (*operand).clone()))
            .count();
        if template_count == 0 {
            return None;
        }
        let mut fragments = Vec::new();
        for operand in operands.into_iter().skip(template_count) {
            fragments.extend(Self::parse_operand(tokens, operand)?);
        }
        Some(fragments)
    }

    fn split_operands(tokens: &[Token], range: Range<usize>) -> Option<Vec<Range<usize>>> {
        if range.is_empty() || range.end > tokens.len() {
            return None;
        }
        let mut operands = Vec::new();
        let mut start = range.start;
        let mut index = range.start;
        let mut angle_depth = 0usize;
        while index < range.end {
            if angle_depth > 0 {
                if matches!(tokens[index].kind(), TokenKind::OpenDelimiter(_)) {
                    let close = Recovery::matching_delimiter(tokens, index)?;
                    if close >= range.end {
                        return None;
                    }
                    index = close + 1;
                    continue;
                }
                if Self::is_angle_open(&tokens[index]) {
                    angle_depth += 1;
                } else if let Some(closes) = Self::angle_close_count(&tokens[index]) {
                    angle_depth = angle_depth.saturating_sub(closes);
                }
                index += 1;
                continue;
            }
            if matches!(tokens[index].kind(), TokenKind::OpenDelimiter(_)) {
                let close = Recovery::matching_delimiter(tokens, index)?;
                if close >= range.end {
                    return None;
                }
                index = close + 1;
                continue;
            }
            if Self::is_generic_angle_open(tokens, range.start, index, range.end) {
                angle_depth = 1;
                index += 1;
                continue;
            }
            if Recovery::is_punctuation(&tokens[index], ",") {
                if start == index {
                    return None;
                }
                operands.push(start..index);
                start = index + 1;
            }
            index += 1;
        }
        if angle_depth != 0 {
            return None;
        }
        if start < range.end {
            operands.push(start..range.end);
        }
        (!operands.is_empty()).then_some(operands)
    }

    fn parse_operand(tokens: &[Token], mut operand: Range<usize>) -> Option<Vec<Range<usize>>> {
        if let Some(equal) = operand
            .start
            .checked_add(1)
            .filter(|index| *index < operand.end)
            .filter(|index| Recovery::is_punctuation(&tokens[*index], "="))
            .filter(|_| Self::is_operand_name(&tokens[operand.start]))
        {
            operand.start = equal + 1;
            if operand.is_empty() {
                return None;
            }
        }
        let keyword = tokens.get(operand.start)?.kind().word()?;
        match keyword {
            "options" => Self::parse_control(tokens, operand, false),
            "clobber_abi" => Self::parse_control(tokens, operand, true),
            "const" => Self::expression_after_keyword(operand),
            "sym" => Self::symbol_after_keyword(tokens, operand),
            "label" => Self::label_after_keyword(tokens, operand),
            "in" | "out" | "lateout" | "inout" | "inlateout" => {
                Self::register_operand(tokens, operand, keyword)
            }
            _ => None,
        }
    }

    fn register_operand(
        tokens: &[Token],
        operand: Range<usize>,
        direction: &str,
    ) -> Option<Vec<Range<usize>>> {
        let register_start = operand.start + 1;
        let register_end =
            Self::group_end(tokens, register_start, operand.end, Delimiter::Parenthesis)?;
        let register = register_start + 1..register_end;
        if register.len() != 1
            || !(tokens[register.start].kind().word().is_some()
                || matches!(
                    tokens[register.start].kind(),
                    TokenKind::Literal(LiteralKind::String)
                ))
        {
            return None;
        }
        let expression_start = register_end + 1;
        if expression_start >= operand.end {
            return None;
        }
        let expression = expression_start..operand.end;
        match direction {
            "out" | "lateout" if Self::is_underscore(tokens, expression.clone()) => {
                Some(Vec::new())
            }
            "inout" | "inlateout" => {
                if let Some(arrow) = Self::top_level_arrow(tokens, expression.clone())? {
                    if arrow == expression.start || arrow + 1 == expression.end {
                        return None;
                    }
                    let mut fragments = Vec::with_capacity(2);
                    fragments.push(expression.start..arrow);
                    let output = arrow + 1..expression.end;
                    if !Self::is_underscore(tokens, output.clone()) {
                        fragments.push(output);
                    }
                    Some(fragments)
                } else {
                    Some(vec![expression])
                }
            }
            _ => Some(vec![expression]),
        }
    }

    fn symbol_after_keyword(tokens: &[Token], operand: Range<usize>) -> Option<Vec<Range<usize>>> {
        let range = operand.start + 1..operand.end;
        let mut cursor = TokenCursor::from_token_range(tokens, range.clone())?;
        PathParser::parse_expression(&mut cursor).ok()?;
        cursor.is_empty().then_some(vec![range])
    }

    fn label_after_keyword(tokens: &[Token], operand: Range<usize>) -> Option<Vec<Range<usize>>> {
        let block = operand.start + 1..operand.end;
        let open = block.start;
        (matches!(
            tokens.get(open)?.kind(),
            TokenKind::OpenDelimiter(Delimiter::Brace)
        ) && Recovery::matching_delimiter(tokens, open) == block.end.checked_sub(1))
        .then_some(vec![block])
    }

    fn expression_after_keyword(operand: Range<usize>) -> Option<Vec<Range<usize>>> {
        let expression = operand.start + 1..operand.end;
        (!expression.is_empty()).then_some(vec![expression])
    }

    fn parse_control(
        tokens: &[Token],
        operand: Range<usize>,
        expects_abi: bool,
    ) -> Option<Vec<Range<usize>>> {
        let group_start = operand.start + 1;
        let group_end = Self::group_end(tokens, group_start, operand.end, Delimiter::Parenthesis)?;
        if group_end + 1 != operand.end {
            return None;
        }
        let content = group_start + 1..group_end;
        if content.is_empty() {
            return (!expects_abi).then(Vec::new);
        }
        let entries = Self::split_operands(tokens, content)?;
        entries
            .iter()
            .all(|entry| {
                if expects_abi {
                    entry.len() == 1
                        && matches!(
                            tokens[entry.start].kind(),
                            TokenKind::Literal(LiteralKind::String)
                        )
                } else {
                    entry.len() == 1
                        && matches!(
                            tokens[entry.start].kind().word(),
                            Some(
                                "pure"
                                    | "nomem"
                                    | "readonly"
                                    | "preserves_flags"
                                    | "noreturn"
                                    | "nostack"
                                    | "att_syntax"
                                    | "raw"
                                    | "may_unwind"
                            )
                        )
                }
            })
            .then(Vec::new)
    }

    fn group_end(tokens: &[Token], start: usize, end: usize, expected: Delimiter) -> Option<usize> {
        if !matches!(tokens.get(start)?.kind(), TokenKind::OpenDelimiter(delimiter) if *delimiter == expected)
        {
            return None;
        }
        Recovery::matching_delimiter(tokens, start).filter(|close| *close < end)
    }

    fn top_level_arrow(tokens: &[Token], range: Range<usize>) -> Option<Option<usize>> {
        let mut index = range.start;
        let mut angle_depth = 0usize;
        let mut arrow = None;
        while index < range.end {
            if angle_depth > 0 {
                if matches!(tokens[index].kind(), TokenKind::OpenDelimiter(_)) {
                    let close = Recovery::matching_delimiter(tokens, index)?;
                    if close >= range.end {
                        return None;
                    }
                    index = close + 1;
                    continue;
                }
                if Self::is_angle_open(&tokens[index]) {
                    angle_depth += 1;
                } else if let Some(closes) = Self::angle_close_count(&tokens[index]) {
                    angle_depth = angle_depth.saturating_sub(closes);
                }
                index += 1;
                continue;
            }
            if matches!(tokens[index].kind(), TokenKind::OpenDelimiter(_)) {
                let close = Recovery::matching_delimiter(tokens, index)?;
                if close >= range.end {
                    return None;
                }
                index = close + 1;
                continue;
            }
            if Self::is_generic_angle_open(tokens, range.start, index, range.end) {
                angle_depth = 1;
                index += 1;
                continue;
            }
            if Recovery::is_punctuation(&tokens[index], "=>") && arrow.replace(index).is_some() {
                return None;
            }
            index += 1;
        }
        (angle_depth == 0).then_some(arrow)
    }

    fn is_template(tokens: &[Token], range: Range<usize>) -> bool {
        (range.len() == 1
            && matches!(
                tokens[range.start].kind(),
                TokenKind::Literal(LiteralKind::String)
            ))
            || Self::is_macro_invocation(tokens, range)
    }

    fn is_macro_invocation(tokens: &[Token], range: Range<usize>) -> bool {
        if range.is_empty() || range.end > tokens.len() {
            return false;
        }
        let mut index = range.start;
        if Recovery::is_punctuation(&tokens[index], "::") {
            index += 1;
        }
        if !tokens
            .get(index)
            .is_some_and(|token| token.kind().identifier().is_some())
        {
            return false;
        }
        index += 1;
        while index + 1 < range.end
            && Recovery::is_punctuation(&tokens[index], "::")
            && tokens[index + 1].kind().identifier().is_some()
        {
            index += 2;
        }
        if !tokens
            .get(index)
            .is_some_and(|token| Recovery::is_punctuation(token, "!"))
        {
            return false;
        }
        let group = index + 1;
        if !matches!(
            tokens.get(group).map(Token::kind),
            Some(TokenKind::OpenDelimiter(_))
        ) {
            return false;
        }
        Recovery::matching_delimiter(tokens, group) == range.end.checked_sub(1)
    }

    fn is_operand_name(token: &Token) -> bool {
        token.kind().word().is_some_and(|name| name != "_")
    }

    fn is_underscore(tokens: &[Token], range: Range<usize>) -> bool {
        range.len() == 1
            && matches!(tokens[range.start].kind(), TokenKind::Identifier(name) if name == "_")
    }

    fn is_turbofish_angle_open(tokens: &[Token], start: usize, index: usize) -> bool {
        index > start
            && Self::is_angle_open(&tokens[index])
            && Recovery::is_punctuation(&tokens[index - 1], "::")
    }

    fn is_generic_angle_open(
        tokens: &[Token],
        range_start: usize,
        index: usize,
        range_end: usize,
    ) -> bool {
        Self::is_turbofish_angle_open(tokens, range_start, index)
            || Self::is_qualified_path_angle_open(tokens, index, range_end)
    }

    fn is_qualified_path_angle_open(tokens: &[Token], start: usize, end: usize) -> bool {
        let mut depth = 1usize;
        let mut index = start + 1;
        while index < end {
            if matches!(tokens[index].kind(), TokenKind::OpenDelimiter(_)) {
                let Some(close) = Recovery::matching_delimiter(tokens, index) else {
                    return false;
                };
                if close >= end {
                    return false;
                }
                index = close + 1;
                continue;
            }
            if Self::is_angle_open(&tokens[index]) {
                depth += 1;
            } else if let Some(closes) = Self::angle_close_count(&tokens[index]) {
                if closes >= depth {
                    return closes == depth
                        && tokens
                            .get(index + 1)
                            .is_some_and(|token| Recovery::is_punctuation(token, "::"));
                }
                depth -= closes;
            }
            index += 1;
        }
        false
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
}

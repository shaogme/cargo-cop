use crate::{
    ast::{
        AstFactory, MacroDefinition, MacroDefinitionArm, MacroDefinitionArmParts,
        MacroDefinitionState,
    },
    parser::expression::{matcher::LocalMatcher, matcher_definition::MatcherParseStatus},
    recovery::Recovery,
    AstNodeId, Delimiter, RustEdition, Token, TokenKind,
};

pub(super) struct MacroDefinitionParseContext<'a> {
    pub(super) tokens: &'a [Token],
    pub(super) scope: Option<AstNodeId>,
    pub(super) edition: Option<RustEdition>,
}

pub(super) struct MacroDefinitionParser;

impl MacroDefinitionParser {
    pub(super) fn parse(
        context: MacroDefinitionParseContext<'_>,
        start: usize,
        name_index: usize,
        body_index: usize,
    ) -> Option<(MacroDefinition, usize)> {
        let MacroDefinitionParseContext {
            tokens,
            scope,
            edition,
        } = context;
        let name = tokens.get(name_index)?.kind().identifier()?.to_owned();
        let definition_start = tokens.get(start)?.start();
        let name_end = tokens.get(name_index)?.end();
        let Some(TokenKind::OpenDelimiter(body_delimiter)) =
            tokens.get(body_index).map(Token::kind)
        else {
            let end = tokens.last().map_or(name_end, Token::end);
            let definition = AstFactory::macro_definition(
                name,
                scope,
                definition_start..end,
                Vec::new(),
                MacroDefinitionState::Incomplete,
            );
            let next_index = if body_index < tokens.len() {
                tokens.len()
            } else {
                name_index + 1
            };
            return Some((definition, next_index));
        };
        let body_close = Recovery::matching_delimiter(tokens, body_index);
        let Some(body_close) = body_close else {
            let end = tokens.last().map_or(name_end, Token::end);
            let definition = AstFactory::macro_definition(
                name,
                scope,
                definition_start..end,
                Vec::new(),
                MacroDefinitionState::Incomplete,
            );
            return Some((definition, tokens.len()));
        };
        let (arms, mut state) = Self::parse_arms(tokens, body_index, body_close, edition);
        let mut next_index = body_close + 1;
        let mut end = tokens[body_close].end();
        if tokens
            .get(next_index)
            .is_some_and(|token| Recovery::is_punctuation(token, ";"))
        {
            end = tokens[next_index].end();
            next_index += 1;
        } else if *body_delimiter != Delimiter::Brace {
            state = MacroDefinitionState::Invalid;
        }
        let definition =
            AstFactory::macro_definition(name, scope, definition_start..end, arms, state);
        Some((definition, next_index))
    }

    fn parse_arms(
        tokens: &[Token],
        body_open: usize,
        body_close: usize,
        edition: Option<RustEdition>,
    ) -> (Vec<MacroDefinitionArm>, MacroDefinitionState) {
        let mut arms = Vec::new();
        let mut state = MacroDefinitionState::Usable;
        let mut cursor = body_open + 1;
        while cursor < body_close {
            let arm_start = cursor;
            let Some(TokenKind::OpenDelimiter(matcher_delimiter)) =
                tokens.get(cursor).map(Token::kind)
            else {
                state = MacroDefinitionState::Invalid;
                let Some(next) = Self::next_arm(tokens, cursor, body_close) else {
                    break;
                };
                cursor = next;
                continue;
            };
            let Some(matcher_close) =
                Recovery::matching_delimiter(tokens, cursor).filter(|close| *close < body_close)
            else {
                return (arms, MacroDefinitionState::Incomplete);
            };
            let arrow = matcher_close + 1;
            if !tokens
                .get(arrow)
                .is_some_and(|token| Recovery::is_punctuation(token, "=>"))
            {
                state = MacroDefinitionState::Invalid;
                let Some(next) = Self::next_arm(tokens, arrow, body_close) else {
                    break;
                };
                cursor = next;
                continue;
            }
            let transcriber_open = arrow + 1;
            if !matches!(
                tokens.get(transcriber_open).map(Token::kind),
                Some(TokenKind::OpenDelimiter(_))
            ) {
                state = MacroDefinitionState::Invalid;
                let Some(next) = Self::next_arm(tokens, transcriber_open, body_close) else {
                    break;
                };
                cursor = next;
                continue;
            }
            let Some(transcriber_close) = Recovery::matching_delimiter(tokens, transcriber_open)
                .filter(|close| *close < body_close)
            else {
                return (arms, MacroDefinitionState::Incomplete);
            };
            let mut next_index = transcriber_close + 1;
            let separator = tokens
                .get(next_index)
                .filter(|token| Recovery::is_punctuation(token, ";"));
            let separator_bounds = separator.map(|token| token.start()..token.end());
            let separator_kind = separator.map(|token| token.kind().clone());
            if separator.is_some() {
                next_index += 1;
            } else if next_index < body_close {
                state = MacroDefinitionState::Invalid;
            }
            let parsed = LocalMatcher::parse(tokens, arm_start + 1, matcher_close, edition);
            match parsed.status {
                MatcherParseStatus::Usable => {}
                MatcherParseStatus::Unsupported if state == MacroDefinitionState::Usable => {
                    state = MacroDefinitionState::Unsupported;
                }
                MatcherParseStatus::Unsupported => {}
                MatcherParseStatus::Invalid => state = MacroDefinitionState::Invalid,
            }
            let arm_end = separator.map_or(tokens[transcriber_close].end(), Token::end);
            arms.push(MacroDefinitionArm::new(MacroDefinitionArmParts {
                bounds: tokens[arm_start].start()..arm_end,
                matcher_delimiter: *matcher_delimiter,
                matcher_bounds: tokens[arm_start].start()..tokens[matcher_close].end(),
                matcher: parsed.elements,
                transcriber_bounds: tokens[transcriber_open].start()
                    ..tokens[transcriber_close].end(),
                separator: separator_kind,
                separator_bounds,
            }));
            cursor = next_index;
        }
        if arms.is_empty() && state == MacroDefinitionState::Usable {
            state = MacroDefinitionState::Invalid;
        }
        (arms, state)
    }

    fn next_arm(tokens: &[Token], start: usize, end: usize) -> Option<usize> {
        let mut index = start;
        while index < end {
            if matches!(tokens[index].kind(), TokenKind::OpenDelimiter(_)) {
                let close = Recovery::matching_delimiter(tokens, index)?;
                if close >= end {
                    return None;
                }
                index = close + 1;
                continue;
            }
            if Recovery::is_punctuation(&tokens[index], ";") {
                return Some(index + 1);
            }
            index += 1;
        }
        None
    }
}

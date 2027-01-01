use std::collections::BTreeSet;

use crate::{
    ast::{
        AstFactory, MacroDefinition, MacroDefinitionArm, MacroDefinitionArmParts,
        MacroDefinitionState, MacroMatcherElement, MacroRepetitionOperator,
        MacroTranscriberElement, MacroTranscriberToken,
    },
    parser::expression::{matcher::LocalMatcher, matcher_definition::MatcherParseStatus},
    recovery::Recovery,
    AstNodeId, Delimiter, RustEdition, SourceFile, Token, TokenKind,
};

pub(super) struct MacroDefinitionParseContext<'a> {
    pub(super) source: &'a SourceFile,
    pub(super) tokens: &'a [Token],
    pub(super) scope: Option<AstNodeId>,
    pub(super) edition: Option<RustEdition>,
}

pub(super) struct MacroDefinitionParser;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TranscriberParseError {
    Invalid,
    Unsupported,
}

impl MacroDefinitionParser {
    pub(super) fn definition_end(
        tokens: &[Token],
        name_index: usize,
        body_index: usize,
    ) -> Option<usize> {
        tokens.get(name_index)?.kind().identifier()?;
        let Some(TokenKind::OpenDelimiter(_)) = tokens.get(body_index).map(Token::kind) else {
            return Some(if body_index < tokens.len() {
                tokens.len()
            } else {
                name_index + 1
            });
        };
        let Some(body_close) = Recovery::matching_delimiter(tokens, body_index) else {
            return Some(tokens.len());
        };
        let mut next_index = body_close + 1;
        if tokens
            .get(next_index)
            .is_some_and(|token| Recovery::is_punctuation(token, ";"))
        {
            next_index += 1;
        }
        Some(next_index)
    }

    pub(super) fn parse(
        context: MacroDefinitionParseContext<'_>,
        start: usize,
        name_index: usize,
        body_index: usize,
    ) -> Option<(MacroDefinition, usize)> {
        let MacroDefinitionParseContext {
            source,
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
        let (arms, mut state) = Self::parse_arms(tokens, source, body_index, body_close, edition);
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
        source: &SourceFile,
        body_open: usize,
        body_close: usize,
        edition: Option<RustEdition>,
    ) -> (Vec<MacroDefinitionArm>, MacroDefinitionState) {
        let mut arms = Vec::new();
        let mut state = MacroDefinitionState::Usable;
        let mut has_usable_arm = false;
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
            let parsed = LocalMatcher::parse(source, tokens, arm_start + 1, matcher_close, edition);
            let (transcriber, transcriber_state) = match Self::parse_transcriber(
                tokens,
                source,
                transcriber_open + 1,
                transcriber_close,
            ) {
                Ok(transcriber) => (transcriber, MacroDefinitionState::Usable),
                Err(TranscriberParseError::Invalid) => (Vec::new(), MacroDefinitionState::Invalid),
                Err(TranscriberParseError::Unsupported) => {
                    (Vec::new(), MacroDefinitionState::Unsupported)
                }
            };
            let matcher_state = match parsed.status {
                MatcherParseStatus::Usable => MacroDefinitionState::Usable,
                MatcherParseStatus::Unsupported => MacroDefinitionState::Unsupported,
                MatcherParseStatus::Invalid => MacroDefinitionState::Invalid,
            };
            let mut transcriber_state = transcriber_state;
            if transcriber_state == MacroDefinitionState::Usable
                && matcher_state != MacroDefinitionState::Invalid
                && !Self::transcriber_bindings_are_valid(&parsed.elements, &transcriber)
            {
                transcriber_state = MacroDefinitionState::Invalid;
            }
            if matcher_state == MacroDefinitionState::Invalid
                || transcriber_state == MacroDefinitionState::Invalid
            {
                state = MacroDefinitionState::Invalid;
            }
            has_usable_arm |= matcher_state == MacroDefinitionState::Usable
                && transcriber_state == MacroDefinitionState::Usable;
            let arm_end = separator.map_or(tokens[transcriber_close].end(), Token::end);
            arms.push(MacroDefinitionArm::new(MacroDefinitionArmParts {
                bounds: tokens[arm_start].start()..arm_end,
                matcher_delimiter: *matcher_delimiter,
                matcher_bounds: tokens[arm_start].start()..tokens[matcher_close].end(),
                matcher: parsed.elements,
                matcher_state,
                transcriber_bounds: tokens[transcriber_open].start()
                    ..tokens[transcriber_close].end(),
                transcriber,
                transcriber_state,
                separator: separator_kind,
                separator_bounds,
            }));
            cursor = next_index;
        }
        if arms.is_empty() && state == MacroDefinitionState::Usable {
            state = MacroDefinitionState::Invalid;
        } else if !has_usable_arm && state == MacroDefinitionState::Usable {
            state = MacroDefinitionState::Unsupported;
        }
        (arms, state)
    }

    fn parse_transcriber(
        tokens: &[Token],
        source: &SourceFile,
        start: usize,
        end: usize,
    ) -> Result<Vec<MacroTranscriberElement>, TranscriberParseError> {
        let mut elements = Vec::new();
        let mut cursor = start;
        while cursor < end {
            let token = tokens.get(cursor).ok_or(TranscriberParseError::Invalid)?;
            if Recovery::is_punctuation(token, "$") {
                let next = cursor + 1;
                match tokens
                    .get(next)
                    .ok_or(TranscriberParseError::Invalid)?
                    .kind()
                {
                    TokenKind::Identifier(name) | TokenKind::WeakKeyword(name) => {
                        if name == "crate" {
                            elements.push(MacroTranscriberElement::DollarCrate {
                                bounds: token.start()..tokens[next].end(),
                            });
                        } else {
                            elements.push(MacroTranscriberElement::Metavariable {
                                name: name.clone(),
                                bounds: token.start()..tokens[next].end(),
                            });
                        }
                        cursor = next + 1;
                    }
                    TokenKind::OpenDelimiter(Delimiter::Parenthesis) => {
                        let close = Recovery::matching_delimiter(tokens, next)
                            .ok_or(TranscriberParseError::Invalid)?;
                        if close >= end {
                            return Err(TranscriberParseError::Invalid);
                        }
                        let mut operator_index = close + 1;
                        let mut separator = None;
                        if !Self::is_repetition_operator(tokens.get(operator_index)) {
                            let separator_token = tokens
                                .get(operator_index)
                                .ok_or(TranscriberParseError::Invalid)?;
                            if matches!(
                                separator_token.kind(),
                                TokenKind::OpenDelimiter(_)
                                    | TokenKind::CloseDelimiter(_)
                                    | TokenKind::Unknown(_)
                            ) || Recovery::is_punctuation(separator_token, "$")
                            {
                                return Err(TranscriberParseError::Invalid);
                            }
                            separator = Some(Self::transcriber_token(source, separator_token));
                            operator_index += 1;
                        }
                        let operator_token = tokens
                            .get(operator_index)
                            .ok_or(TranscriberParseError::Invalid)?;
                        let operator = Self::repetition_operator_value(Some(operator_token))
                            .ok_or(TranscriberParseError::Invalid)?;
                        if operator == MacroRepetitionOperator::ZeroOrOne && separator.is_some() {
                            return Err(TranscriberParseError::Invalid);
                        }
                        let nested = Self::parse_transcriber(tokens, source, next + 1, close)?;
                        if nested.is_empty()
                            || !nested.iter().any(Self::contains_transcriber_metavariable)
                        {
                            return Err(TranscriberParseError::Invalid);
                        }
                        elements.push(MacroTranscriberElement::Repetition {
                            bounds: token.start()..operator_token.end(),
                            elements: nested,
                            separator,
                            operator,
                        });
                        cursor = operator_index + 1;
                    }
                    _ => {
                        return Err(if Recovery::is_punctuation(&tokens[next], "$") {
                            TranscriberParseError::Unsupported
                        } else {
                            TranscriberParseError::Invalid
                        });
                    }
                }
                continue;
            }
            if let TokenKind::OpenDelimiter(delimiter) = token.kind() {
                let close = Recovery::matching_delimiter(tokens, cursor)
                    .ok_or(TranscriberParseError::Invalid)?;
                if close >= end {
                    return Err(TranscriberParseError::Invalid);
                }
                elements.push(MacroTranscriberElement::Group {
                    delimiter: *delimiter,
                    open: Self::transcriber_token(source, token),
                    close: Self::transcriber_token(source, &tokens[close]),
                    elements: Self::parse_transcriber(tokens, source, cursor + 1, close)?,
                });
                cursor = close + 1;
                continue;
            }
            if matches!(token.kind(), TokenKind::CloseDelimiter(_)) {
                return Err(TranscriberParseError::Invalid);
            }
            elements.push(MacroTranscriberElement::Token(Self::transcriber_token(
                source, token,
            )));
            cursor += 1;
        }
        Ok(elements)
    }

    fn transcriber_token(source: &SourceFile, token: &Token) -> MacroTranscriberToken {
        let leading_start = token
            .leading_trivia()
            .first()
            .map_or(token.start(), |trivia| trivia.start());
        MacroTranscriberToken::new(
            token.kind().clone(),
            source
                .slice(token.start(), token.end())
                .unwrap_or("")
                .to_owned(),
            source
                .slice(leading_start, token.start())
                .unwrap_or("")
                .to_owned(),
            token.start()..token.end(),
        )
    }

    fn is_repetition_operator(token: Option<&Token>) -> bool {
        Self::repetition_operator_value(token).is_some()
    }

    fn repetition_operator_value(token: Option<&Token>) -> Option<MacroRepetitionOperator> {
        match token.map(Token::kind) {
            Some(TokenKind::Punctuation(value)) if value == "*" => {
                Some(MacroRepetitionOperator::ZeroOrMore)
            }
            Some(TokenKind::Punctuation(value)) if value == "+" => {
                Some(MacroRepetitionOperator::OneOrMore)
            }
            Some(TokenKind::Punctuation(value)) if value == "?" => {
                Some(MacroRepetitionOperator::ZeroOrOne)
            }
            _ => None,
        }
    }

    fn contains_transcriber_metavariable(element: &MacroTranscriberElement) -> bool {
        match element {
            MacroTranscriberElement::Metavariable { .. } => true,
            MacroTranscriberElement::Group { elements, .. }
            | MacroTranscriberElement::Repetition { elements, .. } => {
                elements.iter().any(Self::contains_transcriber_metavariable)
            }
            MacroTranscriberElement::Token(_) | MacroTranscriberElement::DollarCrate { .. } => {
                false
            }
        }
    }

    fn transcriber_bindings_are_valid(
        matcher: &[MacroMatcherElement],
        transcriber: &[MacroTranscriberElement],
    ) -> bool {
        let mut captures = BTreeSet::new();
        Self::collect_matcher_captures(matcher, &mut captures);
        Self::transcriber_references_are_valid(transcriber, &captures)
    }

    fn collect_matcher_captures(matcher: &[MacroMatcherElement], captures: &mut BTreeSet<String>) {
        for element in matcher {
            match element {
                MacroMatcherElement::Metavariable { name, .. } => {
                    captures.insert(name.clone());
                }
                MacroMatcherElement::Group { elements, .. }
                | MacroMatcherElement::Repetition { elements, .. } => {
                    Self::collect_matcher_captures(elements, captures);
                }
                MacroMatcherElement::Token(_) => {}
            }
        }
    }

    fn transcriber_references_are_valid(
        elements: &[MacroTranscriberElement],
        captures: &BTreeSet<String>,
    ) -> bool {
        elements.iter().all(|element| match element {
            MacroTranscriberElement::Metavariable { name, .. } => captures.contains(name),
            MacroTranscriberElement::Group { elements, .. }
            | MacroTranscriberElement::Repetition { elements, .. } => {
                Self::transcriber_references_are_valid(elements, captures)
            }
            MacroTranscriberElement::Token(_) | MacroTranscriberElement::DollarCrate { .. } => true,
        })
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

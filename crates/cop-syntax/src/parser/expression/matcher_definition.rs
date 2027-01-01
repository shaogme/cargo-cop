use std::collections::BTreeSet;

use crate::{
    ast::{
        MacroFragmentSpecifier, MacroMatcherElement, MacroMatcherToken, MacroRepetitionOperator,
    },
    recovery::Recovery,
    Delimiter, RustEdition, SourceFile, Token, TokenKind,
};

const MATCH_NESTING_LIMIT: usize = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum MatcherParseStatus {
    Usable,
    Unsupported,
    Invalid,
}

#[derive(Clone, Debug)]
pub(super) struct ParsedMatcher {
    pub(super) elements: Vec<MacroMatcherElement>,
    pub(super) status: MatcherParseStatus,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum FollowCandidate {
    Token(TokenKind),
    Fragment(MacroFragmentSpecifier),
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct FirstCandidates {
    tokens: Vec<FollowCandidate>,
    nullable: bool,
}

#[derive(Clone, Copy)]
struct MatcherDefinitionInput<'a> {
    source: &'a SourceFile,
    tokens: &'a [Token],
}

pub(super) struct MatcherDefinitionParser;

impl MatcherDefinitionParser {
    pub(super) fn parse(
        source: &SourceFile,
        tokens: &[Token],
        start: usize,
        end: usize,
        edition: Option<RustEdition>,
    ) -> ParsedMatcher {
        let mut status = MatcherParseStatus::Usable;
        let input = MatcherDefinitionInput { source, tokens };
        let elements = Self::parse_sequence(input, start, end, &mut status, 0);
        if !Self::validate_bindings(&elements) || !Self::validate_follow_sets(&elements, edition) {
            status = MatcherParseStatus::Invalid;
        }
        ParsedMatcher { elements, status }
    }

    fn validate_bindings(elements: &[MacroMatcherElement]) -> bool {
        let mut names = BTreeSet::new();
        Self::validate_sequence(elements, &mut names)
    }

    fn validate_sequence(elements: &[MacroMatcherElement], names: &mut BTreeSet<String>) -> bool {
        for element in elements {
            match element {
                MacroMatcherElement::Metavariable { name, .. } => {
                    if !names.insert(name.clone()) {
                        return false;
                    }
                }
                MacroMatcherElement::Group { elements, .. } => {
                    if !Self::validate_sequence(elements, names) {
                        return false;
                    }
                }
                MacroMatcherElement::Repetition { elements, .. } => {
                    if !Self::validate_sequence(elements, names) {
                        return false;
                    }
                }
                MacroMatcherElement::Token(_) => {}
            }
        }
        true
    }

    fn validate_follow_sets(
        elements: &[MacroMatcherElement],
        edition: Option<RustEdition>,
    ) -> bool {
        Self::validate_follow_sequence(elements, &[], edition)
    }

    fn validate_follow_sequence(
        elements: &[MacroMatcherElement],
        outer_follow: &[FollowCandidate],
        edition: Option<RustEdition>,
    ) -> bool {
        for (index, element) in elements.iter().enumerate() {
            let suffix = Self::first_candidates(&elements[index + 1..]);
            let mut follow = suffix.tokens;
            if suffix.nullable {
                follow.extend(outer_follow.iter().cloned());
            }
            match element {
                MacroMatcherElement::Metavariable { fragment, .. } => {
                    if follow.is_empty() {
                        continue;
                    }
                    if *fragment == MacroFragmentSpecifier::Pat && edition.is_none() {
                        continue;
                    }
                    if !follow
                        .iter()
                        .all(|candidate| Self::follow_allows(*fragment, candidate, edition))
                    {
                        return false;
                    }
                }
                MacroMatcherElement::Group { elements, .. } => {
                    if !Self::validate_follow_sequence(elements, &[], edition) {
                        return false;
                    }
                }
                MacroMatcherElement::Repetition {
                    elements: repeated,
                    separator,
                    ..
                } => {
                    let mut repeated_follow = Vec::new();
                    if let Some(candidate) = separator
                        .as_deref()
                        .and_then(Self::matcher_element_candidate)
                    {
                        repeated_follow.push(candidate);
                    }
                    repeated_follow.extend(follow.iter().cloned());
                    if !Self::validate_follow_sequence(repeated, &repeated_follow, edition) {
                        return false;
                    }
                }
                MacroMatcherElement::Token(_) => {}
            }
        }
        true
    }

    fn first_candidates(elements: &[MacroMatcherElement]) -> FirstCandidates {
        let Some((first, rest)) = elements.split_first() else {
            return FirstCandidates {
                tokens: Vec::new(),
                nullable: true,
            };
        };
        match first {
            MacroMatcherElement::Token(token) => FirstCandidates {
                tokens: vec![FollowCandidate::Token(token.kind().clone())],
                nullable: false,
            },
            MacroMatcherElement::Group { delimiter, .. } => FirstCandidates {
                tokens: vec![FollowCandidate::Token(TokenKind::OpenDelimiter(*delimiter))],
                nullable: false,
            },
            MacroMatcherElement::Metavariable { fragment, .. } => FirstCandidates {
                tokens: vec![FollowCandidate::Fragment(*fragment)],
                nullable: *fragment == MacroFragmentSpecifier::Visibility,
            },
            MacroMatcherElement::Repetition {
                elements: repeated,
                separator,
                operator,
                ..
            } => {
                let repeated_first = Self::first_candidates(repeated);
                let mut tokens = repeated_first.tokens;
                if repeated_first.nullable {
                    if let Some(candidate) = separator
                        .as_deref()
                        .and_then(Self::matcher_element_candidate)
                    {
                        tokens.push(candidate);
                    }
                }
                let repetition_nullable = matches!(
                    operator,
                    MacroRepetitionOperator::ZeroOrMore | MacroRepetitionOperator::ZeroOrOne
                ) || repeated_first.nullable;
                if repetition_nullable {
                    let rest_first = Self::first_candidates(rest);
                    tokens.extend(rest_first.tokens);
                    FirstCandidates {
                        tokens,
                        nullable: rest_first.nullable,
                    }
                } else {
                    FirstCandidates {
                        tokens,
                        nullable: false,
                    }
                }
            }
        }
    }

    fn matcher_element_candidate(element: &MacroMatcherElement) -> Option<FollowCandidate> {
        match element {
            MacroMatcherElement::Token(token) => Some(FollowCandidate::Token(token.kind().clone())),
            MacroMatcherElement::Group { delimiter, .. } => {
                Some(FollowCandidate::Token(TokenKind::OpenDelimiter(*delimiter)))
            }
            MacroMatcherElement::Metavariable { fragment, .. } => {
                Some(FollowCandidate::Fragment(*fragment))
            }
            MacroMatcherElement::Repetition { elements, .. } => {
                Self::first_candidates(elements).tokens.into_iter().next()
            }
        }
    }

    fn follow_allows(
        fragment: MacroFragmentSpecifier,
        candidate: &FollowCandidate,
        edition: Option<RustEdition>,
    ) -> bool {
        if fragment == MacroFragmentSpecifier::Visibility {
            return Self::visibility_follow_allows(candidate);
        }
        let allowed_punctuation = match fragment {
            MacroFragmentSpecifier::Expr
            | MacroFragmentSpecifier::Expr2021
            | MacroFragmentSpecifier::Stmt => &["=>", ",", ";"][..],
            MacroFragmentSpecifier::PatParam => &["=>", ",", "=", "|"][..],
            MacroFragmentSpecifier::Pat
                if edition.is_some_and(|value| {
                    matches!(value, RustEdition::E2015 | RustEdition::E2018)
                }) =>
            {
                &["=>", ",", "=", "|"][..]
            }
            MacroFragmentSpecifier::Pat => &["=>", ",", "="][..],
            MacroFragmentSpecifier::Path | MacroFragmentSpecifier::Type => {
                &["=>", ",", "=", "|", ";", ":", ">", ">>", "[", "{"][..]
            }
            _ => return true,
        };
        match candidate {
            FollowCandidate::Fragment(next) => match fragment {
                MacroFragmentSpecifier::Path | MacroFragmentSpecifier::Type => {
                    *next == MacroFragmentSpecifier::Block
                }
                MacroFragmentSpecifier::Visibility => matches!(
                    next,
                    MacroFragmentSpecifier::Ident
                        | MacroFragmentSpecifier::Type
                        | MacroFragmentSpecifier::Path
                ),
                _ => false,
            },
            FollowCandidate::Token(TokenKind::Punctuation(token)) => {
                allowed_punctuation.contains(&token.as_str())
            }
            FollowCandidate::Token(TokenKind::OpenDelimiter(Delimiter::Bracket))
                if matches!(
                    fragment,
                    MacroFragmentSpecifier::Type | MacroFragmentSpecifier::Path
                ) =>
            {
                true
            }
            FollowCandidate::Token(TokenKind::OpenDelimiter(Delimiter::Brace))
                if matches!(
                    fragment,
                    MacroFragmentSpecifier::Type | MacroFragmentSpecifier::Path
                ) =>
            {
                true
            }
            FollowCandidate::Token(
                TokenKind::Identifier(token) | TokenKind::WeakKeyword(token),
            ) => match fragment {
                MacroFragmentSpecifier::Pat | MacroFragmentSpecifier::PatParam => {
                    matches!(token.as_str(), "if" | "in")
                }
                MacroFragmentSpecifier::Path | MacroFragmentSpecifier::Type => {
                    matches!(token.as_str(), "as" | "where")
                }
                MacroFragmentSpecifier::Visibility => token != "priv",
                _ => false,
            },
            FollowCandidate::Token(
                TokenKind::EditionKeyword(token) | TokenKind::ReservedKeyword(token),
            ) => match fragment {
                MacroFragmentSpecifier::Pat | MacroFragmentSpecifier::PatParam => {
                    matches!(token.as_str(), "if" | "in")
                }
                MacroFragmentSpecifier::Path | MacroFragmentSpecifier::Type => {
                    matches!(token.as_str(), "as" | "where")
                }
                MacroFragmentSpecifier::Visibility => token != "priv",
                _ => false,
            },
            _ => false,
        }
    }

    fn visibility_follow_allows(candidate: &FollowCandidate) -> bool {
        match candidate {
            FollowCandidate::Fragment(
                MacroFragmentSpecifier::Ident
                | MacroFragmentSpecifier::Type
                | MacroFragmentSpecifier::Path,
            ) => true,
            FollowCandidate::Token(TokenKind::Identifier(token)) => token != "priv",
            FollowCandidate::Token(
                TokenKind::WeakKeyword(token)
                | TokenKind::EditionKeyword(token)
                | TokenKind::ReservedKeyword(token),
            ) => token != "priv",
            FollowCandidate::Token(TokenKind::OpenDelimiter(
                Delimiter::Parenthesis | Delimiter::Bracket,
            )) => true,
            FollowCandidate::Token(TokenKind::Punctuation(token)) => {
                matches!(
                    token.as_str(),
                    "!" | "&" | "&&" | "*" | "::" | "<" | "," | "?" | ">" | ">>"
                )
            }
            FollowCandidate::Token(TokenKind::Lifetime(_)) => true,
            _ => false,
        }
    }

    fn parse_sequence(
        input: MatcherDefinitionInput<'_>,
        start: usize,
        end: usize,
        status: &mut MatcherParseStatus,
        depth: usize,
    ) -> Vec<MacroMatcherElement> {
        let mut elements = Vec::new();
        let mut index = start;
        if depth > MATCH_NESTING_LIMIT {
            *status = MatcherParseStatus::Unsupported;
            return elements;
        }
        while index < end {
            let Some(token) = input.tokens.get(index) else {
                *status = MatcherParseStatus::Invalid;
                break;
            };
            if Recovery::is_punctuation(token, "$") {
                if let Some(parsed) = Self::parse_dollar(input, index, end, status, depth + 1) {
                    elements.push(parsed.0);
                    index = parsed.1;
                } else {
                    *status = MatcherParseStatus::Invalid;
                    index += 1;
                }
                continue;
            }
            if let TokenKind::OpenDelimiter(delimiter) = token.kind() {
                let Some(close) =
                    Recovery::matching_delimiter(input.tokens, index).filter(|i| *i < end)
                else {
                    *status = MatcherParseStatus::Invalid;
                    if let Some(element) = Self::token_element(input.source, token) {
                        elements.push(element);
                    }
                    index += 1;
                    continue;
                };
                let nested = Self::parse_sequence(input, index + 1, close, status, depth + 1);
                elements.push(MacroMatcherElement::Group {
                    delimiter: *delimiter,
                    bounds: token.start()..input.tokens[close].end(),
                    elements: nested,
                });
                index = close + 1;
                continue;
            }
            if matches!(token.kind(), TokenKind::CloseDelimiter(_)) {
                *status = MatcherParseStatus::Invalid;
            }
            if let Some(element) = Self::token_element(input.source, token) {
                elements.push(element);
            } else {
                *status = MatcherParseStatus::Invalid;
            }
            index += 1;
        }
        elements
    }

    fn parse_dollar(
        input: MatcherDefinitionInput<'_>,
        start: usize,
        end: usize,
        status: &mut MatcherParseStatus,
        depth: usize,
    ) -> Option<(MacroMatcherElement, usize)> {
        let next = start + 1;
        match input.tokens.get(next)?.kind() {
            TokenKind::OpenDelimiter(Delimiter::Parenthesis) => {
                let close =
                    Recovery::matching_delimiter(input.tokens, next).filter(|i| *i < end)?;
                let mut operator_index = close + 1;
                let mut separator = None;
                if !matches!(input.tokens.get(operator_index).map(Token::kind), Some(TokenKind::Punctuation(value)) if matches!(value.as_str(), "*" | "+" | "?"))
                {
                    let separator_token = input.tokens.get(operator_index)?;
                    if matches!(
                        separator_token.kind(),
                        TokenKind::OpenDelimiter(_) | TokenKind::CloseDelimiter(_)
                    ) || matches!(separator_token.kind(), TokenKind::Punctuation(value) if matches!(value.as_str(), "*" | "+" | "?"))
                        || Recovery::is_punctuation(separator_token, "$")
                    {
                        return None;
                    }
                    separator = Some(Box::new(Self::token_element(
                        input.source,
                        separator_token,
                    )?));
                    operator_index += 1;
                }
                let operator_token = input.tokens.get(operator_index)?;
                let operator = match operator_token.kind() {
                    TokenKind::Punctuation(value) if value == "*" => {
                        MacroRepetitionOperator::ZeroOrMore
                    }
                    TokenKind::Punctuation(value) if value == "+" => {
                        MacroRepetitionOperator::OneOrMore
                    }
                    TokenKind::Punctuation(value) if value == "?" => {
                        MacroRepetitionOperator::ZeroOrOne
                    }
                    _ => return None,
                };
                if operator == MacroRepetitionOperator::ZeroOrOne && separator.is_some() {
                    *status = MatcherParseStatus::Invalid;
                }
                let inner = Self::parse_sequence(input, next + 1, close, status, depth + 1);
                if inner.is_empty() {
                    *status = MatcherParseStatus::Invalid;
                }
                Some((
                    MacroMatcherElement::Repetition {
                        bounds: input.tokens[start].start()..operator_token.end(),
                        elements: inner,
                        separator,
                        operator,
                    },
                    operator_index + 1,
                ))
            }
            TokenKind::Identifier(name) | TokenKind::WeakKeyword(name) if name != "crate" => {
                let colon = input.tokens.get(start + 2)?;
                if !Recovery::is_punctuation(colon, ":") {
                    return None;
                }
                let fragment_token = input.tokens.get(start + 3)?;
                let fragment_name = fragment_token.kind().identifier()?;
                let fragment = Self::fragment_specifier(fragment_name)?;
                if !Self::capture_supported(fragment) {
                    *status = MatcherParseStatus::Unsupported;
                }
                Some((
                    MacroMatcherElement::Metavariable {
                        name: name.clone(),
                        fragment,
                        bounds: input.tokens[start].start()..fragment_token.end(),
                    },
                    start + 4,
                ))
            }
            _ => None,
        }
    }

    fn token_element(source: &SourceFile, token: &Token) -> Option<MacroMatcherElement> {
        let text = source.slice(token.start(), token.end())?.to_owned();
        Some(MacroMatcherElement::Token(MacroMatcherToken::new(
            token.kind().clone(),
            text,
            token.start()..token.end(),
        )))
    }

    fn fragment_specifier(name: &str) -> Option<MacroFragmentSpecifier> {
        match name {
            "block" => Some(MacroFragmentSpecifier::Block),
            "expr" => Some(MacroFragmentSpecifier::Expr),
            "expr_2021" => Some(MacroFragmentSpecifier::Expr2021),
            "ident" => Some(MacroFragmentSpecifier::Ident),
            "item" => Some(MacroFragmentSpecifier::Item),
            "lifetime" => Some(MacroFragmentSpecifier::Lifetime),
            "literal" => Some(MacroFragmentSpecifier::Literal),
            "meta" => Some(MacroFragmentSpecifier::Meta),
            "pat" => Some(MacroFragmentSpecifier::Pat),
            "pat_param" => Some(MacroFragmentSpecifier::PatParam),
            "path" => Some(MacroFragmentSpecifier::Path),
            "stmt" => Some(MacroFragmentSpecifier::Stmt),
            "tt" => Some(MacroFragmentSpecifier::TokenTree),
            "ty" => Some(MacroFragmentSpecifier::Type),
            "vis" => Some(MacroFragmentSpecifier::Visibility),
            _ => None,
        }
    }

    pub(super) fn capture_supported(fragment: MacroFragmentSpecifier) -> bool {
        matches!(
            fragment,
            MacroFragmentSpecifier::Block
                | MacroFragmentSpecifier::Expr
                | MacroFragmentSpecifier::Expr2021
                | MacroFragmentSpecifier::Ident
                | MacroFragmentSpecifier::Item
                | MacroFragmentSpecifier::Lifetime
                | MacroFragmentSpecifier::Literal
                | MacroFragmentSpecifier::Meta
                | MacroFragmentSpecifier::Pat
                | MacroFragmentSpecifier::PatParam
                | MacroFragmentSpecifier::Path
                | MacroFragmentSpecifier::Stmt
                | MacroFragmentSpecifier::TokenTree
                | MacroFragmentSpecifier::Type
                | MacroFragmentSpecifier::Visibility
        )
    }
}

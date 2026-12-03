use std::ops::Range;

use crate::{
    ast::{
        ExpressionBlockKind, ExpressionSyntaxKind, MacroCaptureCoverage, MacroFragmentSpecifier,
        MacroMatcherElement, MacroTokenTree,
    },
    parser::{
        attributes::AttributeParser,
        block::BlockParser,
        expression::pratt::PrattParser,
        items::Parser,
        path::PathParser,
        patterns::{PatternParseContext, PatternParser},
        token_cursor::TokenCursor,
        types::TypeParser,
    },
    Delimiter, PatternSyntaxKind, RustEdition, SourceFile, Token, TokenKind,
};

pub(super) struct FragmentInput<'a> {
    source: &'a SourceFile,
    tokens: &'a [Token],
    edition: RustEdition,
}

impl<'a> FragmentInput<'a> {
    pub(super) fn new(source: &'a SourceFile, tokens: &'a [Token], edition: RustEdition) -> Self {
        Self {
            source,
            tokens,
            edition,
        }
    }

    pub(super) fn source(&self) -> &'a SourceFile {
        self.source
    }

    pub(super) fn tokens(&self) -> &'a [Token] {
        self.tokens
    }

    pub(super) fn edition(&self) -> RustEdition {
        self.edition
    }
}

pub(super) struct MacroFragmentParser;

impl MacroFragmentParser {
    fn token_matches(
        expected_kind: &TokenKind,
        expected_bounds: &Range<usize>,
        tree: &MacroTokenTree,
        source: &SourceFile,
    ) -> bool {
        if tree.kind() != Some(expected_kind) {
            return false;
        }
        let expected_text = source.slice(expected_bounds.start, expected_bounds.end);
        let actual_bounds = tree.bounds();
        expected_text.is_some()
            && expected_text == source.slice(actual_bounds.start, actual_bounds.end)
    }

    pub(super) fn ident_fragment_end(trees: &[MacroTokenTree], index: usize) -> Option<usize> {
        let tree = trees.get(index)?;
        if matches!(tree.kind(), Some(TokenKind::Punctuation(value)) if value == "$") {
            let crate_tree = trees.get(index + 1)?;
            let crate_name = crate_tree.kind().and_then(TokenKind::word)?;
            return (crate_name == "crate" && tree.bounds().end == crate_tree.bounds().start)
                .then_some(index + 2);
        }
        tree.kind()
            .and_then(TokenKind::word)
            .filter(|name| *name != "_")
            .map(|_| index + 1)
    }

    pub(super) fn literal_fragment_end(trees: &[MacroTokenTree], index: usize) -> Option<usize> {
        let tree = trees.get(index)?;
        if matches!(tree.kind(), Some(TokenKind::Literal(_)))
            || matches!(
                tree.kind().and_then(TokenKind::word),
                Some("true" | "false")
            )
        {
            return Some(index + 1);
        }
        if matches!(tree.kind(), Some(TokenKind::Punctuation(value)) if value == "-")
            && trees.get(index + 1).is_some_and(Self::is_literal_fragment)
        {
            return Some(index + 2);
        }
        None
    }

    pub(super) fn is_literal_fragment(tree: &MacroTokenTree) -> bool {
        matches!(tree.kind(), Some(TokenKind::Literal(_)))
            || matches!(
                tree.kind().and_then(TokenKind::word),
                Some("true" | "false")
            )
    }

    pub(super) fn cannot_start_with(
        fragment: MacroFragmentSpecifier,
        tree: Option<&MacroTokenTree>,
    ) -> bool {
        matches!(
            fragment,
            MacroFragmentSpecifier::Expr
                | MacroFragmentSpecifier::Expr2021
                | MacroFragmentSpecifier::Pat
                | MacroFragmentSpecifier::PatParam
                | MacroFragmentSpecifier::Path
                | MacroFragmentSpecifier::Type
        ) && tree.is_some_and(|tree| {
            matches!(
                tree.kind(),
                Some(TokenKind::Punctuation(token))
                    if [";", ",", "=>", "=", ":", "?"].contains(&token.as_str())
            )
        })
    }

    pub(super) fn invalid_block_fragment(
        fragment: MacroFragmentSpecifier,
        trees: &[MacroTokenTree],
        index: usize,
    ) -> bool {
        fragment == MacroFragmentSpecifier::Block
            && trees.get(index).is_some_and(|tree| {
                tree.delimiter() == Some(Delimiter::Brace)
                    && matches!(
                        tree.children(),
                        [
                            MacroTokenTree::Leaf {
                                kind: TokenKind::Punctuation(hash),
                                ..
                            },
                            MacroTokenTree::Leaf {
                                kind: TokenKind::Punctuation(bang),
                                ..
                            },
                            MacroTokenTree::Group {
                                delimiter: Delimiter::Bracket,
                                ..
                            },
                            ..
                        ] if hash == "#" && bang == "!"
                    )
            })
    }

    pub(super) fn tree_matches_element(
        tree: Option<&MacroTokenTree>,
        element: &MacroMatcherElement,
        source: &SourceFile,
    ) -> bool {
        match (tree, element) {
            (
                Some(tree),
                MacroMatcherElement::Token {
                    kind: expected,
                    bounds,
                },
            ) => Self::token_matches(expected, bounds, tree, source),
            _ => false,
        }
    }

    pub(super) fn capture_end(
        fragment: MacroFragmentSpecifier,
        trees: &[MacroTokenTree],
        index: usize,
        input: &FragmentInput<'_>,
        scope_bounds: &Range<usize>,
    ) -> Option<(usize, MacroCaptureCoverage)> {
        if fragment == MacroFragmentSpecifier::Visibility {
            return Self::parse_fragment_end(fragment, trees, index, input, scope_bounds);
        }
        let tree = trees.get(index)?;
        let single_tree = match fragment {
            MacroFragmentSpecifier::TokenTree => true,
            MacroFragmentSpecifier::Block => tree.delimiter() == Some(Delimiter::Brace),
            MacroFragmentSpecifier::Ident => {
                return Self::ident_fragment_end(trees, index)
                    .map(|end| (end, MacroCaptureCoverage::Complete));
            }
            MacroFragmentSpecifier::Lifetime => matches!(tree.kind(), Some(TokenKind::Lifetime(_))),
            MacroFragmentSpecifier::Literal => {
                return Self::literal_fragment_end(trees, index)
                    .map(|end| (end, MacroCaptureCoverage::Complete));
            }
            _ => return Self::parse_fragment_end(fragment, trees, index, input, scope_bounds),
        };
        single_tree.then_some((index + 1, MacroCaptureCoverage::Complete))
    }

    pub(super) fn parse_fragment_end(
        fragment: MacroFragmentSpecifier,
        trees: &[MacroTokenTree],
        index: usize,
        input: &FragmentInput<'_>,
        scope_bounds: &Range<usize>,
    ) -> Option<(usize, MacroCaptureCoverage)> {
        let scope_close = input
            .tokens
            .iter()
            .position(|token| token.end() == scope_bounds.end)?;
        let token_start = trees
            .get(index)
            .and_then(|tree| {
                input
                    .tokens
                    .iter()
                    .position(|token| token.start() == tree.bounds().start)
            })
            .unwrap_or(scope_close);
        let boundary = match fragment {
            MacroFragmentSpecifier::Item => Parser::parse_macro_item_fragment_end(
                input.source,
                input.tokens,
                token_start,
                scope_close,
                input.edition,
            ),
            MacroFragmentSpecifier::Stmt => BlockParser::parse_macro_statement_fragment_end(
                input.source,
                input.tokens,
                token_start,
                scope_close,
                input.edition,
            ),
            MacroFragmentSpecifier::Meta => AttributeParser::parse_macro_meta_fragment_end(
                input.source,
                input.tokens,
                token_start,
                scope_close,
            ),
            MacroFragmentSpecifier::Visibility => {
                AttributeParser::parse_macro_visibility_fragment_end(
                    input.source,
                    input.tokens,
                    token_start,
                    scope_close,
                )
            }
            _ => None,
        };
        if let Some((token_end, coverage)) = boundary {
            if token_end == token_start {
                return Some((index, coverage));
            }
            let last_token = input.tokens.get(token_end.checked_sub(1)?)?;
            return trees
                .iter()
                .enumerate()
                .skip(index)
                .find(|(_, tree)| tree.bounds().end == last_token.end())
                .map(|(tree_index, _)| (tree_index + 1, coverage));
        }
        if !matches!(
            fragment,
            MacroFragmentSpecifier::Expr
                | MacroFragmentSpecifier::Expr2021
                | MacroFragmentSpecifier::Pat
                | MacroFragmentSpecifier::PatParam
                | MacroFragmentSpecifier::Path
                | MacroFragmentSpecifier::Type
        ) {
            return None;
        }
        let tree = trees.get(index)?;
        let token_start = input
            .tokens
            .iter()
            .position(|token| token.start() == tree.bounds().start)?;
        let mut cursor = TokenCursor::from_token_range(input.tokens, token_start..scope_close)?;
        let expression = match fragment {
            MacroFragmentSpecifier::Expr | MacroFragmentSpecifier::Expr2021 => {
                let expression = PrattParser::parse_prefix(input.source, &mut cursor).ok()?;
                let is_2024_expression = matches!(input.edition, RustEdition::E2024);
                let is_pre_2024_only_fragment = matches!(
                    expression.kind(),
                    ExpressionSyntaxKind::Underscore
                        | ExpressionSyntaxKind::Block {
                            kind: ExpressionBlockKind::Const,
                            ..
                        }
                );
                if is_pre_2024_only_fragment
                    && (fragment == MacroFragmentSpecifier::Expr2021 || !is_2024_expression)
                {
                    return None;
                }
                true
            }
            MacroFragmentSpecifier::Pat | MacroFragmentSpecifier::PatParam => {
                let Ok(pattern) =
                    PatternParser::parse_prefix(&mut cursor, false, PatternParseContext::Bounded)
                else {
                    return None;
                };
                let allows_top_level_or = fragment == MacroFragmentSpecifier::Pat
                    && matches!(input.edition, RustEdition::E2021 | RustEdition::E2024);
                allows_top_level_or || !matches!(pattern.kind(), PatternSyntaxKind::Or(_))
            }
            MacroFragmentSpecifier::Path => PathParser::parse(&mut cursor).is_ok(),
            MacroFragmentSpecifier::Type => TypeParser::parse(&mut cursor).is_ok(),
            _ => false,
        };
        if !expression {
            return None;
        }
        let consumed_end = cursor.consumed_end_index();
        let last_token = input.tokens.get(consumed_end.checked_sub(1)?)?;
        trees
            .iter()
            .enumerate()
            .skip(index)
            .find(|(_, tree)| tree.bounds().end == last_token.end())
            .map(|(tree_index, _)| (tree_index + 1, MacroCaptureCoverage::Complete))
    }

    pub(super) fn requires_parser_boundary(fragment: MacroFragmentSpecifier) -> bool {
        matches!(
            fragment,
            MacroFragmentSpecifier::Expr
                | MacroFragmentSpecifier::Expr2021
                | MacroFragmentSpecifier::Pat
                | MacroFragmentSpecifier::PatParam
                | MacroFragmentSpecifier::Path
                | MacroFragmentSpecifier::Type
                | MacroFragmentSpecifier::Item
                | MacroFragmentSpecifier::Stmt
                | MacroFragmentSpecifier::Meta
                | MacroFragmentSpecifier::Visibility
        )
    }

    pub(super) fn supports_tail_fallback(fragment: MacroFragmentSpecifier) -> bool {
        matches!(
            fragment,
            MacroFragmentSpecifier::Expr
                | MacroFragmentSpecifier::Expr2021
                | MacroFragmentSpecifier::Pat
                | MacroFragmentSpecifier::PatParam
                | MacroFragmentSpecifier::Path
                | MacroFragmentSpecifier::Type
        )
    }

    pub(super) fn combine_coverage(
        current: MacroCaptureCoverage,
        next: MacroCaptureCoverage,
    ) -> MacroCaptureCoverage {
        match (current, next) {
            (MacroCaptureCoverage::Invalid, _) | (_, MacroCaptureCoverage::Invalid) => {
                MacroCaptureCoverage::Invalid
            }
            (MacroCaptureCoverage::Unsupported, _) | (_, MacroCaptureCoverage::Unsupported) => {
                MacroCaptureCoverage::Unsupported
            }
            _ => MacroCaptureCoverage::Complete,
        }
    }

    pub(super) fn invalid_for_definition_edition(
        fragment: MacroFragmentSpecifier,
        trees: &[MacroTokenTree],
        start: usize,
        edition: RustEdition,
    ) -> bool {
        match fragment {
            MacroFragmentSpecifier::Expr | MacroFragmentSpecifier::Expr2021 => {
                let modern_expr =
                    fragment == MacroFragmentSpecifier::Expr && edition == RustEdition::E2024;
                if modern_expr {
                    return false;
                }
                let is_underscore = matches!(
                    trees.get(start).and_then(MacroTokenTree::kind),
                    Some(TokenKind::Identifier(name) | TokenKind::WeakKeyword(name))
                        if name == "_"
                );
                let is_const_block = matches!(
                    trees.get(start).and_then(MacroTokenTree::kind),
                    Some(TokenKind::Identifier(name) | TokenKind::WeakKeyword(name))
                        if name == "const"
                ) && trees
                    .get(start + 1)
                    .is_some_and(|tree| tree.delimiter() == Some(Delimiter::Brace));
                is_underscore || is_const_block
            }
            MacroFragmentSpecifier::Pat | MacroFragmentSpecifier::PatParam => {
                let allows_or = fragment == MacroFragmentSpecifier::Pat
                    && matches!(edition, RustEdition::E2021 | RustEdition::E2024);
                !allows_or
                    && trees
                        .get(start..)
                        .unwrap_or_default()
                        .iter()
                        .any(|tree| {
                            matches!(tree.kind(), Some(TokenKind::Punctuation(value)) if value == "|")
                        })
            }
            _ => false,
        }
    }

    pub(super) fn capture_bounds(
        trees: &[MacroTokenTree],
        start: usize,
        end: usize,
        tokens: &[Token],
        input_bounds: &Range<usize>,
    ) -> Range<usize> {
        if start < end {
            return trees[start].bounds().start..trees[end - 1].bounds().end;
        }
        let offset = trees.get(start).map_or_else(
            || Self::input_close_start(tokens, input_bounds),
            |tree| tree.bounds().start,
        );
        offset..offset
    }

    pub(super) fn input_close_start(tokens: &[Token], input_bounds: &Range<usize>) -> usize {
        tokens
            .iter()
            .find(|token| token.end() == input_bounds.end)
            .map_or(input_bounds.end, Token::start)
    }
}

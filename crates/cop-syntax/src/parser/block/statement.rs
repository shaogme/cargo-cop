use std::ops::Range;

use cop_i18n::t;

use crate::{
    ast::{AstFactory, ExpressionSyntax, ParseIssue, ParseIssueKind, TypeSyntax},
    parser::{
        expression::SyntaxCollector,
        patterns::{PatternParseContext, PatternParser},
        token_cursor::{SyntaxError, SyntaxErrorKind, TokenCursor},
        types::TypeParser,
        use_tree::ParsedUseTree,
    },
    Delimiter, SourceFile, Token, TokenKind,
};

#[derive(Clone)]
pub(super) struct ParsedTypeAnnotation {
    pub(super) syntax: TypeSyntax,
    pub(super) token_bounds: Range<usize>,
}

pub(super) enum StatementForm {
    Let,
    Use(ParsedUseTree),
    Expression,
}

pub(super) struct ParsedStatement {
    pub(super) end: usize,
    pub(super) form: StatementForm,
    pub(super) has_semicolon: bool,
    pub(super) is_tail: bool,
    pub(super) block_like: bool,
    pub(super) pattern: Option<Range<usize>>,
    pub(super) type_annotation: Option<ParsedTypeAnnotation>,
    pub(super) expression: Option<Range<usize>>,
    pub(super) expression_syntax: Option<ExpressionSyntax>,
    pub(super) let_else_block: Option<Range<usize>>,
}

pub(super) struct StatementParser;

impl StatementParser {
    pub(super) fn parse(
        source: &SourceFile,
        tokens: &[Token],
        start: usize,
        end: usize,
    ) -> Result<ParsedStatement, ParseIssue> {
        let mut cursor = TokenCursor::from_token_range(tokens, start..end)
            .ok_or_else(|| Self::issue(SyntaxError::new(SyntaxErrorKind::UnexpectedToken, 0..0)))?;
        if cursor.consume_identifier("use") {
            return Self::parse_use(source, &mut cursor);
        }
        if cursor.at_identifier("let") {
            return Self::parse_let(source, &mut cursor).map_err(Self::issue);
        }
        Self::parse_expression(source, &mut cursor).map_err(Self::issue)
    }

    fn issue(error: SyntaxError) -> ParseIssue {
        let unclosed = error.kind() == SyntaxErrorKind::UnclosedDelimiter;
        let issue_kind = if unclosed {
            ParseIssueKind::UnclosedDelimiter
        } else {
            ParseIssueKind::UnexpectedToken
        };
        AstFactory::parse_issue_with_boundary(
            issue_kind,
            error.bounds(),
            t!("syntax.unexpected_token"),
            unclosed,
        )
    }

    fn parse_let(
        source: &SourceFile,
        cursor: &mut TokenCursor<'_>,
    ) -> Result<ParsedStatement, SyntaxError> {
        cursor.consume_identifier("let");
        let pattern_start = cursor.index();
        PatternParser::parse_prefix(cursor, true, PatternParseContext::Bounded)?;
        let pattern = Some(pattern_start..cursor.index());
        let type_annotation = if cursor.consume_punctuation(":") {
            let type_start = cursor.index();
            let syntax = TypeParser::parse(cursor)?;
            Some(ParsedTypeAnnotation {
                syntax,
                token_bounds: type_start..cursor.consumed_end_index(),
            })
        } else {
            None
        };
        let mut expression = None;
        let mut let_else_block = None;
        if cursor.consume_punctuation("=") {
            let expression_start = cursor.index();
            SyntaxCollector::parse_expression_prefix(source, cursor)?;
            expression = Some(expression_start..cursor.index());
            if cursor.consume_identifier("else") {
                if !cursor.at_open_delimiter(Delimiter::Brace) {
                    return Err(Self::error(cursor));
                }
                let block = cursor
                    .skip_delimited_group()
                    .ok_or_else(|| Self::error(cursor))?;
                if !matches!(
                    cursor.tokens()[block.start].kind(),
                    TokenKind::OpenDelimiter(Delimiter::Brace)
                ) {
                    return Err(Self::error(cursor));
                }
                let_else_block = Some(block);
            }
        }
        let has_semicolon = cursor.consume_punctuation(";");
        Ok(ParsedStatement {
            end: cursor.index(),
            form: StatementForm::Let,
            has_semicolon,
            is_tail: false,
            block_like: false,
            pattern,
            type_annotation,
            expression,
            expression_syntax: None,
            let_else_block,
        })
    }

    fn parse_use(
        source: &SourceFile,
        cursor: &mut TokenCursor<'_>,
    ) -> Result<ParsedStatement, ParseIssue> {
        let tree = ParsedUseTree::parse(source, cursor)?;
        let has_semicolon = cursor.consume_punctuation(";");
        Ok(ParsedStatement {
            end: cursor.index(),
            form: StatementForm::Use(tree),
            has_semicolon,
            is_tail: false,
            block_like: false,
            pattern: None,
            type_annotation: None,
            expression: None,
            expression_syntax: None,
            let_else_block: None,
        })
    }

    fn parse_expression(
        source: &SourceFile,
        cursor: &mut TokenCursor<'_>,
    ) -> Result<ParsedStatement, SyntaxError> {
        let expression_start = cursor.index();
        let expression = SyntaxCollector::parse_expression_prefix(source, cursor)?;
        let expression_end = cursor.index();
        let has_semicolon = cursor.consume_punctuation(";");
        let is_tail = !has_semicolon && cursor.is_empty();
        let block_like = SyntaxCollector::expression_is_block_like(&expression);
        Ok(ParsedStatement {
            end: cursor.index(),
            form: StatementForm::Expression,
            has_semicolon,
            is_tail,
            block_like,
            pattern: None,
            type_annotation: None,
            expression: Some(expression_start..expression_end),
            expression_syntax: Some(expression),
            let_else_block: None,
        })
    }

    fn error(cursor: &TokenCursor<'_>) -> SyntaxError {
        let kind = if cursor.is_empty() {
            SyntaxErrorKind::UnexpectedEof
        } else {
            SyntaxErrorKind::UnexpectedToken
        };
        let bounds = cursor.peek().map_or_else(
            || cursor.offset()..cursor.offset(),
            |token| token.start()..token.end(),
        );
        SyntaxError::new(kind, bounds)
    }
}

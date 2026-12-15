use std::ops::Range;

use crate::{
    ast::{
        AssociatedHeadSyntax, AssociatedRelationSyntax, GenericArgumentSyntax, PathSegmentSyntax,
        PathSyntax, TypeSyntaxKind,
    },
    Delimiter, Token, TokenKind,
};

use super::{
    token_cursor::{SyntaxError, SyntaxErrorKind, TokenCursor},
    types::TypeParser,
};

pub(super) struct PathParser;

impl PathParser {
    pub(super) fn parse_expression(
        cursor: &mut TokenCursor<'_>,
    ) -> Result<PathSyntax, SyntaxError> {
        let start = cursor.index();
        let start_offset = cursor.offset();
        if cursor.at_angle_open() {
            return Self::parse_qualified(cursor, start, start_offset);
        }
        let leading_colon = cursor.consume_punctuation("::");
        let mut segments = vec![Self::parse_expression_segment(cursor)?];
        loop {
            if !cursor.consume_punctuation("::") {
                break;
            }
            if Self::parse_turbofish_arguments(cursor, &mut segments)? {
                continue;
            }
            segments.push(Self::parse_expression_segment(cursor)?);
        }
        let bounds = Self::span(
            cursor.tokens(),
            start,
            cursor.consumed_end_index(),
            start_offset,
            cursor.offset(),
        );
        Ok(PathSyntax::new(leading_colon, None, None, segments, bounds))
    }

    pub(super) fn parse(cursor: &mut TokenCursor<'_>) -> Result<PathSyntax, SyntaxError> {
        let start = cursor.index();
        let start_offset = cursor.offset();
        if cursor.at_angle_open() {
            return Self::parse_qualified(cursor, start, start_offset);
        }
        let leading_colon = cursor.consume_punctuation("::");
        let mut segments = Vec::new();
        segments.push(Self::parse_segment(cursor)?);
        loop {
            if !cursor.consume_punctuation("::") {
                break;
            }
            if Self::parse_turbofish_arguments(cursor, &mut segments)? {
                continue;
            }
            segments.push(Self::parse_segment(cursor)?);
        }
        let bounds = Self::span(
            cursor.tokens(),
            start,
            cursor.consumed_end_index(),
            start_offset,
            cursor.offset(),
        );
        Ok(PathSyntax::new(leading_colon, None, None, segments, bounds))
    }

    fn parse_qualified(
        cursor: &mut TokenCursor<'_>,
        start: usize,
        start_offset: usize,
    ) -> Result<PathSyntax, SyntaxError> {
        cursor.consume_angle_open();
        let self_type = TypeParser::parse(cursor)?;
        let trait_path = if cursor.consume_identifier("as") {
            Some(Box::new(Self::parse(cursor)?))
        } else {
            None
        };
        Self::expect_angle_close(cursor)?;
        if !cursor.consume_punctuation("::") {
            return Err(Self::error_at(cursor, SyntaxErrorKind::UnexpectedToken));
        }
        let mut segments = vec![Self::parse_segment(cursor)?];
        while cursor.consume_punctuation("::") {
            if Self::parse_turbofish_arguments(cursor, &mut segments)? {
                continue;
            }
            segments.push(Self::parse_segment(cursor)?);
        }
        let bounds = Self::span(
            cursor.tokens(),
            start,
            cursor.consumed_end_index(),
            start_offset,
            cursor.offset(),
        );
        Ok(PathSyntax::new(
            false,
            Some(Box::new(self_type)),
            trait_path,
            segments,
            bounds,
        ))
    }

    fn parse_segment(cursor: &mut TokenCursor<'_>) -> Result<PathSegmentSyntax, SyntaxError> {
        let start = cursor.index();
        let start_offset = cursor.offset();
        let token = cursor
            .peek()
            .ok_or_else(|| Self::error_at(cursor, SyntaxErrorKind::UnexpectedEof))?;
        let Some(name) = token.kind().identifier() else {
            return Err(Self::error_at(cursor, SyntaxErrorKind::UnexpectedToken));
        };
        let name = name.to_owned();
        cursor.consume();
        let arguments = if cursor.consume_angle_open() {
            let arguments = Self::parse_arguments(cursor)?;
            Self::expect_angle_close(cursor)?;
            arguments
        } else {
            Vec::new()
        };
        let bounds = Self::span(
            cursor.tokens(),
            start,
            cursor.consumed_end_index(),
            start_offset,
            cursor.offset(),
        );
        Ok(PathSegmentSyntax::new(name, arguments, bounds))
    }

    fn parse_expression_segment(
        cursor: &mut TokenCursor<'_>,
    ) -> Result<PathSegmentSyntax, SyntaxError> {
        let start = cursor.index();
        let start_offset = cursor.offset();
        let token = cursor
            .peek()
            .ok_or_else(|| Self::error_at(cursor, SyntaxErrorKind::UnexpectedEof))?;
        let Some(name) = token.kind().identifier() else {
            return Err(Self::error_at(cursor, SyntaxErrorKind::UnexpectedToken));
        };
        let name = name.to_owned();
        cursor.consume();
        Ok(PathSegmentSyntax::new(
            name,
            Vec::new(),
            Self::span(
                cursor.tokens(),
                start,
                cursor.consumed_end_index(),
                start_offset,
                cursor.offset(),
            ),
        ))
    }

    fn parse_turbofish_arguments(
        cursor: &mut TokenCursor<'_>,
        segments: &mut Vec<PathSegmentSyntax>,
    ) -> Result<bool, SyntaxError> {
        if !cursor.consume_angle_open() {
            return Ok(false);
        }
        let arguments = Self::parse_arguments(cursor)?;
        Self::expect_angle_close(cursor)?;
        let previous = segments.pop().expect("路径至少包含一个段");
        segments.push(PathSegmentSyntax::new(
            previous.name().to_owned(),
            arguments,
            previous.bounds().start..cursor.consumed_offset(),
        ));
        Ok(true)
    }

    pub(super) fn at_argument_end(cursor: &TokenCursor<'_>) -> bool {
        cursor.at_punctuation(",") || cursor.at_angle_close()
    }

    fn parse_arguments(
        cursor: &mut TokenCursor<'_>,
    ) -> Result<Vec<GenericArgumentSyntax>, SyntaxError> {
        let mut arguments = Vec::new();
        while !cursor.is_empty() && !cursor.at_angle_close() {
            let start = cursor.checkpoint();
            match Self::parse_argument(cursor) {
                Ok(argument) => arguments.push(argument),
                Err(error) if error.kind() == SyntaxErrorKind::InvalidGenericArgument => {
                    cursor.record_argument_error(error)?;
                    cursor.restore(start);
                    Self::skip_invalid_argument(cursor)?;
                }
                Err(error) => return Err(error),
            }
            if cursor.checkpoint() == start || !Self::at_argument_end(cursor) {
                return Err(Self::error_at(cursor, SyntaxErrorKind::UnexpectedToken));
            }
            if !cursor.consume_punctuation(",") {
                break;
            }
        }
        Ok(arguments)
    }

    fn skip_invalid_argument(cursor: &mut TokenCursor<'_>) -> Result<(), SyntaxError> {
        let mut depth = 0;
        while !cursor.is_empty() {
            if depth == 0 && Self::at_argument_end(cursor) {
                return Ok(());
            }
            if cursor.at_punctuation(";")
                || matches!(
                    cursor.peek().map(Token::kind),
                    Some(TokenKind::CloseDelimiter(_))
                )
            {
                return Err(Self::error_at(cursor, SyntaxErrorKind::UnexpectedToken));
            }
            if cursor.consume_angle_open() {
                depth += 1;
            } else if cursor.consume_angle_close() {
                depth -= 1;
            } else if matches!(
                cursor.peek().map(Token::kind),
                Some(TokenKind::OpenDelimiter(_))
            ) {
                cursor
                    .skip_delimited_group()
                    .ok_or_else(|| Self::error_at(cursor, SyntaxErrorKind::UnclosedDelimiter))?;
            } else {
                cursor.advance_current();
            }
        }
        Err(Self::error_at(cursor, SyntaxErrorKind::UnexpectedEof))
    }

    fn parse_argument(cursor: &mut TokenCursor<'_>) -> Result<GenericArgumentSyntax, SyntaxError> {
        if let Some(TokenKind::Lifetime(name)) = cursor.peek().map(Token::kind) {
            let name = name.to_owned();
            cursor.consume();
            return Ok(GenericArgumentSyntax::Lifetime(name));
        }
        if Self::at_const_argument(cursor) {
            return Self::const_range(cursor).map(GenericArgumentSyntax::Const);
        }

        // A GAT head and an ordinary type have the same prefix. Parse it once,
        // then move a single, unqualified segment into the associated argument.
        let start = cursor.index();
        let ty = TypeParser::parse(cursor)?;
        if !cursor.at_punctuation("=") && !cursor.at_punctuation(":") {
            return Ok(GenericArgumentSyntax::Type(ty));
        }
        let name = &cursor.tokens()[start];
        let TypeSyntaxKind::Path(path) = ty.into_kind() else {
            return Err(Self::error_at(
                cursor,
                SyntaxErrorKind::InvalidGenericArgument,
            ));
        };
        let head = path
            .into_associated_head(name.start()..name.end())
            .ok_or_else(|| Self::error_at(cursor, SyntaxErrorKind::InvalidGenericArgument))?;
        Self::parse_associated(cursor, head).map_err(|error| {
            if error.kind() == SyntaxErrorKind::UnexpectedToken {
                SyntaxError::new(SyntaxErrorKind::InvalidGenericArgument, error.bounds())
            } else {
                error
            }
        })
    }

    fn parse_associated(
        cursor: &mut TokenCursor<'_>,
        head: AssociatedHeadSyntax,
    ) -> Result<GenericArgumentSyntax, SyntaxError> {
        let start = head.bounds().start;
        let operator = cursor.offset()..cursor.offset() + 1;
        let relation = if cursor.consume_punctuation(":") {
            AssociatedRelationSyntax::Bounds(TypeParser::parse_associated_bounds(cursor)?)
        } else if cursor.consume_punctuation("=") {
            if Self::at_const_argument(cursor) {
                AssociatedRelationSyntax::ConstEq(Self::const_range(cursor)?)
            } else {
                AssociatedRelationSyntax::TypeEq(TypeParser::parse(cursor)?)
            }
        } else {
            return Err(Self::error_at(
                cursor,
                SyntaxErrorKind::InvalidGenericArgument,
            ));
        };
        if !Self::at_argument_end(cursor) {
            return Err(Self::error_at(
                cursor,
                SyntaxErrorKind::InvalidGenericArgument,
            ));
        }
        Ok(GenericArgumentSyntax::Associated {
            head,
            operator,
            relation,
            bounds: start..cursor.consumed_offset(),
        })
    }

    fn at_const_argument(cursor: &TokenCursor<'_>) -> bool {
        matches!(cursor.peek().map(Token::kind), Some(TokenKind::Literal(_)))
            || cursor.at_open_delimiter(Delimiter::Brace)
            || cursor.at_punctuation("-")
    }

    fn const_range(cursor: &mut TokenCursor<'_>) -> Result<Range<usize>, SyntaxError> {
        let start = cursor.offset();
        if cursor.at_open_delimiter(Delimiter::Brace) {
            cursor
                .skip_delimited_group()
                .ok_or_else(|| Self::error_at(cursor, SyntaxErrorKind::UnclosedDelimiter))?;
        } else {
            cursor.consume_punctuation("-");
            if !matches!(cursor.peek().map(Token::kind), Some(TokenKind::Literal(_))) {
                return Err(Self::error_at(cursor, SyntaxErrorKind::UnexpectedToken));
            }
            cursor.consume();
        }
        Ok(start..cursor.consumed_offset())
    }

    fn expect_angle_close(cursor: &mut TokenCursor<'_>) -> Result<(), SyntaxError> {
        if cursor.consume_angle_close() {
            Ok(())
        } else {
            Err(Self::error_at(
                cursor,
                if cursor.is_empty() {
                    SyntaxErrorKind::UnexpectedEof
                } else {
                    SyntaxErrorKind::UnexpectedToken
                },
            ))
        }
    }

    pub(super) fn error_at(cursor: &TokenCursor<'_>, kind: SyntaxErrorKind) -> SyntaxError {
        let token = cursor.peek();
        SyntaxError::new(
            kind,
            token.map_or(cursor.offset()..cursor.offset(), |token| {
                token.start()..token.end()
            }),
        )
    }

    pub(super) fn span(
        tokens: &[Token],
        start: usize,
        end: usize,
        start_offset: usize,
        end_offset: usize,
    ) -> Range<usize> {
        let start = tokens
            .get(start)
            .map_or(start_offset, |token| token.start().max(start_offset));
        let end = end
            .checked_sub(1)
            .and_then(|index| tokens.get(index))
            .map_or(end_offset, |token| end_offset.min(token.end()));
        start..end.max(start)
    }
}

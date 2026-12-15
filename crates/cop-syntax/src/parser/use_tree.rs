use std::ops::Range;

use cop_i18n::t;

use crate::{
    ast::{
        AstFactory, AstNodeId, Attribute, ParseIssue, ParseIssueKind, SyntaxNode, SyntaxNodeData,
        SyntaxNodeKind, UseTreeSyntaxData, UseTreeTail,
    },
    recovery::Recovery,
    Delimiter, SourceFile, Token,
};

use super::{attributes::AttributeParser, token_cursor::TokenCursor};

struct OpenGroup {
    index: usize,
    has_prefix: bool,
}

struct PendingNode {
    parent: Option<usize>,
    attributes: Vec<Attribute>,
    bounds: Range<usize>,
    path: Vec<String>,
    tail: UseTreeTail,
}

/// Preorder nodes stay local until the caller accepts the statement boundary.
/// No partial import (not even an earlier sibling) can enter the AST on failure.
pub(super) struct ParsedUseTree {
    nodes: Vec<PendingNode>,
}

impl ParsedUseTree {
    pub(super) fn parse(
        source: &SourceFile,
        cursor: &mut TokenCursor<'_>,
    ) -> Result<Self, ParseIssue> {
        let mut nodes = Vec::new();
        let mut groups = Vec::<OpenGroup>::new();
        loop {
            let parent = groups.last();
            let attributes = Self::attributes(source, cursor)?;
            let start = attributes
                .first()
                .map_or_else(|| cursor.offset(), Attribute::start);
            let mut path = Vec::new();
            let absolute = cursor.consume_punctuation("::");
            if absolute {
                path.push("::".to_owned());
            }
            let mut has_prefix = !absolute && parent.is_some_and(|group| group.has_prefix);
            let tail = loop {
                let token_start = cursor.offset();
                if cursor.consume_open_delimiter(Delimiter::Brace) {
                    break UseTreeTail::Group {
                        braces: token_start..cursor.consumed_offset(),
                    };
                }
                if has_prefix && cursor.consume_punctuation("*") {
                    break UseTreeTail::Glob {
                        star: token_start..cursor.consumed_offset(),
                    };
                }
                let Some(identifier) = cursor
                    .peek()
                    .and_then(|token| token.kind().identifier())
                    .filter(|name| is_use_path_identifier(name))
                else {
                    return Err(Self::expected_segment(cursor));
                };
                path.push(identifier.to_owned());
                cursor.consume();
                has_prefix = true;
                if !cursor.consume_punctuation("::") {
                    let alias = Self::alias(cursor)?;
                    break UseTreeTail::Name { alias };
                }
            };
            let opens_group = matches!(tail, UseTreeTail::Group { .. });
            nodes.push(PendingNode {
                parent: parent.map(|group| group.index),
                attributes,
                bounds: start..cursor.consumed_offset(),
                path,
                tail,
            });
            if opens_group {
                groups.push(OpenGroup {
                    index: nodes.len() - 1,
                    has_prefix,
                });
                if !cursor.at_close_delimiter(Delimiter::Brace) {
                    continue;
                }
            }
            // Empty groups and a single trailing comma both close here. Each iteration
            // consumes either a sibling separator or a closing brace, never an empty child.
            while let Some(group) = groups.last() {
                if !cursor.at_close_delimiter(Delimiter::Brace) {
                    if !cursor.consume_punctuation(",") {
                        return Err(Self::unexpected(cursor));
                    }
                    if !cursor.at_close_delimiter(Delimiter::Brace) {
                        break;
                    }
                }
                cursor.consume_close_delimiter(Delimiter::Brace);
                let node = &mut nodes[group.index];
                node.bounds.end = cursor.consumed_offset();
                if let UseTreeTail::Group { braces } = &mut node.tail {
                    braces.end = node.bounds.end;
                }
                groups.pop();
            }
            if groups.is_empty() {
                break;
            }
        }
        if cursor.at_identifier("as")
            || cursor.at_punctuation("*")
            || cursor.at_punctuation("::")
            || cursor.at_punctuation(",")
            || cursor.at_open_delimiter(Delimiter::Brace)
        {
            return Err(Self::unexpected(cursor));
        }
        Ok(Self { nodes })
    }

    pub(super) fn publish(self, parent: AstNodeId, ast_nodes: &mut Vec<SyntaxNode>) {
        let base = ast_nodes.len();
        for node in self.nodes {
            let parent_id = node
                .parent
                .map_or(parent, |index| AstNodeId::new(base + index));
            let id = AstFactory::push_ast_node(
                ast_nodes,
                Some(parent_id),
                SyntaxNodeKind::UseTree,
                node.bounds,
                node.attributes,
            );
            AstFactory::set_ast_node_data(
                ast_nodes,
                id,
                SyntaxNodeData::UseTree(UseTreeSyntaxData::new(node.path, node.tail)),
            );
        }
    }

    fn attributes(
        source: &SourceFile,
        cursor: &mut TokenCursor<'_>,
    ) -> Result<Vec<Attribute>, ParseIssue> {
        if !cursor.at_punctuation("#") {
            return Ok(Vec::new());
        }
        let mut index = cursor.index();
        let mut issues = Vec::new();
        let attributes = AttributeParser::parse_attributes(
            source,
            &cursor.tokens()[..cursor.end()],
            &mut index,
            &mut issues,
        );
        if let Some(issue) = issues.into_iter().next() {
            return Err(issue);
        }
        if let Some(inner) = attributes.iter().find(|attribute| attribute.is_inner()) {
            return Err(Self::invalid(inner.start()..inner.end()));
        }
        while cursor.index() < index {
            cursor.consume();
        }
        Ok(attributes)
    }

    fn alias(cursor: &mut TokenCursor<'_>) -> Result<Option<String>, ParseIssue> {
        if !cursor.consume_identifier("as") {
            return Ok(None);
        }
        let alias = cursor
            .peek()
            .and_then(|token| token.kind().identifier())
            .filter(|name| is_use_alias(name))
            .ok_or_else(|| Self::unexpected(cursor))?
            .to_owned();
        cursor.consume();
        Ok(Some(alias))
    }

    fn expected_segment(cursor: &TokenCursor<'_>) -> ParseIssue {
        if cursor.is_empty()
            || cursor.at_punctuation(";")
            || cursor.at_close_delimiter(Delimiter::Brace)
        {
            if let Some(separator) = cursor
                .index()
                .checked_sub(1)
                .and_then(|index| cursor.tokens().get(index))
                .filter(|token| Recovery::is_punctuation(token, "::"))
            {
                return Self::invalid(separator.start()..separator.end());
            }
        }
        Self::unexpected(cursor)
    }

    fn unexpected(cursor: &TokenCursor<'_>) -> ParseIssue {
        Self::invalid(cursor.offset()..cursor.peek().map_or_else(|| cursor.offset(), Token::end))
    }

    fn invalid(bounds: Range<usize>) -> ParseIssue {
        AstFactory::parse_issue(
            ParseIssueKind::UnexpectedToken,
            bounds,
            t!("syntax.use_tree_invalid"),
        )
    }
}

fn is_use_path_identifier(identifier: &str) -> bool {
    matches!(identifier, "crate" | "self" | "Self" | "super") || is_plain_identifier(identifier)
}

fn is_use_alias(identifier: &str) -> bool {
    identifier == "_" || is_plain_identifier(identifier)
}

fn is_plain_identifier(identifier: &str) -> bool {
    if let Some(raw_identifier) = identifier.strip_prefix("r#") {
        return !matches!(raw_identifier, "_" | "crate" | "self" | "Self" | "super");
    }
    if identifier == "_" {
        return false;
    }
    if matches!(identifier, "crate" | "self" | "Self" | "super") {
        return false;
    }
    !matches!(
        identifier,
        "abstract"
            | "as"
            | "become"
            | "box"
            | "break"
            | "const"
            | "continue"
            | "do"
            | "else"
            | "enum"
            | "extern"
            | "false"
            | "final"
            | "fn"
            | "for"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "macro"
            | "match"
            | "mod"
            | "move"
            | "override"
            | "priv"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "static"
            | "struct"
            | "trait"
            | "true"
            | "type"
            | "typeof"
            | "union"
            | "unsafe"
            | "unsized"
            | "use"
            | "virtual"
            | "where"
            | "while"
            | "yield"
    )
}

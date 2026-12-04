use std::{mem, ops::Range};

use cop_cfg::CfgExpression;

use crate::{
    ast::{
        AstFactory, AstNodeId, Attribute, SyntaxNodeData, SyntaxNodeKind, TypeSyntax, Visibility,
    },
    parser::{
        attributes::AttributeParser,
        items::{Parser, ParserInput},
        token_cursor::TokenCursor,
        types::{ParsedTypeInput, TypeParser},
    },
    recovery::Recovery,
    Delimiter, RustEdition, TokenKind,
};

use super::{
    macro_profiles::MacroSyntaxParser,
    pratt::PrattParser,
    tree::{EmitContext, ExpressionTree},
    SyntaxRequest,
};

struct Branch {
    predicate: Option<CfgExpression>,
    bounds: Range<usize>,
    payload: Range<usize>,
}

struct ThreadLocalDeclaration {
    attributes: Vec<Attribute>,
    visibility: Visibility,
    name: String,
    bounds: Range<usize>,
    ty: TypeSyntax,
    initializer: Range<usize>,
}

struct TaskLocalDeclaration {
    attributes: Vec<Attribute>,
    visibility: Visibility,
    name: String,
    bounds: Range<usize>,
    ty: TypeSyntax,
}

pub(super) struct StructuredMacros;

impl StructuredMacros {
    pub(super) fn cfg_select(
        context: &mut EmitContext<'_>,
        input: &Range<usize>,
        parent: AstNodeId,
        item: bool,
    ) -> Option<()> {
        let branches = Self::branches(context, input, item)?;
        for branch in branches {
            let id = AstFactory::push_data_node(
                context.ast_nodes,
                parent,
                SyntaxNodeKind::CfgSelectBranch,
                branch.bounds,
                SyntaxNodeData::CfgSelectBranch(branch.predicate),
            );
            if item {
                Self::emit_items(context, branch.payload, id);
            } else {
                Self::emit_expression(context, branch.payload, id);
            }
        }
        Some(())
    }

    fn branches(
        context: &EmitContext<'_>,
        input: &Range<usize>,
        item: bool,
    ) -> Option<Vec<Branch>> {
        let tokens = context.tokens;
        let range = MacroSyntaxParser::input_token_range(tokens, input)?;
        let mut start = range.start;
        let mut branches = Vec::new();
        while start < range.end {
            let arrow = MacroSyntaxParser::top_level_punctuation(tokens, start..range.end, "=>")?;
            let predicate_bounds = MacroSyntaxParser::byte_bounds(tokens, start..arrow);
            let spelling = context
                .source
                .slice(predicate_bounds.start, predicate_bounds.end)?;
            let predicate = if spelling.trim() == "_" {
                None
            } else {
                Some(CfgExpression::parse_predicate_at(spelling, predicate_bounds.start).ok()?)
            };
            let payload_start = arrow + 1;
            let brace_end = match tokens.get(payload_start)?.kind() {
                TokenKind::OpenDelimiter(Delimiter::Brace) => {
                    Some(Recovery::matching_delimiter(tokens, payload_start)? + 1)
                }
                _ => None,
            };
            let (branch_end, payload) = match brace_end {
                Some(end) => {
                    let content = payload_start + 1..end - 1;
                    (end, content)
                }
                None if !item => {
                    let mut cursor =
                        TokenCursor::from_token_range(tokens, payload_start..range.end)?;
                    PrattParser::parse_prefix(context.source, &mut cursor).ok()?;
                    let end = cursor.index();
                    if !cursor.is_empty() && !cursor.at_punctuation(",") {
                        return None;
                    }
                    (end, payload_start..end)
                }
                None => return None,
            };
            if branch_end > range.end || payload.is_empty() {
                return None;
            }
            if !item
                && PrattParser::parse_complete(context.source, tokens, payload.clone()).is_err()
            {
                return None;
            }
            branches.push(Branch {
                predicate,
                bounds: MacroSyntaxParser::byte_bounds(tokens, start..branch_end),
                payload,
            });
            start = branch_end;
            if start < range.end && Recovery::is_punctuation(&tokens[start], ",") {
                start += 1;
            }
        }
        Some(branches)
    }

    fn emit_items(context: &mut EmitContext<'_>, payload: Range<usize>, parent: AstNodeId) {
        let mut parser = Parser::new(ParserInput {
            source: context.source,
            tokens: &context.tokens[..payload.end],
            edition: context.edition.unwrap_or(RustEdition::E2015),
            cursor: payload.start,
            issues: mem::take(context.issues),
            ast_nodes: mem::take(context.ast_nodes),
            macro_profiles: context.macro_profiles,
            defer_opaque_macro_diagnostics: context.defer_opaque_macro_diagnostics,
        });
        parser.parse_items(false, parent);
        (*context.ast_nodes, *context.issues) = parser.into_parts();
    }

    pub(super) fn thread_local(
        context: &mut EmitContext<'_>,
        input: &Range<usize>,
        parent: AstNodeId,
    ) -> Option<()> {
        let tokens = context.tokens;
        let range = MacroSyntaxParser::input_token_range(tokens, input)?;
        let mut declarations = Vec::new();
        for part in MacroSyntaxParser::split_top_level(tokens, range, ";") {
            declarations.push(Self::thread_local_declaration(context, part)?);
        }
        for declaration in declarations {
            let id = AstFactory::push_data_node(
                context.ast_nodes,
                parent,
                SyntaxNodeKind::ThreadLocalDeclaration,
                declaration.bounds,
                SyntaxNodeData::ThreadLocalDeclaration {
                    visibility: declaration.visibility,
                    name: declaration.name,
                },
            );
            AstFactory::set_ast_node_attributes(context.ast_nodes, id, declaration.attributes);
            TypeParser::collect_parsed(ParsedTypeInput {
                syntax: declaration.ty,
                tokens,
                parent: id,
                ast_nodes: context.ast_nodes,
                issues: context.issues,
            });
            Self::emit_expression(context, declaration.initializer, id);
        }
        Some(())
    }

    pub(super) fn task_local(
        context: &mut EmitContext<'_>,
        input: &Range<usize>,
        parent: AstNodeId,
    ) -> Option<()> {
        let tokens = context.tokens;
        let range = MacroSyntaxParser::input_token_range(tokens, input)?;
        let declarations = MacroSyntaxParser::split_top_level(tokens, range, ";")
            .into_iter()
            .map(|part| Self::task_local_declaration(context, part))
            .collect::<Option<Vec<_>>>()?;
        for declaration in declarations {
            let id = AstFactory::push_data_node(
                context.ast_nodes,
                parent,
                SyntaxNodeKind::TaskLocalDeclaration,
                declaration.bounds,
                SyntaxNodeData::TaskLocalDeclaration {
                    visibility: declaration.visibility,
                    name: declaration.name,
                },
            );
            AstFactory::set_ast_node_attributes(context.ast_nodes, id, declaration.attributes);
            TypeParser::collect_parsed(ParsedTypeInput {
                syntax: declaration.ty,
                tokens,
                parent: id,
                ast_nodes: context.ast_nodes,
                issues: context.issues,
            });
        }
        Some(())
    }

    fn thread_local_declaration(
        context: &EmitContext<'_>,
        part: Range<usize>,
    ) -> Option<ThreadLocalDeclaration> {
        let tokens = &context.tokens[..part.end];
        let mut start = part.start;
        let mut issues = Vec::new();
        let attributes =
            AttributeParser::parse_attributes(context.source, tokens, &mut start, &mut issues);
        let visibility =
            AttributeParser::parse_visibility(context.source, tokens, &mut start, &mut issues);
        if !issues.is_empty() || attributes.iter().any(Attribute::is_inner) {
            return None;
        }
        let mut cursor = TokenCursor::from_token_range(tokens, start..part.end)?;
        if !cursor.at_identifier("static") {
            return None;
        }
        cursor.consume()?;
        let name = cursor.consume()?.kind().identifier()?.to_owned();
        if !cursor.consume_punctuation(":") {
            return None;
        }
        let ty = TypeParser::parse(&mut cursor).ok()?;
        if !cursor.consume_punctuation("=") {
            return None;
        }
        let initializer = cursor.index()..part.end;
        PrattParser::parse_complete(context.source, tokens, initializer.clone()).ok()?;
        Some(ThreadLocalDeclaration {
            attributes,
            visibility,
            name,
            bounds: MacroSyntaxParser::byte_bounds(tokens, part),
            ty,
            initializer,
        })
    }

    fn task_local_declaration(
        context: &EmitContext<'_>,
        part: Range<usize>,
    ) -> Option<TaskLocalDeclaration> {
        let tokens = &context.tokens[..part.end];
        let mut start = part.start;
        let mut issues = Vec::new();
        let attributes =
            AttributeParser::parse_attributes(context.source, tokens, &mut start, &mut issues);
        let visibility =
            AttributeParser::parse_visibility(context.source, tokens, &mut start, &mut issues);
        if !issues.is_empty() || attributes.iter().any(Attribute::is_inner) {
            return None;
        }
        let mut cursor = TokenCursor::from_token_range(tokens, start..part.end)?;
        if !cursor.at_identifier("static") {
            return None;
        }
        cursor.consume()?;
        let name = cursor.consume()?.kind().identifier()?.to_owned();
        if !cursor.consume_punctuation(":") {
            return None;
        }
        let ty = TypeParser::parse(&mut cursor).ok()?;
        if !cursor.is_empty() {
            return None;
        }
        Some(TaskLocalDeclaration {
            attributes,
            visibility,
            name,
            bounds: MacroSyntaxParser::byte_bounds(tokens, part),
            ty,
        })
    }

    fn emit_expression(context: &mut EmitContext<'_>, bounds: Range<usize>, parent: AstNodeId) {
        ExpressionTree::collect_expression(
            SyntaxRequest {
                source: context.source,
                tokens: context.tokens,
                bounds,
                parent,
                expression_tree: true,
                edition: context.edition,
                macro_profiles: context.macro_profiles,
                defer_opaque_macro_diagnostics: context.defer_opaque_macro_diagnostics,
            },
            context.ast_nodes,
            context.issues,
        );
    }
}

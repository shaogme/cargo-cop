mod foreign;

use std::{borrow::Cow, ops::Range};

use cop_i18n::{t, RenderError};

use self::foreign::ForeignItemParser;

use crate::{
    ast::{
        AstFactory, AstNodeId, Attribute, ExternBlockItem, ExternCrateItem, FunctionItem, Item,
        ItemKind, ItemSyntaxData, MacroDefinition, MacroDefinitionState, MacroInvocation,
        NamedDeclaration, ParseIssue, ParseIssueCode, ParseIssueKind, SyntaxNode, SyntaxNodeKind,
        UnsupportedConstructKind, Visibility, VisibilityKind,
    },
    parser::{
        attributes::AttributeParser,
        block::{BlockInput, BlockParser},
        declarations::{self, DeclarationParser},
        expression::{SyntaxCollector, SyntaxRequest},
        parameters::{ParameterInput, ParameterParser},
        types::{TypeInput, TypeParser},
        use_tree::ParsedUseTree,
        where_clause::{WhereClauseInput, WhereClauseParser},
    },
    recovery::Recovery,
    Delimiter, MacroProfileBinding, RustEdition, SourceFile, Token, TokenKind,
};

use super::super::token_cursor::{AngleScanContext, CursorRange, TokenCursor};

pub(crate) struct ParserContext<'source, 'state> {
    pub(super) source: &'source SourceFile,
    pub(super) tokens: &'source [Token],
    pub(super) edition: RustEdition,
    pub(super) cursor: &'state mut usize,
    pub(super) issues: &'state mut Vec<ParseIssue>,
    pub(super) ast_nodes: &'state mut Vec<SyntaxNode>,
    pub(super) macro_profiles: &'source [MacroProfileBinding],
    pub(super) defer_opaque_macro_diagnostics: bool,
}

pub(super) struct ItemSyntaxParser;

impl ItemSyntaxParser {
    pub(super) fn parse_use(mut context: ParserContext<'_, '_>, parent: AstNodeId) -> Option<()> {
        *context.cursor += 1;
        let mut cursor =
            TokenCursor::from_token_range(context.tokens, *context.cursor..context.tokens.len())?;
        let tree = match ParsedUseTree::parse(context.source, &mut cursor) {
            Ok(tree) => tree,
            Err(issue) => {
                context.issues.push(issue);
                Self::recover_item(&mut context);
                return None;
            }
        };
        let end = cursor.consumed_offset();
        let terminated = cursor.consume_punctuation(";");
        *context.cursor = cursor.index();
        if !terminated {
            Self::push_issue(
                &mut context,
                ParseIssueKind::UnexpectedToken,
                end..end,
                t!("syntax.use_missing_semicolon"),
            );
            return None;
        }
        tree.publish(parent, context.ast_nodes);
        Some(())
    }

    pub(super) fn parse_extern_crate(mut context: ParserContext<'_, '_>) -> ExternCrateItem {
        *context.cursor += 2;
        let name = Self::take_identifier(&mut context);
        let alias = if Self::consume_identifier(&mut context, "as") {
            Self::take_identifier(&mut context)
        } else {
            None
        };
        if !Self::consume_punctuation(&mut context, ";") {
            let bounds = Self::current_start(&context)..Self::current_end(&context);
            Self::push_issue(
                &mut context,
                ParseIssueKind::UnexpectedToken,
                bounds,
                t!("syntax.extern_crate_missing_semicolon"),
            );
            Self::recover_item(&mut context);
        }
        AstFactory::extern_crate(name, alias)
    }

    pub(super) fn parse_extern_block(
        context: ParserContext<'_, '_>,
        parent: AstNodeId,
        edition: RustEdition,
    ) -> Option<ExternBlockItem> {
        ForeignItemParser::parse_extern_block(context, parent, edition, Self::parse_function)
    }

    pub(super) fn parse_named_declaration(
        context: ParserContext<'_, '_>,
        parent: AstNodeId,
    ) -> NamedDeclaration {
        DeclarationParser::parse(declarations::DeclarationInput {
            source: context.source,
            tokens: context.tokens,
            edition: context.edition,
            cursor: context.cursor,
            parent,
            ast_nodes: context.ast_nodes,
            issues: context.issues,
            macro_profiles: context.macro_profiles,
            defer_opaque_macro_diagnostics: context.defer_opaque_macro_diagnostics,
        })
    }

    pub(super) fn parse_function(
        mut context: ParserContext<'_, '_>,
        parent: AstNodeId,
        allow_variadic: bool,
    ) -> Option<FunctionItem> {
        let function_start = *context.cursor;
        let keyword_index = Recovery::function_keyword(context.tokens, function_start)?;
        let has_extern_modifier = context.tokens[function_start..keyword_index]
            .iter()
            .any(|token| Recovery::is_identifier(token, "extern"));
        *context.cursor = keyword_index + 1;
        let Some(name) = Self::take_identifier(&mut context) else {
            Self::push_current_issue(
                &mut context,
                ParseIssueKind::UnexpectedToken,
                t!("syntax.function_expect_name"),
            );
            ParameterParser::recover_unnamed_function(context.tokens, context.cursor);
            return None;
        };
        let Some(parameter_open) =
            Recovery::function_parameter_open(context.tokens, *context.cursor)
        else {
            let bounds = context.tokens[keyword_index].start()..Self::current_end(&context);
            Self::push_issue(
                &mut context,
                ParseIssueKind::UnexpectedToken,
                bounds,
                t!("syntax.function_missing_parameters"),
            );
            Self::recover_item(&mut context);
            return None;
        };
        let Some(parameter_close) = Recovery::matching_delimiter(context.tokens, parameter_open)
        else {
            let bounds = context.tokens[parameter_open].start()..Self::current_end(&context);
            Self::push_issue(
                &mut context,
                ParseIssueKind::UnclosedDelimiter,
                bounds,
                t!("syntax.function_parameters_unclosed"),
            );
            return None;
        };
        ParameterParser::parse(ParameterInput {
            source: context.source,
            tokens: context.tokens,
            parent,
            start: parameter_open + 1,
            end: parameter_close,
            allow_variadic,
            ast_nodes: context.ast_nodes,
            issues: context.issues,
            macro_profiles: context.macro_profiles,
            defer_opaque_macro_diagnostics: context.defer_opaque_macro_diagnostics,
        });
        let body_open = Recovery::body_open(context.tokens, parameter_close + 1);
        let signature_end = body_open
            .or_else(|| Recovery::semicolon(context.tokens, parameter_close + 1))
            .unwrap_or(parameter_close + 1);
        SyntaxCollector::collect(
            SyntaxRequest {
                source: context.source,
                tokens: context.tokens,
                bounds: parameter_close + 1..signature_end,
                parent,
                expression_tree: false,
                edition: None,
                macro_profiles: context.macro_profiles,
                defer_opaque_macro_diagnostics: context.defer_opaque_macro_diagnostics,
            },
            context.ast_nodes,
            context.issues,
        );
        let signature_cursor =
            TokenCursor::from_token_range(context.tokens, parameter_close + 1..signature_end)
                .expect("函数签名 token 范围有效");
        let where_start = signature_cursor
            .find_top_level_identifier("where", AngleScanContext::Header)
            .unwrap_or(signature_end);
        if let Some(arrow) =
            TokenCursor::from_token_range(context.tokens, parameter_close + 1..where_start)
                .and_then(|cursor| {
                    cursor.find_top_level_punctuation("->", AngleScanContext::Header)
                })
        {
            if arrow + 1 < where_start {
                TypeParser::collect_prefix(TypeInput {
                    tokens: context.tokens,
                    bounds: CursorRange::from_token_range(context.tokens, arrow + 1..where_start)
                        .expect("函数返回类型范围有效"),
                    parent,
                    ast_nodes: context.ast_nodes,
                    issues: context.issues,
                });
            }
        }
        WhereClauseParser::collect(WhereClauseInput {
            tokens: context.tokens,
            bounds: parameter_close + 1..signature_end,
            parent,
            ast_nodes: context.ast_nodes,
            issues: context.issues,
        });
        if let Some(open_index) = body_open {
            if let Some(close_index) = Recovery::matching_delimiter(context.tokens, open_index) {
                let saved_cursor = *context.cursor;
                *context.cursor = open_index + 1;
                let body_attributes = AttributeParser::parse_attributes(
                    context.source,
                    context.tokens,
                    context.cursor,
                    context.issues,
                );
                let leading_attributes = body_attributes
                    .iter()
                    .filter(|attribute| attribute.is_inner())
                    .cloned()
                    .collect::<Vec<_>>();
                let nodes_start = body_attributes
                    .iter()
                    .find(|attribute| !attribute.is_inner())
                    .and_then(|attribute| {
                        context
                            .tokens
                            .iter()
                            .position(|token| token.start() == attribute.start())
                    })
                    .unwrap_or(*context.cursor);
                *context.cursor = saved_cursor;
                let body_bounds =
                    context.tokens[open_index].start()..context.tokens[close_index].end();
                let body_id = AstFactory::push_ast_node(
                    context.ast_nodes,
                    Some(parent),
                    SyntaxNodeKind::Block,
                    body_bounds,
                    leading_attributes,
                );
                BlockParser::parse(
                    BlockInput {
                        source: context.source,
                        tokens: context.tokens,
                        edition: context.edition,
                        start: nodes_start,
                        end: close_index,
                        parent: body_id,
                        macro_profiles: context.macro_profiles,
                        defer_opaque_macro_diagnostics: context.defer_opaque_macro_diagnostics,
                        recognize_bound_macro_items: true,
                    },
                    context.ast_nodes,
                    context.issues,
                );
                *context.cursor = close_index + 1;
            } else {
                *context.cursor = context.tokens.len();
                let bounds = context.tokens[open_index].start()..Self::current_end(&context);
                Self::push_issue(
                    &mut context,
                    ParseIssueKind::UnclosedDelimiter,
                    bounds,
                    t!("syntax.function_body_unclosed"),
                );
            }
        } else {
            *context.cursor = parameter_close + 1;
            Self::skip_signature_tail(&mut context);
        }
        Some(AstFactory::function(Some(name), has_extern_modifier))
    }

    pub(super) fn parse_macro_item(context: ParserContext<'_, '_>) -> Option<MacroInvocation> {
        let (invocation, next_index) =
            SyntaxCollector::macro_item(context.tokens, *context.cursor)?;
        *context.cursor = next_index;
        Some(invocation)
    }

    pub(super) fn parse_macro_definition(
        context: ParserContext<'_, '_>,
        parent: AstNodeId,
    ) -> Option<MacroDefinition> {
        let (definition, next_index) = SyntaxCollector::macro_definition(
            context.source,
            context.tokens,
            *context.cursor,
            Some(parent),
            Some(context.edition),
        )?;
        let issue = match definition.state() {
            MacroDefinitionState::Usable => None,
            MacroDefinitionState::Unsupported => Some((
                ParseIssueCode::LocalMacroDefinitionUnsupported,
                ParseIssueKind::UnsupportedSyntax,
                false,
                t!("analysis.macro_definition_unsupported"),
            )),
            MacroDefinitionState::Invalid => Some((
                ParseIssueCode::LocalMacroDefinitionMalformed,
                ParseIssueKind::UnexpectedToken,
                false,
                t!("analysis.macro_definition_malformed"),
            )),
            MacroDefinitionState::Incomplete => Some((
                ParseIssueCode::LocalMacroDefinitionMalformed,
                ParseIssueKind::UnclosedDelimiter,
                true,
                t!("analysis.macro_definition_malformed"),
            )),
        };
        if let Some((code, kind, boundary_unknown, message)) = issue {
            context.issues.push(AstFactory::parse_issue_with_code(
                kind,
                code,
                definition.start()..definition.end(),
                message,
                boundary_unknown,
            ));
        }
        *context.cursor = next_index;
        Some(definition)
    }

    pub(super) fn parse_unsupported(
        mut context: ParserContext<'_, '_>,
        attributes: Vec<Attribute>,
        visibility: Visibility,
        item_start: usize,
        node_id: AstNodeId,
    ) -> Option<Item> {
        if matches!(
            Self::current_kind(&context),
            Some(TokenKind::CloseDelimiter(_))
        ) {
            AstFactory::update_ast_node(
                context.ast_nodes,
                node_id,
                SyntaxNodeKind::Opaque,
                item_start..item_start,
                attributes,
            );
            return None;
        }
        let start_index = *context.cursor;
        let start = Self::current_start(&context);
        Self::recover_item(&mut context);
        let end = context
            .tokens
            .get(context.cursor.saturating_sub(1))
            .map_or(start, Token::end);
        context.issues.push(AstFactory::unsupported_issue(
            UnsupportedConstructKind::Item,
            start..end,
            t!("syntax.item_unsupported"),
        ));
        if start_index == *context.cursor {
            return None;
        }
        let item = AstFactory::item(attributes, visibility, ItemKind::Other, item_start..end);
        AstFactory::update_ast_node(
            context.ast_nodes,
            node_id,
            SyntaxNodeKind::Opaque,
            item_start..end,
            item.attributes().to_vec(),
        );
        AstFactory::set_ast_node_item_data(
            context.ast_nodes,
            node_id,
            ItemSyntaxData::from_item(&item),
        );
        Some(item)
    }

    pub(super) fn record_detached_item(
        context: ParserContext<'_, '_>,
        parent: AstNodeId,
        item: &Item,
    ) {
        AstFactory::push_ast_node(
            context.ast_nodes,
            Some(parent),
            SyntaxNodeKind::Opaque,
            item.start()..item.end(),
            item.attributes().to_vec(),
        );
    }

    pub(super) fn record_detached_attributes(
        mut context: ParserContext<'_, '_>,
        parent: AstNodeId,
        attributes: Vec<Attribute>,
    ) {
        if let Some(item) = Self::attributes_only_item(&mut context, attributes) {
            Self::record_detached_item(context, parent, &item);
        }
    }

    pub(super) fn attributes_only_item(
        context: &mut ParserContext<'_, '_>,
        attributes: Vec<Attribute>,
    ) -> Option<Item> {
        let start = attributes.first()?.start();
        let end = attributes.last()?.end();
        if attributes.iter().any(|attribute| !attribute.is_inner()) {
            Self::push_issue(
                context,
                ParseIssueKind::UnexpectedToken,
                start..end,
                t!("syntax.orphaned_outer_attribute"),
            );
        }
        let visibility = AstFactory::visibility(VisibilityKind::Private, start..start);
        Some(AstFactory::item(
            attributes,
            visibility,
            ItemKind::Other,
            start..end,
        ))
    }

    fn skip_signature_tail(context: &mut ParserContext<'_, '_>) {
        while *context.cursor < context.tokens.len() {
            if Recovery::is_punctuation(&context.tokens[*context.cursor], ";") {
                *context.cursor += 1;
                return;
            }
            if matches!(
                context.tokens[*context.cursor].kind(),
                TokenKind::OpenDelimiter(Delimiter::Brace)
            ) {
                if let Some(close_index) =
                    Recovery::matching_delimiter(context.tokens, *context.cursor)
                {
                    *context.cursor = close_index + 1;
                    return;
                }
            }
            *context.cursor += 1;
        }
    }

    fn recover_item(context: &mut ParserContext<'_, '_>) {
        let start = *context.cursor;
        while *context.cursor < context.tokens.len() {
            match context.tokens[*context.cursor].kind() {
                TokenKind::OpenDelimiter(_) => {
                    if let Some(close_index) =
                        Recovery::matching_delimiter(context.tokens, *context.cursor)
                    {
                        *context.cursor = close_index + 1;
                    } else {
                        *context.cursor += 1;
                    }
                }
                TokenKind::Punctuation(value) if value == ";" => {
                    *context.cursor += 1;
                    return;
                }
                TokenKind::CloseDelimiter(Delimiter::Brace) => return,
                _ => *context.cursor += 1,
            }
        }
        if *context.cursor == start {
            *context.cursor = (start + 1).min(context.tokens.len());
        }
    }

    fn push_current_issue(
        context: &mut ParserContext<'_, '_>,
        kind: ParseIssueKind,
        message: Result<Cow<'static, str>, RenderError>,
    ) {
        let bounds = Self::current_start(context)..Self::current_end(context);
        Self::push_issue(context, kind, bounds, message);
    }

    fn push_issue(
        context: &mut ParserContext<'_, '_>,
        kind: ParseIssueKind,
        bounds: Range<usize>,
        message: Result<Cow<'static, str>, RenderError>,
    ) {
        context
            .issues
            .push(AstFactory::parse_issue(kind, bounds, message));
    }

    fn consume_identifier(context: &mut ParserContext<'_, '_>, expected: &str) -> bool {
        if Self::current_identifier(context) != Some(expected) {
            return false;
        }
        *context.cursor += 1;
        true
    }

    fn take_identifier(context: &mut ParserContext<'_, '_>) -> Option<String> {
        let identifier = Self::current_kind(context)?.identifier()?.to_owned();
        *context.cursor += 1;
        Some(identifier)
    }

    fn consume_punctuation(context: &mut ParserContext<'_, '_>, expected: &str) -> bool {
        if !context
            .tokens
            .get(*context.cursor)
            .is_some_and(|token| Recovery::is_punctuation(token, expected))
        {
            return false;
        }
        *context.cursor += 1;
        true
    }

    fn current_kind<'source>(context: &ParserContext<'source, '_>) -> Option<&'source TokenKind> {
        context.tokens.get(*context.cursor).map(Token::kind)
    }

    fn current_identifier<'source>(context: &ParserContext<'source, '_>) -> Option<&'source str> {
        match Self::current_kind(context)? {
            TokenKind::Identifier(identifier) => Some(identifier),
            _ => None,
        }
    }

    fn current_start(context: &ParserContext<'_, '_>) -> usize {
        context
            .tokens
            .get(*context.cursor)
            .map_or(context.source.len(), Token::start)
    }

    fn current_end(context: &ParserContext<'_, '_>) -> usize {
        context
            .tokens
            .get(*context.cursor)
            .map_or(context.source.len(), Token::end)
    }
}

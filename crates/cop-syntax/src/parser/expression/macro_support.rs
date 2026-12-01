use cop_i18n::t;
use std::ops::Range;

use cop_cfg::CfgExpression;

use crate::{
    ast::{
        AstFactory, AstNodeId, CfgCandidate, CoverageStatus, MacroInputStatus, MacroInvocation,
        ParseIssue, PathSyntax, SyntaxNode, SyntaxNodeData, SyntaxNodeKind,
    },
    parser::{
        patterns::PatternParser,
        types::{ParsedTypeInput, TypeParser},
    },
    MacroSyntaxBinding, MacroSyntaxProfile, SourceFile, Token,
};

use super::{
    macro_profiles::{
        FragmentKind, MacroFragment, MacroSyntaxParseContext, MacroSyntaxParser, ParsedMacroProfile,
    },
    pratt::PrattParser,
    tree::{EmitContext, ExpressionTree},
    MacroInputRequest, OpaqueMacroCallScan, PatternInput, SyntaxCollector, SyntaxRequest,
};

pub(super) struct MacroInputSupport;

impl MacroInputSupport {
    pub(super) fn emit_item(
        request: MacroInputRequest<'_>,
        invocation: &MacroInvocation,
        ast_nodes: &mut Vec<SyntaxNode>,
        issues: &mut Vec<ParseIssue>,
    ) -> bool {
        if let Some(candidate) = Self::cfg_candidate(
            invocation.path(),
            &invocation.input().bounds(),
            request.tokens,
            request.source,
        ) {
            let updated = invocation
                .with_input_status(request.tokens, MacroInputStatus::CfgCandidate(candidate));
            AstFactory::set_macro_invocation(ast_nodes, request.parent, updated);
            AstFactory::set_ast_node_coverage(ast_nodes, request.parent, CoverageStatus::Complete);
            AstFactory::push_ast_node(
                ast_nodes,
                Some(request.parent),
                SyntaxNodeKind::MacroInput,
                invocation.input().bounds(),
                Vec::new(),
            );
            return true;
        }
        let mut context = EmitContext {
            source: request.source,
            tokens: request.tokens,
            edition: Some(request.edition),
            ast_nodes,
            issues,
            macro_profiles: request.macro_profiles,
            defer_opaque_macro_diagnostics: request.defer_opaque_macro_diagnostics,
        };
        let profile_key =
            Self::profile_key(request.macro_profiles, invocation.start(), invocation.end());
        let profile = MacroSyntaxParser::parse(
            profile_key,
            invocation.path(),
            &invocation.input().bounds(),
            context.tokens,
            MacroSyntaxParseContext {
                source: context.source,
                edition: context.edition,
            },
        )
        .filter(|profile| Self::validate_fragments(profile, &context));
        let Some(profile) = profile else {
            return false;
        };
        let updated = invocation.with_input_status(
            context.tokens,
            MacroInputStatus::ParsedWithProfile(profile_key.expect("profile binding was resolved")),
        );
        AstFactory::set_macro_invocation(context.ast_nodes, request.parent, updated);
        AstFactory::set_ast_node_coverage(
            context.ast_nodes,
            request.parent,
            CoverageStatus::Complete,
        );
        let input_id = AstFactory::push_ast_node(
            context.ast_nodes,
            Some(request.parent),
            SyntaxNodeKind::MacroInput,
            invocation.input().bounds(),
            Vec::new(),
        );
        Self::emit_profile(profile, input_id, &mut context);
        true
    }

    pub(super) fn emit_expression(
        path: &PathSyntax,
        bounds: Range<usize>,
        input: &Range<usize>,
        parent: AstNodeId,
        context: &mut EmitContext<'_>,
    ) {
        if let Some(candidate) = Self::cfg_candidate(path, input, context.tokens, context.source) {
            let invocation = AstFactory::macro_invocation(
                path.clone(),
                bounds.clone(),
                context.tokens,
                input.clone(),
                MacroInputStatus::CfgCandidate(candidate),
            );
            let macro_id = AstFactory::push_data_node(
                context.ast_nodes,
                parent,
                SyntaxNodeKind::Macro,
                bounds,
                SyntaxNodeData::Macro(invocation),
            );
            AstFactory::set_ast_node_coverage(
                context.ast_nodes,
                macro_id,
                CoverageStatus::Complete,
            );
            AstFactory::push_ast_node(
                context.ast_nodes,
                Some(macro_id),
                SyntaxNodeKind::MacroInput,
                input.clone(),
                Vec::new(),
            );
            return;
        }
        let profile_key = Self::profile_key(context.macro_profiles, bounds.start, bounds.end);
        let profile = MacroSyntaxParser::parse(
            profile_key,
            path,
            input,
            context.tokens,
            MacroSyntaxParseContext {
                source: context.source,
                edition: context.edition,
            },
        )
        .filter(|profile| Self::validate_fragments(profile, context));
        let Some(profile) = profile else {
            Self::emit_opaque(path, bounds, input, parent, context);
            return;
        };
        let invocation = AstFactory::macro_invocation(
            path.clone(),
            bounds.clone(),
            context.tokens,
            input.clone(),
            MacroInputStatus::ParsedWithProfile(profile_key.expect("profile binding was resolved")),
        );
        let macro_id = AstFactory::push_data_node(
            context.ast_nodes,
            parent,
            SyntaxNodeKind::Macro,
            bounds,
            SyntaxNodeData::Macro(invocation),
        );
        AstFactory::set_ast_node_coverage(context.ast_nodes, macro_id, CoverageStatus::Complete);
        let input_id = AstFactory::push_ast_node(
            context.ast_nodes,
            Some(macro_id),
            SyntaxNodeKind::MacroInput,
            input.clone(),
            Vec::new(),
        );
        Self::emit_profile(profile, input_id, context);
        TypeParser::emit_path_argument_macros(
            path,
            macro_id,
            context.tokens,
            context.ast_nodes,
            context.issues,
        );
    }

    pub(super) fn emit_opaque(
        path: &PathSyntax,
        bounds: Range<usize>,
        input: &Range<usize>,
        parent: AstNodeId,
        context: &mut EmitContext<'_>,
    ) {
        let invocation = AstFactory::macro_invocation(
            path.clone(),
            bounds.clone(),
            context.tokens,
            input.clone(),
            MacroInputStatus::Opaque,
        );
        let macro_id = AstFactory::push_data_node(
            context.ast_nodes,
            parent,
            SyntaxNodeKind::Macro,
            bounds,
            SyntaxNodeData::Macro(invocation),
        );
        let input_id = AstFactory::push_ast_node(
            context.ast_nodes,
            Some(macro_id),
            SyntaxNodeKind::MacroInput,
            input.clone(),
            Vec::new(),
        );
        let opaque_id = AstFactory::push_ast_node(
            context.ast_nodes,
            Some(input_id),
            SyntaxNodeKind::Opaque,
            input.clone(),
            Vec::new(),
        );
        if context.defer_opaque_macro_diagnostics {
            SyntaxCollector::collect_opaque_macro_calls(
                OpaqueMacroCallScan {
                    source: context.source,
                    tokens: context.tokens,
                    input,
                    parent: opaque_id,
                    edition: context.edition,
                    macro_profiles: context.macro_profiles,
                },
                context.ast_nodes,
                context.issues,
            );
        }
        TypeParser::emit_path_argument_macros(
            path,
            macro_id,
            context.tokens,
            context.ast_nodes,
            context.issues,
        );
        if !context.defer_opaque_macro_diagnostics {
            context.issues.push(AstFactory::opaque_macro_issue(
                input.clone(),
                t!("syntax.macro_opaque"),
            ));
        }
    }

    fn profile_key(
        bindings: &[MacroSyntaxBinding],
        call_start: usize,
        call_end: usize,
    ) -> Option<MacroSyntaxProfile> {
        bindings
            .iter()
            .find(|binding| binding.call_bounds() == (call_start..call_end))
            .map(MacroSyntaxBinding::profile)
    }

    fn cfg_candidate(
        path: &PathSyntax,
        input: &Range<usize>,
        tokens: &[Token],
        source: &SourceFile,
    ) -> Option<CfgCandidate> {
        if !path
            .segments()
            .last()
            .is_some_and(|segment| segment.name() == "cfg")
        {
            return None;
        }
        let (input_start, input_end) =
            Self::input_bounds(tokens, input).unwrap_or((input.start, input.end));
        let Some(token_range) = Self::full_input_token_range(tokens, input) else {
            return Some(CfgCandidate::new(
                None,
                input_start..input_end,
                Some(input_start),
            ));
        };
        let Some(open) = tokens.get(token_range.start) else {
            return Some(CfgCandidate::new(
                None,
                input_start..input_end,
                Some(input_start),
            ));
        };
        let Some(close) = token_range
            .end
            .checked_sub(1)
            .and_then(|index| tokens.get(index))
        else {
            return Some(CfgCandidate::new(
                None,
                input_start..input_end,
                Some(input_start),
            ));
        };
        let predicate_start = open.end();
        let predicate_end = close.start();
        let predicate_source = source.slice(predicate_start, predicate_end)?;
        match CfgExpression::parse_at(predicate_source, predicate_start) {
            Ok(predicate) => {
                let predicate_bounds = predicate.source_range();
                Some(CfgCandidate::new(Some(predicate), predicate_bounds, None))
            }
            Err(error) => {
                let start = error.offset().min(predicate_end);
                let end = start.saturating_add(1).min(predicate_end);
                Some(CfgCandidate::new(None, start..end, Some(error.offset())))
            }
        }
    }

    fn full_input_token_range(tokens: &[Token], input: &Range<usize>) -> Option<Range<usize>> {
        let start = tokens
            .iter()
            .position(|token| token.start() == input.start)?;
        let end = tokens
            .iter()
            .enumerate()
            .skip(start)
            .find(|(_, token)| token.end() == input.end)
            .map(|(index, _)| index + 1)?;
        (start < end).then_some(start..end)
    }

    fn input_bounds(tokens: &[Token], input: &Range<usize>) -> Option<(usize, usize)> {
        let range = Self::full_input_token_range(tokens, input)?;
        let start = tokens.get(range.start)?.end();
        let end = range
            .end
            .checked_sub(1)
            .and_then(|index| tokens.get(index))?
            .start();
        Some((start, end))
    }

    fn validate_fragments(profile: &ParsedMacroProfile, context: &EmitContext<'_>) -> bool {
        profile
            .fragments
            .iter()
            .all(|fragment| match fragment.kind {
                FragmentKind::Expression => PrattParser::parse_complete(
                    context.source,
                    context.tokens,
                    fragment.token_range.clone(),
                )
                .is_ok(),
                FragmentKind::Pattern => {
                    PatternParser::parse_binding_range(context.tokens, fragment.token_range.clone())
                        .is_ok()
                }
            })
    }

    fn emit_profile(profile: ParsedMacroProfile, parent: AstNodeId, context: &mut EmitContext<'_>) {
        if let Some(offset_of) = profile.offset_of {
            TypeParser::collect_parsed(ParsedTypeInput {
                syntax: offset_of.type_syntax,
                tokens: context.tokens,
                parent,
                ast_nodes: context.ast_nodes,
                issues: context.issues,
            });
            AstFactory::push_data_node(
                context.ast_nodes,
                parent,
                SyntaxNodeKind::FieldPath,
                offset_of.field_path.bounds(),
                SyntaxNodeData::FieldPath(offset_of.field_path),
            );
        }
        Self::emit_fragments(profile.fragments, parent, context);
    }

    fn emit_fragments(
        fragments: Vec<MacroFragment>,
        parent: AstNodeId,
        context: &mut EmitContext<'_>,
    ) {
        for fragment in fragments {
            match fragment.kind {
                FragmentKind::Expression => {
                    let request = SyntaxRequest {
                        source: context.source,
                        tokens: context.tokens,
                        bounds: fragment.token_range,
                        parent,
                        expression_tree: true,
                        edition: context.edition,
                        macro_profiles: context.macro_profiles,
                        defer_opaque_macro_diagnostics: context.defer_opaque_macro_diagnostics,
                    };
                    ExpressionTree::collect_expression(request, context.ast_nodes, context.issues);
                }
                FragmentKind::Pattern => {
                    let bounds = MacroSyntaxParser::byte_bounds(
                        context.tokens,
                        fragment.token_range.clone(),
                    );
                    ExpressionTree::push_pattern(
                        PatternInput {
                            source: context.source,
                            tokens: context.tokens,
                            parent,
                            start: bounds.start,
                            end: bounds.end,
                            bind_bare_identifiers: true,
                            issues: context.issues,
                        },
                        context.ast_nodes,
                    );
                }
            }
        }
    }
}

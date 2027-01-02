use std::ops::Range;

use cop_i18n::t;

use crate::{
    ast::{
        AstFactory, AstNodeId, MacroCapture, MacroCaptureCoverage, MacroCaptureNode,
        MacroFragmentSpecifier, ParseIssue, ParseIssueCode, SyntaxNodeData, SyntaxNodeKind,
    },
    parser::{
        attributes::AttributeParser,
        block::{BlockInput, BlockParser, LocalItemInput},
        items::Parser,
        token_cursor::CursorRange,
        types::{TypeInput, TypeParser},
    },
    RustEdition, Token, TokenKind,
};

use super::super::{
    tree::EmitContext, OpaqueMacroCallScan, PatternInput, SyntaxCollector, SyntaxRequest,
};

pub(super) struct MacroCaptureEmitter;

impl MacroCaptureEmitter {
    pub(super) fn emit(
        captures: &[MacroCapture],
        parent: AstNodeId,
        definition_edition: RustEdition,
        context: &mut EmitContext<'_>,
    ) -> MacroCaptureCoverage {
        let mut coverage = MacroCaptureCoverage::Complete;
        for capture in captures {
            for occurrence in capture.occurrences() {
                let node = MacroCaptureNode::new(
                    capture.name().to_owned(),
                    capture.fragment(),
                    occurrence.repetition_path().to_vec(),
                );
                let bounds = occurrence.bounds();
                let node_id = AstFactory::push_data_node(
                    context.ast_nodes,
                    parent,
                    SyntaxNodeKind::MacroCapture,
                    bounds.clone(),
                    SyntaxNodeData::MacroCapture(node),
                );
                let Some(token_bounds) = Self::token_range(context.tokens, &bounds) else {
                    coverage = Self::combine(coverage, MacroCaptureCoverage::Invalid);
                    continue;
                };
                if occurrence.coverage() == MacroCaptureCoverage::Invalid {
                    AstFactory::push_ast_node(
                        context.ast_nodes,
                        Some(node_id),
                        SyntaxNodeKind::Opaque,
                        bounds.clone(),
                        Vec::new(),
                    );
                    context.issues.push(AstFactory::macro_input_issue(
                        ParseIssueCode::LocalMacroCaptureInvalid,
                        bounds.clone(),
                        t!(name: "analysis.macro_capture_invalid", args: {
                            name: capture.name(),
                            fragment: capture.fragment().as_str(),
                        }),
                    ));
                    coverage = Self::combine(coverage, MacroCaptureCoverage::Invalid);
                    continue;
                }
                let occurrence_coverage = Self::combine(
                    occurrence.coverage(),
                    Self::emit_fragment(
                        capture,
                        token_bounds,
                        node_id,
                        definition_edition,
                        context,
                    ),
                );
                coverage = Self::combine(coverage, occurrence_coverage);
            }
        }
        coverage
    }

    fn emit_fragment(
        capture: &MacroCapture,
        bounds: Range<usize>,
        parent: AstNodeId,
        definition_edition: RustEdition,
        context: &mut EmitContext<'_>,
    ) -> MacroCaptureCoverage {
        let fragment = capture.fragment();
        match fragment {
            MacroFragmentSpecifier::Expr
            | MacroFragmentSpecifier::Expr2021
            | MacroFragmentSpecifier::Block
            | MacroFragmentSpecifier::Literal => {
                let issue_count = context.issues.len();
                SyntaxCollector::collect_expression(
                    SyntaxRequest {
                        source: context.source,
                        tokens: context.tokens,
                        bounds: bounds.clone(),
                        parent,
                        expression_tree: true,
                        edition: Some(definition_edition),
                        macro_profiles: context.macro_profiles,
                        defer_opaque_macro_diagnostics: true,
                    },
                    context.ast_nodes,
                    context.issues,
                );
                if fragment == MacroFragmentSpecifier::Block {
                    let source_bounds = Self::source_bounds(context.tokens, &bounds);
                    SyntaxCollector::collect_opaque_macro_calls(
                        OpaqueMacroCallScan {
                            source: context.source,
                            tokens: context.tokens,
                            input: &source_bounds,
                            parent,
                            edition: context.edition,
                            macro_profiles: context.macro_profiles,
                        },
                        context.ast_nodes,
                        context.issues,
                    );
                }
                Self::capture_coverage(capture, &bounds, issue_count, context)
            }
            MacroFragmentSpecifier::Type | MacroFragmentSpecifier::Path => {
                let Some(cursor_bounds) =
                    CursorRange::from_token_range(context.tokens, bounds.clone())
                else {
                    return MacroCaptureCoverage::Invalid;
                };
                let issue_count = context.issues.len();
                TypeParser::collect(TypeInput {
                    tokens: context.tokens,
                    bounds: cursor_bounds,
                    parent,
                    ast_nodes: context.ast_nodes,
                    issues: context.issues,
                });
                Self::capture_coverage(capture, &bounds, issue_count, context)
            }
            MacroFragmentSpecifier::Pat | MacroFragmentSpecifier::PatParam => {
                let Some(first) = context.tokens.get(bounds.start) else {
                    return MacroCaptureCoverage::Invalid;
                };
                let Some(last) = bounds
                    .end
                    .checked_sub(1)
                    .and_then(|index| context.tokens.get(index))
                else {
                    return MacroCaptureCoverage::Invalid;
                };
                let issue_count = context.issues.len();
                SyntaxCollector::push_pattern(
                    PatternInput {
                        source: context.source,
                        tokens: context.tokens,
                        parent,
                        start: first.start(),
                        end: last.end(),
                        bind_bare_identifiers: false,
                        issues: context.issues,
                    },
                    context.ast_nodes,
                );
                Self::capture_coverage(capture, &bounds, issue_count, context)
            }
            MacroFragmentSpecifier::TokenTree => {
                Self::emit_nested_calls(parent, &bounds, context);
                MacroCaptureCoverage::Complete
            }
            MacroFragmentSpecifier::Ident | MacroFragmentSpecifier::Lifetime => {
                MacroCaptureCoverage::Complete
            }
            MacroFragmentSpecifier::Item => {
                let issue_count = context.issues.len();
                let mut start = bounds.start;
                let attributes = AttributeParser::parse_attributes(
                    context.source,
                    context.tokens,
                    &mut start,
                    context.issues,
                );
                let end = Parser::parse_local_item(LocalItemInput {
                    source: context.source,
                    tokens: context.tokens,
                    edition: definition_edition,
                    start,
                    parent,
                    attributes,
                    ast_nodes: context.ast_nodes,
                    issues: context.issues,
                    macro_profiles: context.macro_profiles,
                    defer_opaque_macro_diagnostics: true,
                });
                if end <= start {
                    MacroCaptureCoverage::Invalid
                } else {
                    Self::capture_coverage(capture, &bounds, issue_count, context)
                }
            }
            MacroFragmentSpecifier::Stmt => {
                let issue_count = context.issues.len();
                BlockParser::parse(
                    BlockInput {
                        source: context.source,
                        tokens: context.tokens,
                        edition: definition_edition,
                        start: bounds.start,
                        end: bounds.end,
                        parent,
                        macro_profiles: context.macro_profiles,
                        defer_opaque_macro_diagnostics: true,
                        recognize_bound_macro_items: false,
                    },
                    context.ast_nodes,
                    context.issues,
                );
                Self::capture_coverage(capture, &bounds, issue_count, context)
            }
            MacroFragmentSpecifier::Meta => {
                if AttributeParser::parse_macro_meta_fragment_end(
                    context.source,
                    context.tokens,
                    bounds.start,
                    bounds.end,
                )
                .is_some()
                {
                    MacroCaptureCoverage::Complete
                } else {
                    MacroCaptureCoverage::Invalid
                }
            }
            MacroFragmentSpecifier::Visibility => {
                if AttributeParser::parse_macro_visibility_fragment_end(
                    context.source,
                    context.tokens,
                    bounds.start,
                    bounds.end,
                )
                .is_some()
                {
                    MacroCaptureCoverage::Complete
                } else {
                    MacroCaptureCoverage::Invalid
                }
            }
        }
    }

    fn source_bounds(tokens: &[Token], bounds: &Range<usize>) -> Range<usize> {
        let start = tokens
            .get(bounds.start)
            .map_or_else(|| tokens.last().map_or(0, Token::end), Token::start);
        let end = bounds
            .end
            .checked_sub(1)
            .and_then(|index| tokens.get(index))
            .map_or(start, Token::end);
        start..end
    }

    fn coverage(issues: &[ParseIssue]) -> MacroCaptureCoverage {
        if issues.is_empty() {
            MacroCaptureCoverage::Complete
        } else if issues
            .iter()
            .any(|issue| matches!(issue.code(), ParseIssueCode::UnsupportedSyntax(_)))
        {
            MacroCaptureCoverage::Unsupported
        } else {
            MacroCaptureCoverage::Invalid
        }
    }

    fn capture_coverage(
        capture: &MacroCapture,
        bounds: &Range<usize>,
        issue_count: usize,
        context: &mut EmitContext<'_>,
    ) -> MacroCaptureCoverage {
        let coverage = Self::coverage(context.issues.get(issue_count..).unwrap_or_default());
        let (code, message) = match coverage {
            MacroCaptureCoverage::Complete => return coverage,
            MacroCaptureCoverage::Unsupported => (
                ParseIssueCode::LocalMacroCaptureUnsupported,
                t!(name: "analysis.macro_capture_unsupported", args: {
                    name: capture.name(),
                    fragment: capture.fragment().as_str(),
                }),
            ),
            MacroCaptureCoverage::Invalid => (
                ParseIssueCode::LocalMacroCaptureInvalid,
                t!(name: "analysis.macro_capture_invalid", args: {
                    name: capture.name(),
                    fragment: capture.fragment().as_str(),
                }),
            ),
        };
        context.issues.push(AstFactory::macro_input_issue(
            code,
            Self::source_bounds(context.tokens, bounds),
            message,
        ));
        coverage
    }

    fn combine(current: MacroCaptureCoverage, next: MacroCaptureCoverage) -> MacroCaptureCoverage {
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

    fn emit_nested_calls(parent: AstNodeId, bounds: &Range<usize>, context: &mut EmitContext<'_>) {
        let Some(first) = context
            .tokens
            .iter()
            .find(|token| token.start() == bounds.start)
        else {
            return;
        };
        if !matches!(first.kind(), TokenKind::OpenDelimiter(_)) {
            return;
        }
        SyntaxCollector::collect_opaque_macro_calls(
            OpaqueMacroCallScan {
                source: context.source,
                tokens: context.tokens,
                input: bounds,
                parent,
                edition: context.edition,
                macro_profiles: context.macro_profiles,
            },
            context.ast_nodes,
            context.issues,
        );
    }

    fn token_range(tokens: &[Token], bounds: &Range<usize>) -> Option<Range<usize>> {
        if bounds.is_empty() {
            let index = tokens
                .iter()
                .position(|token| token.start() == bounds.start)
                .or_else(|| {
                    (bounds.start == tokens.last().map_or(0, Token::end)).then_some(tokens.len())
                })?;
            return Some(index..index);
        }
        let start = tokens
            .iter()
            .position(|token| token.start() == bounds.start)?;
        let end = tokens
            .iter()
            .enumerate()
            .skip(start)
            .find(|(_, token)| token.end() == bounds.end)
            .map(|(index, _)| index + 1)?;
        Some(start..end)
    }
}

mod analysis;
mod macro_capture;
mod matcher;

use cop_i18n::t;
use std::ops::Range;

use crate::{
    ast::{
        AstFactory, AstNodeId, CoverageStatus, MacroAnalysisCoverage, MacroInputParseResult,
        MacroInvocation, ParseIssue, ParseIssueCode, PathSyntax, SyntaxNode, SyntaxNodeData,
        SyntaxNodeKind,
    },
    parser::{
        token_cursor::TokenCursor,
        types::{ParsedTypeInput, TypeParser},
    },
    MacroParserProfile, MacroProfileBinding, TokioMacroProfile,
};

use self::{analysis::MacroInputAnalysis, matcher::MacroMatcherEmitter};
use super::{
    macro_profiles::{
        FragmentKind, MacroFragment, MacroProfileParseOutcome, MacroSyntaxParseContext,
        MacroSyntaxParser, ParsedMacroProfile,
    },
    structured_macros::StructuredMacros,
    tree::{EmitContext, ExpressionTree},
    MacroInputRequest, OpaqueMacroCallScan, PatternInput, SyntaxCollector, SyntaxRequest,
};

pub(super) struct MacroInputSupport;

struct OpaqueMacroEmission<'a> {
    path: &'a PathSyntax,
    bounds: Range<usize>,
    input: Range<usize>,
    parent: AstNodeId,
    status: MacroInputParseResult,
    coverage: MacroAnalysisCoverage,
    issue_bounds: Option<Range<usize>>,
}

impl MacroInputSupport {
    pub(super) fn report_unparsed(
        status: &MacroInputParseResult,
        input: Range<usize>,
        issues: &mut Vec<ParseIssue>,
    ) {
        MacroInputAnalysis::report_unparsed(status, input, issues);
    }

    pub(super) fn emit_item(
        request: MacroInputRequest<'_>,
        invocation: &MacroInvocation,
        ast_nodes: &mut Vec<SyntaxNode>,
        issues: &mut Vec<ParseIssue>,
    ) -> bool {
        let profile_binding = [invocation.end(), invocation.input().bounds().end]
            .into_iter()
            .find_map(|end| {
                MacroInputAnalysis::profile_binding(request.macro_profiles, invocation.start(), end)
            });
        if let Some(binding) = profile_binding.and_then(MacroProfileBinding::local_definition) {
            let matcher = binding.matcher_binding();
            let mut context = EmitContext {
                source: request.source,
                tokens: request.tokens,
                edition: Some(request.edition),
                ast_nodes,
                issues,
                macro_profiles: request.macro_profiles,
                defer_opaque_macro_diagnostics: request.defer_opaque_macro_diagnostics,
            };
            MacroMatcherEmitter::emit(
                invocation,
                request.parent,
                &matcher,
                binding.identity_is_uncertain(),
                &mut context,
            );
            return true;
        }
        if let Some(binding) =
            profile_binding.filter(|binding| binding.external_identity_is_uncertain())
        {
            let dependency = binding
                .external_dependency()
                .expect("uncertain external identity has a dependency");
            AstFactory::set_macro_invocation(
                ast_nodes,
                request.parent,
                invocation.with_input_status(
                    request.tokens,
                    MacroInputParseResult::ExternalIdentityUncertain {
                        dependency: dependency.to_owned(),
                    },
                ),
            );
            issues.push(AstFactory::macro_input_issue(
                ParseIssueCode::LocalMacroIdentityUncertain,
                invocation.start()..invocation.end(),
                t!("analysis.macro_identity_uncertain"),
            ));
            return false;
        }
        if let Some(dependency) = profile_binding.and_then(MacroProfileBinding::external_dependency)
        {
            AstFactory::set_macro_invocation(
                ast_nodes,
                request.parent,
                invocation.with_input_status(
                    request.tokens,
                    MacroInputParseResult::ExternalDefinitionUnavailable {
                        dependency: dependency.to_owned(),
                    },
                ),
            );
            return false;
        }
        if let Some(dependency) =
            profile_binding.and_then(MacroProfileBinding::third_party_identity_unknown_dependency)
        {
            let coverage = MacroInputAnalysis::analysis_coverage(profile_binding, Vec::new());
            AstFactory::set_macro_invocation(
                ast_nodes,
                request.parent,
                invocation
                    .with_input_status(
                        request.tokens,
                        MacroInputParseResult::ThirdPartyIdentityUnknown {
                            dependency: dependency.to_owned(),
                        },
                    )
                    .with_analysis_coverage(coverage.clone()),
            );
            AstFactory::set_ast_node_coverage(ast_nodes, request.parent, CoverageStatus::Partial);
            return false;
        }
        if let Some(binding) = profile_binding.and_then(MacroProfileBinding::matcher_definition) {
            let mut context = EmitContext {
                source: request.source,
                tokens: request.tokens,
                edition: Some(request.edition),
                ast_nodes,
                issues,
                macro_profiles: request.macro_profiles,
                defer_opaque_macro_diagnostics: request.defer_opaque_macro_diagnostics,
            };
            MacroMatcherEmitter::emit(invocation, request.parent, binding, false, &mut context);
            return true;
        }
        let profile_key = profile_binding.map(MacroProfileBinding::grammar);
        if profile_binding
            .and_then(MacroProfileBinding::limit)
            .is_some()
        {
            let coverage = MacroInputAnalysis::analysis_coverage(profile_binding, Vec::new());
            AstFactory::set_macro_invocation(
                ast_nodes,
                request.parent,
                invocation
                    .with_input_status(
                        request.tokens,
                        MacroInputAnalysis::unparsed_status(profile_binding),
                    )
                    .with_analysis_coverage(coverage.clone()),
            );
            AstFactory::set_ast_node_coverage(ast_nodes, request.parent, CoverageStatus::Partial);
            return false;
        }
        if let Some(candidate) = MacroInputAnalysis::cfg_candidate(
            profile_key,
            &invocation.input().bounds(),
            request.tokens,
            request.source,
        ) {
            let updated = invocation.with_input_status(
                request.tokens,
                MacroInputParseResult::CfgCandidate(candidate),
            );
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
        if let Some(
            grammar @ (MacroParserProfile::CfgSelect
            | MacroParserProfile::ThreadLocal
            | MacroParserProfile::Tokio(TokioMacroProfile::TaskLocal)),
        ) = profile_key
        {
            let parsed = Self::emit_structured(
                grammar,
                &invocation.input().bounds(),
                request.parent,
                &mut context,
                true,
            );
            let coverage = MacroInputAnalysis::analysis_coverage(profile_binding, Vec::new());
            AstFactory::set_macro_invocation(
                context.ast_nodes,
                request.parent,
                invocation
                    .with_input_status(context.tokens, Self::structured_status(grammar, parsed))
                    .with_analysis_coverage(coverage.clone()),
            );
            if parsed {
                AstFactory::set_ast_node_coverage(
                    context.ast_nodes,
                    request.parent,
                    MacroInputAnalysis::parsed_coverage_status(&coverage),
                );
                MacroInputAnalysis::report_parsed_coverage(
                    invocation.start()..invocation.end(),
                    &coverage,
                    context.issues,
                );
            }
            return parsed;
        }
        let parsed = MacroSyntaxParser::parse(
            profile_key,
            invocation.path(),
            &invocation.input().bounds(),
            context.tokens,
            MacroSyntaxParseContext {
                source: context.source,
                edition: context.edition,
            },
        );
        let profile = match parsed {
            MacroProfileParseOutcome::Parsed(profile)
                if MacroInputAnalysis::validate_fragments(
                    &profile,
                    context.source,
                    context.tokens,
                ) =>
            {
                profile
            }
            MacroProfileParseOutcome::Limited(limit) => {
                let coverage = MacroInputAnalysis::analysis_coverage(profile_binding, vec![limit]);
                AstFactory::set_macro_invocation(
                    context.ast_nodes,
                    request.parent,
                    invocation
                        .with_input_status(context.tokens, MacroInputParseResult::Limited(limit))
                        .with_analysis_coverage(coverage.clone()),
                );
                AstFactory::set_ast_node_coverage(
                    context.ast_nodes,
                    request.parent,
                    CoverageStatus::Partial,
                );
                return false;
            }
            MacroProfileParseOutcome::Parsed(_)
            | MacroProfileParseOutcome::InvalidGrammar
            | MacroProfileParseOutcome::InvalidGrammarAt(_) => {
                if profile_key.is_some() {
                    AstFactory::set_macro_invocation(
                        context.ast_nodes,
                        request.parent,
                        invocation.with_input_status(
                            context.tokens,
                            MacroInputAnalysis::unparsed_status(profile_binding),
                        ),
                    );
                }
                return false;
            }
        };
        if profile_key == Some(MacroParserProfile::Include) {
            Self::report_dynamic_input(invocation.start()..invocation.end(), context.issues);
        }
        let coverage =
            MacroInputAnalysis::analysis_coverage(profile_binding, profile.coverage_limits.clone());
        let updated = invocation
            .with_input_status(
                context.tokens,
                MacroInputAnalysis::parsed_status(
                    profile_key.expect("grammar binding was resolved"),
                ),
            )
            .with_analysis_coverage(coverage.clone());
        AstFactory::set_macro_invocation(context.ast_nodes, request.parent, updated);
        AstFactory::set_ast_node_coverage(
            context.ast_nodes,
            request.parent,
            MacroInputAnalysis::parsed_coverage_status(&coverage),
        );
        let input_id = AstFactory::push_ast_node(
            context.ast_nodes,
            Some(request.parent),
            SyntaxNodeKind::MacroInput,
            invocation.input().bounds(),
            Vec::new(),
        );
        Self::emit_profile(profile, input_id, &mut context);
        MacroInputAnalysis::report_parsed_coverage(
            invocation.start()..invocation.end(),
            &coverage,
            context.issues,
        );
        true
    }

    pub(super) fn emit_expression(
        path: &PathSyntax,
        bounds: Range<usize>,
        input: &Range<usize>,
        parent: AstNodeId,
        context: &mut EmitContext<'_>,
    ) {
        let profile_binding =
            MacroInputAnalysis::profile_binding(context.macro_profiles, bounds.start, bounds.end);
        if let Some(binding) = profile_binding.and_then(MacroProfileBinding::local_definition) {
            let invocation = AstFactory::macro_invocation(
                path.clone(),
                bounds.clone(),
                context.tokens,
                input.clone(),
                MacroInputParseResult::Unbound,
            );
            let macro_id = AstFactory::push_data_node(
                context.ast_nodes,
                parent,
                SyntaxNodeKind::Macro,
                bounds.clone(),
                SyntaxNodeData::Macro(invocation.clone()),
            );
            MacroMatcherEmitter::emit(
                &invocation,
                macro_id,
                &binding.matcher_binding(),
                binding.identity_is_uncertain(),
                context,
            );
            return;
        }
        if let Some(binding) = profile_binding.and_then(MacroProfileBinding::matcher_definition) {
            let invocation = AstFactory::macro_invocation(
                path.clone(),
                bounds.clone(),
                context.tokens,
                input.clone(),
                MacroInputParseResult::Unbound,
            );
            let macro_id = AstFactory::push_data_node(
                context.ast_nodes,
                parent,
                SyntaxNodeKind::Macro,
                bounds.clone(),
                SyntaxNodeData::Macro(invocation.clone()),
            );
            MacroMatcherEmitter::emit(&invocation, macro_id, binding, false, context);
            return;
        }
        if profile_binding
            .and_then(MacroProfileBinding::limit)
            .is_some()
        {
            Self::emit_opaque(path, bounds, input, parent, context);
            return;
        }
        if profile_binding
            .and_then(MacroProfileBinding::external_dependency)
            .is_some()
        {
            Self::emit_opaque(path, bounds, input, parent, context);
            return;
        }
        if profile_binding
            .and_then(MacroProfileBinding::third_party_identity_unknown_dependency)
            .is_some()
        {
            Self::emit_opaque(path, bounds, input, parent, context);
            return;
        }
        let profile_key = profile_binding.map(MacroProfileBinding::grammar);
        if let Some(candidate) =
            MacroInputAnalysis::cfg_candidate(profile_key, input, context.tokens, context.source)
        {
            let invocation = AstFactory::macro_invocation(
                path.clone(),
                bounds.clone(),
                context.tokens,
                input.clone(),
                MacroInputParseResult::CfgCandidate(candidate),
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
        if let Some(
            grammar @ (MacroParserProfile::CfgSelect
            | MacroParserProfile::ThreadLocal
            | MacroParserProfile::Tokio(TokioMacroProfile::TaskLocal)),
        ) = profile_key
        {
            let invocation = AstFactory::macro_invocation(
                path.clone(),
                bounds.clone(),
                context.tokens,
                input.clone(),
                MacroInputParseResult::Unbound,
            );
            let id = AstFactory::push_data_node(
                context.ast_nodes,
                parent,
                SyntaxNodeKind::Macro,
                bounds,
                SyntaxNodeData::Macro(invocation.clone()),
            );
            let parsed = Self::emit_structured(grammar, input, id, context, false);
            let status = Self::structured_status(grammar, parsed);
            if !parsed && !context.defer_opaque_macro_diagnostics {
                MacroInputAnalysis::report_unparsed(&status, input.clone(), context.issues);
            }
            AstFactory::set_macro_invocation(
                context.ast_nodes,
                id,
                invocation.with_input_status(context.tokens, status),
            );
            return;
        }
        let parsed = MacroSyntaxParser::parse(
            profile_key,
            path,
            input,
            context.tokens,
            MacroSyntaxParseContext {
                source: context.source,
                edition: context.edition,
            },
        );
        let profile = match parsed {
            MacroProfileParseOutcome::Parsed(profile)
                if MacroInputAnalysis::validate_fragments(
                    &profile,
                    context.source,
                    context.tokens,
                ) =>
            {
                profile
            }
            MacroProfileParseOutcome::Limited(limit) => {
                let binding = MacroInputAnalysis::profile_binding(
                    context.macro_profiles,
                    bounds.start,
                    bounds.end,
                );
                let coverage = MacroInputAnalysis::analysis_coverage(binding, vec![limit]);
                Self::emit_opaque_with_status(
                    OpaqueMacroEmission {
                        path,
                        bounds,
                        input: input.clone(),
                        parent,
                        status: MacroInputParseResult::Limited(limit),
                        coverage,
                        issue_bounds: None,
                    },
                    context,
                );
                return;
            }
            MacroProfileParseOutcome::InvalidGrammarAt(issue_bounds) => {
                Self::emit_opaque_with_status(
                    OpaqueMacroEmission {
                        path,
                        bounds,
                        input: input.clone(),
                        parent,
                        status: MacroInputParseResult::InvalidGrammar,
                        coverage: MacroAnalysisCoverage::Complete,
                        issue_bounds: Some(issue_bounds),
                    },
                    context,
                );
                return;
            }
            MacroProfileParseOutcome::Parsed(_) | MacroProfileParseOutcome::InvalidGrammar => {
                Self::emit_opaque(path, bounds, input, parent, context);
                return;
            }
        };
        if profile_key == Some(MacroParserProfile::Include) {
            Self::report_dynamic_input(bounds.clone(), context.issues);
        }
        let coverage =
            MacroInputAnalysis::analysis_coverage(profile_binding, profile.coverage_limits.clone());
        let invocation = AstFactory::macro_invocation(
            path.clone(),
            bounds.clone(),
            context.tokens,
            input.clone(),
            MacroInputAnalysis::parsed_status(profile_key.expect("grammar binding was resolved")),
        )
        .with_analysis_coverage(coverage.clone());
        let coverage_bounds = bounds.clone();
        let macro_id = AstFactory::push_data_node(
            context.ast_nodes,
            parent,
            SyntaxNodeKind::Macro,
            bounds.clone(),
            SyntaxNodeData::Macro(invocation),
        );
        AstFactory::set_ast_node_coverage(
            context.ast_nodes,
            macro_id,
            MacroInputAnalysis::parsed_coverage_status(&coverage),
        );
        let input_id = AstFactory::push_ast_node(
            context.ast_nodes,
            Some(macro_id),
            SyntaxNodeKind::MacroInput,
            input.clone(),
            Vec::new(),
        );
        Self::emit_profile(profile, input_id, context);
        MacroInputAnalysis::report_parsed_coverage(coverage_bounds, &coverage, context.issues);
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
        let binding =
            MacroInputAnalysis::profile_binding(context.macro_profiles, bounds.start, bounds.end);
        let status = MacroInputAnalysis::unparsed_status(MacroInputAnalysis::profile_binding(
            context.macro_profiles,
            bounds.start,
            bounds.end,
        ));
        let coverage = MacroInputAnalysis::analysis_coverage(binding, Vec::new());
        Self::emit_opaque_with_status(
            OpaqueMacroEmission {
                path,
                bounds,
                input: input.clone(),
                parent,
                status,
                coverage,
                issue_bounds: None,
            },
            context,
        );
    }

    fn emit_opaque_with_status(emission: OpaqueMacroEmission<'_>, context: &mut EmitContext<'_>) {
        let OpaqueMacroEmission {
            path,
            bounds,
            input,
            parent,
            status,
            coverage,
            issue_bounds,
        } = emission;
        let invocation = AstFactory::macro_invocation(
            path.clone(),
            bounds.clone(),
            context.tokens,
            input.clone(),
            status.clone(),
        )
        .with_analysis_coverage(coverage.clone());
        let macro_id = AstFactory::push_data_node(
            context.ast_nodes,
            parent,
            SyntaxNodeKind::Macro,
            bounds.clone(),
            SyntaxNodeData::Macro(invocation),
        );
        AstFactory::set_ast_node_coverage(context.ast_nodes, macro_id, CoverageStatus::Partial);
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
                    input: &input,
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
            MacroInputAnalysis::report_unparsed(
                &status,
                issue_bounds.unwrap_or(input),
                context.issues,
            );
        }
    }

    fn emit_structured(
        grammar: MacroParserProfile,
        input: &Range<usize>,
        parent: AstNodeId,
        context: &mut EmitContext<'_>,
        item: bool,
    ) -> bool {
        match grammar {
            MacroParserProfile::CfgSelect => {
                StructuredMacros::cfg_select(context, input, parent, item)
            }
            MacroParserProfile::ThreadLocal if item => {
                StructuredMacros::thread_local(context, input, parent)
            }
            MacroParserProfile::Tokio(TokioMacroProfile::TaskLocal) => {
                StructuredMacros::task_local(context, input, parent)
            }
            _ => None,
        }
        .is_some()
    }

    fn structured_status(grammar: MacroParserProfile, parsed: bool) -> MacroInputParseResult {
        if parsed {
            MacroInputParseResult::Parsed(grammar)
        } else {
            MacroInputParseResult::InvalidGrammar
        }
    }

    fn report_dynamic_input(bounds: Range<usize>, issues: &mut Vec<ParseIssue>) {
        issues.push(AstFactory::macro_input_issue(
            ParseIssueCode::DynamicMacroInput,
            bounds,
            t!("analysis.include_dynamic_input"),
        ));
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
        if profile.select_arms.is_empty() {
            Self::emit_fragments(profile.fragments, parent, context);
        } else {
            let mut fragments = profile.fragments.into_iter();
            for range in profile.select_arms {
                let arm = fragments.by_ref().take(range.len()).collect::<Vec<_>>();
                let (Some(first), Some(last)) = (arm.first(), arm.last()) else {
                    continue;
                };
                let bounds = MacroSyntaxParser::byte_bounds(
                    context.tokens,
                    first.token_range.start..last.token_range.end,
                );
                let arm_id = AstFactory::push_ast_node(
                    context.ast_nodes,
                    Some(parent),
                    SyntaxNodeKind::MacroSelectArm,
                    bounds,
                    Vec::new(),
                );
                Self::emit_fragments(arm, arm_id, context);
            }
        }
    }

    fn emit_fragments(
        fragments: Vec<MacroFragment>,
        parent: AstNodeId,
        context: &mut EmitContext<'_>,
    ) {
        for fragment in fragments {
            match fragment.kind {
                FragmentKind::Literal => {
                    AstFactory::push_ast_node(
                        context.ast_nodes,
                        Some(parent),
                        SyntaxNodeKind::MacroLiteral,
                        MacroSyntaxParser::byte_bounds(context.tokens, fragment.token_range),
                        Vec::new(),
                    );
                }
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
                FragmentKind::Type => {
                    let Some(mut cursor) =
                        TokenCursor::from_token_range(context.tokens, fragment.token_range)
                    else {
                        continue;
                    };
                    let Ok(syntax) = TypeParser::parse(&mut cursor) else {
                        continue;
                    };
                    TypeParser::collect_parsed(ParsedTypeInput {
                        syntax,
                        tokens: context.tokens,
                        parent,
                        ast_nodes: context.ast_nodes,
                        issues: context.issues,
                    });
                }
            }
        }
    }
}

use std::ops::Range;

use cop_i18n::t;

use crate::{
    ast::{
        AstFactory, AstNodeId, CoverageStatus, MacroCaptureCoverage, MacroDefinitionState,
        MacroInputParseResult, MacroInvocation, MacroMatcherBinding, MacroMatcherOutcome,
        ParseIssueCode, SyntaxNodeKind,
    },
    parser::expression::tree::EmitContext,
};

use super::{
    super::{
        matcher::{LocalMatcher, MatcherInvocation},
        OpaqueMacroCallScan, SyntaxCollector,
    },
    macro_capture::MacroCaptureEmitter,
};

pub(super) struct MacroMatcherEmitter;

impl MacroMatcherEmitter {
    pub(super) fn emit(
        invocation: &MacroInvocation,
        parent: AstNodeId,
        binding: &MacroMatcherBinding,
        identity_uncertain: bool,
        context: &mut EmitContext<'_>,
    ) {
        let mut outcome = if identity_uncertain {
            MacroMatcherOutcome::IdentityUncertain
        } else if !invocation.input().is_balanced() {
            MacroMatcherOutcome::InputMalformed
        } else if matches!(
            binding.state(),
            MacroDefinitionState::Invalid | MacroDefinitionState::Incomplete
        ) {
            MacroMatcherOutcome::DefinitionUnavailable(binding.state())
        } else {
            LocalMatcher::match_arms(MatcherInvocation {
                arms: binding.arms(),
                trees: invocation.input().trees(),
                source: context.source,
                tokens: context.tokens,
                input_bounds: invocation.input().bounds(),
                edition: binding.edition(),
            })
        };
        let input = invocation.input().bounds();
        let input_id = AstFactory::push_ast_node(
            context.ast_nodes,
            Some(parent),
            SyntaxNodeKind::MacroInput,
            input.clone(),
            Vec::new(),
        );
        if let MacroMatcherOutcome::Matched {
            captures,
            capture_coverage,
            ..
        } = &mut outcome
        {
            *capture_coverage =
                MacroCaptureEmitter::emit(captures, input_id, binding.edition(), context);
            if *capture_coverage != MacroCaptureCoverage::Complete {
                AstFactory::set_ast_node_coverage(
                    context.ast_nodes,
                    input_id,
                    CoverageStatus::Partial,
                );
            }
        } else {
            let opaque_id = AstFactory::push_ast_node(
                context.ast_nodes,
                Some(input_id),
                SyntaxNodeKind::Opaque,
                input.clone(),
                Vec::new(),
            );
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
        Self::report_outcome(invocation, &input, &outcome, context);
        let coverage = match &outcome {
            MacroMatcherOutcome::Matched {
                capture_coverage: MacroCaptureCoverage::Complete,
                ..
            } => CoverageStatus::Complete,
            _ => CoverageStatus::Partial,
        };
        AstFactory::set_ast_node_coverage(context.ast_nodes, parent, coverage);
        AstFactory::set_macro_invocation(
            context.ast_nodes,
            parent,
            invocation.with_input_status(context.tokens, MacroInputParseResult::Matcher(outcome)),
        );
    }

    fn report_outcome(
        invocation: &MacroInvocation,
        input: &Range<usize>,
        outcome: &MacroMatcherOutcome,
        context: &mut EmitContext<'_>,
    ) {
        match outcome {
            MacroMatcherOutcome::InputMalformed => {
                context.issues.push(AstFactory::macro_input_issue(
                    ParseIssueCode::LocalMacroInputMalformed,
                    input.clone(),
                    t!("analysis.macro_input_malformed"),
                ))
            }
            MacroMatcherOutcome::IdentityUncertain => {
                context.issues.push(AstFactory::macro_input_issue(
                    ParseIssueCode::LocalMacroIdentityUncertain,
                    invocation.start()..invocation.end(),
                    t!("analysis.macro_identity_uncertain"),
                ));
            }
            MacroMatcherOutcome::NoArm => context.issues.push(AstFactory::macro_input_issue(
                ParseIssueCode::LocalMacroNoArm,
                input.clone(),
                t!("analysis.macro_matcher_no_arm"),
            )),
            MacroMatcherOutcome::Ambiguous => context.issues.push(AstFactory::macro_input_issue(
                ParseIssueCode::LocalMacroAmbiguous,
                input.clone(),
                t!("analysis.macro_matcher_ambiguous"),
            )),
            MacroMatcherOutcome::BudgetExceeded => {
                context.issues.push(AstFactory::macro_input_issue(
                    ParseIssueCode::LocalMacroBudgetExceeded,
                    input.clone(),
                    t!("analysis.macro_matcher_limited"),
                ))
            }
            MacroMatcherOutcome::MatcherLimited {
                name,
                fragment,
                bounds,
            } => context.issues.push(AstFactory::macro_input_issue(
                ParseIssueCode::LocalMacroMatchLimited,
                bounds.clone(),
                t!(name: "analysis.macro_matcher_fragment_limited", args: {
                    name: name.as_str(),
                    fragment: fragment.as_str(),
                }),
            )),
            MacroMatcherOutcome::Matched { .. } | MacroMatcherOutcome::DefinitionUnavailable(_) => {
            }
        }
    }
}

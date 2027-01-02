use std::{collections::BTreeSet, ops::Range};

use cop_analysis::{CfgDecision, UseGroupVisibility};
use cop_i18n::{t, PluralCount, RenderError};
use cop_model::RuleId;
use cop_syntax::{
    ItemSyntaxKind, ParseOutput, StatementSyntaxKind, SyntaxNode, SyntaxNodeKind, VisibilityKind,
};

use super::ScopeRuleContext;
use crate::support::{SyntaxSupport, UseLeaf};

struct ImportRecord<'a> {
    item: &'a SyntaxNode,
    leaves: Vec<UseLeaf>,
    condition: Option<String>,
    visibility: UseGroupVisibility,
}

struct PreviousUse {
    bounds: Range<usize>,
    visibility: UseGroupVisibility,
    condition: String,
}

#[derive(Default)]
struct UseGroupState {
    previous: Option<PreviousUse>,
    current_visibility: Option<UseGroupVisibility>,
    completed_visibilities: BTreeSet<UseGroupVisibility>,
    current_cfg: Option<String>,
    completed_cfg_groups: BTreeSet<String>,
}

impl UseGroupState {
    fn reset(&mut self) {
        self.previous = None;
        self.current_visibility = None;
        self.completed_visibilities.clear();
        self.current_cfg = None;
        self.completed_cfg_groups.clear();
    }
}

pub(super) struct GeneratedImportRules;

impl GeneratedImportRules {
    pub(super) fn run(
        context: &mut ScopeRuleContext<'_, '_>,
        children: &[&SyntaxNode],
    ) -> Result<(), RenderError> {
        let snapshot = context.snapshot;
        let expansion = context.expansion;
        let module = context.module;
        let diagnostics = &mut *context.diagnostics;
        let adapter = context.adapter;
        let mut preceding_non_imports = Vec::new();
        let mut imports = Vec::<ImportRecord<'_>>::new();
        for item in children {
            let Some(configured) = expansion.virtual_configured().node(item.id()) else {
                continue;
            };
            if configured.availability_decision() == CfgDecision::False {
                continue;
            }
            let condition = configured
                .availability_condition()
                .map(str::to_owned)
                .or_else(|| expansion.effective_cfg().map(str::to_owned));
            let syntax = item.item_syntax();
            let block_use = item.kind() == SyntaxNodeKind::Statement
                && item.statement_kind() == Some(StatementSyntaxKind::Use);
            if syntax.is_none() && !block_use {
                if item.kind() == SyntaxNodeKind::Statement
                    || item.kind() == SyntaxNodeKind::LocalItem
                {
                    preceding_non_imports.push(condition);
                }
                continue;
            }
            let is_use = block_use
                || syntax.is_some_and(|syntax| matches!(syntax.kind(), ItemSyntaxKind::Use));
            if is_use
                && preceding_non_imports
                    .iter()
                    .any(|previous: &Option<String>| {
                        SyntaxSupport::conditions_may_coexist(
                            condition.as_deref(),
                            previous.as_deref(),
                        )
                    })
            {
                adapter.push(
                    module,
                    diagnostics,
                    context
                        .source_map
                        .report(
                            RuleId::ImportsAtScopeStart,
                            t!("rule.use_at_scope_start")?,
                            item.start()..item.end(),
                        )
                        .with_cfg_condition(condition.clone()),
                );
            }
            if is_use {
                let bounds = item.start()..item.end();
                let leaves = snapshot
                    .facts()
                    .use_references_for_module(module)
                    .filter(|reference| {
                        reference.expansion_id() == Some(expansion.id())
                            && bounds.start <= reference.bounds().start
                            && reference.bounds().end <= bounds.end
                    })
                    .map(|reference| UseLeaf {
                        path: reference.segments().to_vec(),
                        alias: reference.alias().map(str::to_owned),
                        glob: reference.is_glob(),
                        condition: reference.condition().map(str::to_owned),
                    })
                    .collect::<Vec<_>>();
                let visibility = syntax.map_or(UseGroupVisibility::Private, |syntax| {
                    use_group_visibility(syntax.visibility().kind())
                });
                for previous in imports.iter().rev() {
                    if previous.condition != condition || previous.visibility != visibility {
                        continue;
                    }
                    let Some(prefix) =
                        SyntaxSupport::common_import_prefix(&previous.leaves, &leaves)
                    else {
                        continue;
                    };
                    let previous_line =
                        output_line(expansion.virtual_source(), previous.item.start());
                    adapter.push(
                        module,
                        diagnostics,
                        context.source_map.report(
                            RuleId::MergeCommonPrefixImports,
                            t!(name: "rule.merge_import_prefix", args: { line: previous_line as i64, prefix: prefix.as_str() })?,
                            item.start()..item.end(),
                        )
                        .with_cfg_condition(condition.clone()),
                    );
                    break;
                }
                imports.push(ImportRecord {
                    item,
                    leaves,
                    condition: condition.clone(),
                    visibility,
                });
            }
            if !is_use
                && syntax.is_none_or(|syntax| {
                    !matches!(syntax.kind(), ItemSyntaxKind::ExternCrate { .. })
                        && !matches!(syntax.kind(), ItemSyntaxKind::Module { inline: false, .. })
                })
            {
                preceding_non_imports.push(condition.clone());
            }
        }
        Self::generated_use_group_spacing(context, children)?;
        Ok(())
    }

    fn generated_use_group_spacing(
        context: &mut ScopeRuleContext<'_, '_>,
        children: &[&SyntaxNode],
    ) -> Result<(), RenderError> {
        let expansion = context.expansion;
        let mut state = UseGroupState::default();
        for item in children {
            let Some(configured) = expansion.virtual_configured().node(item.id()) else {
                state.reset();
                continue;
            };
            if configured.availability_decision() != CfgDecision::True {
                state.reset();
                continue;
            }
            let is_block_use = item.kind() == SyntaxNodeKind::Statement
                && item.statement_kind() == Some(StatementSyntaxKind::Use);
            let Some(syntax) = item.item_syntax() else {
                if !is_block_use {
                    state.reset();
                    continue;
                }
                let condition = configured
                    .availability_condition()
                    .or(expansion.effective_cfg())
                    .unwrap_or("all()")
                    .to_owned();
                Self::check_generated_use_group(
                    context,
                    item,
                    UseGroupVisibility::Private,
                    condition,
                    &mut state,
                )?;
                continue;
            };
            if !matches!(syntax.kind(), ItemSyntaxKind::Use) {
                state.reset();
                continue;
            }
            let condition = configured
                .availability_condition()
                .or(expansion.effective_cfg())
                .unwrap_or("all()")
                .to_owned();
            Self::check_generated_use_group(
                context,
                item,
                use_group_visibility(syntax.visibility().kind()),
                condition,
                &mut state,
            )?;
        }
        Ok(())
    }

    fn check_generated_use_group(
        context: &mut ScopeRuleContext<'_, '_>,
        item: &SyntaxNode,
        visibility: UseGroupVisibility,
        condition: String,
        state: &mut UseGroupState,
    ) -> Result<(), RenderError> {
        if let Some(previous) = &state.previous {
            if previous.visibility != visibility || previous.condition != condition {
                let blank_lines = SyntaxSupport::blank_lines_between(
                    context.expansion.virtual_source(),
                    previous.bounds.end,
                    item.start(),
                );
                if blank_lines != 1 {
                    context.adapter.push(
                        context.module,
                        context.diagnostics,
                        context.source_map.report(
                            RuleId::UseGroupSpacing,
                            t!(name: "rule.use_group_spacing", args: { empty_lines: PluralCount::new(blank_lines as u64) })?,
                            item.start()..item.end(),
                        ),
                    );
                }
            }
        }
        if state.current_visibility != Some(visibility) {
            if let Some(previous_visibility) = state.current_visibility {
                if generated_visibility_order(visibility)
                    < generated_visibility_order(previous_visibility)
                    || state.completed_visibilities.contains(&visibility)
                {
                    let group = generated_visibility_label(visibility)?;
                    context.adapter.push(
                        context.module,
                        context.diagnostics,
                        context.source_map.report(
                            RuleId::UseGroupSpacing,
                            t!(name: "rule.use_group_visibility_order", args: { group: group.as_ref() })?,
                            item.start()..item.end(),
                        ),
                    );
                }
                state.completed_visibilities.insert(previous_visibility);
            }
            state.current_visibility = Some(visibility);
            state.current_cfg = None;
            state.completed_cfg_groups.clear();
        }
        if state.current_cfg.as_deref() != Some(condition.as_str()) {
            if state.completed_cfg_groups.contains(&condition) {
                context.adapter.push(
                    context.module,
                    context.diagnostics,
                    context.source_map.report(
                        RuleId::UseGroupSpacing,
                        t!(name: "rule.use_group_cfg_split", args: { condition: condition.as_str() })?,
                        item.start()..item.end(),
                    ),
                );
            }
            if let Some(previous_condition) = state.current_cfg.replace(condition.clone()) {
                state.completed_cfg_groups.insert(previous_condition);
            }
        }
        state.previous = Some(PreviousUse {
            bounds: item.start()..item.end(),
            visibility,
            condition,
        });
        Ok(())
    }
}

fn use_group_visibility(visibility: &VisibilityKind) -> UseGroupVisibility {
    match visibility {
        VisibilityKind::Private | VisibilityKind::RestrictedSelf => UseGroupVisibility::Private,
        VisibilityKind::Public => UseGroupVisibility::Public,
        VisibilityKind::RestrictedSuper => UseGroupVisibility::Parent,
        VisibilityKind::Restricted(_) | VisibilityKind::RestrictedIn(_) => {
            UseGroupVisibility::Restricted
        }
    }
}

fn generated_visibility_order(visibility: UseGroupVisibility) -> u8 {
    match visibility {
        UseGroupVisibility::Public => 0,
        UseGroupVisibility::Restricted => 1,
        UseGroupVisibility::Parent => 2,
        UseGroupVisibility::Private => 3,
    }
}

fn generated_visibility_label(visibility: UseGroupVisibility) -> Result<String, RenderError> {
    let label = match visibility {
        UseGroupVisibility::Public => t!("rule.use_group_visibility.public")?,
        UseGroupVisibility::Restricted => t!("rule.use_group_visibility.restricted")?,
        UseGroupVisibility::Parent => t!("rule.use_group_visibility.parent")?,
        UseGroupVisibility::Private => t!("rule.use_group_visibility.private")?,
    };
    Ok(label.into_owned())
}

fn output_line(output: &ParseOutput, offset: usize) -> u32 {
    output
        .source()
        .line_column(offset)
        .map_or(1, |(line, _)| line)
}

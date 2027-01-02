use std::ops::Range;

use cop_analysis::{AnalysisSnapshot, DefinitionRecord, ImplOwnerRecord, ModuleNode};
use cop_i18n::{t, RenderError};
use cop_model::{AnalysisIssueKind, Diagnostic, RuleId, Severity};

use super::{declaration_scope::DeclarationScope, target_origin::TypeOriginResolver};
use crate::{
    support::{RuleDiagnosticAdapter, RuleReport},
    trait_impl_locality::{OrphanAnchor, TargetOrigin, TraitImplLocalityResolver, UnknownType},
};

pub(super) struct TraitImplTargetContext<'a> {
    module: &'a ModuleNode,
    snapshot: &'a AnalysisSnapshot,
    implementation: &'a ImplOwnerRecord,
    local_trait: Option<&'a DefinitionRecord>,
    trait_bounds: Range<usize>,
}

impl<'a> TraitImplTargetContext<'a> {
    pub(super) fn new(
        module: &'a ModuleNode,
        snapshot: &'a AnalysisSnapshot,
        implementation: &'a ImplOwnerRecord,
        local_trait: Option<&'a DefinitionRecord>,
        trait_bounds: Range<usize>,
    ) -> Self {
        Self {
            module,
            snapshot,
            implementation,
            local_trait,
            trait_bounds,
        }
    }

    pub(super) fn run(
        &self,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
        target_bounds: Range<usize>,
    ) -> Result<(), RenderError> {
        for query_condition in
            TraitImplLocalityResolver::target_branch_conditions(self.implementation)
        {
            let mut resolver = TraitImplLocalityResolver::new_for_condition(
                self.snapshot,
                self.module,
                self.implementation,
                query_condition,
            );
            self.check_branch(diagnostics, adapter, &target_bounds, &mut resolver)?;
        }
        Ok(())
    }

    fn check_branch(
        &self,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
        target_bounds: &Range<usize>,
        resolver: &mut TraitImplLocalityResolver<'_>,
    ) -> Result<(), RenderError> {
        if let Some(trait_symbol) = self.local_trait {
            match resolver.resolve_target() {
                TargetOrigin::Local(anchor) => {
                    if TypeOriginResolver::conditions_may_coexist_with_impl(
                        self.implementation.condition(),
                        anchor.conditions(),
                    ) && !DeclarationScope::symbol_is_in_module(anchor.definition(), self.module)
                    {
                        adapter.push(
                            self.module,
                            diagnostics,
                            RuleReport::new(
                                RuleId::TraitImplLocality,
                                t!(name: "rule.impl_target_outside_scope", args: {
                                    target: anchor.definition().name()
                                })?,
                                Some(anchor.bounds()),
                            )
                            .with_expansion_id(
                                self.implementation.expansion_id(),
                                self.implementation.bounds().start,
                                self.implementation.condition().map(str::to_owned),
                            ),
                        );
                    }
                }
                TargetOrigin::ImplTypeParameter(conditions)
                | TargetOrigin::ExternalType(conditions)
                | TargetOrigin::PrimitiveType(conditions)
                | TargetOrigin::Fundamental(conditions)
                | TargetOrigin::NonNominal(conditions) => {
                    if TypeOriginResolver::conditions_may_coexist_with_impl(
                        self.implementation.condition(),
                        &conditions,
                    ) && !DeclarationScope::symbol_is_in_module(trait_symbol, self.module)
                        && !DeclarationScope::sealed_trait_exception(
                            self.snapshot,
                            self.module,
                            self.implementation,
                            trait_symbol,
                        )
                    {
                        let target = TypeOriginResolver::implementation_target_name(
                            self.module,
                            self.implementation,
                            target_bounds,
                        );
                        adapter.push(
                            self.module,
                            diagnostics,
                            RuleReport::new(
                                RuleId::TraitImplLocality,
                                t!(name: "rule.impl_trait_definition_outside_scope", args: {
                                    trait_name: trait_symbol.name(),
                                    target: target.as_str()
                                })?,
                                Some(self.trait_bounds.clone()),
                            )
                            .with_expansion_id(
                                self.implementation.expansion_id(),
                                self.implementation.bounds().start,
                                self.implementation.condition().map(str::to_owned),
                            ),
                        );
                    }
                }
                TargetOrigin::Unknown(unknown) => {
                    if !DeclarationScope::cfg_exclusive_declaration_exists(
                        self.snapshot,
                        self.module,
                        self.implementation
                            .target()
                            .and_then(TypeOriginResolver::type_path_segments)
                            .as_deref(),
                        self.implementation.condition(),
                        false,
                    ) {
                        push_unknown_type_issue(
                            self.module,
                            diagnostics,
                            self.implementation,
                            unknown,
                        )?;
                    }
                }
            }
        } else {
            match resolver.resolve_orphan_anchor() {
                OrphanAnchor::Local(anchor) => {
                    if TypeOriginResolver::conditions_may_coexist_with_impl(
                        self.implementation.condition(),
                        anchor.conditions(),
                    ) && !DeclarationScope::symbol_is_in_module(anchor.definition(), self.module)
                    {
                        adapter.push(
                            self.module,
                            diagnostics,
                            RuleReport::new(
                                RuleId::TraitImplLocality,
                                t!(name: "rule.impl_target_outside_scope", args: {
                                    target: anchor.definition().name()
                                })?,
                                Some(anchor.bounds()),
                            )
                            .with_expansion_id(
                                self.implementation.expansion_id(),
                                self.implementation.bounds().start,
                                self.implementation.condition().map(str::to_owned),
                            ),
                        );
                    }
                }
                OrphanAnchor::NoAnchor => report_external_target_outside_scope(
                    self.module,
                    self.implementation,
                    target_bounds.clone(),
                    diagnostics,
                    adapter,
                )?,
                OrphanAnchor::Unknown(unknown) => {
                    if !DeclarationScope::cfg_exclusive_declaration_exists(
                        self.snapshot,
                        self.module,
                        self.implementation
                            .target()
                            .and_then(TypeOriginResolver::type_path_segments)
                            .as_deref(),
                        self.implementation.condition(),
                        false,
                    ) {
                        push_unknown_type_issue(
                            self.module,
                            diagnostics,
                            self.implementation,
                            unknown,
                        )?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn report_external_target_outside_scope(
    module: &ModuleNode,
    implementation: &ImplOwnerRecord,
    bounds: Range<usize>,
    diagnostics: &mut Vec<Diagnostic>,
    adapter: &RuleDiagnosticAdapter<'_>,
) -> Result<(), RenderError> {
    let target = TypeOriginResolver::implementation_target_name(module, implementation, &bounds);
    adapter.push(
        module,
        diagnostics,
        RuleReport::new(
            RuleId::TraitImplLocality,
            t!(name: "rule.impl_target_outside_scope", args: { target: target.as_str() })?,
            Some(bounds),
        )
        .with_expansion_id(
            implementation.expansion_id(),
            implementation.bounds().start,
            implementation.condition().map(str::to_owned),
        ),
    );
    Ok(())
}

fn push_unknown_type_issue(
    module: &ModuleNode,
    diagnostics: &mut Vec<Diagnostic>,
    implementation: &ImplOwnerRecord,
    unknown: UnknownType,
) -> Result<(), RenderError> {
    let bounds = unknown.bounds();
    let target = module
        .parse_output()
        .source()
        .slice(bounds.start, bounds.end)
        .map(str::trim)
        .filter(|target| !target.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            TypeOriginResolver::implementation_target_name(module, implementation, &bounds)
        });
    let message = t!(name: "rule.impl_target_unresolved", args: { target: target.as_str() })?;
    let mut issue = Diagnostic::analysis(
        AnalysisIssueKind::ParserCoverage,
        Severity::Warning,
        message,
    )
    .with_package(module.package_name())
    .with_package_manifest_path(module.package_manifest_path())
    .with_target(module.target_name())
    .with_target_kind(module.target_kind().to_vec())
    .with_target_triple(module.target_triple())
    .with_namespace(format!("crate::{}", module.namespace().join("::")));
    if let Ok(span) = module
        .parse_output()
        .source()
        .span(bounds.start, bounds.end)
    {
        issue = issue.with_span(span);
    }
    diagnostics.push(issue);
    Ok(())
}

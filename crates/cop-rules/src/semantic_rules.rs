mod declaration_scope;
mod private_visibility;
mod target_origin;
mod trait_target;
mod unnecessary_pub_crate;

use std::{borrow::Cow, ops::Range};

use cop_analysis::{
    AnalysisReference, AnalysisSnapshot, ExternalItemKind, ImplOwnerRecord, ItemKindFact,
    ModuleNode, ResolutionTarget, SymbolKind, SymbolVisibility,
};
use cop_config::ResolvedConfig;
use cop_i18n::{t, RenderError};
use cop_model::{AnalysisIssueKind, Diagnostic, DiagnosticKind, RuleId, Severity};
use cop_syntax::{ItemSyntaxKind, SyntaxNodeKind, VisibilityKind};

use self::{
    declaration_scope::DeclarationScope, target_origin::TypeOriginResolver,
    trait_target::TraitImplTargetContext,
};
use crate::{
    support::{RuleDiagnosticAdapter, RuleReport, SyntaxSupport},
    trait_impl_locality::{TargetOrigin, TraitImplLocalityResolver, UnknownType},
};

pub(super) struct SemanticRuleSet;

impl SemanticRuleSet {
    pub(super) fn run(
        snapshot: &AnalysisSnapshot,
        configuration: &ResolvedConfig,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<(), RenderError> {
        let adapter = RuleDiagnosticAdapter::new(configuration);
        for module in snapshot.modules() {
            if module.is_order_only() {
                continue;
            }
            Self::parent_private_paths(module, snapshot, diagnostics, &adapter)?;
            Self::inherent_impl_locality(module, snapshot, diagnostics, &adapter)?;
            Self::trait_impl_locality(module, snapshot, diagnostics, &adapter)?;
            Self::private_behavior_fields(module, snapshot, diagnostics, &adapter)?;
            private_visibility::PrivateVisibilityRules::private_constants(
                module,
                snapshot,
                diagnostics,
                &adapter,
            )?;
            private_visibility::PrivateVisibilityRules::private_statics(
                module,
                snapshot,
                diagnostics,
                &adapter,
            )?;
            Self::public_free_functions(snapshot, module, diagnostics, &adapter)?;
        }
        unnecessary_pub_crate::UnnecessaryPubCrateRule::run(snapshot, diagnostics, &adapter)?;
        if !configuration.scan().scan_declarative_macro_expansions() {
            Self::suppress_declarative_expansion_impl_rules(snapshot, diagnostics);
        }
        Ok(())
    }

    fn parent_private_paths(
        module: &ModuleNode,
        snapshot: &AnalysisSnapshot,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
    ) -> Result<(), RenderError> {
        if module.is_crate_root() {
            return Ok(());
        }
        for reference in snapshot.facts().references_for_module(module) {
            if reference.expansion_id().is_some() || reference.is_glob() {
                continue;
            }
            check_parent_path(reference, module, snapshot, diagnostics, adapter)?;
        }
        Ok(())
    }

    fn inherent_impl_locality(
        module: &ModuleNode,
        snapshot: &AnalysisSnapshot,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
    ) -> Result<(), RenderError> {
        for implementation in snapshot.facts().impls_for_module(module) {
            if !implementation.is_target_enabled() {
                continue;
            }
            if !implementation.is_trait_impl() {
                Self::check_inherent_impl_locality(
                    module,
                    snapshot,
                    diagnostics,
                    adapter,
                    implementation,
                )?;
            }
        }
        Ok(())
    }

    fn trait_impl_locality(
        module: &ModuleNode,
        snapshot: &AnalysisSnapshot,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
    ) -> Result<(), RenderError> {
        for implementation in snapshot.facts().impls_for_module(module) {
            if implementation.is_target_enabled() && implementation.is_trait_impl() {
                Self::check_trait_impl_locality(
                    module,
                    snapshot,
                    diagnostics,
                    adapter,
                    implementation,
                )?;
            }
        }
        Ok(())
    }

    fn suppress_declarative_expansion_impl_rules(
        snapshot: &AnalysisSnapshot,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        diagnostics.retain(|diagnostic| {
            if !matches!(
                diagnostic.kind(),
                DiagnosticKind::Rule(RuleId::ImplLocality | RuleId::TraitImplLocality)
            ) {
                return true;
            }
            let Some(marker) = diagnostic
                .detail()
                .and_then(|detail| detail.strip_prefix("cop-expansion:"))
            else {
                return true;
            };
            let Some((expansion_id, _)) = marker.rsplit_once(':') else {
                return true;
            };
            !snapshot
                .expansions()
                .iter()
                .find(|expansion| expansion.id() == expansion_id)
                .is_some_and(|expansion| expansion.macro_source().is_declarative())
        });
    }

    fn check_trait_impl_locality(
        module: &ModuleNode,
        snapshot: &AnalysisSnapshot,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
        implementation: &ImplOwnerRecord,
    ) -> Result<(), RenderError> {
        let trait_path = implementation
            .trait_syntax()
            .map(TypeOriginResolver::path_segments);
        let trait_path = trait_path.as_deref();
        let trait_bounds = implementation
            .trait_bounds()
            .unwrap_or_else(|| implementation.bounds());
        if !implementation.is_trait_enabled() {
            return Ok(());
        }
        if !implementation.is_trait_supported() {
            let path = trait_path.map_or_else(|| "<unknown>".to_owned(), |path| path.join("::"));
            push_impl_analysis_issue(
                module,
                diagnostics,
                implementation,
                trait_bounds,
                t!(name: "rule.impl_trait_unresolved", args: { trait_path: path.as_str() })?,
            );
            return Ok(());
        }
        let Some(trait_reference) =
            reference_for_implementation(snapshot, module, implementation, trait_bounds.clone())
        else {
            if DeclarationScope::cfg_exclusive_declaration_exists(
                snapshot,
                module,
                trait_path,
                implementation.condition(),
                true,
            ) {
                return Ok(());
            }
            let path = trait_path.map_or_else(|| "<unknown>".to_owned(), |path| path.join("::"));
            push_impl_analysis_issue(
                module,
                diagnostics,
                implementation,
                trait_bounds,
                t!(name: "rule.impl_trait_unresolved", args: { trait_path: path.as_str() })?,
            );
            return Ok(());
        };
        let trait_resolution = trait_reference.resolution();
        let local_trait = if matches!(trait_resolution.target(), ResolutionTarget::External) {
            if trait_resolution
                .external_item_identity()
                .is_some_and(|item| item.kind() != ExternalItemKind::Trait)
            {
                let path =
                    trait_path.map_or_else(|| "<unknown>".to_owned(), |path| path.join("::"));
                push_impl_analysis_issue(
                    module,
                    diagnostics,
                    implementation,
                    trait_bounds,
                    t!(name: "rule.impl_trait_unresolved", args: { trait_path: path.as_str() })?,
                );
                return Ok(());
            }
            None
        } else {
            let Some(trait_definition) =
                TypeOriginResolver::definition_for_target(snapshot, trait_resolution).filter(
                    |definition| TypeOriginResolver::is_repository_trait(definition.kind()),
                )
            else {
                if DeclarationScope::cfg_exclusive_declaration_exists(
                    snapshot,
                    module,
                    trait_path,
                    implementation.condition(),
                    true,
                ) {
                    return Ok(());
                }
                let path =
                    trait_path.map_or_else(|| "<unknown>".to_owned(), |path| path.join("::"));
                push_impl_analysis_issue(
                    module,
                    diagnostics,
                    implementation,
                    trait_bounds,
                    t!(name: "rule.impl_trait_unresolved", args: { trait_path: path.as_str() })?,
                );
                return Ok(());
            };
            let mut trait_conditions = Vec::new();
            TypeOriginResolver::resolution_conditions(
                snapshot,
                trait_resolution,
                &mut trait_conditions,
            );
            if !TypeOriginResolver::conditions_may_coexist_with_impl(
                implementation.condition(),
                &trait_conditions,
            ) {
                return Ok(());
            }
            Some(trait_definition)
        };
        if !implementation.is_target_enabled() {
            return Ok(());
        }
        let target_bounds = implementation
            .target_bounds()
            .unwrap_or_else(|| implementation.bounds());
        if !implementation.is_target_supported() {
            push_unresolved_target_issue(module, diagnostics, implementation, target_bounds)?;
            return Ok(());
        }
        if implementation.is_target_structural() {
            return Ok(());
        }
        if implementation
            .target_bounds()
            .and_then(|bounds| {
                reference_for_implementation(snapshot, module, implementation, bounds)
            })
            .is_some_and(|reference| TypeOriginResolver::is_non_type_target(reference.resolution()))
        {
            return Ok(());
        }
        TraitImplTargetContext::new(module, snapshot, implementation, local_trait, trait_bounds)
            .run(diagnostics, adapter, target_bounds)
    }

    fn check_inherent_impl_locality(
        module: &ModuleNode,
        snapshot: &AnalysisSnapshot,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
        implementation: &ImplOwnerRecord,
    ) -> Result<(), RenderError> {
        let bounds = implementation
            .target_bounds()
            .unwrap_or_else(|| implementation.bounds());
        if !implementation.is_target_supported() {
            push_unresolved_target_issue(module, diagnostics, implementation, bounds)?;
            return Ok(());
        }
        if implementation.is_target_structural() {
            adapter.push(
                module,
                diagnostics,
                RuleReport::new(
                    RuleId::ImplLocality,
                    t!("rule.impl_inherent_target")?,
                    Some(bounds),
                )
                .with_expansion_id(
                    implementation.expansion_id(),
                    implementation.bounds().start,
                    implementation.condition().map(str::to_owned),
                ),
            );
            return Ok(());
        }
        if let Some(definition) =
            TypeOriginResolver::cross_file_inherent_owner(snapshot, module, implementation)
        {
            adapter.push(
                module,
                diagnostics,
                RuleReport::new(
                    RuleId::ImplLocality,
                    t!(name: "rule.impl_cross_file", args: { target: definition.name() })?,
                    Some(bounds),
                )
                .with_expansion_id(
                    implementation.expansion_id(),
                    implementation.bounds().start,
                    implementation.condition().map(str::to_owned),
                ),
            );
            return Ok(());
        }
        let Some(reference) =
            reference_for_implementation(snapshot, module, implementation, bounds.clone())
        else {
            if DeclarationScope::cfg_exclusive_declaration_exists(
                snapshot,
                module,
                implementation
                    .target()
                    .and_then(TypeOriginResolver::type_path_segments)
                    .as_deref(),
                implementation.condition(),
                false,
            ) {
                return Ok(());
            }
            push_unresolved_target_issue(module, diagnostics, implementation, bounds)?;
            return Ok(());
        };
        if TypeOriginResolver::is_non_type_target(reference.resolution()) {
            return Ok(());
        }
        if TypeOriginResolver::is_unresolved_target(reference.resolution()) {
            if !DeclarationScope::cfg_exclusive_declaration_exists(
                snapshot,
                module,
                implementation
                    .target()
                    .and_then(TypeOriginResolver::type_path_segments)
                    .as_deref(),
                implementation.condition(),
                false,
            ) {
                push_unresolved_target_issue(module, diagnostics, implementation, bounds)?;
            }
            return Ok(());
        }
        let mut resolver = TraitImplLocalityResolver::new(snapshot, module, implementation);
        match resolver.resolve_inherent_target() {
            TargetOrigin::Local(anchor) => {
                if !TypeOriginResolver::conditions_may_coexist_with_impl(
                    implementation.condition(),
                    anchor.conditions(),
                ) {
                    return Ok(());
                }
                if anchor.definition().file_path() != module.file_path() {
                    adapter.push(
                        module,
                        diagnostics,
                        RuleReport::new(
                            RuleId::ImplLocality,
                            t!(name: "rule.impl_cross_file", args: { target: anchor.definition().name() })?,
                            Some(bounds),
                        )
                        .with_expansion_id(
                            implementation.expansion_id(),
                            implementation.bounds().start,
                            implementation.condition().map(str::to_owned),
                        ),
                    );
                }
            }
            TargetOrigin::ExternalType(conditions)
            | TargetOrigin::PrimitiveType(conditions)
            | TargetOrigin::Fundamental(conditions)
            | TargetOrigin::NonNominal(conditions) => {
                if !TypeOriginResolver::conditions_may_coexist_with_impl(
                    implementation.condition(),
                    &conditions,
                ) {
                    return Ok(());
                }
                adapter.push(
                    module,
                    diagnostics,
                    RuleReport::new(
                        RuleId::ImplLocality,
                        t!("rule.impl_inherent_target")?,
                        Some(bounds),
                    )
                    .with_expansion_id(
                        implementation.expansion_id(),
                        implementation.bounds().start,
                        implementation.condition().map(str::to_owned),
                    ),
                );
            }
            TargetOrigin::ImplTypeParameter(conditions) => {
                if !TypeOriginResolver::conditions_may_coexist_with_impl(
                    implementation.condition(),
                    &conditions,
                ) {
                    return Ok(());
                }
                push_unresolved_target_issue(module, diagnostics, implementation, bounds)?;
            }
            TargetOrigin::Unknown(unknown) => {
                if !DeclarationScope::cfg_exclusive_declaration_exists(
                    snapshot,
                    module,
                    implementation
                        .target()
                        .and_then(TypeOriginResolver::type_path_segments)
                        .as_deref(),
                    implementation.condition(),
                    false,
                ) {
                    push_unknown_type_issue(module, diagnostics, implementation, unknown)?;
                }
            }
        }
        Ok(())
    }

    fn private_behavior_fields(
        module: &ModuleNode,
        snapshot: &AnalysisSnapshot,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
    ) -> Result<(), RenderError> {
        let Some(scope) = snapshot
            .facts()
            .syntax_for_module(module)
            .and_then(|syntax| syntax.root_scope())
        else {
            return Ok(());
        };
        for item in scope.items().iter().filter(|item| item.is_enabled()) {
            if !matches!(
                item.kind(),
                ItemKindFact::Struct | ItemKindFact::Enum | ItemKindFact::Union
            ) {
                continue;
            }
            let Some(name) = item.name() else {
                continue;
            };
            let type_condition = item.condition();
            let definition = snapshot.facts().definition_at(module, item.bounds());
            let has_impl = definition.is_some_and(|definition| {
                TypeOriginResolver::is_nominal_type(definition.kind())
                    && snapshot
                        .facts()
                        .has_impl_for(definition.definition_id(), type_condition)
            });
            if !has_impl {
                continue;
            }
            for field in item.public_fields() {
                if !field.is_enabled()
                    || !SyntaxSupport::conditions_may_coexist(type_condition, field.condition())
                {
                    continue;
                }
                adapter.push(
                    module,
                    diagnostics,
                    RuleReport::new(
                        RuleId::PrivateFieldsForBehaviorTypes,
                        t!(name: "rule.private_fields_for_behavior_type", args: { name: name })?,
                        Some(field.bounds()),
                    ),
                );
            }
        }
        for node in module
            .parse_output()
            .syntax_nodes()
            .iter()
            .filter(|node| node.kind() == SyntaxNodeKind::LocalItem)
        {
            let Some(item) = node.item_syntax() else {
                continue;
            };
            let (name, kind) = match item.kind() {
                ItemSyntaxKind::Struct(Some(name)) => (name, SymbolKind::Struct),
                ItemSyntaxKind::Enum(Some(name)) => (name, SymbolKind::Enum),
                ItemSyntaxKind::Union(Some(name)) => (name, SymbolKind::Union),
                _ => continue,
            };
            let condition = module
                .configured_ast()
                .condition_for_span(node.start(), node.end());
            let definition = snapshot
                .facts()
                .definition_at(module, node.start()..node.end());
            if !definition.is_some_and(|definition| {
                definition.kind() == kind
                    && snapshot
                        .facts()
                        .has_impl_for(definition.definition_id(), condition)
            }) {
                continue;
            }
            for field in TypeOriginResolver::local_item_fields(module, node) {
                let Some(visibility) = field.field_visibility() else {
                    continue;
                };
                if matches!(visibility.kind(), VisibilityKind::Private)
                    || !module
                        .configured_ast()
                        .is_enabled_range(field.start(), field.end())
                    || !SyntaxSupport::conditions_may_coexist(
                        condition,
                        module
                            .configured_ast()
                            .condition_for_span(field.start(), field.end()),
                    )
                {
                    continue;
                }
                adapter.push(
                    module,
                    diagnostics,
                    RuleReport::new(
                        RuleId::PrivateFieldsForBehaviorTypes,
                        t!(name: "rule.private_fields_for_behavior_type", args: { name })?,
                        Some(field.start()..field.end()),
                    ),
                );
            }
        }
        Ok(())
    }

    fn public_free_functions(
        snapshot: &AnalysisSnapshot,
        module: &ModuleNode,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
    ) -> Result<(), RenderError> {
        if module.is_crate_root() {
            return Ok(());
        }
        let Some(scope) = snapshot
            .facts()
            .syntax_for_module(module)
            .and_then(|syntax| syntax.root_scope())
        else {
            return Ok(());
        };
        for item in scope.items().iter().filter(|item| item.is_enabled()) {
            let is_public_function = matches!(item.kind(), ItemKindFact::Function)
                && !matches!(item.visibility(), SymbolVisibility::Private);
            if is_public_function {
                adapter.push(
                    module,
                    diagnostics,
                    RuleReport::new(
                        RuleId::ChildPublicFreeFunctions,
                        t!("rule.child_public_free_function")?,
                        Some(item.bounds()),
                    ),
                );
            }
        }
        Ok(())
    }
}

fn reference_for_implementation<'a>(
    snapshot: &'a AnalysisSnapshot,
    module: &ModuleNode,
    implementation: &ImplOwnerRecord,
    bounds: Range<usize>,
) -> Option<&'a AnalysisReference> {
    if let Some(expansion_id) = implementation.expansion_id() {
        snapshot
            .facts()
            .reference_at_in_expansion(module, bounds, expansion_id)
    } else {
        snapshot.facts().reference_at(module, bounds)
    }
}

fn check_parent_path(
    reference: &AnalysisReference,
    module: &ModuleNode,
    snapshot: &AnalysisSnapshot,
    diagnostics: &mut Vec<Diagnostic>,
    adapter: &RuleDiagnosticAdapter<'_>,
) -> Result<(), RenderError> {
    let bounds = reference.bounds();
    if !module
        .configured_ast()
        .is_enabled_range(bounds.start, bounds.end)
        || !module.configured_ast().is_supported_range(
            module.parse_output(),
            bounds.start,
            bounds.end,
        )
    {
        return Ok(());
    }
    if !matches!(
        reference.segments().first().map(String::as_str),
        Some("super" | "crate")
    ) {
        return Ok(());
    }
    let resolution = reference.resolution();
    let ResolutionTarget::Definition(definition) = resolution.target() else {
        return Ok(());
    };
    let Some(symbol) = snapshot
        .facts()
        .definition(*definition)
        .and_then(|definition| definition.module_symbol())
    else {
        return Ok(());
    };
    if !SyntaxSupport::conditions_may_coexist(reference.condition(), symbol.cfg_condition()) {
        return Ok(());
    }
    if !matches!(symbol.visibility(), SymbolVisibility::Private)
        || symbol.namespace().len() >= module.namespace().len()
        || !module.namespace().starts_with(symbol.namespace())
    {
        return Ok(());
    }
    let ancestor = symbol.namespace().join("::");
    adapter.push(
        module,
        diagnostics,
        RuleReport::new(
            RuleId::NoParentPrivateDependency,
            t!(name: "rule.no_parent_private_path", args: { ancestor: ancestor.as_str(), item: symbol.name() })?,
            Some(bounds),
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
    push_impl_analysis_issue(module, diagnostics, implementation, bounds, message);
    Ok(())
}

fn push_unresolved_target_issue(
    module: &ModuleNode,
    diagnostics: &mut Vec<Diagnostic>,
    implementation: &ImplOwnerRecord,
    bounds: Range<usize>,
) -> Result<(), RenderError> {
    let target = implementation
        .target()
        .and_then(TypeOriginResolver::type_path_segments)
        .map(|path| path.join("::"))
        .unwrap_or_else(|| "<unknown>".to_owned());
    let message = t!(name: "rule.impl_target_unresolved", args: { target: target.as_str() })?;
    push_impl_analysis_issue(module, diagnostics, implementation, bounds, message);
    Ok(())
}

fn push_impl_analysis_issue(
    module: &ModuleNode,
    diagnostics: &mut Vec<Diagnostic>,
    implementation: &ImplOwnerRecord,
    bounds: Range<usize>,
    message: Cow<'static, str>,
) {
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
    if let Some(span) = implementation.expansion_callsite().cloned().or_else(|| {
        module
            .parse_output()
            .source()
            .span(bounds.start, bounds.end)
            .ok()
    }) {
        issue = issue.with_span(span);
    }
    if let Some(expansion_id) = implementation.expansion_id() {
        issue = issue.with_detail(format!(
            "cop-expansion:{expansion_id}:{}",
            implementation.bounds().start
        ));
    }
    diagnostics.push(issue);
}

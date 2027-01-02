mod generated_items;
mod generated_scope;
mod provenance;

use cop_analysis::{
    AnalysisReference, AnalysisSnapshot, CfgDecision, DefinitionId, ExpansionRecord, ItemFact,
    ModuleNode, PathNamespace, ResolutionTarget,
};
use cop_config::ResolvedConfig;
use cop_i18n::{t, RenderError};
use cop_model::{Diagnostic, RuleId};
use cop_syntax::{
    ForeignItemSyntaxKind, ItemSyntaxKind, ParseOutput, SyntaxNode, SyntaxNodeKind, TypeSyntaxKind,
    VisibilityKind,
};
use std::{ffi::OsStr, ops::Range, path::Component};

use crate::support::RuleDiagnosticAdapter;
use generated_items::GeneratedItemRules;
use provenance::GeneratedDiagnosticSourceMap;

pub(super) struct ExpansionRuleSet;

struct GeneratedVisibilityContext<'a, 's, 'c> {
    snapshot: &'a AnalysisSnapshot,
    expansion: &'a ExpansionRecord,
    module: &'a ModuleNode,
    diagnostics: &'a mut Vec<Diagnostic>,
    adapter: &'a RuleDiagnosticAdapter<'c>,
    source_map: &'a GeneratedDiagnosticSourceMap<'s>,
}

impl ExpansionRuleSet {
    pub(super) fn run(
        snapshot: &AnalysisSnapshot,
        configuration: &ResolvedConfig,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<(), RenderError> {
        let adapter = RuleDiagnosticAdapter::new(configuration);
        Self::remap_impl_diagnostics(snapshot, diagnostics);
        for expansion in snapshot.expansions() {
            if !configuration.scan().scan_declarative_macro_expansions()
                && expansion.macro_source().is_declarative()
            {
                continue;
            }
            let Some(module) = Self::source_module(snapshot, expansion) else {
                continue;
            };
            Self::generated_visibility(snapshot, expansion, module, diagnostics, &adapter)?;
            GeneratedItemRules::globs(snapshot, expansion, module, diagnostics, &adapter)?;
            GeneratedItemRules::shapes(snapshot, expansion, module, diagnostics, &adapter)?;
            GeneratedItemRules::behavior_fields(
                snapshot,
                expansion,
                module,
                diagnostics,
                &adapter,
            )?;
            generated_scope::GeneratedScopeRules::run(
                snapshot,
                expansion,
                module,
                diagnostics,
                &adapter,
            )?;
        }
        Ok(())
    }

    fn remap_impl_diagnostics(snapshot: &AnalysisSnapshot, diagnostics: &mut [Diagnostic]) {
        for diagnostic in diagnostics {
            let Some(marker) = diagnostic
                .detail()
                .and_then(|detail| detail.strip_prefix("cop-expansion:"))
            else {
                continue;
            };
            let Some((expansion_id, item_start)) = marker.rsplit_once(':') else {
                continue;
            };
            let Ok(item_start) = item_start.parse::<usize>() else {
                continue;
            };
            let Some(expansion) = snapshot
                .expansions()
                .iter()
                .find(|expansion| expansion.id() == expansion_id)
            else {
                continue;
            };
            let Some(implementation) =
                snapshot
                    .facts()
                    .impl_owners()
                    .iter()
                    .find(|implementation| {
                        implementation.expansion_id() == Some(expansion_id)
                            && implementation.bounds().start == item_start
                    })
            else {
                continue;
            };
            let source_map = GeneratedDiagnosticSourceMap::new(snapshot, expansion);
            let bounds = diagnostic
                .span()
                .map(|span| span.byte_range())
                .filter(|bounds| {
                    implementation.bounds().start <= bounds.start
                        && bounds.end <= implementation.bounds().end
                })
                .unwrap_or_else(|| implementation.bounds());
            let mapped = source_map
                .mapped_span(bounds.clone())
                .unwrap_or_else(|| expansion.callsite().clone());
            *diagnostic = diagnostic
                .clone()
                .with_span(mapped)
                .with_detail(source_map.generated_item_detail(&bounds));
        }
    }

    fn source_module<'a>(
        snapshot: &'a AnalysisSnapshot,
        expansion: &ExpansionRecord,
    ) -> Option<&'a ModuleNode> {
        snapshot.modules().iter().find(|module| {
            module.context_index() == expansion.context_index()
                && module.target_name() == expansion.target_name()
                && module.namespace() == expansion.module_namespace()
                && module.file_path() == expansion.callsite().start().path()
        })
    }

    fn generated_visibility(
        snapshot: &AnalysisSnapshot,
        expansion: &ExpansionRecord,
        module: &ModuleNode,
        diagnostics: &mut Vec<Diagnostic>,
        adapter: &RuleDiagnosticAdapter<'_>,
    ) -> Result<(), RenderError> {
        let source_map = GeneratedDiagnosticSourceMap::new(snapshot, expansion);
        let source_file_is_in_src = is_package_src_file(module);
        for node in expansion.virtual_source().syntax_nodes() {
            let Some(configured) = expansion.virtual_configured().node(node.id()) else {
                continue;
            };
            for path_attribute in configured.attribute_evaluation().path_attributes() {
                let bounds = path_attribute.start()..path_attribute.end();
                let condition = path_attribute.condition().map(str::to_owned);
                if source_file_is_in_src {
                    adapter.push_even_if_cfg_disabled(
                        module,
                        diagnostics,
                        source_map
                            .report(
                                RuleId::NoPathAttributeInSrc,
                                t!("rule.no_path_attribute_in_src")?,
                                bounds.clone(),
                            )
                            .with_cfg_condition(condition.clone()),
                    );
                }
                if node.item_syntax().is_some_and(|item| {
                    matches!(item.kind(), ItemSyntaxKind::Module { inline: false, .. })
                }) && path_attribute.path().is_some_and(has_parent_component)
                {
                    adapter.push(
                        module,
                        diagnostics,
                        source_map
                            .report(
                                RuleId::NoParentPathAttribute,
                                t!("rule.no_parent_path_attribute")?,
                                bounds,
                            )
                            .with_cfg_condition(condition),
                    );
                }
            }
            if configured.availability_decision() != CfgDecision::True {
                continue;
            }
            if let Some(item) = node.item_syntax() {
                if matches!(item.visibility().kind(), VisibilityKind::RestrictedIn(_)) {
                    adapter.push(
                        module,
                        diagnostics,
                        source_map.report(
                            RuleId::NoPubInVisibility,
                            t!("rule.no_pub_in_visibility")?,
                            item.visibility().start()..item.visibility().end(),
                        ),
                    );
                }
                if matches!(item.kind(), ItemSyntaxKind::Module { .. })
                    && !is_private(item.visibility().kind())
                {
                    Self::generated_child_module_visibility(
                        &mut GeneratedVisibilityContext {
                            snapshot,
                            expansion,
                            module,
                            diagnostics,
                            adapter,
                            source_map: &source_map,
                        },
                        node,
                    )?;
                }
                match item.kind() {
                    ItemSyntaxKind::Constant(_) if !is_private(item.visibility().kind()) => {
                        adapter.push(
                            module,
                            diagnostics,
                            source_map.report(
                                RuleId::PrivateConstants,
                                t!(name: "rule.private_constant")?,
                                node.start()..node.end(),
                            ),
                        );
                    }
                    ItemSyntaxKind::Static(_) if !is_private(item.visibility().kind()) => {
                        adapter.push(
                            module,
                            diagnostics,
                            source_map.report(
                                RuleId::PrivateStatics,
                                t!(name: "rule.private_static")?,
                                node.start()..node.end(),
                            ),
                        );
                    }
                    ItemSyntaxKind::Function { .. }
                        if GeneratedItemRules::is_module_item(node, expansion.virtual_source())
                            && GeneratedItemRules::is_child_module_scope(
                                node,
                                expansion.virtual_source(),
                                module,
                            )
                            && !is_private(item.visibility().kind()) =>
                    {
                        adapter.push(
                            module,
                            diagnostics,
                            source_map.report(
                                RuleId::ChildPublicFreeFunctions,
                                t!(name: "rule.child_public_free_function")?,
                                node.start()..node.end(),
                            ),
                        );
                    }
                    _ => {}
                }
            }
            if let Some(item) = node.foreign_item_syntax() {
                if matches!(item.kind(), ForeignItemSyntaxKind::Static { .. })
                    && !is_private(item.visibility().kind())
                {
                    adapter.push(
                        module,
                        diagnostics,
                        source_map.report(
                            RuleId::PrivateStatics,
                            t!(name: "rule.private_static")?,
                            node.start()..node.end(),
                        ),
                    );
                }
                if matches!(item.visibility().kind(), VisibilityKind::RestrictedIn(_)) {
                    adapter.push(
                        module,
                        diagnostics,
                        source_map.report(
                            RuleId::NoPubInVisibility,
                            t!("rule.no_pub_in_visibility")?,
                            item.visibility().start()..item.visibility().end(),
                        ),
                    );
                }
            }
            if let Some(visibility) = node.field_visibility() {
                if matches!(visibility.kind(), VisibilityKind::RestrictedIn(_)) {
                    adapter.push(
                        module,
                        diagnostics,
                        source_map.report(
                            RuleId::NoPubInVisibility,
                            t!("rule.no_pub_in_visibility")?,
                            visibility.start()..visibility.end(),
                        ),
                    );
                }
            }
            for relaxation in configured.attribute_evaluation().lint_relaxations() {
                if relaxation.decision() == CfgDecision::False {
                    continue;
                }
                adapter.push(
                    module,
                    diagnostics,
                    source_map
                        .report(
                            RuleId::NoLintRelaxation,
                            t!("rule.no_lint_relaxation")?,
                            relaxation.start()..relaxation.end(),
                        )
                        .with_cfg_condition(merge_cfg_conditions(
                            configured.availability_condition(),
                            relaxation.condition(),
                        )),
                );
            }
            if configured.availability_decision() == CfgDecision::True
                && node
                    .item_syntax()
                    .is_some_and(|item| is_pub_crate(item.visibility().kind()))
            {
                Self::unnecessary_generated_pub_crate(
                    &mut GeneratedVisibilityContext {
                        snapshot,
                        expansion,
                        module,
                        diagnostics,
                        adapter,
                        source_map: &source_map,
                    },
                    node,
                )?;
            }
        }
        Ok(())
    }

    fn generated_child_module_visibility(
        context: &mut GeneratedVisibilityContext<'_, '_, '_>,
        node: &SyntaxNode,
    ) -> Result<(), RenderError> {
        let Some(item) = node.item_syntax() else {
            return Ok(());
        };
        let ItemSyntaxKind::Module { name, inline } = item.kind() else {
            return Ok(());
        };
        let visibility_allows_exception =
            matches!(item.visibility().kind(), VisibilityKind::Public)
                || is_pub_crate(item.visibility().kind());
        let contents_are_declarative = visibility_allows_exception
            && Self::generated_module_contents_are_declarative(context, node, name, *inline);
        if contents_are_declarative {
            return Ok(());
        }
        context.adapter.push(
            context.module,
            context.diagnostics,
            context.source_map.report(
                RuleId::ChildModuleVisibility,
                t!(name: "rule.child_module_visibility", args: { module: name })?,
                node.start()..node.end(),
            ),
        );
        Ok(())
    }

    fn generated_module_contents_are_declarative(
        context: &GeneratedVisibilityContext<'_, '_, '_>,
        node: &SyntaxNode,
        name: &str,
        inline: bool,
    ) -> bool {
        if inline {
            let Some(scope) = node
                .children()
                .iter()
                .filter_map(|id| context.expansion.virtual_source().node(*id))
                .find(|child| child.kind() == SyntaxNodeKind::Scope)
            else {
                return false;
            };
            return context
                .expansion
                .virtual_source()
                .projected_scope_children(scope.id())
                .into_iter()
                .all(|item| {
                    context
                        .expansion
                        .virtual_configured()
                        .node(item.id())
                        .is_some_and(|configured| {
                            configured.availability_decision() == CfgDecision::False
                                || configured.availability_decision() == CfgDecision::True
                                    && item.item_syntax().is_some_and(|syntax| {
                                        is_declarative_item(
                                            syntax.kind(),
                                            syntax.visibility().kind(),
                                        )
                                    })
                        })
                });
        }
        let mut namespace = context.expansion.module_namespace_for_node(node.id());
        namespace.push(name.to_owned());
        context
            .snapshot
            .modules()
            .iter()
            .find(|module| {
                module.context_index() == context.expansion.context_index()
                    && module.target_name() == context.expansion.target_name()
                    && module.namespace() == namespace
            })
            .and_then(|module| context.snapshot.facts().syntax_for_module(module))
            .is_some_and(|syntax| {
                syntax.has_declarative_coverage()
                    && syntax.root_scope().is_some_and(|scope| {
                        scope
                            .items()
                            .iter()
                            .filter(|item| item.is_enabled())
                            .all(ItemFact::is_declarative)
                    })
            })
    }

    fn unnecessary_generated_pub_crate(
        context: &mut GeneratedVisibilityContext<'_, '_, '_>,
        node: &SyntaxNode,
    ) -> Result<(), RenderError> {
        let expansion = context.expansion;
        let Some(name) = node
            .item_syntax()
            .and_then(|item| generated_item_name(item.kind()))
        else {
            let Some(item) = node.item_syntax() else {
                return Ok(());
            };
            if !matches!(item.kind(), ItemSyntaxKind::Use) {
                return Ok(());
            }
            for name in generated_use_aliases(expansion.virtual_source(), node) {
                if GeneratedItemRules::macro_may_reference(expansion, &name) {
                    continue;
                }
                Self::check_generated_pub_crate(
                    context,
                    node,
                    &name,
                    item.visibility().start()..item.visibility().end(),
                )?;
            }
            return Ok(());
        };
        let Some(item) = node.item_syntax() else {
            return Ok(());
        };
        if GeneratedItemRules::macro_may_reference(expansion, name) {
            return Ok(());
        }
        Self::check_generated_pub_crate(
            context,
            node,
            name,
            item.visibility().start()..item.visibility().end(),
        )?;
        Ok(())
    }

    fn check_generated_pub_crate(
        context: &mut GeneratedVisibilityContext<'_, '_, '_>,
        node: &SyntaxNode,
        name: &str,
        visibility_bounds: Range<usize>,
    ) -> Result<(), RenderError> {
        let snapshot = context.snapshot;
        let expansion = context.expansion;
        let module = context.module;
        let namespace = expansion.module_namespace_for_node(node.id());
        let resolution_module = module.with_resolution_namespace(&namespace);
        let anchor = expansion.callsite().start().byte_offset();
        let path = generated_item_resolution_path(expansion, node, name);
        let resolution = snapshot.symbols().resolve_path_at_in_namespace(
            &resolution_module,
            &path,
            Some(anchor..anchor),
            PathNamespace::Any,
        );
        let ResolutionTarget::Definition(definition) = resolution.target() else {
            return Ok(());
        };
        if Self::generated_definition_is_externally_used(
            snapshot,
            expansion,
            namespace,
            *definition,
        ) {
            return Ok(());
        }
        context.adapter.push(
            module,
            context.diagnostics,
            context.source_map.report(
                RuleId::UnnecessaryPubCrate,
                t!(name: "rule.unnecessary_pub_crate", args: { name })?,
                visibility_bounds,
            ),
        );
        Ok(())
    }

    fn generated_definition_is_externally_used(
        snapshot: &AnalysisSnapshot,
        declaration_expansion: &ExpansionRecord,
        declaration_namespace: Vec<String>,
        definition: DefinitionId,
    ) -> bool {
        snapshot.facts().references().iter().any(|reference| {
            let references_definition = reference
                .prefix_resolutions()
                .iter()
                .any(|resolution| {
                    matches!(resolution.target(), ResolutionTarget::Definition(target) if *target == definition)
                        || resolution.alias_definitions().contains(&definition)
                });
            if !references_definition {
                return false;
            }
            let requester = reference
                .expansion_id()
                .and_then(|expansion_id| {
                    snapshot
                        .expansions()
                        .iter()
                        .find(|expansion| expansion.id() == expansion_id)
                        .map(|expansion| expansion.module_namespace_for_range(reference.bounds()))
                })
                .or_else(|| {
                    snapshot
                        .modules()
                        .get(reference.module_id().index())
                        .map(|module| module.namespace().to_vec())
                })
                .unwrap_or_else(|| declaration_expansion.module_namespace().to_vec());
            !requester.starts_with(&declaration_namespace)
                || Self::reference_is_visible_api_signature(snapshot, reference)
        })
    }

    fn reference_is_visible_api_signature(
        snapshot: &AnalysisSnapshot,
        reference: &AnalysisReference,
    ) -> bool {
        let source = reference
            .expansion_id()
            .and_then(|expansion_id| {
                snapshot
                    .expansions()
                    .iter()
                    .find(|expansion| expansion.id() == expansion_id)
                    .map(|expansion| expansion.virtual_source())
            })
            .or_else(|| {
                snapshot
                    .modules()
                    .get(reference.module_id().index())
                    .map(ModuleNode::parse_output)
            });
        let Some(source) = source else {
            return false;
        };
        let Some(mut node) = source
            .syntax_nodes()
            .iter()
            .filter(|node| {
                node.start() <= reference.bounds().start && reference.bounds().end <= node.end()
            })
            .min_by_key(|node| node.end().saturating_sub(node.start()))
        else {
            return false;
        };
        loop {
            if node.kind() == SyntaxNodeKind::Block {
                return false;
            }
            if let Some(item) = node.item_syntax() {
                let api_item = matches!(
                    item.kind(),
                    ItemSyntaxKind::Function { .. }
                        | ItemSyntaxKind::Struct(_)
                        | ItemSyntaxKind::Enum(_)
                        | ItemSyntaxKind::Union(_)
                        | ItemSyntaxKind::TypeAlias(_)
                        | ItemSyntaxKind::Trait(_)
                );
                if api_item && !is_private(item.visibility().kind()) {
                    return true;
                }
            }
            let Some(parent_id) = node.parent() else {
                return false;
            };
            let Some(parent) = source.node(parent_id) else {
                return false;
            };
            node = parent;
        }
    }
}

fn generated_item_resolution_path(
    expansion: &ExpansionRecord,
    node: &SyntaxNode,
    name: &str,
) -> Vec<String> {
    let mut current = node.parent();
    while let Some(id) = current {
        let Some(parent) = expansion.virtual_source().node(id) else {
            break;
        };
        if let Some(implementation) = parent.impl_syntax() {
            if let Some(path) = implementation.self_type().and_then(|ty| match ty.kind() {
                TypeSyntaxKind::Path(path) => Some(path),
                _ => None,
            }) {
                let mut resolution_path = path
                    .segments()
                    .iter()
                    .map(|segment| segment.name().to_owned())
                    .collect::<Vec<_>>();
                resolution_path.push(name.to_owned());
                return resolution_path;
            }
        }
        if let Some(ItemSyntaxKind::Trait(Some(owner))) =
            parent.item_syntax().map(|item| item.kind())
        {
            return vec![owner.clone(), name.to_owned()];
        }
        current = parent.parent();
    }
    vec![name.to_owned()]
}

fn generated_item_name(kind: &ItemSyntaxKind) -> Option<&str> {
    match kind {
        ItemSyntaxKind::Module { name, .. }
        | ItemSyntaxKind::Struct(Some(name))
        | ItemSyntaxKind::Enum(Some(name))
        | ItemSyntaxKind::Union(Some(name))
        | ItemSyntaxKind::TypeAlias(Some(name))
        | ItemSyntaxKind::Trait(Some(name))
        | ItemSyntaxKind::Constant(Some(name))
        | ItemSyntaxKind::Static(Some(name))
        | ItemSyntaxKind::Function {
            name: Some(name), ..
        } => Some(name),
        ItemSyntaxKind::ExternCrate { name, alias } => alias.as_deref().or(name.as_deref()),
        ItemSyntaxKind::Use
        | ItemSyntaxKind::Struct(None)
        | ItemSyntaxKind::Enum(None)
        | ItemSyntaxKind::Union(None)
        | ItemSyntaxKind::TypeAlias(None)
        | ItemSyntaxKind::Trait(None)
        | ItemSyntaxKind::Constant(None)
        | ItemSyntaxKind::Static(None)
        | ItemSyntaxKind::Function { name: None, .. }
        | ItemSyntaxKind::ExternBlock { .. }
        | ItemSyntaxKind::Impl
        | ItemSyntaxKind::Macro(_)
        | ItemSyntaxKind::MacroCapture(_)
        | ItemSyntaxKind::MacroDefinition(_)
        | ItemSyntaxKind::Other => None,
    }
}

fn generated_use_aliases(output: &ParseOutput, item: &SyntaxNode) -> Vec<String> {
    let mut aliases = Vec::new();
    let mut pending = item.children().to_vec();
    while let Some(id) = pending.pop() {
        let Some(node) = output.node(id) else {
            continue;
        };
        pending.extend(node.children().iter().copied());
        let Some(tree) = node
            .use_tree()
            .filter(|tree| tree.is_import_leaf() && !tree.is_glob())
        else {
            continue;
        };
        let mut path = Vec::new();
        let mut current = node;
        while let Some(current_tree) = current.use_tree() {
            path.extend(current_tree.path().iter().rev().cloned());
            let Some(parent_id) = current.parent() else {
                break;
            };
            if parent_id == item.id() {
                break;
            }
            let Some(parent) = output.node(parent_id) else {
                break;
            };
            current = parent;
        }
        path.reverse();
        let name = tree
            .alias()
            .filter(|alias| *alias != "_")
            .map(str::to_owned)
            .or_else(|| {
                if path.last().is_some_and(|name| name == "self") {
                    path.pop();
                }
                path.into_iter().rev().find(|name| name != "::")
            });
        if let Some(name) = name {
            aliases.push(name);
        }
    }
    aliases
}

fn is_package_src_file(module: &ModuleNode) -> bool {
    let Some(package_root) = module.package_manifest_path().parent() else {
        return false;
    };
    let Ok(relative_path) = module.file_path().strip_prefix(package_root) else {
        return false;
    };
    matches!(
        relative_path.components().next(),
        Some(Component::Normal(component)) if component == OsStr::new("src")
    )
}

fn has_parent_component(path: &str) -> bool {
    path.split(['/', '\\']).any(|component| component == "..")
}

fn is_private(visibility: &VisibilityKind) -> bool {
    matches!(visibility, VisibilityKind::Private)
}

fn is_pub_crate(visibility: &VisibilityKind) -> bool {
    matches!(
        visibility,
        VisibilityKind::Restricted(scope) if scope.trim_matches(['(', ')', ' ']) == "crate"
    )
}

fn merge_cfg_conditions(parent: Option<&str>, local: Option<&str>) -> Option<String> {
    match (parent, local) {
        (None, None) => None,
        (Some(condition), None) | (None, Some(condition)) => Some(condition.to_owned()),
        (Some(parent), Some(local)) => Some(format!("all({parent}, {local})")),
    }
}

fn is_declarative_item(kind: &ItemSyntaxKind, visibility: &VisibilityKind) -> bool {
    match kind {
        ItemSyntaxKind::Module { .. }
        | ItemSyntaxKind::MacroDefinition(_)
        | ItemSyntaxKind::Struct(_)
        | ItemSyntaxKind::Enum(_)
        | ItemSyntaxKind::Union(_)
        | ItemSyntaxKind::TypeAlias(_)
        | ItemSyntaxKind::Trait(_)
        | ItemSyntaxKind::Constant(_)
        | ItemSyntaxKind::Static(_) => true,
        ItemSyntaxKind::Use => {
            matches!(visibility, VisibilityKind::Private | VisibilityKind::Public)
                || is_pub_crate(visibility)
        }
        _ => false,
    }
}

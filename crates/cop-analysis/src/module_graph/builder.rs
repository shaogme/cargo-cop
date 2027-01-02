mod dependencies;
mod macro_bindings;
mod module_loader;
mod prune;

pub(super) use super::scope::{ModuleScope, PreviousScope};

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use cop_cargo::{
    CompilationDependencyEdge, ResolvedPackageIdentity, SelectedPackage, TargetContext,
    WorkspaceCompilationPlan,
};
use cop_i18n::{t, RenderError};
use cop_model::{AnalysisIssueKind, Diagnostic, Severity, SourceSpan};
use cop_syntax::{ItemSyntaxKind, SyntaxNode, SyntaxNodeKind};

use self::{
    dependencies::DependencyCollector,
    macro_bindings::MacroBindingManager,
    module_loader::{LoadedGeneratedModule, ModuleSourceLoader},
    prune::{MacroModulePruneInput, MacroModulePruner},
};
use super::{
    expansion::{
        CallsiteKey, ExpansionBudget, ExpansionCollectionContext, ExpansionRecord, GeneratedModule,
        MacroExpansionCollector,
    },
    issue_reporter::GraphIssueReporter,
    lint_attributes::LintAttributeCollector,
    node::{ModuleNode, ModuleNodeData},
    scope::{IssueRequest, ModulePathRequest, ModuleVisit, ScopeSupport},
};
use crate::{
    cfg_eval::CfgDecision, macro_resolver::MacroResolver, ConfiguredAst, WorkspaceMacroCatalog,
};

const EXPANSION_SOURCE_MODULE_LIMIT: usize = 1_000;

pub(super) struct GraphBuildOutput {
    pub(super) nodes: Vec<ModuleNode>,
    pub(super) diagnostics: Vec<Diagnostic>,
    pub(super) expansions: Vec<ExpansionRecord>,
}

pub(super) struct GraphBuilder<'a> {
    package: &'a SelectedPackage,
    target: &'a TargetContext,
    workspace_macro_catalog: Option<&'a WorkspaceMacroCatalog>,
    context_index: usize,
    nodes: Vec<ModuleNode>,
    issues: GraphIssueReporter<'a>,
    macro_dependency_identities: BTreeMap<String, ResolvedPackageIdentity>,
    workspace_macro_dependencies: BTreeMap<String, Vec<CompilationDependencyEdge>>,
    source_loader: ModuleSourceLoader<'a>,
    configured: BTreeMap<usize, ConfiguredAst>,
    active_files: BTreeSet<PathBuf>,
    visited_declarations: BTreeSet<(usize, usize)>,
    source_instances: BTreeMap<(usize, usize), usize>,
    expansion_source_instances: BTreeMap<(String, usize), usize>,
    expanded_module_declarations: BTreeSet<(String, usize)>,
    seen_expansion_ids: BTreeSet<String>,
    expansion_records: BTreeMap<String, ExpansionRecord>,
    expansion_budget: ExpansionBudget,
    complete_expansion_calls: BTreeSet<CallsiteKey>,
    limited_expansion_calls: BTreeSet<CallsiteKey>,
}

impl<'a> GraphBuilder<'a> {
    pub(super) fn build_graph(
        package: &'a SelectedPackage,
        target: &'a TargetContext,
        context_index: usize,
        workspace_macro_catalog: Option<&'a WorkspaceMacroCatalog>,
        compilation_plan: Option<&'a WorkspaceCompilationPlan>,
    ) -> Result<GraphBuildOutput, RenderError> {
        let dependencies = DependencyCollector::collect(package, target, compilation_plan)?;
        let mut diagnostics = dependencies.diagnostics;
        if diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity() == Severity::Error)
        {
            return Ok(GraphBuildOutput {
                nodes: Vec::new(),
                diagnostics,
                expansions: Vec::new(),
            });
        }
        let graph = Self {
            package,
            target,
            workspace_macro_catalog,
            context_index,
            nodes: Vec::new(),
            issues: GraphIssueReporter::new(package, target),
            macro_dependency_identities: dependencies.identities,
            workspace_macro_dependencies: dependencies.candidates,
            source_loader: ModuleSourceLoader::new(target),
            configured: BTreeMap::new(),
            active_files: BTreeSet::new(),
            visited_declarations: BTreeSet::new(),
            source_instances: BTreeMap::new(),
            expansion_source_instances: BTreeMap::new(),
            expanded_module_declarations: BTreeSet::new(),
            seen_expansion_ids: BTreeSet::new(),
            expansion_records: BTreeMap::new(),
            expansion_budget: ExpansionBudget::default(),
            complete_expansion_calls: BTreeSet::new(),
            limited_expansion_calls: BTreeSet::new(),
        }
        .build()?;
        diagnostics.extend(graph.diagnostics);
        Ok(GraphBuildOutput {
            nodes: graph.nodes,
            diagnostics,
            expansions: graph.expansions,
        })
    }

    fn build(mut self) -> Result<GraphBuildOutput, RenderError> {
        let root = ScopeSupport::normalize_path(self.target.crate_root());
        let Some(source) = self
            .source_loader
            .load_source(root.clone(), &mut self.issues)?
        else {
            return Ok(GraphBuildOutput {
                nodes: self.nodes,
                diagnostics: self.issues.into_diagnostics(),
                expansions: Vec::new(),
            });
        };
        let root_scope_id = source
            .syntax_nodes()
            .iter()
            .find(|node| node.kind() == SyntaxNodeKind::Crate)
            .map(SyntaxNode::id)
            .expect("解析结果包含 crate 根节点");
        let root_scope = ModuleScope {
            file_path: root.clone(),
            module_dir: Some(root.parent().unwrap_or(Path::new(".")).to_path_buf()),
            namespace: Vec::new(),
            declared_at: None,
            cfg_condition: None,
            source_cfg_condition: None,
            is_root: true,
            is_inline: false,
            active: true,
            no_implicit_prelude: false,
            macro_use_context: false,
            inherited_macro_definitions: BTreeSet::new(),
            source_instance: 0,
            parent_source_instance: None,
            expansion_origin: None,
            scope_id: root_scope_id,
            source,
        };
        self.active_files.insert(root);
        self.walk_scope(root_scope)?;
        self.finalize_macro_profiles()?;
        let mut expansions = self.expansion_records.into_values().collect::<Vec<_>>();
        expansions.sort_by(|left, right| left.id().cmp(right.id()));
        Ok(GraphBuildOutput {
            nodes: self.nodes,
            diagnostics: self.issues.into_diagnostics(),
            expansions,
        })
    }

    fn walk_scope(&mut self, mut scope: ModuleScope) -> Result<(), RenderError> {
        let source = scope.source.clone();
        let configured_ast = self
            .configured
            .entry(scope.source_instance)
            .or_insert_with(|| {
                ConfiguredAst::project(
                    &source,
                    self.target,
                    scope.source_cfg_condition.as_deref(),
                    scope.macro_use_context,
                    scope.inherited_macro_definitions.clone(),
                )
            })
            .clone();
        let Some(scope_node) = source.node(scope.scope_id) else {
            return Ok(());
        };
        let scope_effects = configured_ast
            .node(scope_node.id())
            .map(|node| node.attribute_evaluation().clone())
            .unwrap_or_default();
        scope.no_implicit_prelude |= scope_effects.has_active_attribute("no_implicit_prelude");
        let no_std = scope.is_root && scope_effects.has_active_attribute("no_std");
        let scope_condition = configured_ast
            .node(scope_node.id())
            .and_then(|node| node.availability_condition())
            .map(str::to_owned);
        scope.active &= scope_effects.decision() != Some(CfgDecision::False);
        scope.active &= configured_ast
            .node(scope_node.id())
            .is_some_and(|node| node.availability_decision() != CfgDecision::False);
        scope.cfg_condition = scope_condition;
        for item in ScopeSupport::scope_children(&source, scope.scope_id) {
            let Some(item_data) = item.item_syntax() else {
                continue;
            };
            let configured_item = configured_ast.node(item.id());
            let effects = configured_item
                .map(|node| node.attribute_evaluation().clone())
                .unwrap_or_default();
            let effective_condition = configured_item
                .and_then(|node| node.availability_condition())
                .map(str::to_owned);
            let item_enabled = configured_item
                .is_some_and(|node| node.availability_decision() != CfgDecision::False);
            if !scope.active {
                if let ItemSyntaxKind::Module { name, inline } = item_data.kind() {
                    if *inline {
                        self.visit_module(ModuleVisit {
                            scope: &scope,
                            configured_ast: &configured_ast,
                            item,
                            name,
                            inline: *inline,
                            effects,
                            effective_condition,
                        })?;
                    }
                }
                continue;
            }
            if !item_enabled {
                if let ItemSyntaxKind::Module { name, inline } = item_data.kind() {
                    if *inline {
                        self.visit_module(ModuleVisit {
                            scope: &scope,
                            configured_ast: &configured_ast,
                            item,
                            name,
                            inline: *inline,
                            effects,
                            effective_condition,
                        })?;
                    }
                }
                continue;
            }
            if let ItemSyntaxKind::Module { name, inline } = item_data.kind() {
                self.visit_module(ModuleVisit {
                    scope: &scope,
                    configured_ast: &configured_ast,
                    item,
                    name,
                    inline: *inline,
                    effects,
                    effective_condition,
                })?;
            }
        }
        let mut lint_relaxations = LintAttributeCollector::collect(&configured_ast, &source);
        lint_relaxations
            .retain(|attribute| ScopeSupport::lint_attribute_belongs_to_scope(&scope, attribute));
        let node = ModuleNode::new(ModuleNodeData {
            context_index: self.context_index,
            cfg_test: self.target.cfg_test(),
            package_name: self.package.name().to_owned(),
            package_manifest_path: self.package.manifest_path().to_path_buf(),
            target_name: self.target.name().to_owned(),
            target_kind: self.target.kind().to_vec(),
            target_triple: self.target.target_triple().to_owned(),
            file_path: scope.file_path.clone(),
            display_path: ScopeSupport::relative_display(
                self.package.package_root(),
                &scope.file_path,
            ),
            parent_namespace: scope.namespace[..scope.namespace.len().saturating_sub(1)].to_vec(),
            namespace: scope.namespace,
            declared_at: scope.declared_at,
            cfg_condition: scope.cfg_condition,
            source_cfg_condition: scope.source_cfg_condition,
            no_std,
            no_implicit_prelude: scope.no_implicit_prelude,
            macro_use_context: scope.macro_use_context,
            inherited_macro_definitions: scope.inherited_macro_definitions,
            source_instance: scope.source_instance,
            parent_source_instance: scope.parent_source_instance,
            expansion_origin: scope.expansion_origin.clone(),
            macro_dependency_identities: self.macro_dependency_identities.clone(),
            workspace_macro_dependencies: self.workspace_macro_dependencies.clone(),
            module_dir: scope.module_dir,
            crate_root: scope.is_root,
            inline: scope.is_inline,
            order_only: !scope.active,
            scope_id: scope.scope_id,
            lint_relaxations,
            configured_ast,
            source: scope.source,
        });
        self.nodes.push(node);
        Ok(())
    }

    fn visit_module(&mut self, visit: ModuleVisit<'_>) -> Result<(), RenderError> {
        let ModuleVisit {
            scope,
            configured_ast,
            item,
            name,
            inline,
            effects,
            effective_condition,
        } = visit;
        if !self
            .visited_declarations
            .insert((scope.source_instance, item.start()))
        {
            return Ok(());
        }
        let macro_use_context = scope.macro_use_context
            || MacroResolver::has_macro_use_import_for_module(
                configured_ast.macro_resolver_index(),
                configured_ast,
                scope.scope_id,
                item.start(),
            );
        let mut inherited_macro_definitions = scope.inherited_macro_definitions.clone();
        inherited_macro_definitions.extend(MacroResolver::macro_definitions_before(
            configured_ast.macro_resolver_index(),
            configured_ast,
            scope.scope_id,
            item.start(),
        ));
        let mut namespace = scope.namespace.clone();
        namespace.push(name.to_owned());
        let declared_at = scope.source.source().span(item.start(), item.end()).ok();
        let cfg_condition = effective_condition;
        if inline {
            let Some(inline_scope) = item
                .children()
                .iter()
                .filter_map(|id| scope.source.node(*id))
                .find(|node| node.kind() == SyntaxNodeKind::Scope)
            else {
                return Ok(());
            };
            let module_dir = if effects.path_unknown() {
                None
            } else if let Some(path) = effects.path() {
                ScopeSupport::resolve_path_attribute(scope, path)
            } else {
                scope
                    .module_dir
                    .as_ref()
                    .map(|directory| ScopeSupport::normalize_path(&directory.join(name)))
            };
            let source_cfg_condition = scope.source_cfg_condition.clone();
            self.walk_scope(ModuleScope {
                file_path: scope.file_path.clone(),
                module_dir,
                namespace,
                declared_at,
                cfg_condition,
                source_cfg_condition,
                is_root: false,
                is_inline: true,
                active: scope.active && effects.decision() != Some(CfgDecision::False),
                no_implicit_prelude: scope.no_implicit_prelude
                    || effects.has_active_attribute("no_implicit_prelude"),
                macro_use_context,
                inherited_macro_definitions,
                source_instance: scope.source_instance,
                parent_source_instance: Some(scope.source_instance),
                expansion_origin: None,
                scope_id: inline_scope.id(),
                source: scope.source.clone(),
            })?;
            return Ok(());
        }
        let Some(resolved) = self.source_loader.resolve_module_path(
            scope,
            ModulePathRequest {
                name,
                effects: &effects,
                declaration_span: declared_at.clone(),
                cfg_condition: cfg_condition.clone(),
            },
            &mut self.issues,
        )?
        else {
            return Ok(());
        };
        if self.active_files.contains(&resolved.file_path) {
            self.issues.report(IssueRequest {
                kind: AnalysisIssueKind::ModuleCycle,
                severity: Severity::Error,
                message: t!(name: "analysis.module_cycle", args: { name: name })?,
                span: declared_at,
                namespace: Some(ScopeSupport::module_namespace(&namespace)),
                cfg_condition,
            });
            return Ok(());
        }
        self.active_files.insert(resolved.file_path.clone());
        let Some(source) = self
            .source_loader
            .load_source(resolved.file_path.clone(), &mut self.issues)?
        else {
            self.active_files.remove(&resolved.file_path);
            return Ok(());
        };
        let next_instance = self.source_instances.len() + 1;
        let source_instance = *self
            .source_instances
            .entry((scope.source_instance, item.start()))
            .or_insert(next_instance);
        let source_cfg_condition = cfg_condition.clone();
        self.walk_scope(ModuleScope {
            file_path: resolved.file_path.clone(),
            module_dir: Some(resolved.module_dir),
            namespace,
            declared_at,
            cfg_condition,
            source_cfg_condition,
            is_root: false,
            is_inline: false,
            active: true,
            no_implicit_prelude: scope.no_implicit_prelude
                || effects.has_active_attribute("no_implicit_prelude"),
            macro_use_context,
            inherited_macro_definitions,
            source_instance,
            parent_source_instance: Some(scope.source_instance),
            expansion_origin: None,
            scope_id: source
                .syntax_nodes()
                .iter()
                .find(|node| node.kind() == SyntaxNodeKind::Crate)
                .map(SyntaxNode::id)
                .expect("解析结果包含 crate 根节点"),
            source,
        })?;
        self.active_files.remove(&resolved.file_path);
        Ok(())
    }

    fn visit_generated_module(
        &mut self,
        generated: GeneratedModule,
        loaded: LoadedGeneratedModule,
    ) -> Result<bool, RenderError> {
        let declaration = (
            generated.origin.expansion_id().to_owned(),
            generated.origin.generated_item_ordinal(),
        );
        if !self
            .expanded_module_declarations
            .insert(declaration.clone())
        {
            return Ok(false);
        }
        let source_path = loaded.resolved.file_path.clone();
        self.active_files.insert(source_path.clone());
        let next_instance = self.source_instances.len() + self.expansion_source_instances.len() + 1;
        let source_instance = *self
            .expansion_source_instances
            .entry(declaration)
            .or_insert(next_instance);
        let previous_node_count = self.nodes.len();
        self.walk_scope(ModuleScope {
            file_path: source_path.clone(),
            module_dir: Some(loaded.resolved.module_dir),
            namespace: generated.namespace,
            declared_at: None,
            cfg_condition: generated.cfg_condition.clone(),
            source_cfg_condition: generated.cfg_condition,
            is_root: false,
            is_inline: false,
            active: true,
            no_implicit_prelude: generated.no_implicit_prelude,
            macro_use_context: generated.macro_use_context,
            inherited_macro_definitions: generated.inherited_macro_definitions,
            source_instance,
            parent_source_instance: Some(generated.parent_source_instance),
            expansion_origin: Some(generated.origin),
            scope_id: loaded
                .source
                .syntax_nodes()
                .iter()
                .find(|node| node.kind() == SyntaxNodeKind::Crate)
                .map(SyntaxNode::id)
                .expect("source parse has a crate node"),
            source: loaded.source,
        })?;
        self.active_files.remove(&source_path);
        Ok(self.nodes.len() > previous_node_count)
    }

    fn finalize_macro_profiles(&mut self) -> Result<(), RenderError> {
        let mut applied = BTreeMap::new();
        let mut previous_bindings = Vec::new();
        loop {
            let bindings = MacroBindingManager::resolve(
                &self.nodes,
                self.target,
                self.workspace_macro_catalog,
            );
            let bindings = MacroBindingManager::include_generated_definitions(
                bindings,
                &self.nodes,
                &self.expansion_records,
                self.target,
            );
            if bindings != applied {
                if previous_bindings.contains(&bindings) {
                    self.issues.report(IssueRequest {
                        kind: AnalysisIssueKind::ParserCoverage,
                        severity: Severity::Warning,
                        message: t!("analysis.macro_resolution_cycle")?,
                        span: None,
                        namespace: None,
                        cfg_condition: None,
                    });
                    break;
                }
                MacroBindingManager::apply(
                    &mut self.nodes,
                    &mut self.configured,
                    self.target,
                    &applied,
                    &bindings,
                )?;
                self.prune_macro_modules();
                self.discover_macro_modules()?;
                previous_bindings.push(applied);
                applied = bindings;
                continue;
            }
            if !self.discover_item_macro_expansions()? {
                break;
            }
            self.discover_macro_modules()?;
        }
        for node in &self.nodes {
            let scope = MacroBindingManager::scope(node);
            let output = node.parse_output();
            let configured_ast = node.configured_ast();
            self.issues
                .report_parse_issues(&scope.file_path, output, configured_ast)?;
            self.issues
                .report_configured_ast_issues(&scope, configured_ast)?;
            self.issues.report_item_macro_expansion_coverage(
                &scope,
                configured_ast,
                &self.complete_expansion_calls,
                &self.limited_expansion_calls,
            )?;
        }
        Ok(())
    }

    fn discover_item_macro_expansions(&mut self) -> Result<bool, RenderError> {
        let mut added_source_module = false;
        let mut added_expansion_record = false;
        let modules = self
            .nodes
            .iter()
            .filter(|module| !module.is_order_only())
            .cloned()
            .collect::<Vec<_>>();
        for module in &modules {
            let known_expansions = self.expansion_records.values().cloned().collect::<Vec<_>>();
            let batch = MacroExpansionCollector::collect(
                ExpansionCollectionContext {
                    module,
                    target: self.target,
                    all_modules: &modules,
                    all_expansions: &known_expansions,
                    workspace_macro_catalog: self.workspace_macro_catalog,
                },
                &mut self.expansion_budget,
                &mut self.seen_expansion_ids,
            )?;
            self.complete_expansion_calls
                .extend(batch.complete_calls.iter().cloned());
            self.limited_expansion_calls
                .extend(batch.limited_calls.iter().cloned());
            let mut generated_by_expansion = BTreeMap::<String, Vec<GeneratedModule>>::new();
            for generated in batch.modules {
                generated_by_expansion
                    .entry(generated.origin.expansion_id().to_owned())
                    .or_default()
                    .push(generated);
            }
            for record in batch.records {
                let expansion_id = record.id().to_owned();
                if self.expansion_records.contains_key(&expansion_id) {
                    continue;
                }
                let callsite = record.callsite().clone();
                let mut generated_modules = generated_by_expansion
                    .remove(&expansion_id)
                    .unwrap_or_default();
                generated_modules.sort_by(|left, right| {
                    left.origin
                        .generated_item_ordinal()
                        .cmp(&right.origin.generated_item_ordinal())
                        .then_with(|| left.name.cmp(&right.name))
                });
                let mut staged_issues = GraphIssueReporter::new(self.package, self.target);
                let mut prepared_modules = Vec::with_capacity(generated_modules.len());
                let mut module_resolution_failed = false;
                for generated in generated_modules {
                    let declaration = (
                        generated.origin.expansion_id().to_owned(),
                        generated.origin.generated_item_ordinal(),
                    );
                    if self.expanded_module_declarations.contains(&declaration) {
                        continue;
                    }
                    let loaded = self.source_loader.resolve_generated_module(
                        &generated,
                        &self.active_files,
                        &mut staged_issues,
                    )?;
                    module_resolution_failed |= loaded.is_none();
                    prepared_modules.push((generated, loaded));
                }
                if module_resolution_failed {
                    self.issues.append(staged_issues);
                    self.limit_expansion(&expansion_id, &callsite, record.item_count());
                    continue;
                }
                let loaded_module_count = prepared_modules
                    .iter()
                    .filter(|(_, loaded)| loaded.is_some())
                    .count();
                if self
                    .expansion_source_instances
                    .len()
                    .saturating_add(loaded_module_count)
                    > EXPANSION_SOURCE_MODULE_LIMIT
                {
                    self.limit_expansion(&expansion_id, &callsite, record.item_count());
                    continue;
                }
                self.issues.append(staged_issues);
                self.expansion_records.insert(expansion_id, record);
                added_expansion_record = true;
                for (generated, loaded) in prepared_modules {
                    if let Some(loaded) = loaded {
                        added_source_module |= self.visit_generated_module(generated, loaded)?;
                    } else {
                        self.expanded_module_declarations.insert((
                            generated.origin.expansion_id().to_owned(),
                            generated.origin.generated_item_ordinal(),
                        ));
                    }
                }
            }
        }
        Ok(added_source_module || added_expansion_record)
    }

    fn limit_expansion(&mut self, expansion_id: &str, callsite: &SourceSpan, item_count: usize) {
        let item_count = self
            .expansion_records
            .remove(expansion_id)
            .map_or(item_count, |record| record.item_count());
        self.expansion_budget.release_overlay_items(item_count);
        let callsite_key = CallsiteKey {
            file_path: callsite.start().path().to_path_buf(),
            start: callsite.start().byte_offset(),
            end: callsite.end().byte_offset(),
        };
        self.complete_expansion_calls.remove(&callsite_key);
        self.limited_expansion_calls.insert(callsite_key);
    }

    fn prune_macro_modules(&mut self) {
        MacroModulePruner::prune(MacroModulePruneInput {
            nodes: &mut self.nodes,
            expansion_records: &self.expansion_records,
            visited_declarations: &mut self.visited_declarations,
            configured: &mut self.configured,
        });
    }

    fn discover_macro_modules(&mut self) -> Result<(), RenderError> {
        for module in self
            .nodes
            .clone()
            .iter()
            .filter(|module| !module.is_order_only())
        {
            let scope = MacroBindingManager::scope(module);
            let configured_ast = module.configured_ast();
            for item in ScopeSupport::scope_children(&scope.source, scope.scope_id) {
                let Some(ItemSyntaxKind::Module { name, inline }) =
                    item.item_syntax().map(|data| data.kind())
                else {
                    continue;
                };
                if self
                    .visited_declarations
                    .contains(&(scope.source_instance, item.start()))
                {
                    continue;
                }
                let Some(configured) = configured_ast
                    .node(item.id())
                    .filter(|node| node.availability_decision() != CfgDecision::False)
                else {
                    continue;
                };
                self.active_files = self
                    .nodes
                    .iter()
                    .filter(|node| scope.namespace.starts_with(node.namespace()))
                    .map(|node| node.file_path().to_path_buf())
                    .collect();
                self.visit_module(ModuleVisit {
                    scope: &scope,
                    configured_ast,
                    item,
                    name,
                    inline: *inline,
                    effects: configured.attribute_evaluation().clone(),
                    effective_condition: configured.availability_condition().map(str::to_owned),
                })?;
                self.active_files.clear();
            }
        }
        Ok(())
    }
}

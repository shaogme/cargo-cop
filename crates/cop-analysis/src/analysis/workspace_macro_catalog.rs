use std::collections::{BTreeMap, BTreeSet};

use cop_cargo::{SelectedPackage, TargetContext, WorkspaceDependencyProvider};
use cop_model::ScanStatus;
use cop_syntax::{
    AstNodeId, CoverageStatus, ItemSyntaxKind, MacroDefinition, MacroMatcherBinding, ParseOutput,
    RustEdition, SyntaxNode, UseTreeSyntaxData, VisibilityKind,
};

use crate::{cfg_eval::CfgDecision, ModuleNode};

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct WorkspaceMacroContext {
    package_id: String,
    compilation_unit_id: String,
    target_triple: String,
    host_target: bool,
    cfg_test: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct WorkspaceMacroDefinition {
    binding: MacroMatcherBinding,
    stable_id: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct WorkspaceMacroReexport {
    namespace: Vec<String>,
    source_path: Vec<String>,
    alias: Option<String>,
    glob: bool,
    provider: Option<WorkspaceDependencyProvider>,
    provider_compilation_unit_id: Option<String>,
    target_condition: CfgDecision,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct WorkspaceMacroProvider {
    definitions: BTreeMap<String, WorkspaceMacroDefinition>,
    unknown_definitions: BTreeSet<String>,
    reexports: Vec<WorkspaceMacroReexport>,
    feature_context_uncertain: bool,
    coverage_complete: bool,
    complete: bool,
}

struct MacroExportInput<'a> {
    package: &'a SelectedPackage,
    target: &'a TargetContext,
    module: &'a ModuleNode,
    node: &'a SyntaxNode,
    definition: &'a MacroDefinition,
}

pub(crate) struct WorkspaceMacroLookupRequest<'a> {
    pub(crate) package_id: &'a str,
    pub(crate) requested_path: &'a [String],
    pub(crate) target_triple: &'a str,
    pub(crate) host_target: bool,
    pub(crate) compilation_unit_id: Option<&'a str>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct WorkspaceMacroVisit {
    package_id: String,
    host_target: bool,
    compilation_unit_id: Option<String>,
    requested_path: Vec<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WorkspaceMacroCatalog {
    providers: BTreeMap<WorkspaceMacroContext, WorkspaceMacroProvider>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum WorkspaceMacroLookup {
    Resolved {
        binding: MacroMatcherBinding,
        stable_id: String,
    },
    Absent,
    Ambiguous,
    Unknown,
}

impl WorkspaceMacroCatalog {
    pub(crate) fn from_analysis(
        package: &SelectedPackage,
        modules: &[ModuleNode],
        status: ScanStatus,
        compilation_unit_id: Option<&str>,
    ) -> Self {
        let mut providers = BTreeMap::new();
        for (context_index, target) in package.targets().iter().enumerate() {
            if compilation_unit_id.is_some_and(|unit_id| target.compilation_unit_id() != unit_id) {
                continue;
            }
            if compilation_unit_id.is_none() && !target.is_scan_required() {
                continue;
            }
            if target.cfg_test() || !target.kind().iter().any(|kind| kind == "lib") {
                continue;
            }
            let target_modules = modules
                .iter()
                .filter(|module| module.context_index() == context_index)
                .collect::<Vec<_>>();
            let root_is_present = target_modules.iter().any(|module| module.is_crate_root());
            let mut provider = WorkspaceMacroProvider {
                definitions: BTreeMap::new(),
                unknown_definitions: BTreeSet::new(),
                reexports: Vec::new(),
                feature_context_uncertain: !target.features().is_certain(),
                coverage_complete: status == ScanStatus::Complete && root_is_present,
                complete: status == ScanStatus::Complete && root_is_present,
            };
            for module in &target_modules {
                let module_is_complete = Self::module_coverage_complete(module);
                provider.coverage_complete &= module_is_complete;
                provider.complete &= module_is_complete;
                for node in module.parse_output().syntax_nodes() {
                    Self::collect_reexport(&target_modules, module, node, &mut provider);
                    if node.parent() != Some(module.scope_id()) {
                        continue;
                    }
                    let Some(ItemSyntaxKind::MacroDefinition(definition)) =
                        node.item_syntax().map(|item| item.kind())
                    else {
                        continue;
                    };
                    Self::collect_macro_export(
                        MacroExportInput {
                            package,
                            target,
                            module,
                            node,
                            definition,
                        },
                        &mut provider,
                    );
                }
            }
            providers.insert(
                WorkspaceMacroContext {
                    package_id: package.id().to_owned(),
                    compilation_unit_id: target.compilation_unit_id().to_owned(),
                    target_triple: target.target_triple().to_owned(),
                    host_target: target.uses_host_target(),
                    cfg_test: target.cfg_test(),
                },
                provider,
            );
        }
        Self { providers }
    }

    pub fn merge(&mut self, other: &Self) {
        for (context, provider) in &other.providers {
            match self.providers.get_mut(context) {
                Some(existing) => Self::merge_provider(existing, provider),
                None => {
                    self.providers.insert(context.clone(), provider.clone());
                }
            }
        }
    }

    pub(crate) fn lookup(&self, request: WorkspaceMacroLookupRequest<'_>) -> WorkspaceMacroLookup {
        self.lookup_inner(request, &mut BTreeSet::new())
    }

    fn lookup_inner(
        &self,
        request: WorkspaceMacroLookupRequest<'_>,
        visited: &mut BTreeSet<WorkspaceMacroVisit>,
    ) -> WorkspaceMacroLookup {
        if !visited.insert(WorkspaceMacroVisit {
            package_id: request.package_id.to_owned(),
            host_target: request.host_target,
            compilation_unit_id: request.compilation_unit_id.map(str::to_owned),
            requested_path: request.requested_path.to_vec(),
        }) {
            return WorkspaceMacroLookup::Unknown;
        }
        let providers = self
            .providers
            .iter()
            .filter(|(context, _)| {
                context.package_id == request.package_id
                    && context.target_triple == request.target_triple
                    && context.host_target == request.host_target
                    && !context.cfg_test
                    && request
                        .compilation_unit_id
                        .is_none_or(|unit_id| context.compilation_unit_id == unit_id)
            })
            .map(|(_, provider)| provider)
            .collect::<Vec<_>>();
        let [provider] = providers.as_slice() else {
            return WorkspaceMacroLookup::Unknown;
        };
        if provider.feature_context_uncertain || !provider.coverage_complete {
            return WorkspaceMacroLookup::Unknown;
        }
        let Some(name) = request.requested_path.last() else {
            return WorkspaceMacroLookup::Unknown;
        };
        if provider.unknown_definitions.contains(name) {
            return WorkspaceMacroLookup::Unknown;
        }
        let mut resolved = Vec::new();
        if request.requested_path.len() == 1 {
            if let Some(definition) = provider.definitions.get(name) {
                resolved.push((definition.binding.clone(), definition.stable_id.clone()));
            }
        }
        let mut unknown = false;
        let mut known_unavailable = false;
        for reexport in
            provider.reexports.iter().filter(|reexport| {
                reexport.target_condition != CfgDecision::False
                    && (reexport.glob
                        || reexport.alias.as_deref().unwrap_or_else(|| {
                            reexport.source_path.last().map_or("", String::as_str)
                        }) == name)
                    && request.requested_path.len() == reexport.namespace.len() + 1
                    && request.requested_path.starts_with(&reexport.namespace)
            })
        {
            if reexport.target_condition != CfgDecision::True {
                unknown = true;
                continue;
            }
            let mut source_path = reexport.source_path.clone();
            if reexport.glob {
                source_path.push(name.clone());
            }
            let candidate = match reexport.provider.as_ref() {
                None => {
                    let Some(source_path) =
                        Self::resolve_local_reexport_path(&reexport.namespace, &source_path)
                    else {
                        unknown = true;
                        continue;
                    };
                    let mut candidate_visited = visited.clone();
                    self.lookup_inner(
                        WorkspaceMacroLookupRequest {
                            package_id: request.package_id,
                            requested_path: &source_path,
                            target_triple: request.target_triple,
                            host_target: request.host_target,
                            compilation_unit_id: request.compilation_unit_id,
                        },
                        &mut candidate_visited,
                    )
                }
                Some(WorkspaceDependencyProvider::Selected { package_id }) => {
                    source_path.remove(0);
                    let mut candidate_visited = visited.clone();
                    self.lookup_inner(
                        WorkspaceMacroLookupRequest {
                            package_id,
                            requested_path: &source_path,
                            target_triple: request.target_triple,
                            host_target: request.host_target,
                            compilation_unit_id: reexport.provider_compilation_unit_id.as_deref(),
                        },
                        &mut candidate_visited,
                    )
                }
                Some(
                    WorkspaceDependencyProvider::Unselected { .. }
                    | WorkspaceDependencyProvider::NonWorkspace,
                ) => {
                    known_unavailable = true;
                    WorkspaceMacroLookup::Absent
                }
                Some(WorkspaceDependencyProvider::Unknown) => WorkspaceMacroLookup::Unknown,
            };
            match candidate {
                WorkspaceMacroLookup::Resolved { binding, stable_id } => {
                    resolved.push((binding, stable_id));
                }
                WorkspaceMacroLookup::Absent => {}
                WorkspaceMacroLookup::Ambiguous | WorkspaceMacroLookup::Unknown => unknown = true,
            }
        }
        if unknown {
            return WorkspaceMacroLookup::Unknown;
        }
        if let Some((binding, stable_id)) = resolved.first() {
            return if resolved
                .iter()
                .all(|(_, candidate_id)| candidate_id == stable_id)
            {
                WorkspaceMacroLookup::Resolved {
                    binding: binding.clone(),
                    stable_id: stable_id.clone(),
                }
            } else {
                WorkspaceMacroLookup::Ambiguous
            };
        }
        if known_unavailable {
            return WorkspaceMacroLookup::Absent;
        }
        if provider.coverage_complete && provider.complete {
            WorkspaceMacroLookup::Absent
        } else {
            WorkspaceMacroLookup::Unknown
        }
    }

    fn collect_macro_export(input: MacroExportInput<'_>, provider: &mut WorkspaceMacroProvider) {
        let MacroExportInput {
            package,
            target,
            module,
            node,
            definition,
        } = input;
        let Some(configured) = module.configured_ast().node(node.id()) else {
            return;
        };
        if !configured
            .attribute_evaluation()
            .has_active_attribute("macro_export")
        {
            return;
        }
        let decision = configured.availability_decision();
        if decision == CfgDecision::False {
            return;
        }
        if decision != CfgDecision::True {
            provider
                .unknown_definitions
                .insert(definition.name().to_owned());
            provider.complete = false;
            return;
        }
        let edition = RustEdition::parse(target.edition()).unwrap_or(RustEdition::E2015);
        let binding = MacroMatcherBinding::new(
            definition.state(),
            edition,
            definition.matcher_program().to_vec(),
        );
        let source_path = module
            .file_path()
            .strip_prefix(package.package_root())
            .unwrap_or(module.file_path());
        let stable_id = format!(
            "{}|{}|{}|{}|{}..{}",
            package.id(),
            target.compilation_unit_id(),
            source_path.display(),
            module.namespace().join("::"),
            definition.start(),
            definition.end()
        );
        let macro_name = definition.name().to_owned();
        match provider.definitions.get(&macro_name) {
            Some(existing) if existing.stable_id != stable_id => {
                provider.definitions.remove(&macro_name);
                provider.unknown_definitions.insert(macro_name);
            }
            Some(_) => {}
            None if !provider.unknown_definitions.contains(&macro_name) => {
                provider
                    .definitions
                    .insert(macro_name, WorkspaceMacroDefinition { binding, stable_id });
            }
            None => {}
        }
    }

    fn module_coverage_complete(module: &ModuleNode) -> bool {
        let output = module.parse_output();
        output.syntax_nodes().iter().all(|node| {
            if node.coverage() == CoverageStatus::Incomplete {
                return false;
            }
            if node.coverage() == CoverageStatus::Complete
                || node.children().iter().any(|child| {
                    output
                        .node(*child)
                        .is_some_and(|child| child.coverage() != CoverageStatus::Complete)
                })
            {
                return true;
            }
            Self::inside_macro_definition(output, node.id())
        })
    }

    fn inside_macro_definition(output: &ParseOutput, node_id: AstNodeId) -> bool {
        let mut current = Some(node_id);
        while let Some(id) = current {
            let Some(node) = output.node(id) else {
                return false;
            };
            if matches!(
                node.item_syntax().map(|item| item.kind()),
                Some(ItemSyntaxKind::MacroDefinition(_))
            ) {
                return true;
            }
            current = node.parent();
        }
        false
    }

    fn resolve_local_reexport_path(
        namespace: &[String],
        source_path: &[String],
    ) -> Option<Vec<String>> {
        let (mut resolved, remaining) = match source_path.first()?.as_str() {
            "crate" => (Vec::new(), &source_path[1..]),
            "self" => (namespace.to_vec(), &source_path[1..]),
            "super" => {
                let mut resolved = namespace.to_vec();
                let mut remaining = source_path;
                while remaining.first().is_some_and(|segment| segment == "super") {
                    resolved.pop()?;
                    remaining = &remaining[1..];
                }
                (resolved, remaining)
            }
            _ => (Vec::new(), source_path),
        };
        resolved.extend(remaining.iter().cloned());
        (!resolved.is_empty()).then_some(resolved)
    }

    fn collect_reexport(
        modules: &[&ModuleNode],
        module: &ModuleNode,
        node: &SyntaxNode,
        provider: &mut WorkspaceMacroProvider,
    ) {
        let Some(tree) = node.use_tree() else {
            return;
        };
        if node.children().iter().any(|id| {
            module
                .parse_output()
                .node(*id)
                .is_some_and(|child| child.use_tree().is_some())
        }) {
            return;
        }
        let Some(use_item) = Self::containing_use_item(module, node) else {
            return;
        };
        if !matches!(
            use_item.item_syntax().map(|item| item.visibility().kind()),
            Some(VisibilityKind::Public)
        ) {
            return;
        }
        match Self::module_path_visibility(modules, module) {
            CfgDecision::False => return,
            CfgDecision::Unknown => {
                Self::mark_unknown_reexport(tree, provider);
                return;
            }
            CfgDecision::True => {}
        }
        let Some(configured) = module.configured_ast().node(node.id()) else {
            Self::mark_unknown_reexport(tree, provider);
            return;
        };
        let target_condition = configured.availability_decision();
        if target_condition == CfgDecision::False {
            return;
        }
        let mut source_path = Self::use_path(module, node);
        if source_path.is_empty() {
            Self::mark_unknown_reexport(tree, provider);
            return;
        }
        source_path.retain(|segment| segment != "::");
        let mut provider_compilation_unit_id = None;
        let mut provider_context_unknown = false;
        let provider_identity = match source_path.first().map(String::as_str) {
            Some("crate" | "self" | "super") => None,
            Some(root) => match module.workspace_macro_dependencies_for_alias(root) {
                [dependency] => {
                    provider_compilation_unit_id = dependency.provider_compilation_unit_id.clone();
                    provider_context_unknown = dependency.has_compilation_plan
                        && matches!(
                            &dependency.provider,
                            WorkspaceDependencyProvider::Selected { .. }
                        )
                        && provider_compilation_unit_id.is_none();
                    Some(dependency.provider.clone())
                }
                _ => Some(WorkspaceDependencyProvider::Unknown),
            },
            None => Some(WorkspaceDependencyProvider::Unknown),
        };
        let export_name = if tree.is_glob() {
            None
        } else {
            tree.alias()
                .map(str::to_owned)
                .or_else(|| source_path.last().cloned())
        };
        if target_condition != CfgDecision::True
            || provider_context_unknown
            || provider_identity
                .as_ref()
                .is_some_and(|identity| matches!(identity, WorkspaceDependencyProvider::Unknown))
            || !tree.is_glob() && export_name.is_none()
        {
            Self::mark_unknown_reexport(tree, provider);
        }
        provider.reexports.push(WorkspaceMacroReexport {
            namespace: module.namespace().to_vec(),
            source_path,
            alias: export_name,
            glob: tree.is_glob(),
            provider: provider_identity,
            provider_compilation_unit_id,
            target_condition,
        });
    }

    fn mark_unknown_reexport(tree: &UseTreeSyntaxData, provider: &mut WorkspaceMacroProvider) {
        if let Some(alias) = tree.alias() {
            provider.unknown_definitions.insert(alias.to_owned());
        } else {
            provider.complete = false;
        }
    }

    fn containing_use_item<'a>(
        module: &'a ModuleNode,
        node: &'a SyntaxNode,
    ) -> Option<&'a SyntaxNode> {
        let output = module.parse_output();
        let mut current = Some(node.id());
        while let Some(id) = current {
            let candidate = output.node(id)?;
            if candidate
                .item_syntax()
                .is_some_and(|item| matches!(item.kind(), ItemSyntaxKind::Use))
                && candidate.parent() == Some(module.scope_id())
            {
                return Some(candidate);
            }
            current = candidate.parent();
        }
        None
    }

    fn module_path_visibility(modules: &[&ModuleNode], module: &ModuleNode) -> CfgDecision {
        if module.namespace().is_empty() {
            return CfgDecision::True;
        }
        for depth in 1..=module.namespace().len() {
            let namespace = &module.namespace()[..depth];
            let Some(child) = modules
                .iter()
                .copied()
                .find(|candidate| candidate.namespace() == namespace)
            else {
                return CfgDecision::Unknown;
            };
            let Some(declaration) = child.declared_at() else {
                return CfgDecision::Unknown;
            };
            let Some(parent) = modules.iter().copied().find(|candidate| {
                candidate.namespace() == child.parent_namespace()
                    && candidate.file_path() == declaration.path()
            }) else {
                return CfgDecision::Unknown;
            };
            let Some(item) = parent.parse_output().syntax_nodes().iter().find(|node| {
                (node.start()..node.end()) == declaration.byte_range()
                    && matches!(
                        node.item_syntax().map(|item| item.kind()),
                        Some(ItemSyntaxKind::Module { .. })
                    )
            }) else {
                return CfgDecision::Unknown;
            };
            let Some(configured) = parent.configured_ast().node(item.id()) else {
                return CfgDecision::Unknown;
            };
            if configured.availability_decision() != CfgDecision::True {
                return configured.availability_decision();
            }
            if !matches!(
                item.item_syntax().map(|item| item.visibility().kind()),
                Some(VisibilityKind::Public)
            ) {
                return CfgDecision::False;
            }
        }
        CfgDecision::True
    }

    fn use_path(module: &ModuleNode, node: &SyntaxNode) -> Vec<String> {
        let output = module.parse_output();
        let mut path_nodes = Vec::new();
        let mut current = Some(node.id());
        while let Some(id) = current {
            let Some(candidate) = output.node(id) else {
                break;
            };
            if let Some(tree) = candidate.use_tree() {
                path_nodes.push(tree.path().to_vec());
            }
            current = candidate.parent();
        }
        path_nodes.reverse();
        path_nodes.into_iter().flatten().collect()
    }

    fn merge_provider(target: &mut WorkspaceMacroProvider, source: &WorkspaceMacroProvider) {
        target.feature_context_uncertain |= source.feature_context_uncertain;
        target.coverage_complete &= source.coverage_complete;
        target.complete &= source.complete;
        target
            .unknown_definitions
            .extend(source.unknown_definitions.iter().cloned());
        target.reexports.extend(source.reexports.iter().cloned());
        for (name, definition) in &source.definitions {
            match target.definitions.get(name) {
                Some(existing) if existing.stable_id != definition.stable_id => {
                    target.definitions.remove(name);
                    target.unknown_definitions.insert(name.clone());
                }
                Some(_) => {}
                None if !target.unknown_definitions.contains(name) => {
                    target.definitions.insert(name.clone(), definition.clone());
                }
                None => {}
            }
        }
    }
}

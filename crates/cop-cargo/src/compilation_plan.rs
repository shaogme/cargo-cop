use std::collections::{BTreeMap, BTreeSet};

use cop_cfg::{CfgContext, CfgDecision, CfgEvaluator, CfgExpression};

use crate::{
    CargoResolverSource, CargoResolverVersion, DependencyKind, SelectedPackage, TargetContext,
    WorkspaceDependencyProvider,
};

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct CompilationUnitId(String);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompilationUnitRole {
    Target,
    BuildScript,
    ProcMacro,
    DevelopmentTarget,
    LibraryTestHarness,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompilationUnit {
    id: CompilationUnitId,
    package_id: String,
    target_name: String,
    target_kind: Vec<String>,
    target_triple: String,
    role: CompilationUnitRole,
    host_target: bool,
    cfg_test: bool,
    features: BTreeSet<String>,
    scan_required: bool,
    provider_required: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompilationDependencyEdge {
    declaration_id: String,
    dependency_key: String,
    rust_name: String,
    dependency_kind: DependencyKind,
    provider: WorkspaceDependencyProvider,
    from: CompilationUnitId,
    to: Option<CompilationUnitId>,
    target_condition: CfgDecision,
    dependency_kind_active: bool,
    optional_activated: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceCompilationPlan {
    resolver: CargoResolverVersion,
    resolver_source: CargoResolverSource,
    units: Vec<CompilationUnit>,
    dependency_edges: Vec<CompilationDependencyEdge>,
    topological_order: Option<Vec<CompilationUnitId>>,
}

impl CompilationUnitId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl CompilationUnit {
    pub fn id(&self) -> &CompilationUnitId {
        &self.id
    }

    pub fn package_id(&self) -> &str {
        &self.package_id
    }

    pub fn target_name(&self) -> &str {
        &self.target_name
    }

    pub fn target_kind(&self) -> &[String] {
        &self.target_kind
    }

    pub fn target_triple(&self) -> &str {
        &self.target_triple
    }

    pub fn role(&self) -> CompilationUnitRole {
        self.role
    }

    pub fn uses_host_target(&self) -> bool {
        self.host_target
    }

    pub fn cfg_test(&self) -> bool {
        self.cfg_test
    }

    pub fn features(&self) -> &BTreeSet<String> {
        &self.features
    }

    pub fn is_scan_required(&self) -> bool {
        self.scan_required
    }

    pub fn is_provider_required(&self) -> bool {
        self.provider_required
    }
}

impl CompilationDependencyEdge {
    pub fn declaration_id(&self) -> &str {
        &self.declaration_id
    }

    pub fn dependency_key(&self) -> &str {
        &self.dependency_key
    }

    pub fn rust_name(&self) -> &str {
        &self.rust_name
    }

    pub fn dependency_kind(&self) -> &DependencyKind {
        &self.dependency_kind
    }

    pub fn provider(&self) -> &WorkspaceDependencyProvider {
        &self.provider
    }

    pub fn from(&self) -> &CompilationUnitId {
        &self.from
    }

    pub fn to(&self) -> Option<&CompilationUnitId> {
        self.to.as_ref()
    }

    pub fn target_condition(&self) -> CfgDecision {
        self.target_condition
    }

    pub fn is_dependency_kind_active(&self) -> bool {
        self.dependency_kind_active
    }

    pub fn is_optional_activated(&self) -> bool {
        self.optional_activated
    }
}

impl WorkspaceCompilationPlan {
    pub(crate) fn build(
        packages: &[SelectedPackage],
        resolver: CargoResolverVersion,
        resolver_source: CargoResolverSource,
    ) -> Self {
        let mut units = packages
            .iter()
            .flat_map(|package| {
                package.targets().iter().map(|target| CompilationUnit {
                    id: CompilationUnitId(target.compilation_unit_id().to_owned()),
                    package_id: package.id().to_owned(),
                    target_name: target.name().to_owned(),
                    target_kind: target.kind().to_vec(),
                    target_triple: target.target_triple().to_owned(),
                    role: unit_role(target),
                    host_target: target_uses_host(target),
                    cfg_test: target.cfg_test(),
                    features: target.features().enabled().clone(),
                    scan_required: target.is_scan_required(),
                    provider_required: false,
                })
            })
            .collect::<Vec<_>>();
        units.sort_by(|left, right| left.id.cmp(&right.id));
        let unit_indices = units
            .iter()
            .enumerate()
            .map(|(index, unit)| (unit.id.clone(), index))
            .collect::<BTreeMap<_, _>>();
        let package_by_id = packages
            .iter()
            .map(|package| (package.id(), package))
            .collect::<BTreeMap<_, _>>();
        let mut dependency_edges = Vec::new();
        for package in packages {
            for target in package.targets() {
                let from = CompilationUnitId(target.compilation_unit_id().to_owned());
                let build_script = target.kind().iter().any(|kind| kind == "custom-build");
                for dependency in package.dependencies().dependencies() {
                    let dependency_kind_active = match dependency.kind() {
                        DependencyKind::Normal => !build_script,
                        DependencyKind::Build => build_script,
                        DependencyKind::Development => target.is_development_target(),
                        DependencyKind::Other(_) => false,
                    };
                    let optional_activated = !dependency.is_optional()
                        || target
                            .features()
                            .activated_dependencies()
                            .contains(dependency.dependency_key());
                    let target_condition = dependency
                        .target_condition()
                        .map_or(CfgDecision::True, |condition| {
                            dependency_condition(target, condition)
                        });
                    let provider_id = match dependency.workspace_provider() {
                        WorkspaceDependencyProvider::Selected { package_id }
                            if dependency_kind_active
                                && optional_activated
                                && target_condition == CfgDecision::True =>
                        {
                            Some(package_id.as_str())
                        }
                        _ => None,
                    };
                    let to = provider_id.and_then(|package_id| {
                        provider_library_unit(
                            package_by_id.get(package_id).copied(),
                            target.target_triple(),
                            target.uses_host_target(),
                            target.feature_context_ids(),
                        )
                    });
                    dependency_edges.push(CompilationDependencyEdge {
                        declaration_id: dependency.declaration_id().to_owned(),
                        dependency_key: dependency.dependency_key().to_owned(),
                        rust_name: dependency.rust_name().to_owned(),
                        dependency_kind: dependency.kind().clone(),
                        provider: dependency.workspace_provider().clone(),
                        from: from.clone(),
                        to,
                        target_condition,
                        dependency_kind_active,
                        optional_activated,
                    });
                }
                if target
                    .kind()
                    .iter()
                    .any(|kind| matches!(kind.as_str(), "bin" | "example" | "test" | "bench"))
                {
                    if let Some(library_name) = package.library_crate_name() {
                        let to = provider_library_unit(
                            Some(package),
                            target.target_triple(),
                            target.uses_host_target(),
                            target.feature_context_ids(),
                        );
                        dependency_edges.push(CompilationDependencyEdge {
                            declaration_id: format!("implicit-library:{}", package.id()),
                            dependency_key: library_name.to_owned(),
                            rust_name: library_name.to_owned(),
                            dependency_kind: DependencyKind::Normal,
                            provider: WorkspaceDependencyProvider::Selected {
                                package_id: package.id().to_owned(),
                            },
                            from,
                            to,
                            target_condition: CfgDecision::True,
                            dependency_kind_active: true,
                            optional_activated: true,
                        });
                    }
                }
            }
        }
        for edge in &dependency_edges {
            if !edge.dependency_kind_active || !edge.optional_activated {
                continue;
            }
            if edge.target_condition != CfgDecision::True {
                continue;
            }
            if let Some(to) = edge.to() {
                if let Some(index) = unit_indices.get(to) {
                    units[*index].provider_required = true;
                }
            }
        }
        let topological_order = topological_order(&units, &dependency_edges);
        Self {
            resolver,
            resolver_source,
            units,
            dependency_edges,
            topological_order,
        }
    }

    pub fn resolver_version(&self) -> CargoResolverVersion {
        self.resolver
    }

    pub fn resolver_source(&self) -> CargoResolverSource {
        self.resolver_source
    }

    pub fn units(&self) -> &[CompilationUnit] {
        &self.units
    }

    pub fn dependency_edges(&self) -> &[CompilationDependencyEdge] {
        &self.dependency_edges
    }

    pub fn topological_order(&self) -> Option<&[CompilationUnitId]> {
        self.topological_order.as_deref()
    }
}

fn unit_role(target: &TargetContext) -> CompilationUnitRole {
    if target.kind().iter().any(|kind| kind == "custom-build") {
        CompilationUnitRole::BuildScript
    } else if target.kind().iter().any(|kind| kind == "proc-macro") {
        CompilationUnitRole::ProcMacro
    } else if target.is_development_target() && target.kind().iter().any(|kind| kind == "lib") {
        CompilationUnitRole::LibraryTestHarness
    } else if target.is_development_target() {
        CompilationUnitRole::DevelopmentTarget
    } else {
        CompilationUnitRole::Target
    }
}

fn target_uses_host(target: &TargetContext) -> bool {
    target.uses_host_target()
}

fn provider_library_unit(
    package: Option<&SelectedPackage>,
    target_triple: &str,
    host_target: bool,
    feature_context_ids: &BTreeSet<String>,
) -> Option<CompilationUnitId> {
    let package = package?;
    let mut candidates = BTreeSet::new();
    for feature_context_id in feature_context_ids {
        let mut matching_targets = package.targets().iter().filter(|target| {
            target.kind().iter().any(|kind| kind == "lib")
                && target.target_triple() == target_triple
                && target.uses_host_target() == host_target
                && !target.cfg_test()
                && target.feature_context_ids().contains(feature_context_id)
        });
        let candidate = matching_targets.next()?;
        if matching_targets.next().is_some() {
            return None;
        }
        candidates.insert(CompilationUnitId(
            candidate.compilation_unit_id().to_owned(),
        ));
    }
    let candidate = candidates.pop_first()?;
    candidates.is_empty().then_some(candidate)
}

fn dependency_condition(target: &TargetContext, condition: &str) -> CfgDecision {
    let condition = condition.trim();
    if !condition.starts_with("cfg(") {
        return if condition == target.target_triple() {
            CfgDecision::True
        } else {
            CfgDecision::False
        };
    }
    let Ok(expression) = CfgExpression::parse(condition) else {
        return CfgDecision::Unknown;
    };
    let context = CfgContext::from_target_facts(target.cfg_facts(), None)
        .with_overrides(target.cfg_values())
        .with_test(Some(target.cfg_test()))
        .with_proc_macro(Some(target.kind().iter().any(|kind| kind == "proc-macro")));
    CfgEvaluator::new(&context).evaluate(&expression)
}

fn topological_order(
    units: &[CompilationUnit],
    dependency_edges: &[CompilationDependencyEdge],
) -> Option<Vec<CompilationUnitId>> {
    let mut prerequisites = units
        .iter()
        .map(|unit| (unit.id.clone(), BTreeSet::new()))
        .collect::<BTreeMap<_, _>>();
    let mut dependents = BTreeMap::<CompilationUnitId, BTreeSet<CompilationUnitId>>::new();
    for edge in dependency_edges {
        if !edge.dependency_kind_active
            || !edge.optional_activated
            || edge.target_condition != CfgDecision::True
        {
            continue;
        }
        let Some(provider) = edge.to.as_ref() else {
            continue;
        };
        prerequisites
            .entry(edge.from.clone())
            .or_default()
            .insert(provider.clone());
        dependents
            .entry(provider.clone())
            .or_default()
            .insert(edge.from.clone());
    }
    let mut ready = prerequisites
        .iter()
        .filter(|(_, dependencies)| dependencies.is_empty())
        .map(|(unit, _)| unit.clone())
        .collect::<BTreeSet<_>>();
    let mut ordered = Vec::with_capacity(units.len());
    while let Some(provider) = ready.pop_first() {
        ordered.push(provider.clone());
        for consumer in dependents.get(&provider).into_iter().flatten() {
            let Some(remaining) = prerequisites.get_mut(consumer) else {
                continue;
            };
            remaining.remove(&provider);
            if remaining.is_empty() {
                ready.insert(consumer.clone());
            }
        }
    }
    (ordered.len() == units.len()).then_some(ordered)
}

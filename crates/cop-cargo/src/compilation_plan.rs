use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::Arc,
};

use cop_cfg::CfgDecision;

use crate::{
    platform::{DependencyPlatforms, PlatformCondition},
    CargoDependency, CargoResolverSource, CargoResolverVersion, DependencyKind, SelectedPackage,
    TargetContext, WorkspaceDependencyProvider,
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
struct EdgeData {
    dependency: CargoDependency,
    from: CompilationUnitId,
    to: Option<CompilationUnitId>,
    condition: PlatformCondition,
    dependency_kind_active: bool,
    optional_activated: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompilationDependencyEdge(Arc<EdgeData>);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceCompilationPlan {
    resolver: CargoResolverVersion,
    resolver_source: CargoResolverSource,
    units: Vec<CompilationUnit>,
    dependency_edges: Vec<CompilationDependencyEdge>,
    edge_ranges: BTreeMap<String, Range<usize>>,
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
    pub fn dependency(&self) -> &CargoDependency {
        &self.0.dependency
    }

    pub fn declaration_id(&self) -> &str {
        self.dependency().declaration_id()
    }

    pub fn dependency_key(&self) -> &str {
        self.dependency().dependency_key()
    }

    pub fn rust_name(&self) -> &str {
        self.dependency().rust_name()
    }

    pub fn dependency_kind(&self) -> &DependencyKind {
        self.dependency().kind()
    }

    pub fn provider(&self) -> &WorkspaceDependencyProvider {
        self.dependency().workspace_provider()
    }

    pub fn from(&self) -> &CompilationUnitId {
        &self.0.from
    }

    pub fn to(&self) -> Option<&CompilationUnitId> {
        self.0.to.as_ref()
    }

    pub fn condition_text(&self) -> Option<&str> {
        self.0.condition.text.as_deref()
    }

    pub fn target_condition(&self) -> CfgDecision {
        self.0.condition.decision
    }

    pub fn is_dependency_kind_active(&self) -> bool {
        self.0.dependency_kind_active
    }

    pub fn is_optional_activated(&self) -> bool {
        self.0.optional_activated
    }

    pub fn availability(&self) -> CfgDecision {
        if self.is_dependency_kind_active() && self.is_optional_activated() {
            self.target_condition()
        } else {
            CfgDecision::False
        }
    }
}

impl WorkspaceCompilationPlan {
    pub(crate) fn build(
        packages: &[SelectedPackage],
        resolver: CargoResolverVersion,
        resolver_source: CargoResolverSource,
        platforms: &DependencyPlatforms,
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
        let mut edge_ranges = BTreeMap::new();
        for package in packages {
            for target in package.targets() {
                let from = CompilationUnitId(target.compilation_unit_id().to_owned());
                let build_script = target.kind().iter().any(|kind| kind == "custom-build");
                let platform = platforms.get(target.target_triple());
                let implicit = target
                    .kind()
                    .iter()
                    .any(|kind| matches!(kind.as_str(), "bin" | "example" | "test" | "bench"))
                    .then(|| package.library_crate_name())
                    .flatten()
                    .map(|name| {
                        CargoDependency::implicit_library_dependency(
                            package.id(),
                            package.name(),
                            name,
                        )
                    });
                let start = dependency_edges.len();
                for dependency in package
                    .dependencies()
                    .dependencies()
                    .iter()
                    .chain(implicit.iter())
                {
                    let dependency_kind_active = dependency
                        .kind()
                        .active_for(build_script, target.is_development_target());
                    let optional_activated = dependency.optional_activated(target.features());
                    let condition = platform.condition(dependency);
                    let to = match dependency.workspace_provider() {
                        WorkspaceDependencyProvider::Selected { package_id }
                            if dependency_kind_active
                                && optional_activated
                                && condition.decision == CfgDecision::True =>
                        {
                            provider_library_unit(
                                package_by_id.get(package_id.as_str()).copied(),
                                target.target_triple(),
                                target.uses_host_target(),
                                target.feature_context_ids(),
                            )
                        }
                        _ => None,
                    };
                    if let Some(index) = to.as_ref().and_then(|id| unit_indices.get(id)) {
                        units[*index].provider_required = true;
                    }
                    dependency_edges.push(CompilationDependencyEdge(Arc::new(EdgeData {
                        dependency: dependency.clone(),
                        from: from.clone(),
                        to,
                        condition,
                        dependency_kind_active,
                        optional_activated,
                    })));
                }
                edge_ranges.insert(from.0, start..dependency_edges.len());
            }
        }
        let topological_order = topological_order(&units, &dependency_edges);
        Self {
            resolver,
            resolver_source,
            units,
            dependency_edges,
            edge_ranges,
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

    pub fn edges_for(&self, target: &TargetContext) -> Option<&[CompilationDependencyEdge]> {
        let range = self.edge_ranges.get(target.compilation_unit_id())?;
        Some(&self.dependency_edges[range.clone()])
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
            let matches_platform = if target.kind().iter().any(|kind| kind == "proc-macro") {
                target.uses_host_target()
            } else {
                target.kind().iter().any(|kind| kind == "lib")
                    && target.target_triple() == target_triple
                    && target.uses_host_target() == host_target
            };
            matches_platform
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
        let Some(provider) = edge.to() else {
            continue;
        };
        prerequisites
            .entry(edge.from().clone())
            .or_default()
            .insert(provider.clone());
        dependents
            .entry(provider.clone())
            .or_default()
            .insert(edge.from().clone());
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

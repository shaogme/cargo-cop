use std::collections::{BTreeMap, BTreeSet};

use cop_cfg::CfgDecision;

use crate::{
    feature_resolver::FeatureResolver, platform::DependencyPlatform, CargoDependency, CargoFailure,
    CargoPackage, FeatureSelection, ResolvedFeatures, WorkspaceDependencyProvider,
};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct FeatureContextRoots {
    pub(super) root_packages: BTreeSet<usize>,
}

pub(super) struct FeatureContextKeyOptions {
    pub(super) target_triple: String,
    pub(super) host_target: bool,
    pub(super) cfg_test: bool,
    pub(super) development_target: bool,
    pub(super) build_script: bool,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct FeatureContextKey {
    target_triple: String,
    host_target: bool,
    cfg_test: bool,
    development_target: bool,
    build_script: bool,
}

impl FeatureContextKey {
    pub(super) fn new(options: FeatureContextKeyOptions) -> Self {
        Self {
            target_triple: options.target_triple,
            host_target: options.host_target,
            cfg_test: options.cfg_test,
            development_target: options.development_target,
            build_script: options.build_script,
        }
    }

    pub(super) fn target_triple(&self) -> &str {
        &self.target_triple
    }

    pub(super) fn host_target(&self) -> bool {
        self.host_target
    }

    pub(super) fn development_target(&self) -> bool {
        self.development_target
    }

    pub(super) fn build_script(&self) -> bool {
        self.build_script
    }

    pub(super) fn stable_id(&self) -> String {
        format!(
            "{}|host={}|test={}|dev={}|build={}",
            self.target_triple,
            self.host_target,
            self.cfg_test,
            self.development_target,
            self.build_script
        )
    }
}

pub(super) struct FeatureContext<'a> {
    pub(super) platform: &'a DependencyPlatform,
    pub(super) proc_macro_host: Option<&'a DependencyPlatform>,
    pub(super) development_target: bool,
    pub(super) build_script: bool,
    pub(super) root_packages: &'a BTreeSet<usize>,
}

pub(super) struct ResolvedFeatureContext {
    pub(super) packages: Vec<ResolvedFeatures>,
    pub(super) host_dependencies: BTreeMap<usize, ResolvedFeatures>,
}

struct FeatureEdge<'a> {
    declaration: &'a CargoDependency,
    condition: CfgDecision,
    child: usize,
}

struct FeatureNode<'a> {
    package: &'a CargoPackage,
    is_root: bool,
    active_declarations: BTreeSet<String>,
    edges: Vec<FeatureEdge<'a>>,
}

#[derive(Default)]
struct PackageFeatureState {
    reachable: bool,
    requested_features: BTreeSet<String>,
    default_features: bool,
    all_features: bool,
    resolved: ResolvedFeatures,
    uncertain: bool,
}

pub(super) struct FeatureContextResolver;

impl PackageFeatureState {
    fn new(
        node: &FeatureNode<'_>,
        selection: &FeatureSelection,
        unified_features: &BTreeSet<String>,
        uncertain: bool,
    ) -> Self {
        let package = node.package;
        let mut requested_features = unified_features.clone();
        if node.is_root {
            for requested in selection.requested() {
                let feature = if let Some((package_name, feature)) = requested.split_once('/') {
                    (package_name == package.name()).then_some(feature)
                } else if package.features().contains_key(requested) {
                    Some(requested.as_str())
                } else {
                    None
                };
                if let Some(feature) = feature {
                    requested_features.insert(feature.to_owned());
                }
            }
        }
        Self {
            reachable: node.is_root,
            requested_features,
            default_features: node.is_root && selection.default_features(),
            all_features: node.is_root && selection.all_features(),
            uncertain,
            ..Self::default()
        }
    }

    fn receive(
        &mut self,
        declaration: &CargoDependency,
        forwarded: Option<&BTreeSet<String>>,
    ) -> bool {
        let mut changed = !self.reachable;
        self.reachable = true;
        if declaration.uses_default_features() && !self.default_features {
            self.default_features = true;
            changed = true;
        }
        for feature in declaration
            .features()
            .iter()
            .chain(forwarded.into_iter().flatten())
        {
            if feature == "default" {
                if !self.default_features {
                    self.default_features = true;
                    changed = true;
                }
            } else if self.requested_features.insert(feature.clone()) {
                changed = true;
            }
        }
        changed
    }
}

impl FeatureContextResolver {
    pub(super) fn resolve_workspace_features(
        packages: &[CargoPackage],
        selection: &FeatureSelection,
        context: FeatureContext<'_>,
        unified_features: &[BTreeSet<String>],
        unified_uncertainty: &[bool],
    ) -> Result<ResolvedFeatureContext, CargoFailure> {
        let nodes = Self::nodes(packages, &context);
        let mut states = nodes
            .iter()
            .enumerate()
            .map(|(index, node)| {
                let package_index = index % packages.len();
                PackageFeatureState::new(
                    node,
                    selection,
                    &unified_features[package_index],
                    unified_uncertainty[package_index],
                )
            })
            .collect::<Vec<_>>();
        loop {
            let mut changed = false;
            for (node, state) in nodes.iter().zip(&mut states) {
                if !state.reachable {
                    continue;
                }
                let features = FeatureSelection::new(
                    state.requested_features.iter().cloned().collect(),
                    state.all_features,
                    state.default_features,
                );
                state.resolved =
                    FeatureResolver::resolve(node.package, &features, &node.active_declarations)?
                        .with_uncertainty(state.uncertain);
            }
            for (parent, node) in nodes.iter().enumerate() {
                if !states[parent].reachable {
                    continue;
                }
                for edge in &node.edges {
                    let dependency = edge.declaration;
                    let uncertain = states[parent].uncertain;
                    if !uncertain && !dependency.optional_activated(&states[parent].resolved) {
                        continue;
                    }
                    if uncertain || edge.condition == CfgDecision::Unknown {
                        let child = &mut states[edge.child];
                        if !child.uncertain || !child.reachable {
                            child.uncertain = true;
                            child.reachable = true;
                            changed = true;
                        }
                        continue;
                    }
                    let forwarded = states[parent]
                        .resolved
                        .feature_dependency_features()
                        .get(dependency.dependency_key())
                        .cloned();
                    changed |= states[edge.child].receive(dependency, forwarded.as_ref());
                }
            }
            if !changed {
                let host_dependencies = states
                    .split_off(packages.len())
                    .into_iter()
                    .enumerate()
                    .filter(|(_, state)| state.reachable)
                    .map(|(index, state)| (index, state.resolved))
                    .collect();
                return Ok(ResolvedFeatureContext {
                    packages: states.into_iter().map(|state| state.resolved).collect(),
                    host_dependencies,
                });
            }
        }
    }

    fn nodes<'a>(
        packages: &'a [CargoPackage],
        context: &FeatureContext<'_>,
    ) -> Vec<FeatureNode<'a>> {
        let indices = packages
            .iter()
            .enumerate()
            .map(|(index, package)| (package.id(), index))
            .collect::<BTreeMap<_, _>>();
        let mut nodes = Vec::new();
        // The first bank is the requesting context. A proc-macro selected
        // by a target edge and its transitive providers need a separate host
        // bank, even if host and target happen to have the same triple.
        for (bank, platform) in [Some(context.platform), context.proc_macro_host]
            .into_iter()
            .enumerate()
        {
            let Some(platform) = platform else {
                continue;
            };
            for (index, package) in packages.iter().enumerate() {
                let is_root = bank == 0 && context.root_packages.contains(&index);
                let mut node = FeatureNode {
                    package,
                    is_root,
                    active_declarations: BTreeSet::new(),
                    edges: Vec::new(),
                };
                for dependency in package.dependencies().dependencies() {
                    if !dependency.kind().active_for(
                        is_root && context.build_script,
                        is_root && context.development_target,
                    ) {
                        continue;
                    }
                    let condition = platform.condition(dependency).decision;
                    if condition == CfgDecision::False {
                        continue;
                    }
                    if condition == CfgDecision::True {
                        node.active_declarations
                            .insert(dependency.declaration_id().to_owned());
                    }
                    let WorkspaceDependencyProvider::Selected { package_id } =
                        dependency.workspace_provider()
                    else {
                        continue;
                    };
                    let mut child = indices[package_id.as_str()];
                    if bank == 1
                        || (context.proc_macro_host.is_some() && packages[child].has_proc_macro())
                    {
                        child += packages.len();
                    }
                    node.edges.push(FeatureEdge {
                        declaration: dependency,
                        condition,
                        child,
                    });
                }
                nodes.push(node);
            }
        }
        nodes
    }
}

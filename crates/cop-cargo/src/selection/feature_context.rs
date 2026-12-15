use std::collections::{BTreeMap, BTreeSet};

use cop_cfg::{CfgDecision, ScopedCfgValue, TargetCfgFacts};

use crate::{
    feature_resolver::FeatureResolver, CargoFailure, CargoPackage, DependencyKind,
    FeatureSelection, ResolvedFeatures,
};

use super::target_config::TargetConfiguration;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct FeatureContextRoots {
    pub(super) root_packages: BTreeSet<usize>,
    pub(super) target_names: BTreeMap<usize, BTreeSet<String>>,
}

pub(super) struct FeatureContextKeyOptions {
    pub(super) target_triple: String,
    pub(super) target_name: Option<String>,
    pub(super) host_target: bool,
    pub(super) cfg_test: bool,
    pub(super) development_target: bool,
    pub(super) build_script: bool,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct FeatureContextKey {
    target_triple: String,
    target_name: Option<String>,
    host_target: bool,
    cfg_test: bool,
    development_target: bool,
    build_script: bool,
}

impl FeatureContextKey {
    pub(super) fn new(options: FeatureContextKeyOptions) -> Self {
        Self {
            target_triple: options.target_triple,
            target_name: options.target_name,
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
            "{}|target={}|host={}|test={}|dev={}|build={}",
            self.target_triple,
            self.target_name.as_deref().unwrap_or("*"),
            self.host_target,
            self.cfg_test,
            self.development_target,
            self.build_script
        )
    }
}

pub(super) struct FeatureContext<'a> {
    pub(super) target_triple: &'a str,
    pub(super) cfg_values: &'a TargetCfgFacts,
    pub(super) cfg_overrides: &'a [ScopedCfgValue],
    pub(super) development_target: bool,
    pub(super) build_script: bool,
    pub(super) root_packages: &'a BTreeSet<usize>,
    pub(super) target_names: &'a BTreeMap<usize, BTreeSet<String>>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct PackageFeatureState {
    requested_features: BTreeSet<String>,
    default_features: bool,
    all_features: bool,
    resolved: ResolvedFeatures,
    uncertain: bool,
}

pub(super) struct FeatureContextResolver;

impl FeatureContextResolver {
    pub(super) fn resolve_workspace_features(
        packages: &[CargoPackage],
        selection: &FeatureSelection,
        context: FeatureContext<'_>,
        unified_features: &[BTreeSet<String>],
        unified_uncertainty: &[bool],
    ) -> Result<Vec<ResolvedFeatures>, CargoFailure> {
        let mut declaration_conditions = vec![BTreeMap::new(); packages.len()];
        let mut active_declarations = vec![BTreeSet::new(); packages.len()];
        for (package_index, package) in packages.iter().enumerate() {
            let is_root_package = context.root_packages.contains(&package_index);
            for dependency in package.dependencies().dependencies() {
                if !Self::dependency_kind_is_active(dependency.kind(), is_root_package, &context) {
                    continue;
                }
                let target_condition = Self::dependency_target_condition(
                    package,
                    package_index,
                    dependency.target_condition(),
                    &context,
                )?;
                declaration_conditions[package_index]
                    .insert(dependency.declaration_id().to_owned(), target_condition);
                if target_condition == CfgDecision::True {
                    active_declarations[package_index]
                        .insert(dependency.declaration_id().to_owned());
                }
            }
        }
        let mut states = packages
            .iter()
            .enumerate()
            .map(|(package_index, package)| {
                let is_root_package = context.root_packages.contains(&package_index);
                let mut requested_features = BTreeSet::new();
                if is_root_package {
                    for requested in selection.requested() {
                        let feature =
                            if let Some((package_name, feature)) = requested.split_once('/') {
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
                if let Some(features) = unified_features.get(package_index) {
                    requested_features.extend(
                        features
                            .iter()
                            .filter(|feature| package.features().contains_key(*feature))
                            .cloned(),
                    );
                }
                PackageFeatureState {
                    requested_features,
                    default_features: is_root_package && selection.default_features(),
                    all_features: is_root_package && selection.all_features(),
                    resolved: ResolvedFeatures::default(),
                    uncertain: unified_uncertainty
                        .get(package_index)
                        .copied()
                        .unwrap_or(false),
                }
            })
            .collect::<Vec<_>>();

        loop {
            let mut changed = false;
            for (package_index, (package, state)) in
                packages.iter().zip(states.iter_mut()).enumerate()
            {
                let features = FeatureSelection::new(
                    state.requested_features.iter().cloned().collect(),
                    state.all_features,
                    state.default_features,
                );
                let resolved = FeatureResolver::resolve(
                    package,
                    &features,
                    &active_declarations[package_index],
                )?
                .with_uncertainty(state.uncertain);
                if state.resolved != resolved {
                    state.resolved = resolved;
                    changed = true;
                }
            }

            for (parent_index, package) in packages.iter().enumerate() {
                for dependency in package.dependencies().dependencies() {
                    let is_root_package = context.root_packages.contains(&parent_index);
                    if !Self::dependency_kind_is_active(
                        dependency.kind(),
                        is_root_package,
                        &context,
                    ) {
                        continue;
                    }
                    let Some(package_path) = dependency.package_path() else {
                        continue;
                    };
                    let Some(package_path) = package_path.canonicalize().ok() else {
                        continue;
                    };
                    let Some(child_index) = packages.iter().position(|candidate| {
                        candidate.name() == dependency.package_name()
                            && candidate
                                .package_root()
                                .canonicalize()
                                .is_ok_and(|root| root == package_path)
                    }) else {
                        continue;
                    };
                    let parent_is_uncertain = states[parent_index].uncertain;
                    let dependency_is_activated = states[parent_index]
                        .resolved
                        .activated_dependencies()
                        .contains(dependency.dependency_key());
                    if !parent_is_uncertain && !dependency_is_activated {
                        continue;
                    }
                    let target_condition = declaration_conditions[parent_index]
                        .get(dependency.declaration_id())
                        .copied()
                        .unwrap_or(CfgDecision::False);
                    if target_condition == CfgDecision::False {
                        continue;
                    }
                    if target_condition == CfgDecision::Unknown || parent_is_uncertain {
                        let child_state = &mut states[child_index];
                        if !child_state.uncertain {
                            child_state.uncertain = true;
                            changed = true;
                        }
                    }
                    if target_condition != CfgDecision::True || parent_is_uncertain {
                        continue;
                    }
                    let requested = states[parent_index]
                        .resolved
                        .feature_dependency_features()
                        .get(dependency.dependency_key())
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .chain(dependency.features().iter().cloned())
                        .collect::<BTreeSet<_>>();
                    let child_state = &mut states[child_index];
                    if dependency.uses_default_features() && !child_state.default_features {
                        child_state.default_features = true;
                        changed = true;
                    }
                    for feature in requested {
                        if feature == "default" {
                            if !child_state.default_features {
                                child_state.default_features = true;
                                changed = true;
                            }
                        } else if child_state.requested_features.insert(feature) {
                            changed = true;
                        }
                    }
                }
            }
            if !changed {
                return Ok(states
                    .into_iter()
                    .map(|state| state.resolved.with_uncertainty(state.uncertain))
                    .collect());
            }
        }
    }

    fn dependency_kind_is_active(
        kind: &DependencyKind,
        is_root_package: bool,
        context: &FeatureContext<'_>,
    ) -> bool {
        match kind {
            DependencyKind::Normal => !(is_root_package && context.build_script),
            DependencyKind::Development => is_root_package && context.development_target,
            DependencyKind::Build => is_root_package && context.build_script,
            DependencyKind::Other(_) => false,
        }
    }

    fn dependency_target_condition(
        package: &CargoPackage,
        package_index: usize,
        condition: Option<&str>,
        context: &FeatureContext<'_>,
    ) -> Result<CfgDecision, CargoFailure> {
        let Some(condition) = condition else {
            return Ok(CfgDecision::True);
        };
        let target_names = context
            .target_names
            .get(&package_index)
            .map(|names| names.iter().cloned().collect::<Vec<_>>())
            .unwrap_or_else(|| {
                package
                    .targets()
                    .iter()
                    .filter(|target| target.kind().iter().any(|kind| kind == "lib"))
                    .map(|target| target.name().to_owned())
                    .collect()
            });
        let mut decision = CfgDecision::False;
        for target_name in target_names {
            let cfg_values = TargetConfiguration::cfg_values_for_package(
                context.cfg_values,
                context.cfg_overrides,
                package.name(),
                &target_name,
                context.target_triple,
            );
            let target_decision = TargetConfiguration::target_condition_decision(
                condition,
                context.target_triple,
                context.cfg_values,
                &cfg_values,
            )?;
            decision = decision.or(target_decision);
        }
        Ok(decision)
    }
}

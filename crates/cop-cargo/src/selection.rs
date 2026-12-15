mod cfg_probe;
mod feature_context;
mod target_config;

use cop_i18n::t;
use std::{
    collections::{btree_map::Entry, BTreeMap, BTreeSet},
    env,
    path::{Path, PathBuf},
};

use cop_cfg::{CfgContext, CfgValue, ScopedCfgValue, TargetCfgFacts};
use cop_model::ToolErrorKind;

use crate::{
    compilation_plan::{CompilationDependencyEdge, WorkspaceCompilationPlan},
    platform::DependencyPlatforms,
    CargoDiscovery, CargoError, CargoFailure, CargoPackage, CargoResolverSource,
    CargoResolverVersion, CargoTarget, DependencyIndex, FeatureSelection, ResolvedFeatures,
};

use self::feature_context::{
    FeatureContext, FeatureContextKey, FeatureContextKeyOptions, FeatureContextResolver,
    FeatureContextRoots,
};

use target_config::{RustcInfo, TargetConfiguration};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CargoSelection {
    workspace: bool,
    packages: Vec<String>,
    all_targets: bool,
    target_triples: Option<Vec<String>>,
    target_triples_error_kind: Option<ToolErrorKind>,
    features: Option<FeatureSelection>,
    current_directory: Option<PathBuf>,
    cfg_overrides: Vec<ScopedCfgValue>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TargetContext {
    compilation_unit_id: String,
    dependency_edges: Vec<CompilationDependencyEdge>,
    feature_context_ids: BTreeSet<String>,
    name: String,
    kind: Vec<String>,
    crate_types: Vec<String>,
    edition: String,
    rustc_version: [u32; 3],
    rustc_channel: String,
    crate_root: PathBuf,
    library_crate_name: Option<String>,
    target_triple: String,
    host_target: bool,
    features: ResolvedFeatures,
    cfg_values: Vec<CfgValue>,
    cfg_facts: TargetCfgFacts,
    cfg_test: bool,
    development_target: bool,
    scan_required: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectedPackage {
    id: String,
    name: String,
    manifest_path: PathBuf,
    package_root: PathBuf,
    library_crate_name: Option<String>,
    dependencies: DependencyIndex,
    targets: Vec<TargetContext>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CargoProject {
    workspace_root: PathBuf,
    resolver: CargoResolverVersion,
    resolver_source: CargoResolverSource,
    compilation_plan: WorkspaceCompilationPlan,
    packages: Vec<SelectedPackage>,
}

struct TargetContextOptions<'a> {
    package_id: &'a str,
    package_name: &'a str,
    resolver: CargoResolverVersion,
    rustc: &'a RustcInfo,
    target: &'a CargoTarget,
    library_crate_name: Option<&'a str>,
    target_triple: &'a str,
    feature_context_id: &'a str,
    host_target: bool,
    features: &'a ResolvedFeatures,
    cfg_values: &'a TargetCfgFacts,
    cfg_test: bool,
    development_target: bool,
    scan_required: bool,
    cfg_overrides: &'a [ScopedCfgValue],
}

pub struct TargetSelector;

impl CargoSelection {
    pub fn new(features: FeatureSelection) -> Self {
        Self {
            features: Some(features),
            ..Self::default()
        }
    }

    pub fn with_workspace(mut self, workspace: bool) -> Self {
        self.workspace = workspace;
        self
    }

    pub fn with_packages(mut self, packages: Vec<String>) -> Self {
        self.packages = packages;
        self
    }

    pub fn with_all_targets(mut self, all_targets: bool) -> Self {
        self.all_targets = all_targets;
        self
    }

    pub fn with_target_triples(mut self, target_triples: Option<Vec<String>>) -> Self {
        self.target_triples = target_triples;
        self
    }

    pub fn with_target_triples_error_kind(mut self, error_kind: ToolErrorKind) -> Self {
        self.target_triples_error_kind = Some(error_kind);
        self
    }

    pub fn with_current_directory(mut self, current_directory: PathBuf) -> Self {
        self.current_directory = Some(current_directory);
        self
    }

    pub fn with_cfg_overrides(mut self, cfg_overrides: Vec<ScopedCfgValue>) -> Self {
        self.cfg_overrides = cfg_overrides;
        self
    }
}

impl CargoProject {
    pub fn resolver_version(&self) -> CargoResolverVersion {
        self.resolver
    }

    pub fn resolver_source(&self) -> CargoResolverSource {
        self.resolver_source
    }

    pub fn compilation_plan(&self) -> &WorkspaceCompilationPlan {
        &self.compilation_plan
    }

    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    pub fn packages(&self) -> &[SelectedPackage] {
        &self.packages
    }
}

impl SelectedPackage {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn manifest_path(&self) -> &Path {
        &self.manifest_path
    }

    pub fn package_root(&self) -> &Path {
        &self.package_root
    }

    pub fn library_crate_name(&self) -> Option<&str> {
        self.library_crate_name.as_deref()
    }

    pub fn dependencies(&self) -> &DependencyIndex {
        &self.dependencies
    }

    pub fn targets(&self) -> &[TargetContext] {
        &self.targets
    }
}

impl TargetContext {
    pub fn compilation_unit_id(&self) -> &str {
        &self.compilation_unit_id
    }

    pub fn dependency_edges(&self) -> &[CompilationDependencyEdge] {
        &self.dependency_edges
    }

    pub(crate) fn feature_context_ids(&self) -> &BTreeSet<String> {
        &self.feature_context_ids
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn kind(&self) -> &[String] {
        &self.kind
    }

    pub fn crate_types(&self) -> &[String] {
        &self.crate_types
    }

    pub fn edition(&self) -> &str {
        &self.edition
    }

    pub fn rustc_version(&self) -> [u32; 3] {
        self.rustc_version
    }

    pub fn rustc_channel(&self) -> &str {
        &self.rustc_channel
    }

    pub fn crate_root(&self) -> &Path {
        &self.crate_root
    }

    pub fn library_crate_name(&self) -> Option<&str> {
        self.library_crate_name.as_deref()
    }

    pub fn target_triple(&self) -> &str {
        &self.target_triple
    }

    pub fn uses_host_target(&self) -> bool {
        self.host_target
    }

    pub fn features(&self) -> &ResolvedFeatures {
        &self.features
    }

    pub fn cfg_values(&self) -> &[CfgValue] {
        &self.cfg_values
    }

    pub fn cfg_facts(&self) -> &TargetCfgFacts {
        &self.cfg_facts
    }

    pub fn source_cfg_context(&self) -> CfgContext<'_> {
        CfgContext::from_target_facts(self.cfg_facts(), Some(self.features.enabled()))
            .with_overrides(self.cfg_values())
            .with_feature_certainty(self.features.is_certain())
            .with_test(Some(self.cfg_test))
            .with_proc_macro(Some(
                self.crate_types.iter().any(|kind| kind == "proc-macro"),
            ))
    }

    pub fn cfg_test(&self) -> bool {
        self.cfg_test
    }

    pub fn is_development_target(&self) -> bool {
        self.development_target
    }

    pub fn is_scan_required(&self) -> bool {
        self.scan_required
    }
}

impl TargetSelector {
    pub fn select(
        discovery: CargoDiscovery,
        selection: CargoSelection,
    ) -> Result<CargoProject, CargoFailure> {
        if selection.workspace && !selection.packages.is_empty() {
            return Err(CargoError::from_localized(
                ToolErrorKind::Arguments,
                t!("cargo.workspace_conflict")?,
            ));
        }
        validate_unique_packages(&selection.packages)?;
        let mut selected_packages = Self::select_packages(&discovery, &selection)?;
        let resolver = discovery.resolver_version();
        let selected_package_ids = selected_packages
            .iter()
            .map(|package| package.id().to_owned())
            .collect::<BTreeSet<_>>();
        let workspace_member_ids = discovery
            .workspace_members()
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        let workspace_packages = discovery
            .packages()
            .iter()
            .filter(|package| workspace_member_ids.contains(package.id()))
            .collect::<Vec<_>>();
        for package in &mut selected_packages {
            package.resolve_workspace_providers(&workspace_packages, &selected_package_ids);
        }
        let feature_selection = selection
            .features
            .unwrap_or_else(|| FeatureSelection::new(Vec::new(), false, true));
        validate_feature_requests(&selected_packages, &feature_selection)?;
        let current_directory = match selection.current_directory {
            Some(directory) => directory,
            None => env::current_dir()
                .map_err(|_| CargoFailure::from_message(ToolErrorKind::Io, t!("cli.io_error")))?,
        };
        let rustc = TargetConfiguration::rustc_info()?;
        let target_triples = TargetConfiguration::resolve_target_triples(
            selection.target_triples.as_deref(),
            &current_directory,
            &rustc.host,
        )?;
        let target_cfg_error_kind = selection
            .target_triples_error_kind
            .unwrap_or(ToolErrorKind::Configuration);
        let selected_targets = selected_packages
            .iter()
            .enumerate()
            .flat_map(|(package_index, package)| {
                package
                    .targets()
                    .iter()
                    .filter(|target| target_is_selected(target, selection.all_targets))
                    .map(move |target| (package_index, target))
            })
            .collect::<Vec<_>>();
        let host_triple = if selected_targets
            .iter()
            .any(|(_, target)| target_uses_host(target))
        {
            Some(rustc.host.clone())
        } else {
            None
        };
        let mut cfg_by_target = BTreeMap::<String, TargetCfgFacts>::new();
        for target_triple in &target_triples {
            cfg_by_target.insert(
                target_triple.clone(),
                TargetConfiguration::query_cfg(target_triple, target_cfg_error_kind, &rustc)?,
            );
        }
        if let Some(host_triple) = &host_triple {
            if !cfg_by_target.contains_key(host_triple) {
                cfg_by_target.insert(
                    host_triple.clone(),
                    TargetConfiguration::query_cfg(
                        host_triple,
                        ToolErrorKind::CargoMetadata,
                        &rustc,
                    )?,
                );
            }
        }
        let platforms = DependencyPlatforms::new(&selected_packages, &cfg_by_target)?;
        let proc_macro_host = selected_packages
            .iter()
            .any(CargoPackage::has_proc_macro)
            .then(|| platforms.get(&rustc.host));
        let mut context_roots = BTreeMap::<FeatureContextKey, FeatureContextRoots>::new();
        for (package_index, target) in &selected_targets {
            let effective_triples = if target_uses_host(target) {
                let host_triple = host_triple.as_deref().ok_or_else(|| {
                    CargoFailure::from_message(
                        ToolErrorKind::CargoMetadata,
                        t!(name: "cargo.target_cfg_missing", args: { target: "host" }),
                    )
                })?;
                vec![host_triple]
            } else {
                target_triples.iter().map(String::as_str).collect()
            };
            for effective_triple in effective_triples {
                for cfg_test in target_test_modes(target, selection.all_targets) {
                    let key = FeatureContextKey::new(FeatureContextKeyOptions {
                        target_triple: effective_triple.to_owned(),
                        host_target: target_uses_host(target),
                        cfg_test,
                        development_target: development_target(target, cfg_test),
                        build_script: target.kind().iter().any(|kind| kind == "custom-build"),
                    });
                    let roots = context_roots.entry(key).or_default();
                    roots.root_packages.insert(*package_index);
                }
            }
        }
        let feature_context_roots = context_roots.into_iter().collect::<Vec<_>>();
        let mut unified_features = vec![BTreeSet::new(); selected_packages.len()];
        let mut unified_uncertainty = vec![false; selected_packages.len()];
        let feature_contexts = loop {
            let mut resolved_contexts = BTreeMap::new();
            let mut merged_features = vec![BTreeSet::new(); selected_packages.len()];
            let mut merged_uncertainty = vec![false; selected_packages.len()];
            for (key, roots) in &feature_context_roots {
                let context = FeatureContext {
                    platform: platforms.get(key.target_triple()),
                    proc_macro_host: if key.host_target() {
                        None
                    } else {
                        proc_macro_host
                    },
                    development_target: key.development_target(),
                    build_script: key.build_script(),
                    root_packages: &roots.root_packages,
                };
                let resolved_features = FeatureContextResolver::resolve_workspace_features(
                    &selected_packages,
                    &feature_selection,
                    context,
                    &unified_features,
                    &unified_uncertainty,
                )?;
                for (package_index, resolved) in
                    resolved_features.packages.iter().enumerate().chain(
                        resolved_features
                            .host_dependencies
                            .iter()
                            .map(|(index, features)| (*index, features)),
                    )
                {
                    merged_features[package_index].extend(resolved.enabled().iter().cloned());
                    merged_uncertainty[package_index] |= !resolved.is_certain();
                }
                resolved_contexts.insert(key.clone(), resolved_features);
            }
            if resolver != CargoResolverVersion::V1
                || (merged_features == unified_features
                    && merged_uncertainty == unified_uncertainty)
            {
                break resolved_contexts;
            }
            unified_features = merged_features;
            unified_uncertainty = merged_uncertainty;
        };
        let mut packages = Vec::new();
        for (package_index, package) in selected_packages.into_iter().enumerate() {
            let mut targets = Vec::new();
            for target in package
                .targets()
                .iter()
                .filter(|target| target_is_selected(target, selection.all_targets))
            {
                let effective_triples = if target_uses_host(target) {
                    let host_triple = host_triple.as_deref().ok_or_else(|| {
                        CargoFailure::from_message(
                            ToolErrorKind::CargoMetadata,
                            t!(name: "cargo.target_cfg_missing", args: { target: "host" }),
                        )
                    })?;
                    vec![host_triple]
                } else {
                    target_triples.iter().map(String::as_str).collect()
                };
                let build_script = target.kind().iter().any(|kind| kind == "custom-build");
                for effective_triple in effective_triples {
                    let cfg_values = cfg_by_target.get(effective_triple).ok_or_else(|| {
                        CargoFailure::from_message(
                            ToolErrorKind::CargoMetadata,
                            t!(name: "cargo.target_cfg_missing", args: { target: effective_triple }),
                        )
                    })?;
                    for cfg_test in target_test_modes(target, selection.all_targets) {
                        let key = FeatureContextKey::new(FeatureContextKeyOptions {
                            target_triple: effective_triple.to_owned(),
                            host_target: target_uses_host(target),
                            cfg_test,
                            development_target: development_target(target, cfg_test),
                            build_script,
                        });
                        let feature_context_id = key.stable_id();
                        let features = feature_contexts
                            .get(&key)
                            .and_then(|features| features.packages.get(package_index))
                            .ok_or_else(|| {
                                CargoFailure::from_message(
                                    ToolErrorKind::CargoMetadata,
                                    t!(name: "cargo.feature_context_missing", args: { package: package.name() }),
                                )
                            })?;
                        if target_required_features_are_enabled(target, features) {
                            targets.push(make_target_context(TargetContextOptions {
                                package_id: package.id(),
                                package_name: package.name(),
                                resolver,
                                rustc: &rustc,
                                target,
                                library_crate_name: package.library_crate_name(),
                                target_triple: effective_triple,
                                feature_context_id: &feature_context_id,
                                host_target: target_uses_host(target),
                                features,
                                cfg_values,
                                cfg_test,
                                development_target: development_target(target, cfg_test),
                                scan_required: true,
                                cfg_overrides: &selection.cfg_overrides,
                            }));
                        }
                    }
                }
            }
            for (key, features_by_package) in &feature_contexts {
                let feature_context_id = key.stable_id();
                let regular = (
                    &features_by_package.packages[package_index],
                    key.target_triple(),
                );
                let host = features_by_package
                    .host_dependencies
                    .get(&package_index)
                    .map(|features| (features, rustc.host.as_str()));
                for (bank, (features, triple)) in
                    [Some(regular), host].into_iter().flatten().enumerate()
                {
                    let host_target = key.host_target() || bank == 1;
                    for target in package.targets().iter().filter(|target| {
                        target
                            .kind()
                            .iter()
                            .any(|kind| kind == "lib" || (host_target && kind == "proc-macro"))
                    }) {
                        if target_required_features_are_enabled(target, features) {
                            targets.push(make_target_context(TargetContextOptions {
                                package_id: package.id(),
                                package_name: package.name(),
                                resolver,
                                rustc: &rustc,
                                target,
                                library_crate_name: package.library_crate_name(),
                                target_triple: triple,
                                feature_context_id: &feature_context_id,
                                host_target,
                                features,
                                cfg_values: &cfg_by_target[triple],
                                cfg_test: false,
                                development_target: false,
                                scan_required: false,
                                cfg_overrides: &selection.cfg_overrides,
                            }));
                        }
                    }
                }
            }
            let targets = merge_target_contexts(targets);
            packages.push(SelectedPackage::from_package(package, targets));
        }
        let resolver_source = discovery.resolver_source();
        let compilation_plan =
            WorkspaceCompilationPlan::build(&packages, resolver, resolver_source, &platforms);
        for package in &mut packages {
            for target in &mut package.targets {
                target.dependency_edges = compilation_plan
                    .edges_for(target)
                    .expect("the plan includes every selected target")
                    .to_vec();
            }
        }
        Ok(CargoProject {
            workspace_root: discovery.workspace_root().to_path_buf(),
            resolver,
            resolver_source,
            compilation_plan,
            packages,
        })
    }

    fn select_packages(
        discovery: &CargoDiscovery,
        selection: &CargoSelection,
    ) -> Result<Vec<CargoPackage>, CargoFailure> {
        let members = discovery
            .workspace_members()
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        let candidates = discovery
            .packages()
            .iter()
            .filter(|package| members.contains(package.id()))
            .collect::<Vec<_>>();
        let selected = if !selection.packages.is_empty() {
            select_named_packages(&candidates, &selection.packages)?
        } else if selection.workspace || discovery.is_workspace_root_manifest() {
            candidates
        } else {
            candidates
                .into_iter()
                .filter(|package| package.manifest_path() == discovery.manifest_path())
                .collect()
        };
        if selected.is_empty() {
            return Err(CargoError::from_localized(
                ToolErrorKind::Arguments,
                t!("cargo.no_scan_packages")?,
            ));
        }
        Ok(selected.into_iter().cloned().collect())
    }
}

impl SelectedPackage {
    fn from_package(package: CargoPackage, mut targets: Vec<TargetContext>) -> Self {
        let package_root = package.package_root().to_path_buf();
        targets.sort_by(|left, right| left.compilation_unit_id().cmp(right.compilation_unit_id()));
        let mut unique_targets: Vec<TargetContext> = Vec::with_capacity(targets.len());
        for target in targets {
            if let Some(previous) = unique_targets.last_mut() {
                if previous.compilation_unit_id() == target.compilation_unit_id() {
                    previous.scan_required |= target.scan_required;
                    continue;
                }
            }
            unique_targets.push(target);
        }
        Self {
            id: package.id().to_owned(),
            name: package.name().to_owned(),
            manifest_path: package.manifest_path().to_path_buf(),
            package_root,
            library_crate_name: package.library_crate_name().map(str::to_owned),
            dependencies: package.dependencies().clone(),
            targets: unique_targets,
        }
    }
}

fn select_named_packages<'a>(
    candidates: &[&'a CargoPackage],
    names: &[String],
) -> Result<Vec<&'a CargoPackage>, CargoFailure> {
    let mut selected = Vec::new();
    for name in names {
        let matches = candidates
            .iter()
            .copied()
            .filter(|package| package.name() == name)
            .collect::<Vec<_>>();
        match matches.as_slice() {
            [package] => selected.push(*package),
            [] => {
                return Err(CargoError::from_localized(
                    ToolErrorKind::Arguments,
                    t!(name: "cargo.package_not_found", args: { name: name })?,
                ));
            }
            _ => {
                return Err(CargoError::from_localized(
                    ToolErrorKind::Arguments,
                    t!(name: "cargo.package_ambiguous", args: { name: name })?,
                ));
            }
        }
    }
    selected.sort_by(|left, right| {
        left.name()
            .cmp(right.name())
            .then(left.id().cmp(right.id()))
    });
    Ok(selected)
}

fn validate_unique_packages(packages: &[String]) -> Result<(), CargoFailure> {
    let mut seen = BTreeSet::new();
    if let Some(duplicate) = packages
        .iter()
        .find(|package| !seen.insert(package.as_str()))
    {
        return Err(CargoError::from_localized(
            ToolErrorKind::Arguments,
            t!(name: "cargo.package_duplicate", args: { name: duplicate })?,
        ));
    }
    Ok(())
}

fn validate_feature_requests(
    packages: &[CargoPackage],
    selection: &FeatureSelection,
) -> Result<(), CargoFailure> {
    for requested in selection.requested() {
        if let Some((package_name, feature)) = requested.split_once('/') {
            let package = packages
                .iter()
                .find(|package| package.name() == package_name)
                .ok_or_else(|| {
                    CargoFailure::from_message(
                        ToolErrorKind::Arguments,
                        t!(name: "cargo.feature_package_not_selected", args: { package: package_name }),
                    )
                })?;
            if !package.features().contains_key(feature) {
                return Err(CargoError::from_localized(
                    ToolErrorKind::Arguments,
                    t!(name: "cargo.feature_not_found", args: { package: package_name, feature: feature })?,
                ));
            }
        } else if !packages
            .iter()
            .any(|package| package.features().contains_key(requested))
        {
            return Err(CargoError::from_localized(
                ToolErrorKind::Arguments,
                t!(name: "cargo.feature_not_declared", args: { feature: requested })?,
            ));
        }
    }
    Ok(())
}

fn target_is_selected(target: &CargoTarget, all_targets: bool) -> bool {
    all_targets
        || target
            .kind()
            .iter()
            .any(|kind| matches!(kind.as_str(), "lib" | "bin" | "proc-macro"))
}

fn target_uses_host(target: &CargoTarget) -> bool {
    target
        .kind()
        .iter()
        .any(|kind| matches!(kind.as_str(), "proc-macro" | "custom-build"))
}

fn target_required_features_are_enabled(target: &CargoTarget, features: &ResolvedFeatures) -> bool {
    target
        .required_features()
        .iter()
        .all(|required| features.contains(required))
}

fn target_test_modes(target: &CargoTarget, all_targets: bool) -> Vec<bool> {
    let test_target = target
        .kind()
        .iter()
        .any(|kind| matches!(kind.as_str(), "test" | "bench"));
    if test_target {
        vec![true]
    } else if all_targets && target.is_test_harness() {
        vec![false, true]
    } else {
        vec![false]
    }
}

fn make_target_context(options: TargetContextOptions<'_>) -> TargetContext {
    let cfg_values = TargetConfiguration::cfg_values_for_package(
        options.cfg_values,
        options.cfg_overrides,
        options.package_name,
        options.target.name(),
        options.target_triple,
    );
    TargetContext {
        compilation_unit_id: format!(
            "{}|{}|{}|{}|{}|{}|resolver={:?}|host={}|cfg_test={}|dev={}|features={:?}|cfg={:?}|facts={}",
            options.package_id,
            options.target.name(),
            options.target.kind().join(","),
            options.target.edition(),
            options.target.crate_root().display(),
            options.target_triple,
            options.resolver,
            options.host_target,
            options.cfg_test,
            options.development_target,
            options.features,
            cfg_values,
            options.cfg_values.identity()
        ),
        dependency_edges: Vec::new(),
        feature_context_ids: BTreeSet::from([options.feature_context_id.to_owned()]),
        name: options.target.name().to_owned(),
        kind: options.target.kind().to_vec(),
        crate_types: options.target.crate_types().to_vec(),
        edition: options.target.edition().to_owned(),
        rustc_version: options.rustc.version,
        rustc_channel: options.rustc.channel.clone(),
        crate_root: options.target.crate_root().to_path_buf(),
        library_crate_name: options.library_crate_name.map(str::to_owned),
        target_triple: options.target_triple.to_owned(),
        host_target: options.host_target,
        features: options.features.clone(),
        cfg_values,
        cfg_facts: options.cfg_values.clone(),
        cfg_test: options.cfg_test,
        development_target: options.development_target,
        scan_required: options.scan_required,
    }
}

fn merge_target_contexts(targets: Vec<TargetContext>) -> Vec<TargetContext> {
    let mut contexts = BTreeMap::<String, TargetContext>::new();
    for target in targets {
        match contexts.entry(target.compilation_unit_id.clone()) {
            Entry::Occupied(mut entry) => {
                let existing = entry.get_mut();
                existing
                    .feature_context_ids
                    .extend(target.feature_context_ids);
                existing.scan_required |= target.scan_required;
            }
            Entry::Vacant(entry) => {
                entry.insert(target);
            }
        }
    }
    contexts.into_values().collect()
}

fn development_target(target: &CargoTarget, cfg_test: bool) -> bool {
    cfg_test
        || target
            .kind()
            .iter()
            .any(|kind| matches!(kind.as_str(), "test" | "bench" | "example"))
}

use std::{
    cmp::Ordering,
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use crate::{metadata::DependencyDto, CargoPackage, ResolvedFeatures};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DependencyKind {
    Normal,
    Build,
    Development,
    Other(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorkspaceDependencyProvider {
    Selected { package_id: String },
    Unselected { package_id: String },
    NonWorkspace,
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedPackageIdentity {
    id: String,
    name: String,
    version: String,
    source: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CargoDependency {
    declaration_id: String,
    dependency_key: String,
    renamed: bool,
    rust_name: String,
    package_name: String,
    source: Option<String>,
    resolved_package: Option<ResolvedPackageIdentity>,
    resolved_package_features: Option<Vec<String>>,
    package_path: Option<PathBuf>,
    workspace_provider: WorkspaceDependencyProvider,
    kind: DependencyKind,
    target_condition: Option<String>,
    optional: bool,
    uses_default_features: bool,
    features: Vec<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DependencyIndex {
    dependencies: Vec<CargoDependency>,
}

impl CargoDependency {
    pub fn implicit_library_dependency(
        package_id: &str,
        package_name: &str,
        crate_name: &str,
    ) -> Self {
        Self {
            declaration_id: format!("implicit-library:{package_id}"),
            dependency_key: crate_name.to_owned(),
            renamed: false,
            rust_name: crate_name.to_owned(),
            package_name: package_name.to_owned(),
            source: None,
            resolved_package: None,
            resolved_package_features: None,
            package_path: None,
            workspace_provider: WorkspaceDependencyProvider::Selected {
                package_id: package_id.to_owned(),
            },
            kind: DependencyKind::Normal,
            target_condition: None,
            optional: false,
            uses_default_features: true,
            features: Vec::new(),
        }
    }

    pub fn declaration_id(&self) -> &str {
        &self.declaration_id
    }

    pub fn dependency_key(&self) -> &str {
        &self.dependency_key
    }

    pub fn rust_name(&self) -> &str {
        &self.rust_name
    }

    pub fn package_name(&self) -> &str {
        &self.package_name
    }

    pub fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }

    pub fn resolved_package(&self) -> Option<&ResolvedPackageIdentity> {
        self.resolved_package.as_ref()
    }

    /// Workspace-wide upper bound on features from locked Cargo resolution.
    /// Membership alone is not evidence that a particular unit enables a feature.
    pub fn resolved_package_features(&self) -> Option<&[String]> {
        self.resolved_package_features.as_deref()
    }

    pub fn workspace_provider(&self) -> &WorkspaceDependencyProvider {
        &self.workspace_provider
    }

    pub fn package_path(&self) -> Option<&Path> {
        self.package_path.as_deref()
    }

    pub fn kind(&self) -> &DependencyKind {
        &self.kind
    }

    pub fn target_condition(&self) -> Option<&str> {
        self.target_condition.as_deref()
    }

    pub(crate) fn optional_activated(&self, features: &ResolvedFeatures) -> bool {
        !self.optional || features.requests_dependency(&self.dependency_key)
    }

    pub fn is_optional(&self) -> bool {
        self.optional
    }

    pub fn uses_default_features(&self) -> bool {
        self.uses_default_features
    }

    pub fn features(&self) -> &[String] {
        &self.features
    }
}

impl ResolvedPackageIdentity {
    pub(crate) fn new(id: String, name: String, version: String, source: Option<String>) -> Self {
        Self {
            id,
            name,
            version,
            source,
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }
}

impl DependencyKind {
    pub(crate) fn active_for(&self, build_script: bool, development: bool) -> bool {
        match self {
            Self::Normal => !build_script,
            Self::Development => !build_script && development,
            Self::Build => build_script,
            Self::Other(_) => false,
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Normal => "normal",
            Self::Build => "build",
            Self::Development => "dev",
            Self::Other(kind) => kind,
        }
    }
}

impl DependencyIndex {
    pub fn dependencies(&self) -> &[CargoDependency] {
        &self.dependencies
    }

    pub fn find_rust_name(&self, name: &str) -> &[CargoDependency] {
        let start = self
            .dependencies
            .partition_point(|dependency| dependency.rust_name.as_str() < name);
        let end = start
            + self.dependencies[start..]
                .partition_point(|dependency| dependency.rust_name.as_str() == name);
        &self.dependencies[start..end]
    }

    pub fn standard_crates() -> &'static [&'static str] {
        &["alloc", "core", "proc_macro", "std"]
    }

    pub(crate) fn from_metadata(dependencies: Vec<DependencyDto>) -> Self {
        let mut dependencies = dependencies
            .into_iter()
            .map(|dependency| {
                let dependency_key = dependency.rename().unwrap_or_else(|| dependency.name());
                let rust_name = dependency_key.replace('-', "_");
                let kind = match dependency.kind().unwrap_or("normal") {
                    "normal" => DependencyKind::Normal,
                    "build" => DependencyKind::Build,
                    "dev" => DependencyKind::Development,
                    other => DependencyKind::Other(other.to_owned()),
                };
                CargoDependency {
                    declaration_id: dependency_declaration_id(
                        dependency_key,
                        &kind,
                        dependency.target(),
                        dependency.name(),
                    ),
                    dependency_key: dependency_key.to_owned(),
                    renamed: dependency.rename().is_some(),
                    rust_name,
                    package_name: dependency.name().to_owned(),
                    source: dependency.source().map(str::to_owned),
                    resolved_package: None,
                    resolved_package_features: None,
                    package_path: dependency.path().map(PathBuf::from),
                    workspace_provider: WorkspaceDependencyProvider::Unknown,
                    kind,
                    target_condition: dependency.target().map(|target| target.to_owned()),
                    optional: dependency.optional(),
                    uses_default_features: dependency.uses_default_features(),
                    features: dependency.features().to_vec(),
                }
            })
            .collect::<Vec<_>>();
        dependencies.sort_by(compare_dependencies);
        Self { dependencies }
    }

    pub(crate) fn attach_resolved_package(
        &mut self,
        declaration: &DependencyDto,
        rust_name: &str,
        identity: ResolvedPackageIdentity,
        features: Option<Vec<String>>,
    ) {
        let dependency_key = declaration.rename().unwrap_or_else(|| declaration.name());
        let kind = match declaration.kind().unwrap_or("normal") {
            "normal" => DependencyKind::Normal,
            "build" => DependencyKind::Build,
            "dev" => DependencyKind::Development,
            other => DependencyKind::Other(other.to_owned()),
        };
        let declaration_id = dependency_declaration_id(
            dependency_key,
            &kind,
            declaration.target(),
            declaration.name(),
        );
        let matches = self
            .dependencies
            .iter_mut()
            .filter(|dependency| {
                dependency.declaration_id == declaration_id
                    && dependency.source() == declaration.source()
                    && dependency.package_path() == declaration.path()
            })
            .collect::<Vec<_>>();
        if matches.len() == 1 {
            if let Some(dependency) = matches.into_iter().next() {
                dependency.resolved_package = Some(identity);
                dependency.resolved_package_features = features;
                if dependency.rust_name != rust_name {
                    dependency.rust_name = rust_name.to_owned();
                    self.dependencies.sort_by(compare_dependencies);
                }
            }
        }
    }

    pub(crate) fn resolve_workspace_providers(
        &mut self,
        workspace_packages: &[&CargoPackage],
        selected_package_ids: &BTreeSet<String>,
    ) {
        for dependency in &mut self.dependencies {
            dependency.workspace_provider = if dependency.source.is_some() {
                WorkspaceDependencyProvider::NonWorkspace
            } else {
                let candidates = workspace_packages
                    .iter()
                    .copied()
                    .filter(|package| package.name() == dependency.package_name)
                    .filter(|package| {
                        dependency
                            .resolved_package()
                            .is_none_or(|identity| identity.id() == package.id())
                    })
                    .filter(|package| match dependency.package_path.as_deref() {
                        Some(path) => canonical_path(path)
                            .zip(canonical_path(package.package_root()))
                            .is_some_and(|(left, right)| left == right),
                        None => dependency.resolved_package().is_some(),
                    })
                    .collect::<Vec<_>>();
                if let [package] = candidates.as_slice() {
                    if !dependency.renamed {
                        if let Some(name) = package
                            .targets()
                            .iter()
                            .find(|target| {
                                target.kind().iter().any(|kind| {
                                    matches!(kind.as_str(), "lib" | "proc-macro" | "rlib" | "dylib")
                                })
                            })
                            .map(|target| target.name())
                        {
                            dependency.rust_name = name.to_owned();
                        }
                    }
                }
                match candidates.as_slice() {
                    [package] if selected_package_ids.contains(package.id()) => {
                        WorkspaceDependencyProvider::Selected {
                            package_id: package.id().to_owned(),
                        }
                    }
                    [package] => WorkspaceDependencyProvider::Unselected {
                        package_id: package.id().to_owned(),
                    },
                    [] if dependency.package_path.is_some() => {
                        WorkspaceDependencyProvider::NonWorkspace
                    }
                    [] => WorkspaceDependencyProvider::Unknown,
                    _ => WorkspaceDependencyProvider::Unknown,
                }
            };
        }
        self.dependencies.sort_by(compare_dependencies);
    }
}

fn canonical_path(path: &Path) -> Option<PathBuf> {
    path.canonicalize().ok()
}

fn dependency_declaration_id(
    dependency_key: &str,
    kind: &DependencyKind,
    target: Option<&str>,
    package_name: &str,
) -> String {
    format!(
        "{dependency_key}|{}|{}|{}",
        kind.as_str(),
        target.unwrap_or(""),
        package_name
    )
}

fn compare_dependencies(left: &CargoDependency, right: &CargoDependency) -> Ordering {
    left.rust_name
        .cmp(&right.rust_name)
        .then_with(|| left.declaration_id.cmp(&right.declaration_id))
        .then_with(|| {
            left.package_name
                .cmp(&right.package_name)
                .then_with(|| left.kind.as_str().cmp(right.kind.as_str()))
                .then_with(|| left.target_condition.cmp(&right.target_condition))
                .then_with(|| left.package_path.cmp(&right.package_path))
                .then_with(|| left.optional.cmp(&right.optional))
        })
}

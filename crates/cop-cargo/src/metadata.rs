use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    env,
    error::Error,
    fmt, fs,
    path::{Path, PathBuf},
    process::Command,
};

use cop_i18n::{t, RenderError};
use cop_model::ToolErrorKind;
use serde::Deserialize;
use serde_json::from_slice;
use toml::{from_str, Value as TomlValue};

use crate::{dependency_index::ResolvedPackageIdentity, DependencyIndex, FeatureSelection};

#[cfg(test)]
use serde_json::from_str as json_from_str;

#[cfg(test)]
use std::{
    process::id as process_id,
    sync::atomic::{AtomicUsize, Ordering},
};

#[cfg(test)]
static NEXT_METADATA_FIXTURE_ID: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CargoDiscoveryRequest {
    manifest_path: PathBuf,
    offline: bool,
    feature_selection: FeatureSelection,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CargoTarget {
    name: String,
    kind: Vec<String>,
    crate_types: Vec<String>,
    edition: String,
    crate_root: PathBuf,
    test: bool,
    required_features: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CargoPackage {
    id: String,
    name: String,
    version: String,
    manifest_path: PathBuf,
    library_crate_name: Option<String>,
    targets: Vec<CargoTarget>,
    dependencies: DependencyIndex,
    features: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum CargoResolverVersion {
    V1,
    V2,
    V3,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CargoResolverSource {
    WorkspaceManifest,
    RootPackageEdition,
    CargoDefault,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CargoDiscovery {
    manifest_path: PathBuf,
    workspace_root: PathBuf,
    resolver: CargoResolverVersion,
    resolver_source: CargoResolverSource,
    workspace_members: Vec<String>,
    packages: Vec<CargoPackage>,
    feature_selection: FeatureSelection,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CargoError {
    kind: ToolErrorKind,
    message: Cow<'static, str>,
    detail: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CargoFailure {
    Cargo(CargoError),
    Render(RenderError),
}

pub struct CargoProjectLoader;

#[derive(Clone, Deserialize)]
pub(crate) struct DependencyDto {
    name: String,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    rename: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    path: Option<PathBuf>,
    #[serde(default)]
    optional: bool,
    #[serde(default)]
    uses_default_features: bool,
    #[serde(default)]
    features: Vec<String>,
}

#[derive(Deserialize)]
struct TargetDto {
    name: String,
    kind: Vec<String>,
    crate_types: Vec<String>,
    edition: String,
    src_path: PathBuf,
    #[serde(default)]
    test: bool,
    #[serde(default, rename = "required-features")]
    required_features: Vec<String>,
}

#[derive(Deserialize)]
struct PackageDto {
    id: String,
    name: String,
    version: String,
    manifest_path: PathBuf,
    targets: Vec<TargetDto>,
    #[serde(default)]
    dependencies: Vec<DependencyDto>,
    #[serde(default)]
    features: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
struct MetadataDto {
    workspace_root: PathBuf,
    workspace_members: Vec<String>,
    packages: Vec<PackageDto>,
}

#[derive(Deserialize)]
struct ResolutionTargetDto {
    name: String,
    kind: Vec<String>,
}

#[derive(Deserialize)]
struct ResolutionPackageDto {
    id: String,
    name: String,
    version: String,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    manifest_path: Option<PathBuf>,
    #[serde(default)]
    targets: Vec<ResolutionTargetDto>,
    #[serde(default)]
    dependencies: Vec<DependencyDto>,
}

#[derive(Clone, Deserialize)]
struct ResolveDependencyKindDto {
    kind: Option<String>,
    target: Option<String>,
}

#[derive(Clone, Deserialize)]
struct ResolveDependencyDto {
    name: String,
    pkg: String,
    #[serde(default, rename = "dep_kinds")]
    kinds: Vec<ResolveDependencyKindDto>,
}

#[derive(Deserialize)]
struct ResolveNodeDto {
    id: String,
    features: Option<Vec<String>>,
    #[serde(default, rename = "deps")]
    dependencies: Vec<ResolveDependencyDto>,
}

#[derive(Deserialize)]
struct ResolveDto {
    #[serde(default)]
    nodes: Vec<ResolveNodeDto>,
}

#[derive(Deserialize)]
struct ResolutionMetadataDto {
    packages: Vec<ResolutionPackageDto>,
    resolve: Option<ResolveDto>,
}

struct ResolvedDependency {
    declaration: DependencyDto,
    rust_name: String,
    identity: ResolvedPackageIdentity,
    features: Option<Vec<String>>,
}

type ResolvedDependencies = BTreeMap<String, Vec<ResolvedDependency>>;

impl CargoDiscoveryRequest {
    pub fn new(manifest_path: PathBuf) -> Self {
        Self {
            manifest_path,
            offline: false,
            feature_selection: FeatureSelection::new(Vec::new(), false, true),
        }
    }

    pub fn with_offline(mut self, offline: bool) -> Self {
        self.offline = offline;
        self
    }

    pub fn with_feature_selection(mut self, feature_selection: FeatureSelection) -> Self {
        self.feature_selection = feature_selection;
        self
    }
}

impl CargoDiscovery {
    pub fn manifest_path(&self) -> &Path {
        &self.manifest_path
    }

    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    pub fn packages(&self) -> &[CargoPackage] {
        &self.packages
    }

    pub fn resolver_version(&self) -> CargoResolverVersion {
        self.resolver
    }

    pub fn resolver_source(&self) -> CargoResolverSource {
        self.resolver_source
    }

    pub fn has_feature_selection(&self, feature_selection: &FeatureSelection) -> bool {
        self.feature_selection == *feature_selection
    }

    pub fn is_workspace_root_manifest(&self) -> bool {
        self.manifest_path == self.workspace_root.join("Cargo.toml")
    }

    pub(crate) fn workspace_members(&self) -> &[String] {
        &self.workspace_members
    }
}

impl CargoPackage {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn manifest_path(&self) -> &Path {
        &self.manifest_path
    }

    pub(crate) fn has_proc_macro(&self) -> bool {
        self.targets
            .iter()
            .any(|target| target.kind.iter().any(|kind| kind == "proc-macro"))
    }

    pub(crate) fn library_crate_name(&self) -> Option<&str> {
        self.library_crate_name.as_deref()
    }

    pub fn package_root(&self) -> &Path {
        self.manifest_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
    }

    pub fn targets(&self) -> &[CargoTarget] {
        &self.targets
    }

    pub fn dependencies(&self) -> &DependencyIndex {
        &self.dependencies
    }

    pub fn features(&self) -> &BTreeMap<String, Vec<String>> {
        &self.features
    }

    pub(crate) fn resolve_workspace_providers(
        &mut self,
        workspace_packages: &[&CargoPackage],
        selected_package_ids: &BTreeSet<String>,
    ) {
        self.dependencies
            .resolve_workspace_providers(workspace_packages, selected_package_ids);
    }
}

impl CargoTarget {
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

    pub fn crate_root(&self) -> &Path {
        &self.crate_root
    }

    pub fn is_test_harness(&self) -> bool {
        self.test
    }

    pub fn required_features(&self) -> &[String] {
        &self.required_features
    }
}

impl CargoError {
    pub(crate) fn from_localized(kind: ToolErrorKind, message: Cow<'static, str>) -> CargoFailure {
        CargoFailure::Cargo(Self {
            kind,
            message,
            detail: None,
        })
    }

    pub(crate) fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn kind(&self) -> ToolErrorKind {
        self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn message_cow(&self) -> Cow<'static, str> {
        self.message.clone()
    }

    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }
}

impl fmt::Display for CargoError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)?;
        if let Some(detail) = &self.detail {
            write!(formatter, ": {detail}")?;
        }
        Ok(())
    }
}

impl Error for CargoError {}

impl fmt::Display for CargoFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cargo(error) => error.fmt(formatter),
            Self::Render(error) => error.fmt(formatter),
        }
    }
}

impl Error for CargoFailure {}

impl CargoFailure {
    pub(crate) fn from_message(
        kind: ToolErrorKind,
        message: Result<Cow<'static, str>, RenderError>,
    ) -> Self {
        match message {
            Ok(message) => CargoError::from_localized(kind, message),
            Err(error) => Self::Render(error),
        }
    }

    pub(crate) fn with_detail(self, detail: impl Into<String>) -> Self {
        match self {
            Self::Cargo(error) => Self::Cargo(error.with_detail(detail)),
            Self::Render(error) => Self::Render(error),
        }
    }
}

impl From<CargoError> for CargoFailure {
    fn from(error: CargoError) -> Self {
        Self::Cargo(error)
    }
}

impl From<RenderError> for CargoFailure {
    fn from(error: RenderError) -> Self {
        Self::Render(error)
    }
}

impl CargoProjectLoader {
    pub fn discover(request: CargoDiscoveryRequest) -> Result<CargoDiscovery, CargoFailure> {
        let offline = request.offline;
        let feature_selection = request.feature_selection;
        let current_directory = match env::current_dir() {
            Ok(directory) => directory,
            Err(error) => {
                return Err(
                    CargoError::from_localized(ToolErrorKind::Io, t!("cli.io_error")?)
                        .with_detail(error.to_string()),
                );
            }
        };
        let requested_path = if request.manifest_path.is_absolute() {
            request.manifest_path
        } else {
            current_directory.join(request.manifest_path)
        };
        let manifest_path = match requested_path.canonicalize() {
            Ok(path) => path,
            Err(error) => {
                let path = requested_path.display().to_string();
                return Err(CargoError::from_localized(
                    ToolErrorKind::Manifest,
                    t!(name: "cargo.manifest_unavailable", args: { path: path.as_str() })?,
                )
                .with_detail(error.to_string()));
            }
        };

        let output = Command::new("cargo")
            .arg("metadata")
            .arg("--format-version")
            .arg("1")
            .arg("--no-deps")
            .arg("--manifest-path")
            .arg(&manifest_path)
            .output()
            .map_err(|error| match t!("cargo.error") {
                Ok(message) => CargoError::from_localized(ToolErrorKind::CargoMetadata, message)
                    .with_detail(error.to_string()),
                Err(render_error) => CargoFailure::Render(render_error),
            })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            return Err(CargoError::from_localized(
                ToolErrorKind::CargoMetadata,
                t!("cargo.error")?,
            )
            .with_detail(stderr));
        }

        let metadata =
            from_slice::<MetadataDto>(&output.stdout).map_err(|error| match t!("cargo.error") {
                Ok(message) => CargoError::from_localized(ToolErrorKind::CargoMetadata, message)
                    .with_detail(error.to_string()),
                Err(render_error) => CargoFailure::Render(render_error),
            })?;
        let resolved_dependencies =
            Self::resolved_dependencies(&manifest_path, offline, &feature_selection);
        let mut packages = metadata
            .packages
            .into_iter()
            .map(CargoPackage::from)
            .collect::<Vec<_>>();
        for package in &mut packages {
            if let Some(resolved) = resolved_dependencies.get(&package.id) {
                for ResolvedDependency {
                    declaration,
                    rust_name,
                    identity,
                    features,
                } in resolved
                {
                    package.dependencies.attach_resolved_package(
                        declaration,
                        rust_name,
                        identity.clone(),
                        features.clone(),
                    );
                }
            }
        }
        packages.sort_by(|left, right| {
            left.name
                .cmp(&right.name)
                .then_with(|| left.version.cmp(&right.version))
                .then_with(|| left.id.cmp(&right.id))
        });
        let mut workspace_members = metadata.workspace_members;
        workspace_members.sort();
        let (resolver, resolver_source) = Self::workspace_resolver(&metadata.workspace_root)?;

        Ok(CargoDiscovery {
            manifest_path,
            workspace_root: metadata.workspace_root,
            resolver,
            resolver_source,
            workspace_members,
            packages,
            feature_selection,
        })
    }

    fn resolved_dependencies(
        manifest_path: &Path,
        offline: bool,
        feature_selection: &FeatureSelection,
    ) -> ResolvedDependencies {
        let mut command = Command::new("cargo");
        command
            .arg("metadata")
            .arg("--format-version")
            .arg("1")
            .arg("--locked")
            .arg("--manifest-path")
            .arg(manifest_path);
        command.args(Self::resolution_feature_arguments(feature_selection));
        if offline {
            command.arg("--offline");
        }
        let Ok(output) = command.output() else {
            return BTreeMap::new();
        };
        if !output.status.success() {
            return BTreeMap::new();
        }
        let Ok(metadata) = from_slice::<ResolutionMetadataDto>(&output.stdout) else {
            return BTreeMap::new();
        };
        Self::resolved_dependencies_from_metadata(metadata)
    }

    fn resolution_feature_arguments(feature_selection: &FeatureSelection) -> Vec<String> {
        let mut arguments = Vec::new();
        for feature in feature_selection.requested() {
            arguments.push("--features".to_owned());
            arguments.push(feature.clone());
        }
        if feature_selection.all_features() {
            arguments.push("--all-features".to_owned());
        }
        if !feature_selection.default_features() {
            arguments.push("--no-default-features".to_owned());
        }
        arguments
    }

    fn resolved_dependencies_from_metadata(
        metadata: ResolutionMetadataDto,
    ) -> ResolvedDependencies {
        let Some(resolve) = metadata.resolve.as_ref() else {
            return BTreeMap::new();
        };
        let mut packages_by_id = BTreeMap::new();
        for package in &metadata.packages {
            packages_by_id
                .entry(package.id.as_str())
                .and_modify(|value| *value = None)
                .or_insert(Some(package));
        }
        let mut features_by_package = BTreeMap::new();
        for node in &resolve.nodes {
            features_by_package
                .entry(node.id.as_str())
                .and_modify(|features| *features = None)
                .or_insert_with(|| node.features.clone());
        }
        let mut resolved = BTreeMap::new();
        for package in &metadata.packages {
            if !matches!(packages_by_id.get(package.id.as_str()), Some(Some(_))) {
                continue;
            }
            let node_candidates = resolve
                .nodes
                .iter()
                .filter(|node| node.id == package.id)
                .collect::<Vec<_>>();
            let [node] = node_candidates.as_slice() else {
                continue;
            };
            let mut dependencies = Vec::new();
            for declaration in &package.dependencies {
                let candidate_edges = node
                    .dependencies
                    .iter()
                    .filter_map(|edge| {
                        let provider = packages_by_id.get(edge.pkg.as_str()).copied().flatten()?;
                        Self::edge_matches(declaration, edge, provider).then_some((edge, provider))
                    })
                    .collect::<Vec<_>>();
                let [(edge, provider)] = candidate_edges.as_slice() else {
                    continue;
                };
                let declaration_matches = package
                    .dependencies
                    .iter()
                    .filter(|candidate| Self::same_resolve_declaration(candidate, declaration))
                    .count();
                if declaration_matches != 1 {
                    continue;
                }
                dependencies.push(ResolvedDependency {
                    declaration: declaration.clone(),
                    rust_name: edge.name.clone(),
                    identity: ResolvedPackageIdentity::new(
                        provider.id.clone(),
                        provider.name.clone(),
                        provider.version.clone(),
                        provider.source.clone(),
                    ),
                    features: features_by_package
                        .get(edge.pkg.as_str())
                        .cloned()
                        .flatten(),
                });
            }
            resolved.insert(package.id.clone(), dependencies);
        }
        resolved
    }

    fn edge_matches(
        declaration: &DependencyDto,
        edge: &ResolveDependencyDto,
        provider: &ResolutionPackageDto,
    ) -> bool {
        if provider.name != declaration.name()
            || !edge.kinds.iter().any(|kind| {
                kind.kind.as_deref().unwrap_or("normal") == declaration.kind().unwrap_or("normal")
                    && kind.target.as_deref() == declaration.target()
            })
        {
            return false;
        }
        if let Some(source) = declaration.source() {
            let Some(resolved) = provider.source.as_deref() else {
                return false;
            };
            if source != resolved
                && !(source.starts_with("git+")
                    && resolved
                        .split_once('#')
                        .is_some_and(|(url, _)| url == source))
            {
                return false;
            }
        }
        if let Some(path) = declaration.path() {
            let Some(root) = provider.manifest_path.as_deref().and_then(Path::parent) else {
                return false;
            };
            if provider.source.is_some()
                || !path
                    .canonicalize()
                    .ok()
                    .zip(root.canonicalize().ok())
                    .is_some_and(|(declared, resolved)| declared == resolved)
            {
                return false;
            }
        }
        // An explicit alias wins even when the package has a custom lib name.
        // A same-named package cannot stand in for a missing or different alias.
        if let Some(rename) = declaration.rename() {
            return edge.name == rename.replace('-', "_");
        }
        let mut libraries = provider.targets.iter().filter(|target| {
            target
                .kind
                .iter()
                .any(|kind| matches!(kind.as_str(), "lib" | "proc-macro" | "rlib" | "dylib"))
        });
        match (libraries.next(), libraries.next()) {
            (Some(library), None) => library.name == edge.name,
            (None, None) if provider.targets.is_empty() => {
                edge.name == declaration.name().replace('-', "_")
            }
            _ => false,
        }
    }

    fn same_resolve_declaration(left: &DependencyDto, right: &DependencyDto) -> bool {
        left.name() == right.name()
            && left.rename().unwrap_or_else(|| left.name())
                == right.rename().unwrap_or_else(|| right.name())
            && left.kind().unwrap_or("normal") == right.kind().unwrap_or("normal")
            && left.target() == right.target()
    }

    fn workspace_resolver(
        workspace_root: &Path,
    ) -> Result<(CargoResolverVersion, CargoResolverSource), CargoFailure> {
        let manifest_path = workspace_root.join("Cargo.toml");
        let contents = fs::read_to_string(&manifest_path).map_err(|error| {
            CargoFailure::from_message(ToolErrorKind::CargoMetadata, t!("cargo.error"))
                .with_detail(error.to_string())
        })?;
        let manifest = from_str::<TomlValue>(&contents).map_err(|error| {
            CargoFailure::from_message(ToolErrorKind::CargoMetadata, t!("cargo.error"))
                .with_detail(error.to_string())
        })?;
        if let Some(resolver) = manifest
            .get("workspace")
            .and_then(|workspace| workspace.get("resolver"))
        {
            let version = resolver.as_str().ok_or_else(|| {
                CargoFailure::from_message(ToolErrorKind::CargoMetadata, t!("cargo.error"))
                    .with_detail("workspace.resolver must be a string".to_owned())
            })?;
            return Self::resolver_version(version)
                .map(|version| (version, CargoResolverSource::WorkspaceManifest));
        }
        if manifest.get("package").is_some() {
            let edition = Self::root_package_edition(&manifest)?;
            let resolver = match edition.as_str() {
                "2015" | "2018" => CargoResolverVersion::V1,
                "2021" => CargoResolverVersion::V2,
                "2024" => CargoResolverVersion::V3,
                _ => {
                    return Err(CargoFailure::from_message(
                        ToolErrorKind::CargoMetadata,
                        t!("cargo.error"),
                    )
                    .with_detail(format!(
                        "unsupported workspace root package edition {edition}"
                    )));
                }
            };
            return Ok((resolver, CargoResolverSource::RootPackageEdition));
        }
        Ok((CargoResolverVersion::V1, CargoResolverSource::CargoDefault))
    }

    fn root_package_edition(manifest: &TomlValue) -> Result<String, CargoFailure> {
        let Some(edition) = manifest
            .get("package")
            .and_then(|package| package.get("edition"))
        else {
            return Ok("2015".to_owned());
        };
        if let Some(edition) = edition.as_str() {
            return Ok(edition.to_owned());
        }
        let inherited = edition.as_table().is_some_and(|source| {
            source.get("workspace").and_then(TomlValue::as_bool) == Some(true)
        });
        if inherited {
            return manifest
                .get("workspace")
                .and_then(|workspace| workspace.get("package"))
                .and_then(|package| package.get("edition"))
                .and_then(TomlValue::as_str)
                .map(str::to_owned)
                .ok_or_else(|| {
                    CargoFailure::from_message(ToolErrorKind::CargoMetadata, t!("cargo.error"))
                        .with_detail("workspace.package.edition is missing".to_owned())
                });
        }
        Err(
            CargoFailure::from_message(ToolErrorKind::CargoMetadata, t!("cargo.error"))
                .with_detail(
                    "package.edition must be a string or workspace inheritance".to_owned(),
                ),
        )
    }

    fn resolver_version(value: &str) -> Result<CargoResolverVersion, CargoFailure> {
        match value {
            "1" => Ok(CargoResolverVersion::V1),
            "2" => Ok(CargoResolverVersion::V2),
            "3" => Ok(CargoResolverVersion::V3),
            _ => Err(
                CargoFailure::from_message(ToolErrorKind::CargoMetadata, t!("cargo.error"))
                    .with_detail(format!("unsupported workspace resolver version {value}")),
            ),
        }
    }
}

impl From<PackageDto> for CargoPackage {
    fn from(package: PackageDto) -> Self {
        let mut targets = package
            .targets
            .into_iter()
            .map(CargoTarget::from)
            .collect::<Vec<_>>();
        targets.sort_by(|left, right| {
            left.name
                .cmp(&right.name)
                .then_with(|| left.kind.cmp(&right.kind))
                .then_with(|| left.crate_root.cmp(&right.crate_root))
        });
        let library_crate_name = targets
            .iter()
            .find(|target| target.kind().iter().any(|kind| kind == "lib"))
            .map(|target| target.name().to_owned());
        Self {
            id: package.id,
            name: package.name,
            version: package.version,
            manifest_path: package.manifest_path,
            library_crate_name,
            targets,
            dependencies: DependencyIndex::from_metadata(package.dependencies),
            features: package.features,
        }
    }
}

impl From<TargetDto> for CargoTarget {
    fn from(target: TargetDto) -> Self {
        Self {
            name: target.name,
            kind: target.kind,
            crate_types: target.crate_types,
            edition: target.edition,
            crate_root: target.src_path,
            test: target.test,
            required_features: target.required_features,
        }
    }
}

impl DependencyDto {
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }

    pub(crate) fn rename(&self) -> Option<&str> {
        self.rename.as_deref()
    }

    pub(crate) fn kind(&self) -> Option<&str> {
        self.kind.as_deref()
    }

    pub(crate) fn target(&self) -> Option<&str> {
        self.target.as_deref()
    }

    pub(crate) fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub(crate) fn optional(&self) -> bool {
        self.optional
    }

    pub(crate) fn uses_default_features(&self) -> bool {
        self.uses_default_features
    }

    pub(crate) fn features(&self) -> &[String] {
        &self.features
    }
}

#[cfg(test)]
const REGISTRY: &str = "registry+https://github.com/rust-lang/crates.io-index";

#[cfg(test)]
#[test]
fn resolution_metadata_arguments_follow_the_cargo_feature_selection() {
    let selection = FeatureSelection::new(
        vec!["workspace/optional_macro".to_owned(), "logging".to_owned()],
        true,
        false,
    );

    assert_eq!(
        CargoProjectLoader::resolution_feature_arguments(&selection),
        [
            "--features",
            "workspace/optional_macro",
            "--features",
            "logging",
            "--all-features",
            "--no-default-features",
        ]
    );
}

#[cfg(test)]
#[test]
fn resolved_metadata_uses_features_to_attach_optional_dependency_identity() {
    let fixture_id = NEXT_METADATA_FIXTURE_ID.fetch_add(1, Ordering::Relaxed);
    let root = env::temp_dir().join(format!(
        "cargo-cop-metadata-features-{}-{fixture_id}",
        process_id()
    ));
    let optional_root = root.join("optional-macro");
    fs::create_dir_all(root.join("src")).expect("root source directory");
    fs::create_dir_all(optional_root.join("src")).expect("optional source directory");
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"feature-root\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\nmembers = [\"optional-macro\"]\nresolver = \"2\"\n\n[dependencies]\noptional-macro = { path = \"optional-macro\", optional = true }\n\n[features]\nactivate-optional = [\"dep:optional-macro\"]\n",
    )
    .expect("root manifest");
    fs::write(root.join("src/lib.rs"), "").expect("root library source");
    fs::write(
        optional_root.join("Cargo.toml"),
        "[package]\nname = \"optional-macro\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("optional manifest");
    fs::write(optional_root.join("src/lib.rs"), "").expect("optional library source");

    let lock_status = Command::new("cargo")
        .arg("generate-lockfile")
        .arg("--offline")
        .arg("--manifest-path")
        .arg(root.join("Cargo.toml"))
        .status()
        .expect("cargo generate-lockfile runs");
    assert!(
        lock_status.success(),
        "fixture lockfile generation succeeds"
    );

    let inactive = CargoProjectLoader::discover(
        CargoDiscoveryRequest::new(root.join("Cargo.toml")).with_offline(true),
    )
    .expect("metadata without optional feature resolves");
    let inactive_dependency = inactive
        .packages()
        .iter()
        .find(|package| package.name() == "feature-root")
        .expect("root package")
        .dependencies()
        .find_rust_name("optional_macro");
    assert_eq!(inactive_dependency.len(), 1);
    assert!(inactive_dependency[0].resolved_package().is_none());

    let active = CargoProjectLoader::discover(
        CargoDiscoveryRequest::new(root.join("Cargo.toml"))
            .with_offline(true)
            .with_feature_selection(FeatureSelection::new(
                vec!["activate-optional".to_owned()],
                false,
                true,
            )),
    )
    .expect("metadata with optional feature resolves");
    let active_dependency = active
        .packages()
        .iter()
        .find(|package| package.name() == "feature-root")
        .expect("root package")
        .dependencies()
        .find_rust_name("optional_macro");
    assert_eq!(active_dependency.len(), 1);
    assert_eq!(
        active_dependency[0]
            .resolved_package()
            .expect("optional package identity")
            .name(),
        "optional-macro"
    );

    let all_features = CargoProjectLoader::discover(
        CargoDiscoveryRequest::new(root.join("Cargo.toml"))
            .with_offline(true)
            .with_feature_selection(FeatureSelection::new(Vec::new(), true, true)),
    )
    .expect("metadata with all features resolves");
    let all_features_dependency = all_features
        .packages()
        .iter()
        .find(|package| package.name() == "feature-root")
        .expect("root package")
        .dependencies()
        .find_rust_name("optional_macro");
    assert_eq!(all_features_dependency.len(), 1);
    assert_eq!(
        all_features_dependency[0]
            .resolved_package()
            .expect("optional package identity with all features")
            .name(),
        "optional-macro"
    );

    fs::remove_dir_all(root).expect("remove metadata fixture");
}

#[cfg(test)]
fn resolved_metadata() -> ResolutionMetadataDto {
    json_from_str(
        r#"{
          "packages": [
            {
              "id": "root 0.1.0 (path+file:///workspace)",
              "name": "root",
              "version": "0.1.0",
              "dependencies": [
                {"name":"serde_json","rename":"json","kind":null,"target":null},
                {"name":"log","kind":null,"target":"cfg(unix)"},
                {"name":"log","kind":null,"target":"cfg(windows)"}
              ]
            },
            {
              "id": "serde_json 1.0.154 (registry+https://github.com/rust-lang/crates.io-index)",
              "name": "serde_json",
              "version": "1.0.154",
              "source": "registry+https://github.com/rust-lang/crates.io-index",
              "dependencies": []
            },
            {
              "id": "log 0.4.35 (registry+https://github.com/rust-lang/crates.io-index)",
              "name": "log",
              "version": "0.4.35",
              "source": "registry+https://github.com/rust-lang/crates.io-index",
              "dependencies": []
            },
            {
              "id": "log 0.4.35 (git+https://example.invalid/log)",
              "name": "log",
              "version": "0.4.35",
              "source": "git+https://example.invalid/log",
              "dependencies": []
            }
          ],
          "resolve": {
            "nodes": [{
              "id": "root 0.1.0 (path+file:///workspace)",
              "deps": [
                {"name":"json","pkg":"serde_json 1.0.154 (registry+https://github.com/rust-lang/crates.io-index)","dep_kinds":[{"kind":null,"target":null}]},
                {"name":"log","pkg":"log 0.4.35 (registry+https://github.com/rust-lang/crates.io-index)","dep_kinds":[{"kind":null,"target":"cfg(unix)"}]},
                {"name":"log","pkg":"log 0.4.35 (git+https://example.invalid/log)","dep_kinds":[{"kind":null,"target":"cfg(windows)"}]}
              ]
            }]
          }
        }"#,
    )
    .expect("fixture metadata is valid")
}

#[cfg(test)]
#[test]
fn resolved_edges_keep_package_source_and_target_identity() {
    let resolved = CargoProjectLoader::resolved_dependencies_from_metadata(resolved_metadata());
    let dependencies = resolved
        .get("root 0.1.0 (path+file:///workspace)")
        .expect("root dependency identities");
    let base = json_from_str::<MetadataDto>(
        r#"{
          "workspace_root":"/workspace",
          "workspace_members":["root 0.1.0 (path+file:///workspace)"],
          "packages":[{
            "id":"root 0.1.0 (path+file:///workspace)",
            "name":"root","version":"0.1.0","manifest_path":"/workspace/Cargo.toml",
            "targets":[],
            "dependencies":[
              {"name":"serde_json","rename":"json"},
              {"name":"log","target":"cfg(unix)"},
              {"name":"log","target":"cfg(windows)"}
            ]
          }]
        }"#,
    )
    .expect("base metadata is valid");
    let mut index =
        DependencyIndex::from_metadata(base.packages.into_iter().next().unwrap().dependencies);
    for ResolvedDependency {
        declaration,
        rust_name,
        identity,
        features,
    } in dependencies
    {
        index.attach_resolved_package(declaration, rust_name, identity.clone(), features.clone());
    }

    let json = index.find_rust_name("json");
    assert_eq!(json.len(), 1);
    assert_eq!(json[0].resolved_package().unwrap().name(), "serde_json");
    assert_eq!(json[0].resolved_package().unwrap().version(), "1.0.154");
    assert_eq!(json[0].resolved_package().unwrap().source(), Some(REGISTRY));
    assert_eq!(
        json[0].resolved_package().unwrap().id(),
        dependencies[0].identity.id()
    );

    let log = index.find_rust_name("log");
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].resolved_package().unwrap().source(), Some(REGISTRY));
    assert_eq!(
        log[1].resolved_package().unwrap().source(),
        Some("git+https://example.invalid/log")
    );
}

#[cfg(test)]
#[test]
fn aggregated_resolve_edge_kinds_bind_each_declaration_to_the_shared_package() {
    let mut metadata = resolved_metadata();
    let root = metadata
        .packages
        .iter_mut()
        .find(|package| package.name == "root")
        .expect("root package");
    let mut unix_json = root.dependencies[0].clone();
    unix_json.target = Some("cfg(unix)".to_owned());
    root.dependencies.push(unix_json);
    let root_id = root.id.clone();
    let root_node = metadata
        .resolve
        .as_mut()
        .expect("resolve graph")
        .nodes
        .iter_mut()
        .find(|node| node.id == root_id)
        .expect("root resolve node");
    let json_edge = root_node
        .dependencies
        .iter_mut()
        .find(|edge| edge.name == "json")
        .expect("serde_json dependency edge");
    json_edge.kinds.push(ResolveDependencyKindDto {
        kind: None,
        target: Some("cfg(unix)".to_owned()),
    });

    let resolved = CargoProjectLoader::resolved_dependencies_from_metadata(metadata);
    let json = resolved[&root_id]
        .iter()
        .filter(|edge| edge.declaration.name() == "serde_json")
        .collect::<Vec<_>>();

    assert_eq!(json.len(), 2);
    assert_eq!(json[0].identity, json[1].identity);
    assert_eq!(json[0].identity.name(), "serde_json");
}

#[cfg(test)]
#[test]
fn ambiguous_resolve_edges_do_not_guess_a_package() {
    let mut metadata = resolved_metadata();
    let root = metadata
        .packages
        .iter_mut()
        .find(|package| package.name == "root")
        .expect("root package");
    root.dependencies.truncate(1);
    let resolve = metadata.resolve.as_mut().expect("resolve graph");
    let root_node = resolve
        .nodes
        .iter_mut()
        .find(|node| node.id == root.id)
        .expect("root node");
    root_node
        .dependencies
        .push(root_node.dependencies[0].clone());

    let resolved = CargoProjectLoader::resolved_dependencies_from_metadata(metadata);
    assert!(resolved["root 0.1.0 (path+file:///workspace)"].is_empty());
}

#[cfg(test)]
#[test]
fn resolution_requires_the_alias_source_and_matching_kind_target_pair() {
    for mismatch in ["missing", "alias", "source", "pair", "duplicate_id"] {
        let mut metadata = resolved_metadata();
        let id = metadata.packages[0].id.clone();
        let node = &mut metadata.resolve.as_mut().unwrap().nodes[0];
        match mismatch {
            "missing" => metadata.resolve = None,
            "alias" => node.dependencies[0].name = "serde_json".to_owned(),
            "source" => {
                metadata.packages[0].dependencies[0].source =
                    Some("git+https://example.invalid/serde_json".to_owned());
            }
            "pair" => {
                node.dependencies[0].kinds = vec![
                    ResolveDependencyKindDto {
                        kind: None,
                        target: Some("cfg(unix)".to_owned()),
                    },
                    ResolveDependencyKindDto {
                        kind: Some("dev".to_owned()),
                        target: None,
                    },
                ];
            }
            "duplicate_id" => metadata.packages[2].id = metadata.packages[1].id.clone(),
            _ => unreachable!(),
        }
        let resolved = CargoProjectLoader::resolved_dependencies_from_metadata(metadata);
        assert!(
            resolved
                .get(&id)
                .into_iter()
                .flatten()
                .all(|edge| edge.declaration.name() != "serde_json"),
            "{mismatch}"
        );
    }
}

#[cfg(test)]
#[test]
fn filtered_resolve_is_only_identity_evidence_for_the_remaining_declaration() {
    let mut metadata = resolved_metadata();
    let id = metadata.packages[0].id.clone();
    metadata.resolve.as_mut().unwrap().nodes[0]
        .dependencies
        .pop();
    let mut index = DependencyIndex::from_metadata(metadata.packages[0].dependencies.clone());
    let resolved = CargoProjectLoader::resolved_dependencies_from_metadata(metadata);
    for edge in &resolved[&id] {
        index.attach_resolved_package(
            &edge.declaration,
            &edge.rust_name,
            edge.identity.clone(),
            edge.features.clone(),
        );
    }
    let declarations = index.find_rust_name("log");
    assert_eq!(declarations.len(), 2);
    for declaration in declarations {
        assert_eq!(
            declaration.resolved_package().is_some(),
            declaration.target_condition() == Some("cfg(unix)")
        );
    }
}

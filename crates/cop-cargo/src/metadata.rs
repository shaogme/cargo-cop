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

use crate::DependencyIndex;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CargoDiscoveryRequest {
    manifest_path: PathBuf,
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

#[derive(Deserialize)]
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

impl CargoDiscoveryRequest {
    pub fn new(manifest_path: PathBuf) -> Self {
        Self { manifest_path }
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
        let mut dependencies = self.dependencies.clone();
        dependencies.resolve_workspace_providers(workspace_packages, selected_package_ids);
        self.dependencies = dependencies;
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
                    t!("cargo.manifest_unavailable", { path: path.as_str() })?,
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
        let mut packages = metadata
            .packages
            .into_iter()
            .map(CargoPackage::from)
            .collect::<Vec<_>>();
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
        })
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

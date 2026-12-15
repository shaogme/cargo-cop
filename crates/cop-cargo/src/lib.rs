#![forbid(unsafe_code)]

mod compilation_plan;
mod dependency_index;
mod feature_resolver;
mod metadata;
mod platform;
mod selection;

pub use compilation_plan::{
    CompilationDependencyEdge, CompilationUnit, CompilationUnitId, CompilationUnitRole,
    WorkspaceCompilationPlan,
};
pub use cop_cfg::CfgValue;
pub use dependency_index::{
    CargoDependency, DependencyIndex, DependencyKind, ResolvedPackageIdentity,
    WorkspaceDependencyProvider,
};
pub use feature_resolver::{FeatureSelection, ResolvedFeatures};
pub use metadata::{
    CargoDiscovery, CargoDiscoveryRequest, CargoError, CargoFailure, CargoPackage,
    CargoProjectLoader, CargoResolverSource, CargoResolverVersion, CargoTarget,
};
pub use selection::{CargoProject, CargoSelection, SelectedPackage, TargetContext, TargetSelector};

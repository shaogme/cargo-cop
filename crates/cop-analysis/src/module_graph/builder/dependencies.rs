use std::collections::BTreeMap;

use cop_cargo::{
    CargoDependency, DependencyKind, ResolvedPackageIdentity, SelectedPackage, TargetContext,
    WorkspaceCompilationPlan,
};
use cop_cfg::CfgDecision;

use crate::{cfg_eval::CfgEvaluator, macro_resolver::WorkspaceMacroDependency};

pub(super) struct DependencyContext {
    macro_dependency_identities: BTreeMap<String, ResolvedPackageIdentity>,
    workspace_macro_dependencies: BTreeMap<String, Vec<WorkspaceMacroDependency>>,
}

impl DependencyContext {
    pub(super) fn new(
        package: &SelectedPackage,
        target: &TargetContext,
        compilation_plan: Option<&WorkspaceCompilationPlan>,
    ) -> Self {
        let evaluator = CfgEvaluator::new(target);
        let build_script = target.kind().iter().any(|kind| kind == "custom-build");
        let mut workspace_macro_dependencies = BTreeMap::new();
        for dependency in package.dependencies().dependencies() {
            let planned_edge = compilation_plan.and_then(|plan| {
                plan.dependency_edges().iter().find(|edge| {
                    edge.from().as_str() == target.compilation_unit_id()
                        && edge.declaration_id() == dependency.declaration_id()
                })
            });
            let active_kind = planned_edge.map_or_else(
                || match dependency.kind() {
                    DependencyKind::Normal => !build_script,
                    DependencyKind::Development => target.is_development_target(),
                    DependencyKind::Build => build_script,
                    DependencyKind::Other(_) => false,
                },
                |edge| edge.is_dependency_kind_active(),
            );
            let optional_active = planned_edge.map_or_else(
                || {
                    !dependency.is_optional()
                        || target
                            .features()
                            .activated_dependencies()
                            .contains(dependency.dependency_key())
                },
                |edge| edge.is_optional_activated(),
            );
            if !active_kind || !optional_active {
                continue;
            }
            let target_condition = planned_edge.map_or_else(
                || {
                    dependency
                        .target_condition()
                        .map_or(CfgDecision::True, |condition| {
                            evaluator.dependency_condition(condition)
                        })
                },
                |edge| edge.target_condition(),
            );
            if target_condition == CfgDecision::False {
                continue;
            }
            workspace_macro_dependencies
                .entry(dependency.rust_name().to_owned())
                .or_insert_with(Vec::new)
                .push(WorkspaceMacroDependency {
                    dependency: dependency.clone(),
                    provider: dependency.workspace_provider().clone(),
                    target_condition,
                    provider_compilation_unit_id: compilation_plan.and_then(|plan| {
                        plan.dependency_edges()
                            .iter()
                            .find(|edge| {
                                edge.from().as_str() == target.compilation_unit_id()
                                    && edge.declaration_id() == dependency.declaration_id()
                            })
                            .and_then(|edge| edge.to())
                            .map(|unit_id| unit_id.as_str().to_owned())
                    }),
                    has_compilation_plan: compilation_plan.is_some(),
                });
        }
        if let Some(plan) = compilation_plan {
            for edge in plan.dependency_edges().iter().filter(|edge| {
                edge.from().as_str() == target.compilation_unit_id()
                    && edge.declaration_id().starts_with("implicit-library:")
                    && edge.is_dependency_kind_active()
                    && edge.is_optional_activated()
                    && edge.target_condition() != CfgDecision::False
            }) {
                let dependency = CargoDependency::implicit_library_dependency(
                    package.id(),
                    package.name(),
                    edge.rust_name(),
                );
                workspace_macro_dependencies
                    .entry(edge.rust_name().to_owned())
                    .or_insert_with(Vec::new)
                    .push(WorkspaceMacroDependency {
                        dependency,
                        provider: edge.provider().clone(),
                        target_condition: edge.target_condition(),
                        provider_compilation_unit_id: edge
                            .to()
                            .map(|unit_id| unit_id.as_str().to_owned()),
                        has_compilation_plan: true,
                    });
            }
        }
        let macro_dependency_identities = workspace_macro_dependencies
            .iter()
            .filter_map(|(alias, dependencies)| {
                let first = dependencies.first()?;
                if first.target_condition != CfgDecision::True {
                    return None;
                }
                let identity = first.dependency.resolved_package()?;
                dependencies
                    .iter()
                    .all(|dependency| {
                        dependency.target_condition == CfgDecision::True
                            && dependency.dependency.resolved_package() == Some(identity)
                    })
                    .then(|| (alias.clone(), identity.clone()))
            })
            .collect();
        Self {
            macro_dependency_identities,
            workspace_macro_dependencies,
        }
    }

    pub(super) fn macro_dependency_identities(&self) -> &BTreeMap<String, ResolvedPackageIdentity> {
        &self.macro_dependency_identities
    }

    pub(super) fn workspace_macro_dependencies(
        &self,
    ) -> &BTreeMap<String, Vec<WorkspaceMacroDependency>> {
        &self.workspace_macro_dependencies
    }
}

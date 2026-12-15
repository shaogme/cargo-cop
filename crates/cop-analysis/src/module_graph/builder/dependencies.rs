use std::collections::BTreeMap;

use cop_cargo::{
    CompilationDependencyEdge, ResolvedPackageIdentity, SelectedPackage, TargetContext,
    WorkspaceCompilationPlan,
};
use cop_cfg::CfgDecision;
use cop_i18n::{t, RenderError};
use cop_model::{AnalysisIssueKind, Diagnostic, Severity, ToolErrorKind};

pub(super) struct DependencyContext {
    pub(super) identities: BTreeMap<String, ResolvedPackageIdentity>,
    pub(super) candidates: BTreeMap<String, Vec<CompilationDependencyEdge>>,
    pub(super) diagnostics: Vec<Diagnostic>,
}

pub(super) struct DependencyCollector;

impl DependencyCollector {
    pub(super) fn collect(
        package: &SelectedPackage,
        target: &TargetContext,
        plan: Option<&WorkspaceCompilationPlan>,
    ) -> Result<DependencyContext, RenderError> {
        let mut diagnostics = Vec::new();
        let mut candidates = BTreeMap::new();
        let edges = target.dependency_edges();
        if plan.is_some_and(|plan| plan.edges_for(target) != Some(edges)) {
            diagnostics.push(Self::locate(
                Diagnostic::tool(
                    ToolErrorKind::CargoMetadata,
                    t!("analysis.dependency_plan_mismatch")?,
                ),
                package,
                target,
            ));
        } else {
            for edge in edges {
                match edge.availability() {
                    CfgDecision::False => continue,
                    CfgDecision::True => {}
                    CfgDecision::Unknown => {
                        let warning = Diagnostic::analysis(
                            AnalysisIssueKind::UnknownCfg,
                            Severity::Warning,
                            t!(name: "analysis.cfg_dependency_unknown", args: { dependency: edge.rust_name() })?,
                        ).with_cfg_condition(edge.condition_text().expect("only a conditional dependency can be unknown"));
                        diagnostics.push(Self::locate(warning, package, target));
                    }
                }
                candidates
                    .entry(edge.rust_name().to_owned())
                    .or_insert_with(Vec::new)
                    .push(edge.clone());
            }
        }
        let identities = candidates
            .iter()
            .filter_map(|(alias, edges)| {
                let identity = edges.first()?.dependency().resolved_package()?;
                edges
                    .iter()
                    .all(|edge| {
                        edge.availability() == CfgDecision::True
                            && edge.dependency().resolved_package() == Some(identity)
                    })
                    .then(|| (alias.clone(), identity.clone()))
            })
            .collect();
        Ok(DependencyContext {
            identities,
            candidates,
            diagnostics,
        })
    }

    fn locate(
        diagnostic: Diagnostic,
        package: &SelectedPackage,
        target: &TargetContext,
    ) -> Diagnostic {
        diagnostic
            .with_package(package.name())
            .with_package_manifest_path(package.manifest_path())
            .with_target(target.name())
            .with_target_kind(target.kind().to_vec())
            .with_target_triple(target.target_triple())
    }
}

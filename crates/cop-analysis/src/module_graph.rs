mod builder;
mod issue_reporter;
mod lint_attributes;
mod node;
mod scope;

pub use self::{lint_attributes::ConfiguredAttribute, node::ModuleNode};

use cop_cargo::{SelectedPackage, TargetContext, WorkspaceCompilationPlan};
use cop_i18n::RenderError;
use cop_model::Diagnostic;

use crate::WorkspaceMacroCatalog;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct ModuleGraph {
    nodes: Vec<ModuleNode>,
    diagnostics: Vec<Diagnostic>,
}

impl ModuleGraph {
    pub(crate) fn build(
        package: &SelectedPackage,
        target: &TargetContext,
        context_index: usize,
        workspace_macro_catalog: Option<&WorkspaceMacroCatalog>,
        compilation_plan: Option<&WorkspaceCompilationPlan>,
    ) -> Result<Self, RenderError> {
        let (nodes, diagnostics) = builder::GraphBuilder::build_graph(
            package,
            target,
            context_index,
            workspace_macro_catalog,
            compilation_plan,
        )?;
        Ok(Self { nodes, diagnostics })
    }

    pub(crate) fn into_parts(self) -> (Vec<ModuleNode>, Vec<Diagnostic>) {
        (self.nodes, self.diagnostics)
    }
}

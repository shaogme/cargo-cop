mod builder;
mod expansion;
mod issue_reporter;
mod lint_attributes;
mod node;
mod scope;

pub use self::{
    expansion::{
        AstScopeIdentity, ExpansionLexicalScopeKind, ExpansionMacroSource, ExpansionOrigin,
        ExpansionRecord,
    },
    lint_attributes::ConfiguredAttribute,
    node::ModuleNode,
};

use cop_cargo::{SelectedPackage, TargetContext, WorkspaceCompilationPlan};
use cop_i18n::RenderError;
use cop_model::Diagnostic;

use crate::WorkspaceMacroCatalog;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct ModuleGraph {
    nodes: Vec<ModuleNode>,
    diagnostics: Vec<Diagnostic>,
    expansions: Vec<ExpansionRecord>,
}

pub(crate) struct ModuleGraphParts {
    pub(crate) nodes: Vec<ModuleNode>,
    pub(crate) diagnostics: Vec<Diagnostic>,
    pub(crate) expansions: Vec<ExpansionRecord>,
}

impl ModuleGraph {
    pub(crate) fn build(
        package: &SelectedPackage,
        target: &TargetContext,
        context_index: usize,
        workspace_macro_catalog: Option<&WorkspaceMacroCatalog>,
        compilation_plan: Option<&WorkspaceCompilationPlan>,
    ) -> Result<Self, RenderError> {
        let output = builder::GraphBuilder::build_graph(
            package,
            target,
            context_index,
            workspace_macro_catalog,
            compilation_plan,
        )?;
        Ok(Self {
            nodes: output.nodes,
            diagnostics: output.diagnostics,
            expansions: output.expansions,
        })
    }

    pub(crate) fn into_parts(self) -> ModuleGraphParts {
        ModuleGraphParts {
            nodes: self.nodes,
            diagnostics: self.diagnostics,
            expansions: self.expansions,
        }
    }
}

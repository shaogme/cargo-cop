mod workspace_macro_catalog;

pub use self::workspace_macro_catalog::WorkspaceMacroCatalog;

pub(crate) use self::workspace_macro_catalog::{WorkspaceMacroLookup, WorkspaceMacroLookupRequest};

use cop_cargo::{SelectedPackage, WorkspaceCompilationPlan};
use cop_i18n::RenderError;
use cop_model::{Diagnostic, ScanStatus};

use crate::{
    facts::AnalysisFacts,
    module_graph::{ExpansionRecord, ModuleGraph},
    ModuleNode, SymbolIndex,
};

pub struct AnalysisRequest<'a> {
    package: &'a SelectedPackage,
    workspace_macro_catalog: Option<&'a WorkspaceMacroCatalog>,
    compilation_unit_id: Option<&'a str>,
    compilation_plan: Option<&'a WorkspaceCompilationPlan>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AnalysisSnapshot {
    modules: Vec<ModuleNode>,
    expansions: Vec<ExpansionRecord>,
    facts: AnalysisFacts,
    diagnostics: Vec<Diagnostic>,
    status: ScanStatus,
    workspace_macro_catalog: WorkspaceMacroCatalog,
}

pub struct ProjectAnalyzer;

impl<'a> AnalysisRequest<'a> {
    pub fn new(package: &'a SelectedPackage) -> Self {
        Self {
            package,
            workspace_macro_catalog: None,
            compilation_unit_id: None,
            compilation_plan: None,
        }
    }

    pub fn with_workspace_macro_catalog(mut self, catalog: &'a WorkspaceMacroCatalog) -> Self {
        self.workspace_macro_catalog = Some(catalog);
        self
    }

    pub fn with_compilation_unit_id(mut self, compilation_unit_id: &'a str) -> Self {
        self.compilation_unit_id = Some(compilation_unit_id);
        self
    }

    pub fn with_compilation_plan(mut self, compilation_plan: &'a WorkspaceCompilationPlan) -> Self {
        self.compilation_plan = Some(compilation_plan);
        self
    }

    pub fn package(&self) -> &SelectedPackage {
        self.package
    }
}

impl ProjectAnalyzer {
    pub fn analyze(request: AnalysisRequest<'_>) -> Result<AnalysisSnapshot, RenderError> {
        let mut modules = Vec::new();
        let mut expansions = Vec::new();
        let mut diagnostics = Vec::new();
        for (context_index, target) in request.package.targets().iter().enumerate() {
            if request
                .compilation_unit_id
                .is_some_and(|unit_id| target.compilation_unit_id() != unit_id)
            {
                continue;
            }
            if request.compilation_unit_id.is_none() && !target.is_scan_required() {
                continue;
            }
            let graph = ModuleGraph::build(
                request.package(),
                target,
                context_index,
                request.workspace_macro_catalog,
                request.compilation_plan,
            )?;
            let mut graph = graph.into_parts();
            modules.append(&mut graph.nodes);
            diagnostics.append(&mut graph.diagnostics);
            expansions.append(&mut graph.expansions);
        }
        sort_modules(&mut modules);
        sort_expansions(&mut expansions);
        sort_diagnostics(&mut diagnostics);
        let facts = AnalysisFacts::build(request.package(), &modules, &expansions);
        let status = ScanStatus::from_diagnostics(&diagnostics);
        let workspace_macro_catalog = WorkspaceMacroCatalog::from_analysis(
            request.package(),
            &modules,
            &expansions,
            status,
            request.compilation_unit_id,
        );
        Ok(AnalysisSnapshot {
            modules,
            expansions,
            facts,
            diagnostics,
            status,
            workspace_macro_catalog,
        })
    }

    pub fn aggregate(
        package: &SelectedPackage,
        snapshots: Vec<AnalysisSnapshot>,
    ) -> AnalysisSnapshot {
        let mut modules = Vec::new();
        let mut expansions = Vec::new();
        let mut diagnostics = Vec::new();
        let mut workspace_macro_catalog = WorkspaceMacroCatalog::default();
        for mut snapshot in snapshots {
            modules.append(&mut snapshot.modules);
            expansions.append(&mut snapshot.expansions);
            diagnostics.append(&mut snapshot.diagnostics);
            workspace_macro_catalog.merge(&snapshot.workspace_macro_catalog);
        }
        sort_modules(&mut modules);
        sort_expansions(&mut expansions);
        sort_diagnostics(&mut diagnostics);
        let facts = AnalysisFacts::build(package, &modules, &expansions);
        let status = ScanStatus::from_diagnostics(&diagnostics);
        AnalysisSnapshot {
            modules,
            expansions,
            facts,
            diagnostics,
            status,
            workspace_macro_catalog,
        }
    }
}

fn sort_expansions(expansions: &mut Vec<ExpansionRecord>) {
    expansions.sort_by(|left, right| left.id().cmp(right.id()));
    expansions.dedup_by(|left, right| left.id() == right.id());
}

fn sort_modules(modules: &mut [ModuleNode]) {
    modules.sort_by(|left, right| {
        left.target_name()
            .cmp(right.target_name())
            .then_with(|| left.target_triple().cmp(right.target_triple()))
            .then_with(|| left.context_index().cmp(&right.context_index()))
            .then_with(|| left.namespace().cmp(right.namespace()))
            .then_with(|| left.file_path().cmp(right.file_path()))
    });
}

fn sort_diagnostics(diagnostics: &mut [Diagnostic]) {
    diagnostics.sort_by(|left, right| {
        left.target()
            .cmp(&right.target())
            .then_with(|| left.target_triple().cmp(&right.target_triple()))
            .then_with(|| {
                left.span()
                    .map(|span| span.path())
                    .cmp(&right.span().map(|span| span.path()))
            })
            .then_with(|| {
                left.span()
                    .map(|span| span.start_line())
                    .cmp(&right.span().map(|span| span.start_line()))
            })
            .then_with(|| {
                left.span()
                    .map(|span| span.start_column())
                    .cmp(&right.span().map(|span| span.start_column()))
            })
            .then_with(|| format!("{:?}", left.kind()).cmp(&format!("{:?}", right.kind())))
            .then_with(|| left.message().cmp(right.message()))
            .then_with(|| left.cfg_condition().cmp(&right.cfg_condition()))
    });
}

impl AnalysisSnapshot {
    pub fn modules(&self) -> &[ModuleNode] {
        &self.modules
    }

    pub fn expansions(&self) -> &[ExpansionRecord] {
        &self.expansions
    }

    pub fn child_module(&self, parent: &ModuleNode, name: &str) -> Option<&ModuleNode> {
        let mut children = self.modules.iter().filter(|module| {
            module.context_index() == parent.context_index()
                && module.parent_namespace() == parent.namespace()
                && module
                    .namespace()
                    .last()
                    .is_some_and(|segment| segment == name)
        });
        let child = children.next()?;
        children.next().is_none().then_some(child)
    }

    pub fn symbols(&self) -> &SymbolIndex {
        self.facts.symbols()
    }

    pub fn facts(&self) -> &AnalysisFacts {
        &self.facts
    }

    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    pub fn status(&self) -> ScanStatus {
        self.status
    }

    pub fn workspace_macro_catalog(&self) -> &WorkspaceMacroCatalog {
        &self.workspace_macro_catalog
    }
}

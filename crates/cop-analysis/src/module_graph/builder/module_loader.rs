use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::Arc,
};

use cop_cargo::TargetContext;
use cop_i18n::{t, RenderError};
use cop_model::{AnalysisIssueKind, Severity};
use cop_syntax::{ParseOptions, ParseOutput, RustParser, SourceFile};

use super::super::{
    expansion::GeneratedModule,
    issue_reporter::GraphIssueReporter,
    scope::{IssueRequest, ModulePathRequest, ModuleScope, ResolvedModule, ScopeSupport},
};

pub(super) struct ModuleSourceLoader<'a> {
    target: &'a TargetContext,
    parsed: BTreeMap<PathBuf, Arc<ParseOutput>>,
}

pub(super) struct LoadedGeneratedModule {
    pub(super) resolved: ResolvedModule,
    pub(super) source: Arc<ParseOutput>,
}

impl<'a> ModuleSourceLoader<'a> {
    pub(super) fn new(target: &'a TargetContext) -> Self {
        Self {
            target,
            parsed: BTreeMap::new(),
        }
    }

    pub(super) fn resolve_module_path(
        &mut self,
        scope: &ModuleScope,
        request: ModulePathRequest<'_>,
        issues: &mut GraphIssueReporter<'_>,
    ) -> Result<Option<ResolvedModule>, RenderError> {
        if request.effects.path_unknown() {
            return Ok(None);
        }
        if let Some(path) = request.effects.path() {
            let Some(candidate) = ScopeSupport::resolve_path_attribute(scope, path) else {
                return Ok(None);
            };
            let Some(exists) = self.source_file_exists(&candidate, issues)? else {
                return Ok(None);
            };
            if exists {
                let module_dir = candidate.parent().unwrap_or(Path::new(".")).to_path_buf();
                return Ok(Some(ResolvedModule {
                    file_path: candidate,
                    module_dir,
                }));
            }
            issues.report(IssueRequest {
                kind: AnalysisIssueKind::MissingModule,
                severity: Severity::Error,
                message: t!("analysis.path_module_missing")?,
                span: request.declaration_span,
                namespace: Some(ScopeSupport::module_namespace(&scope.namespace)),
                cfg_condition: request.cfg_condition.clone(),
            });
            return Ok(None);
        }
        let Some(module_dir) = scope.module_dir.as_ref() else {
            return Ok(None);
        };
        let first = module_dir.join(format!("{}.rs", request.name));
        let second = module_dir.join(request.name).join("mod.rs");
        let Some(first_exists) = self.source_file_exists(&first, issues)? else {
            return Ok(None);
        };
        let Some(second_exists) = self.source_file_exists(&second, issues)? else {
            return Ok(None);
        };
        let resolved = match (first_exists, second_exists) {
            (true, true) => {
                issues.report(IssueRequest {
                    kind: AnalysisIssueKind::AmbiguousModule,
                    severity: Severity::Error,
                    message: t!(name: "analysis.module_layout_ambiguous", args: { name: request.name })?,
                    span: request.declaration_span,
                    namespace: Some(ScopeSupport::module_namespace(&scope.namespace)),
                    cfg_condition: request.cfg_condition,
                });
                None
            }
            (true, false) => Some(ResolvedModule {
                file_path: ScopeSupport::normalize_path(&first),
                module_dir: ScopeSupport::normalize_path(&module_dir.join(request.name)),
            }),
            (false, true) => Some(ResolvedModule {
                file_path: ScopeSupport::normalize_path(&second),
                module_dir: ScopeSupport::normalize_path(second.parent().unwrap_or(module_dir)),
            }),
            (false, false) => {
                issues.report(IssueRequest {
                    kind: AnalysisIssueKind::MissingModule,
                    severity: Severity::Error,
                    message: t!(name: "analysis.module_missing", args: { name: request.name })?,
                    span: request.declaration_span,
                    namespace: Some(ScopeSupport::module_namespace(&scope.namespace)),
                    cfg_condition: request.cfg_condition,
                });
                None
            }
        };
        Ok(resolved)
    }

    pub(super) fn resolve_generated_module(
        &mut self,
        generated: &GeneratedModule,
        active_files: &BTreeSet<PathBuf>,
        issues: &mut GraphIssueReporter<'_>,
    ) -> Result<Option<LoadedGeneratedModule>, RenderError> {
        let callsite = Some(generated.origin.callsite().clone());
        let namespace = ScopeSupport::module_namespace(&generated.namespace);
        let resolved = if let Some(path) = generated.path.as_deref() {
            let path = Path::new(path);
            let candidate = if path.is_absolute() {
                ScopeSupport::normalize_path(path)
            } else {
                ScopeSupport::normalize_path(&generated.path_attribute_base.join(path))
            };
            match self.source_file_exists(&candidate, issues)? {
                Some(true) => Some(ResolvedModule {
                    module_dir: candidate.parent().unwrap_or(Path::new(".")).to_path_buf(),
                    file_path: candidate,
                }),
                Some(false) => {
                    issues.report(IssueRequest {
                        kind: AnalysisIssueKind::MissingModule,
                        severity: Severity::Error,
                        message: t!("analysis.path_module_missing")?,
                        span: callsite.clone(),
                        namespace: Some(namespace.clone()),
                        cfg_condition: generated.cfg_condition.clone(),
                    });
                    None
                }
                None => None,
            }
        } else {
            let first = generated
                .default_module_dir
                .join(format!("{}.rs", generated.name));
            let second = generated
                .default_module_dir
                .join(&generated.name)
                .join("mod.rs");
            let Some(first_exists) = self.source_file_exists(&first, issues)? else {
                return Ok(None);
            };
            let Some(second_exists) = self.source_file_exists(&second, issues)? else {
                return Ok(None);
            };
            match (first_exists, second_exists) {
                (true, true) => {
                    issues.report(IssueRequest {
                        kind: AnalysisIssueKind::AmbiguousModule,
                        severity: Severity::Error,
                        message: t!(name: "analysis.module_layout_ambiguous", args: { name: generated.name.as_str() })?,
                        span: callsite.clone(),
                        namespace: Some(namespace.clone()),
                        cfg_condition: generated.cfg_condition.clone(),
                    });
                    None
                }
                (true, false) => Some(ResolvedModule {
                    file_path: ScopeSupport::normalize_path(&first),
                    module_dir: ScopeSupport::normalize_path(
                        &generated.default_module_dir.join(&generated.name),
                    ),
                }),
                (false, true) => Some(ResolvedModule {
                    file_path: ScopeSupport::normalize_path(&second),
                    module_dir: ScopeSupport::normalize_path(
                        second.parent().unwrap_or(&generated.default_module_dir),
                    ),
                }),
                (false, false) => {
                    issues.report(IssueRequest {
                        kind: AnalysisIssueKind::MissingModule,
                        severity: Severity::Error,
                        message: t!(name: "analysis.module_missing", args: { name: generated.name.as_str() })?,
                        span: callsite.clone(),
                        namespace: Some(namespace.clone()),
                        cfg_condition: generated.cfg_condition.clone(),
                    });
                    None
                }
            }
        };
        let Some(resolved) = resolved else {
            return Ok(None);
        };
        if active_files.contains(&resolved.file_path) {
            issues.report(IssueRequest {
                kind: AnalysisIssueKind::ModuleCycle,
                severity: Severity::Error,
                message: t!(name: "analysis.module_cycle", args: { name: generated.name.as_str() })?,
                span: callsite,
                namespace: Some(namespace),
                cfg_condition: generated.cfg_condition.clone(),
            });
            return Ok(None);
        }
        let Some(source) = self.load_source(resolved.file_path.clone(), issues)? else {
            return Ok(None);
        };
        Ok(Some(LoadedGeneratedModule { resolved, source }))
    }

    pub(super) fn load_source(
        &mut self,
        path: PathBuf,
        issues: &mut GraphIssueReporter<'_>,
    ) -> Result<Option<Arc<ParseOutput>>, RenderError> {
        let path = ScopeSupport::normalize_path(&path);
        let path_display = path.display().to_string();
        if let Some(source) = self.parsed.get(&path) {
            return Ok(Some(source.clone()));
        }
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                issues.report_tool_io(
                    t!(name: "analysis.module_source_read_error", args: { path: path_display.as_str() })?,
                    &error,
                );
                return Ok(None);
            }
        };
        let output = Arc::new(RustParser::parse_structure(
            SourceFile::new(path.clone(), text),
            ParseOptions::new(self.target.edition()),
        )?);
        self.parsed.insert(path, output.clone());
        Ok(Some(output))
    }

    fn source_file_exists(
        &mut self,
        path: &Path,
        issues: &mut GraphIssueReporter<'_>,
    ) -> Result<Option<bool>, RenderError> {
        let path_display = path.display().to_string();
        match fs::metadata(path) {
            Ok(metadata) => Ok(Some(metadata.is_file())),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Some(false)),
            Err(error) => {
                issues.report_tool_io(
                    t!(name: "analysis.module_file_metadata_error", args: { path: path_display.as_str() })?,
                    &error,
                );
                Ok(None)
            }
        }
    }
}

use std::{fs, path::Path};

use cop_cargo::{CargoProject, SelectedPackage};
use cop_config::ResolvedConfig;
use cop_i18n::{t, RenderError};
use cop_model::{Diagnostic, RuleId, Severity, ToolErrorKind};
use cop_syntax::SourceFile;
use toml_edit::{ImDocument, Item};

pub struct ManifestRuleEngine;

struct ManifestRuleVisitor<'a> {
    package: &'a SelectedPackage,
    source: &'a SourceFile,
    severity: Severity,
    diagnostics: &'a mut Vec<Diagnostic>,
}

impl ManifestRuleEngine {
    pub fn run(
        project: &CargoProject,
        configuration: &ResolvedConfig,
    ) -> Result<Vec<Diagnostic>, RenderError> {
        let setting = configuration.rule(RuleId::NoMemberPathDependencies);
        if !setting.enabled() {
            return Ok(Vec::new());
        }

        let root_manifest = project.workspace_root().join("Cargo.toml");
        let mut diagnostics = Vec::new();
        for package in project.packages() {
            scan_package_manifest(
                package,
                &root_manifest,
                setting.severity(),
                &mut diagnostics,
            )?;
        }
        Ok(diagnostics)
    }
}

impl ManifestRuleVisitor<'_> {
    fn check_document(&mut self, document: &ImDocument<String>) -> Result<(), RenderError> {
        for name in ["dependencies", "dev-dependencies", "build-dependencies"] {
            self.check_dependency_table(document.as_table().get(name))?;
        }

        if let Some(targets) = document
            .as_table()
            .get("target")
            .and_then(Item::as_table_like)
        {
            for (_, target) in targets.iter() {
                let Some(target) = target.as_table_like() else {
                    continue;
                };
                for name in ["dependencies", "dev-dependencies", "build-dependencies"] {
                    self.check_dependency_table(target.get(name))?;
                }
            }
        }
        Ok(())
    }

    fn check_dependency_table(&mut self, item: Option<&Item>) -> Result<(), RenderError> {
        let Some(dependencies) = item.and_then(Item::as_table_like) else {
            return Ok(());
        };

        for (dependency_name, dependency) in dependencies.iter() {
            let Some(dependency) = dependency.as_table_like() else {
                continue;
            };
            if dependency.get("workspace").and_then(Item::as_bool) == Some(true) {
                continue;
            }
            let Some((path_key, _)) = dependency.get_key_value("path") else {
                continue;
            };
            let Some(range) = path_key.span() else {
                self.push_location_error("the path key has no source span")?;
                continue;
            };
            let span = match self.source.span(range.start, range.end) {
                Ok(span) => span,
                Err(error) => {
                    self.push_location_error(&error.to_string())?;
                    continue;
                }
            };
            let message = t!(
                name: "rule.no_member_path_dependencies",
                args: { dependency: dependency_name },
            )?;
            self.diagnostics.push(
                Diagnostic::rule(RuleId::NoMemberPathDependencies, self.severity, message)
                    .with_package(self.package.name())
                    .with_package_manifest_path(self.package.manifest_path())
                    .with_span(span),
            );
        }
        Ok(())
    }

    fn push_location_error(&mut self, detail: &str) -> Result<(), RenderError> {
        let path = self.package.manifest_path().display().to_string();
        let message = t!(
            name: "cargo.member_manifest_location_error",
            args: { path: path.as_str() },
        )?;
        self.diagnostics.push(
            Diagnostic::tool(ToolErrorKind::Manifest, message)
                .with_package(self.package.name())
                .with_package_manifest_path(self.package.manifest_path())
                .with_detail(detail.to_owned()),
        );
        Ok(())
    }
}

fn scan_package_manifest(
    package: &SelectedPackage,
    root_manifest: &Path,
    severity: Severity,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(), RenderError> {
    if package.manifest_path() == root_manifest {
        return Ok(());
    }

    let contents = match fs::read_to_string(package.manifest_path()) {
        Ok(contents) => contents,
        Err(error) => {
            let path = package.manifest_path().display().to_string();
            let message = t!(
                name: "cargo.member_manifest_read_error",
                args: { path: path.as_str() },
            )?;
            diagnostics.push(
                Diagnostic::tool(ToolErrorKind::Io, message)
                    .with_package(package.name())
                    .with_package_manifest_path(package.manifest_path())
                    .with_detail(error.to_string()),
            );
            return Ok(());
        }
    };
    let document = match contents.parse::<ImDocument<String>>() {
        Ok(document) => document,
        Err(error) => {
            let path = package.manifest_path().display().to_string();
            let message = t!(
                name: "cargo.member_manifest_parse_error",
                args: { path: path.as_str() },
            )?;
            diagnostics.push(
                Diagnostic::tool(ToolErrorKind::Manifest, message)
                    .with_package(package.name())
                    .with_package_manifest_path(package.manifest_path())
                    .with_detail(error.to_string()),
            );
            return Ok(());
        }
    };
    let source = SourceFile::new(package.manifest_path(), contents);
    ManifestRuleVisitor {
        package,
        source: &source,
        severity,
        diagnostics,
    }
    .check_document(&document)
}

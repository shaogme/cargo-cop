#![forbid(unsafe_code)]

use std::{
    cmp::Ordering,
    path::{Path, PathBuf},
};

use cop_i18n::{t, Locale, PluralCount, RenderError};
use cop_model::{Diagnostic, DiagnosticKind, DiagnosticSchema, RuleId, ScanResult};
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReportFormat {
    Human,
    Json,
}

pub struct Reporter;

struct DiagnosticTypeFields {
    kind: &'static str,
    rule_id: Option<&'static str>,
    tool_error: Option<&'static str>,
    analysis_issue: Option<&'static str>,
}

impl Reporter {
    pub fn render(
        result: &ScanResult,
        workspace_root: &Path,
        format: ReportFormat,
        locale: Locale,
    ) -> Result<String, RenderError> {
        let diagnostics = sorted_diagnostics(result.diagnostics(), workspace_root);
        match format {
            ReportFormat::Human => render_human(result, &diagnostics, workspace_root, locale),
            ReportFormat::Json => {
                Ok(render_json(result, &diagnostics, workspace_root, locale).to_string())
            }
        }
    }

    pub fn sort_diagnostics(diagnostics: &[Diagnostic], workspace_root: &Path) -> Vec<Diagnostic> {
        sorted_diagnostics(diagnostics, workspace_root)
    }
}

fn sorted_diagnostics(diagnostics: &[Diagnostic], workspace_root: &Path) -> Vec<Diagnostic> {
    let mut ordered = diagnostics.to_vec();
    ordered.sort_by(|left, right| compare_diagnostics(left, right, workspace_root));
    ordered
}

fn compare_diagnostics(left: &Diagnostic, right: &Diagnostic, workspace_root: &Path) -> Ordering {
    display_path(left.package_manifest_path(), workspace_root)
        .cmp(&display_path(right.package_manifest_path(), workspace_root))
        .then_with(|| left.target_kind().cmp(right.target_kind()))
        .then_with(|| left.target().cmp(&right.target()))
        .then_with(|| left.target_triple().cmp(&right.target_triple()))
        .then_with(|| {
            display_path(left.span().map(|span| span.path()), workspace_root).cmp(&display_path(
                right.span().map(|span| span.path()),
                workspace_root,
            ))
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
        .then_with(|| {
            left.kind()
                .rule_id()
                .map(RuleId::as_str)
                .cmp(&right.kind().rule_id().map(RuleId::as_str))
        })
        .then_with(|| diagnostic_code(left).cmp(&diagnostic_code(right)))
        .then_with(|| {
            left.span()
                .map(|span| span.end_line())
                .cmp(&right.span().map(|span| span.end_line()))
        })
        .then_with(|| {
            left.span()
                .map(|span| span.end_column())
                .cmp(&right.span().map(|span| span.end_column()))
        })
        .then_with(|| left.message().cmp(right.message()))
}

fn render_human(
    result: &ScanResult,
    diagnostics: &[Diagnostic],
    workspace_root: &Path,
    locale: Locale,
) -> Result<String, RenderError> {
    let mut lines = Vec::new();
    for diagnostic in diagnostics {
        let mut heading = format!("{}[{}]", diagnostic.severity(), diagnostic_code(diagnostic));
        if let Some(package) = diagnostic.package() {
            heading.push_str(&format!(" {package}"));
        }
        if let Some(target) = diagnostic.target() {
            heading.push_str(&format!(" ({target}"));
            if !diagnostic.target_kind().is_empty() {
                heading.push_str(&format!(" [{}]", diagnostic.target_kind().join(", ")));
            }
            if let Some(target_triple) = diagnostic.target_triple() {
                heading.push_str(&format!(" on {target_triple}"));
            }
            heading.push(')');
        }
        if let Some(span) = diagnostic.span() {
            heading.push_str(&format!(
                " {}:{}:{}",
                display_path(Some(span.path()), workspace_root),
                span.start_line(),
                span.start_column()
            ));
        }
        heading.push_str(&format!(": {}", diagnostic.message()));
        if let Some(detail) = diagnostic.detail() {
            heading.push_str(&format!(": {detail}"));
        }
        if let Some(namespace) = diagnostic.namespace() {
            let label = t!(name: "report.namespace_label", locale: locale)?;
            heading.push_str(&format!(" [{label}: {namespace}]"));
        }
        if let Some(condition) = diagnostic.cfg_condition() {
            let label = t!(name: "report.cfg_label", locale: locale)?;
            heading.push_str(&format!(" [{label}: {condition}]"));
        }
        lines.push(heading);
    }
    let summary = t!(
        name: "report.summary",
        locale: locale,
        args: {
            status: result.status().as_str(),
            errors: PluralCount::new(result.error_count() as u64),
            warnings: PluralCount::new(result.warning_count() as u64),
            suppressed_warnings: PluralCount::new(result.suppressed_warnings() as u64),
            diagnostics: PluralCount::new(result.diagnostic_count() as u64),
        }
    )?;
    lines.push(summary.into_owned());
    Ok(lines.join("\n"))
}

fn render_json(
    result: &ScanResult,
    diagnostics: &[Diagnostic],
    workspace_root: &Path,
    locale: Locale,
) -> Value {
    let values = diagnostics
        .iter()
        .map(|diagnostic| diagnostic_json(diagnostic, workspace_root))
        .collect::<Vec<_>>();
    json!({
        "schema_version": DiagnosticSchema::version(),
        "locale": locale.as_str(),
        "status": result.status().as_str(),
        "summary": {
            "errors": result.error_count(),
            "warnings": result.warning_count(),
            "suppressed_warnings": result.suppressed_warnings(),
            "diagnostics": result.diagnostic_count(),
        },
        "diagnostics": values,
    })
}

fn diagnostic_json(diagnostic: &Diagnostic, workspace_root: &Path) -> Value {
    let span = diagnostic.span();
    let fields = diagnostic_fields(diagnostic);
    json!({
        "kind": fields.kind,
        "rule_id": fields.rule_id,
        "tool_error": fields.tool_error,
        "analysis_issue": fields.analysis_issue,
        "severity": diagnostic.severity().as_str(),
        "package": diagnostic.package(),
        "package_manifest_path": diagnostic.package_manifest_path().map(|path| {
            display_path(Some(path), workspace_root)
        }),
        "target": diagnostic.target(),
        "target_kind": diagnostic.target_kind(),
        "target_triple": diagnostic.target_triple(),
        "path": span.map(|value| display_path(Some(value.path()), workspace_root)),
        "start": span.map(|value| json!({
            "line": value.start_line(),
            "column": value.start_column(),
        })),
        "end": span.map(|value| json!({
            "line": value.end_line(),
            "column": value.end_column(),
        })),
        "message": diagnostic.message(),
        "detail": diagnostic.detail(),
        "namespace": diagnostic.namespace(),
        "cfg_condition": diagnostic.cfg_condition(),
    })
}

fn diagnostic_fields(diagnostic: &Diagnostic) -> DiagnosticTypeFields {
    match diagnostic.kind() {
        DiagnosticKind::Rule(rule) => DiagnosticTypeFields {
            kind: "rule",
            rule_id: Some(rule.as_str()),
            tool_error: None,
            analysis_issue: None,
        },
        DiagnosticKind::Tool(error) => DiagnosticTypeFields {
            kind: "tool",
            rule_id: None,
            tool_error: Some(error.as_str()),
            analysis_issue: None,
        },
        DiagnosticKind::Analysis(issue) => DiagnosticTypeFields {
            kind: "analysis",
            rule_id: None,
            tool_error: None,
            analysis_issue: Some(issue.as_str()),
        },
    }
}

fn diagnostic_code(diagnostic: &Diagnostic) -> String {
    match diagnostic.kind() {
        DiagnosticKind::Rule(rule) => rule.as_str().to_owned(),
        DiagnosticKind::Tool(error) => format!("tool:{}", error.as_str()),
        DiagnosticKind::Analysis(issue) => format!("analysis:{}", issue.as_str()),
    }
}

fn display_path(path: Option<&Path>, workspace_root: &Path) -> String {
    let Some(path) = path else {
        return String::new();
    };
    let display = path
        .strip_prefix(workspace_root)
        .map(Path::to_path_buf)
        .unwrap_or_else(|_| PathBuf::from(path));
    display.to_string_lossy().replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use std::{borrow::Cow, error::Error, path::Path};

    use cop_i18n::{t, Locale, PluralCount, RenderedMessage};
    use cop_model::{
        Diagnostic, RuleId, ScanResult, ScanStatus, Severity, SourceLocation, SourceSpan,
        ToolErrorKind,
    };
    use serde_json::{from_str, Value};

    use super::{ReportFormat, Reporter};

    fn located_rule(path: &str, line: u32) -> Result<Diagnostic, Box<dyn Error>> {
        let start = SourceLocation::new(path, 0, line, 1)?;
        let end = SourceLocation::new(path, 1, line, 2)?;
        let span = SourceSpan::new(start, end)?;
        let message = t!(
            name: "rule.item_spacing",
            locale: Locale::zh_cn(),
            args: { expected: 1, actual: PluralCount::new(0) }
        )?;
        Ok(
            Diagnostic::rule(RuleId::ItemSpacing, Severity::Error, message)
                .with_package("sample")
                .with_package_manifest_path("/workspace/Cargo.toml")
                .with_target("sample")
                .with_target_kind(vec!["lib".to_owned()])
                .with_target_triple("x86_64-unknown-linux-gnu")
                .with_span(span),
        )
    }

    #[test]
    fn sorts_json_diagnostics_by_relative_path_and_position() -> Result<(), Box<dyn Error>> {
        let result = ScanResult::new(
            ScanStatus::Complete,
            vec![
                located_rule("/workspace/src/z.rs", 1)?,
                located_rule("/workspace/src/a.rs", 7)?,
                located_rule("/workspace/src/a.rs", 1)?,
            ],
            0,
        );

        let rendered = Reporter::render(
            &result,
            Path::new("/workspace"),
            ReportFormat::Json,
            Locale::zh_cn(),
        )?;
        let report = from_str::<Value>(&rendered)?;
        let diagnostics = report["diagnostics"]
            .as_array()
            .ok_or("JSON diagnostics must be an array")?;

        assert_eq!(report["schema_version"], 5);
        assert_eq!(report["locale"], "zh-CN");
        assert_eq!(diagnostics[0]["path"], "src/a.rs");
        assert_eq!(diagnostics[0]["target_triple"], "x86_64-unknown-linux-gnu");
        assert_eq!(diagnostics[0]["start"]["line"], 1);
        assert_eq!(diagnostics[1]["start"]["line"], 7);
        assert_eq!(diagnostics[2]["path"], "src/z.rs");
        assert_eq!(diagnostics[0]["tool_error"], Value::Null);
        assert!(diagnostics[0].get("message_id").is_none());
        assert!(diagnostics[0].get("arguments").is_none());
        Ok(())
    }

    #[test]
    fn renders_human_namespace_and_cfg_context() -> Result<(), Box<dyn Error>> {
        let message = t!(name: "rule.module_file_layout", locale: Locale::zh_cn())?;
        let diagnostic = Diagnostic::rule(RuleId::ModuleFileLayout, Severity::Warning, message)
            .with_namespace("crate::child")
            .with_cfg_condition(r#"feature = "extra""#);
        let result = ScanResult::new(ScanStatus::Complete, vec![diagnostic], 0);

        let rendered = Reporter::render(
            &result,
            Path::new("/workspace"),
            ReportFormat::Human,
            Locale::zh_cn(),
        )?;

        assert!(rendered.contains("warning[module_file_layout]"));
        assert!(rendered.contains("[命名空间: crate::child]"));
        assert!(rendered.contains(r#"[配置条件: feature = "extra"]"#));
        Ok(())
    }

    #[test]
    fn keeps_borrowed_and_parameterized_messages_consistent_in_both_formats(
    ) -> Result<(), Box<dyn Error>> {
        for locale in [Locale::en_us(), Locale::zh_cn()] {
            let borrowed: RenderedMessage = t!(name: "rule.module_file_layout", locale: locale)?;
            let owned: RenderedMessage = t!(
                name: "rule.item_spacing",
                locale: locale,
                args: { expected: 1, actual: PluralCount::new(2) }
            )?;
            assert!(matches!(&borrowed, Cow::Borrowed(_)));
            assert!(matches!(&owned, Cow::Owned(_)));
            let diagnostics = vec![
                Diagnostic::rule(RuleId::ModuleFileLayout, Severity::Warning, borrowed),
                Diagnostic::rule(RuleId::ItemSpacing, Severity::Error, owned),
            ];
            let result = ScanResult::new(ScanStatus::Partial, diagnostics, 0);
            let json =
                Reporter::render(&result, Path::new("/workspace"), ReportFormat::Json, locale)?;
            let json = from_str::<Value>(&json)?;
            let human = Reporter::render(
                &result,
                Path::new("/workspace"),
                ReportFormat::Human,
                locale,
            )?;
            let messages = json["diagnostics"]
                .as_array()
                .ok_or("JSON diagnostics must be an array")?;

            assert_eq!(json["locale"], locale.as_str());
            assert_eq!(messages.len(), 2);
            for diagnostic in messages {
                let message = diagnostic["message"]
                    .as_str()
                    .ok_or("diagnostic message must be a string")?;
                assert!(human.contains(message));
            }
        }
        Ok(())
    }

    #[test]
    fn localizes_scan_status_in_human_summary() -> Result<(), Box<dyn Error>> {
        let result = ScanResult::new(ScanStatus::Partial, Vec::new(), 0);

        let chinese = Reporter::render(
            &result,
            Path::new("/workspace"),
            ReportFormat::Human,
            Locale::zh_cn(),
        )?
        .replace(['\u{2068}', '\u{2069}'], "");
        let english = Reporter::render(
            &result,
            Path::new("/workspace"),
            ReportFormat::Human,
            Locale::en_us(),
        )?
        .replace(['\u{2068}', '\u{2069}'], "");

        assert!(chinese.contains("状态 部分完成"));
        assert!(english.contains("status partial"));
        Ok(())
    }

    #[test]
    fn keeps_error_details_separate_from_the_localized_json_message() -> Result<(), Box<dyn Error>>
    {
        let message = t!(
            name: "config.file_read_error",
            locale: Locale::en_us(),
            args: { path: "cargo-cop.toml" }
        )?;
        let diagnostic = Diagnostic::tool(ToolErrorKind::Configuration, message)
            .with_detail("permission denied");
        let result = ScanResult::new(ScanStatus::Incomplete, vec![diagnostic], 0);

        let rendered = Reporter::render(
            &result,
            Path::new("/workspace"),
            ReportFormat::Json,
            Locale::en_us(),
        )?;
        let report = from_str::<Value>(&rendered)?;
        let diagnostic = &report["diagnostics"][0];
        let message = diagnostic["message"]
            .as_str()
            .ok_or("message must be a string")?
            .replace(['\u{2068}', '\u{2069}'], "");

        assert_eq!(message, "Could not read configuration file cargo-cop.toml");
        assert_eq!(diagnostic["detail"], "permission denied");
        assert!(!message.contains("permission denied"));
        Ok(())
    }
}

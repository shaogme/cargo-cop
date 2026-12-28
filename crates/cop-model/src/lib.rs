mod diagnostic;
mod location;
mod scan;

pub use diagnostic::{
    AnalysisIssueKind, Diagnostic, DiagnosticKind, RuleId, Severity, ToolErrorKind, UnknownRuleId,
};
pub use location::{LocationError, SourceLocation, SourceSpan};
pub use scan::{ScanResult, ScanStatus};

pub struct DiagnosticSchema;

impl DiagnosticSchema {
    pub const fn version() -> u32 {
        5
    }
}

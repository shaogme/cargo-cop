use std::{borrow::Cow, ops::Range};

use cop_analysis::{AnalysisSnapshot, CfgDecision, ExpansionRecord};
use cop_model::{RuleId, SourceSpan};
use cop_syntax::{MacroTokenProvenance, SourceFile, SyntaxNodeKind};

use crate::support::RuleReport;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ProvenanceKind {
    Definition,
    Invocation,
}

struct MappedRange {
    span: SourceSpan,
    kind: ProvenanceKind,
}

pub(super) struct GeneratedDiagnosticSourceMap<'a> {
    snapshot: &'a AnalysisSnapshot,
    expansion: &'a ExpansionRecord,
}

impl<'a> GeneratedDiagnosticSourceMap<'a> {
    pub(super) fn new(snapshot: &'a AnalysisSnapshot, expansion: &'a ExpansionRecord) -> Self {
        Self {
            snapshot,
            expansion,
        }
    }

    pub(super) fn report(
        &self,
        rule_id: RuleId,
        message: impl Into<Cow<'static, str>>,
        bounds: Range<usize>,
    ) -> RuleReport {
        let configured = self
            .expansion
            .virtual_configured()
            .node_for_range(bounds.start, bounds.end);
        let (decision, condition) = configured.map_or((CfgDecision::Unknown, None), |node| {
            (
                node.availability_decision(),
                node.availability_condition()
                    .map(str::to_owned)
                    .or_else(|| self.expansion.effective_cfg().map(str::to_owned)),
            )
        });
        RuleReport::at_span(
            rule_id,
            message.into(),
            self.map_range(self.expansion, bounds.clone(), 0)
                .map_or_else(|| self.expansion.callsite().clone(), |mapped| mapped.span),
        )
        .with_virtual_cfg(decision, condition)
        .with_detail(self.generated_item_detail(&bounds))
    }

    pub(super) fn mapped_span(&self, bounds: Range<usize>) -> Option<SourceSpan> {
        self.map_range(self.expansion, bounds, 0)
            .map(|mapped| mapped.span)
    }

    pub(super) fn generated_item_detail(&self, bounds: &Range<usize>) -> String {
        format!(
            "macro {} generated item {}",
            self.expansion.macro_identity(),
            self.generated_item_ordinal(bounds)
        )
    }

    fn map_range(
        &self,
        expansion: &ExpansionRecord,
        bounds: Range<usize>,
        depth: usize,
    ) -> Option<MappedRange> {
        if depth > 32 || bounds.start >= bounds.end {
            return None;
        }
        let mut mapped = Vec::new();
        for token in expansion.token_provenance().iter().filter(|token| {
            let token_bounds = token.output_bounds();
            token_bounds.start < bounds.end && bounds.start < token_bounds.end
        }) {
            mapped.push(self.map_token(expansion, token.provenance(), depth + 1)?);
        }
        let first = mapped.first()?;
        if mapped.iter().any(|candidate| {
            candidate.kind != first.kind || candidate.span.path() != first.span.path()
        }) {
            return None;
        }
        let start = mapped
            .iter()
            .min_by_key(|candidate| candidate.span.start().byte_offset())?
            .span
            .start()
            .clone();
        let end = mapped
            .iter()
            .max_by_key(|candidate| candidate.span.end().byte_offset())?
            .span
            .end()
            .clone();
        Some(MappedRange {
            span: SourceSpan::new(start, end).ok()?,
            kind: first.kind,
        })
    }

    fn map_token(
        &self,
        expansion: &ExpansionRecord,
        provenance: &MacroTokenProvenance,
        depth: usize,
    ) -> Option<MappedRange> {
        match provenance {
            MacroTokenProvenance::Invocation(bounds) => {
                let source = self.callsite_source(expansion)?;
                Some(MappedRange {
                    span: source.span(bounds.start, bounds.end).ok()?,
                    kind: ProvenanceKind::Invocation,
                })
            }
            MacroTokenProvenance::Definition(bounds)
            | MacroTokenProvenance::DefinitionCrate { bounds, .. } => {
                if let Some(source) = expansion.macro_definition_source() {
                    return Some(MappedRange {
                        span: source.span(bounds.start, bounds.end).ok()?,
                        kind: ProvenanceKind::Definition,
                    });
                }
                let parent_id = expansion.macro_definition_expansion_id()?;
                let parent = self
                    .snapshot
                    .expansions()
                    .iter()
                    .find(|candidate| candidate.id() == parent_id)?;
                self.map_range(parent, bounds.clone(), depth + 1)
            }
            MacroTokenProvenance::DefinitionSource {
                bounds,
                source: Some(source),
            } => {
                if source.path() == expansion.virtual_source().source().path() {
                    return self.map_range(expansion, bounds.clone(), depth + 1);
                }
                if let Some(parent) =
                    self.snapshot.expansions().iter().find(|candidate| {
                        candidate.virtual_source().source().path() == source.path()
                    })
                {
                    return self.map_range(parent, bounds.clone(), depth + 1);
                }
                Some(MappedRange {
                    span: source.span(bounds.start, bounds.end).ok()?,
                    kind: ProvenanceKind::Definition,
                })
            }
            MacroTokenProvenance::DefinitionSource { source: None, .. } => None,
            MacroTokenProvenance::Composite { .. } => None,
        }
    }

    fn callsite_source(&self, expansion: &ExpansionRecord) -> Option<&SourceFile> {
        self.snapshot
            .modules()
            .iter()
            .find(|module| {
                module.context_index() == expansion.context_index()
                    && module.target_name() == expansion.target_name()
                    && module.file_path() == expansion.callsite().start().path()
            })
            .map(|module| module.parse_output().source())
    }

    fn generated_item_ordinal(&self, bounds: &Range<usize>) -> usize {
        let output = self.expansion.virtual_source();
        let Some(mut node) = output
            .syntax_nodes()
            .iter()
            .filter(|node| {
                node.item_syntax().is_some()
                    && node.start() <= bounds.start
                    && bounds.end <= node.end()
            })
            .min_by_key(|node| node.end().saturating_sub(node.start()))
        else {
            return 0;
        };
        loop {
            let Some(parent_id) = node.parent() else {
                return 0;
            };
            let Some(parent) = output.node(parent_id) else {
                return 0;
            };
            if parent.kind() == SyntaxNodeKind::Crate {
                return output
                    .projected_scope_children(parent_id)
                    .iter()
                    .position(|candidate| candidate.id() == node.id())
                    .map_or(0, |index| index + 1);
            }
            node = parent;
        }
    }
}

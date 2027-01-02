mod attributes;
mod block;
mod declarations;
mod expression;
mod generic_parameters;
mod items;
mod parameters;
mod path;
mod patterns;
mod token_cursor;
mod types;
mod use_tree;
mod where_clause;

use cop_i18n::{t, RenderError};

use crate::{
    ast::{
        AstFactory, AstNodeId, AttributeMeta, AttributeMetaKind, ItemExpansion, ParseIssue,
        ParseIssueCode, ParseIssueKind, ParseOutput, ParseOutputParts, SyntaxNode, SyntaxNodeKind,
    },
    recovery::Recovery,
    MacroProfileBinding, RustEdition, RustLexer, SourceFile,
};

use self::items::{Parser, ParserInput};

/// Controls syntax parsing and supplies any identities resolved by a caller.
///
/// Without bindings, macro inputs are retained as opaque token trees.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParseOptions {
    edition: String,
    macro_profiles: Vec<MacroProfileBinding>,
}

impl ParseOptions {
    /// Create parser options for a Rust edition.
    pub fn new(edition: impl Into<String>) -> Self {
        Self {
            edition: edition.into(),
            macro_profiles: Vec::new(),
        }
    }

    /// Attach identity-resolved macro profiles to the calls at these source ranges.
    pub fn with_macro_input_bindings(mut self, bindings: Vec<MacroProfileBinding>) -> Self {
        self.macro_profiles = bindings;
        self
    }

    pub fn edition(&self) -> &str {
        &self.edition
    }

    fn rust_edition(&self) -> Option<RustEdition> {
        RustEdition::parse(&self.edition)
    }
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self::new("2021")
    }
}

pub struct RustParser;

impl RustParser {
    /// Parse a generated sequence of items and report whether every item subtree is supported.
    ///
    /// Item macro invocations remain in the returned tree so callers can resolve and expand them
    /// recursively before committing the expansion.
    pub fn parse_item_expansion(
        source: SourceFile,
        options: ParseOptions,
    ) -> Result<ItemExpansion, RenderError> {
        Self::parse_item_expansion_with_macro_input_bindings(source, options, Vec::new())
    }

    /// Parse generated items with identities already resolved for their item macro calls.
    pub fn parse_item_expansion_with_macro_input_bindings(
        source: SourceFile,
        options: ParseOptions,
        bindings: Vec<MacroProfileBinding>,
    ) -> Result<ItemExpansion, RenderError> {
        Self::parse_structure_with_macro_input_bindings(source, options, bindings)
            .map(ItemExpansion::new)
    }

    /// Parse a source file, applying only the explicitly supplied macro profiles.
    pub fn parse(source: SourceFile, options: ParseOptions) -> Result<ParseOutput, RenderError> {
        Self::parse_with_diagnostic_policy(source, options, false)
    }

    /// Parse module structure before macro identities are available.
    ///
    /// Macro inputs stay opaque and their final coverage diagnostics are deferred until a
    /// caller reparses with identity-resolved profile bindings.
    pub fn parse_structure(
        source: SourceFile,
        options: ParseOptions,
    ) -> Result<ParseOutput, RenderError> {
        Self::parse_structure_with_macro_input_bindings(source, options, Vec::new())
    }

    /// Parse module structure while applying resolved macro input bindings.
    ///
    /// Unbound macro diagnostics remain deferred so callers can resolve calls in
    /// later structural passes without reporting virtual source locations.
    pub fn parse_structure_with_macro_input_bindings(
        source: SourceFile,
        options: ParseOptions,
        bindings: Vec<MacroProfileBinding>,
    ) -> Result<ParseOutput, RenderError> {
        Self::parse_with_diagnostic_policy(
            source,
            options.with_macro_input_bindings(bindings),
            true,
        )
    }

    fn parse_with_diagnostic_policy(
        source: SourceFile,
        options: ParseOptions,
        defer_opaque_macro_diagnostics: bool,
    ) -> Result<ParseOutput, RenderError> {
        let edition = options.rust_edition();
        let lexed = RustLexer::lex_for_edition(&source, edition)?;
        let mut issues = lexed
            .issues()
            .iter()
            .map(ParseIssue::from)
            .collect::<Vec<_>>();
        let mut ast_nodes = Vec::new();
        let root_id = AstFactory::push_ast_node(
            &mut ast_nodes,
            None,
            SyntaxNodeKind::Crate,
            0..source.len(),
            Vec::new(),
        );
        let inner_attributes = if let Some(edition) = edition {
            let mut parser = Parser::new(ParserInput {
                source: &source,
                tokens: lexed.tokens(),
                edition,
                cursor: 0,
                issues,
                ast_nodes,
                macro_profiles: &options.macro_profiles,
                defer_opaque_macro_diagnostics,
            });
            let scope = parser.parse_items(false, root_id);
            let (parsed_nodes, parsed_issues) = parser.into_parts();
            ast_nodes = parsed_nodes;
            issues = parsed_issues;
            scope.inner_attributes
        } else {
            issues.push(AstFactory::parse_issue(
                ParseIssueKind::UnsupportedEdition,
                0..0,
                t!(name: "syntax.unsupported_edition", args: { edition: options.edition() }),
            ));
            Vec::new()
        };
        if edition == Some(RustEdition::E2024) {
            Self::record_unsafe_attribute_issues(&ast_nodes, &mut issues);
        }
        issues.extend(Recovery::delimiter_issues(lexed.tokens()));
        if defer_opaque_macro_diagnostics {
            issues.retain(|issue| issue.code() != ParseIssueCode::OpaqueMacroInput);
        }
        issues.sort_by(|left, right| {
            left.start()
                .cmp(&right.start())
                .then_with(|| left.end().cmp(&right.end()))
        });
        issues.dedup_by(|left, right| {
            left.code() == right.code()
                && left.start() == right.start()
                && left.end() == right.end()
        });
        Self::record_uncovered_ranges(&mut ast_nodes, root_id, &issues);
        AstFactory::assign_issue_sources(&ast_nodes, &mut issues);
        AstFactory::update_ast_node(
            &mut ast_nodes,
            root_id,
            SyntaxNodeKind::Crate,
            0..source.len(),
            inner_attributes,
        );
        AstFactory::apply_issues(&mut ast_nodes, &issues);
        for issue in &issues {
            issue.message()?;
        }
        let coverage = ast_nodes
            .iter()
            .map(SyntaxNode::coverage)
            .fold(Recovery::coverage_for(&issues), AstFactory::merge_coverage);
        Ok(ParseOutput::new(ParseOutputParts {
            source,
            lexed,
            ast_nodes,
            issues,
            coverage,
        }))
    }

    fn record_uncovered_ranges(
        ast_nodes: &mut Vec<SyntaxNode>,
        root_id: AstNodeId,
        issues: &[ParseIssue],
    ) {
        for issue in issues.iter().filter(|issue| issue.has_unparsed_syntax()) {
            if ast_nodes.iter().any(|node| {
                node.kind() == SyntaxNodeKind::Opaque
                    && node.start() <= issue.start()
                    && issue.end() <= node.end()
            }) {
                continue;
            }
            let parent = ast_nodes
                .iter()
                .filter(|node| {
                    node.kind() != SyntaxNodeKind::Opaque
                        && node.start() <= issue.start()
                        && issue.end() <= node.end()
                })
                .min_by_key(|node| node.end().saturating_sub(node.start()))
                .map_or(root_id, SyntaxNode::id);
            AstFactory::push_ast_node(
                ast_nodes,
                Some(parent),
                SyntaxNodeKind::Opaque,
                issue.start()..issue.end(),
                Vec::new(),
            );
        }
    }

    fn record_unsafe_attribute_issues(ast_nodes: &[SyntaxNode], issues: &mut Vec<ParseIssue>) {
        for attribute in ast_nodes.iter().flat_map(SyntaxNode::attributes) {
            let requires_unsafe = matches!(
                attribute.path(),
                [name] if matches!(name.as_str(), "no_mangle" | "export_name" | "link_section")
            );
            let wrapped = if attribute.path() == ["unsafe"] {
                matches!(attribute.meta().kind(), AttributeMetaKind::List(items)
                if items.iter().any(|item| {
                    item.meta().is_some_and(|meta| Self::is_unsafe_attribute_name(meta.path()))
                }))
            } else {
                false
            };
            let unwrapped_conditional = attribute.path().len() == 1
                && attribute.path()[0] == "cfg_attr"
                && attribute
                    .meta()
                    .arguments()
                    .iter()
                    .skip(1)
                    .filter_map(|argument| argument.meta())
                    .any(Self::contains_unwrapped_unsafe_attribute);
            if (!requires_unsafe || wrapped) && !unwrapped_conditional {
                continue;
            }
            issues.push(AstFactory::parse_issue(
                ParseIssueKind::UnexpectedToken,
                attribute.start()..attribute.end(),
                t!("syntax.parse_error_unexpected_token"),
            ));
        }
    }

    fn is_unsafe_attribute_name(path: &[String]) -> bool {
        matches!(
            path,
            [name] if matches!(name.as_str(), "no_mangle" | "export_name" | "link_section")
        )
    }

    fn contains_unwrapped_unsafe_attribute(meta: &AttributeMeta) -> bool {
        if Self::is_unsafe_attribute_name(meta.path()) {
            return true;
        }
        meta.name() == Some("cfg_attr")
            && meta
                .arguments()
                .iter()
                .skip(1)
                .filter_map(|argument| argument.meta())
                .any(Self::contains_unwrapped_unsafe_attribute)
    }
}

mod budget;
mod contexts;
mod item_collection;
mod nested;

pub(super) use budget::{CallsiteKey, ExpansionBudget};

use std::{
    cmp::Reverse,
    collections::BTreeSet,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

use cop_cargo::TargetContext;
use cop_i18n::RenderError;
use cop_model::SourceSpan;
use cop_syntax::{
    AstNodeId, ItemExpansionCoverage, ItemSyntaxKind, MacroExpander, MacroExpansionFailure,
    MacroExpansionToken, MacroInputParseResult, MacroInvocation, MacroMatcherBinding,
    MacroMatcherOutcome, MacroProfileBinding, MacroTokenProvenance, ParseOptions, ParseOutput,
    RustParser, SourceFile, SyntaxNode, SyntaxNodeKind,
};

use self::{
    budget::{ExpansionIdentity, ExpansionIdentityData},
    contexts::ExpansionContextResolver,
    item_collection::{ItemCollection, ItemCollectionWalker},
    nested::{
        NestedExpansionBudget, NestedExpansionContext, NestedExpansionContextData,
        NestedMacroBinding, NestedMacroExpander,
    },
};
use crate::{
    analysis::WorkspaceMacroCatalog,
    macro_resolver::{ExpansionMacroRequest, MacroResolver},
    symbol_index::SymbolRecord,
    CfgDecision, ConfiguredAst, ModuleNode,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExpansionOrigin {
    macro_identity: String,
    expansion_id: String,
    callsite: SourceSpan,
    generated_item_ordinal: usize,
    expansion_depth: usize,
}

impl ExpansionOrigin {
    pub fn expansion_id(&self) -> &str {
        &self.expansion_id
    }

    pub fn macro_identity(&self) -> &str {
        &self.macro_identity
    }

    pub fn callsite(&self) -> &SourceSpan {
        &self.callsite
    }

    pub fn generated_item_ordinal(&self) -> usize {
        self.generated_item_ordinal
    }

    pub fn expansion_depth(&self) -> usize {
        self.expansion_depth
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct GeneratedModule {
    pub(super) origin: ExpansionOrigin,
    pub(super) name: String,
    pub(super) namespace: Vec<String>,
    pub(super) default_module_dir: PathBuf,
    pub(super) path_attribute_base: PathBuf,
    pub(super) path: Option<String>,
    pub(super) cfg_condition: Option<String>,
    pub(super) no_implicit_prelude: bool,
    pub(super) macro_use_context: bool,
    pub(super) inherited_macro_definitions: BTreeSet<String>,
    pub(super) parent_source_instance: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AstScopeIdentity {
    source_instance: usize,
    node_id: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExpansionLexicalScopeKind {
    Module,
    Block,
    Associated,
    Foreign,
}

impl AstScopeIdentity {
    pub fn source_instance(&self) -> usize {
        self.source_instance
    }

    pub fn node_id(&self) -> usize {
        self.node_id
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct InlineModuleScope {
    bounds: Range<usize>,
    name: String,
    block_local: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExpansionRecord {
    id: String,
    macro_identity: String,
    callsite: SourceSpan,
    target_triple: String,
    context_index: usize,
    target_name: String,
    module_namespace: Vec<String>,
    module_directory: Option<PathBuf>,
    lexical_scope: AstScopeIdentity,
    lexical_scope_kind: ExpansionLexicalScopeKind,
    associated_namespace: Option<Vec<String>>,
    lexical_scope_bounds: Range<usize>,
    callsite_node_id: AstNodeId,
    effective_cfg: Option<String>,
    virtual_source: Arc<ParseOutput>,
    virtual_configured: ConfiguredAst,
    inline_module_scopes: Vec<InlineModuleScope>,
    token_provenance: Vec<MacroExpansionToken>,
    macro_definition_source: Option<Arc<SourceFile>>,
    macro_definition_expansion_id: Option<String>,
    item_count: usize,
    provider_resolution_root: Option<String>,
    provider_resolution_symbols: Vec<SymbolRecord>,
    parent_expansion: Option<String>,
    expansion_depth: usize,
}

impl ExpansionRecord {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn macro_identity(&self) -> &str {
        &self.macro_identity
    }

    pub fn callsite(&self) -> &SourceSpan {
        &self.callsite
    }

    pub fn module_namespace(&self) -> &[String] {
        &self.module_namespace
    }

    pub fn context_index(&self) -> usize {
        self.context_index
    }

    pub fn target_name(&self) -> &str {
        &self.target_name
    }

    pub fn target_triple(&self) -> &str {
        &self.target_triple
    }

    pub fn module_directory(&self) -> Option<&Path> {
        self.module_directory.as_deref()
    }

    pub fn lexical_scope(&self) -> AstScopeIdentity {
        self.lexical_scope
    }

    pub fn callsite_node_id(&self) -> AstNodeId {
        self.callsite_node_id
    }

    pub fn lexical_scope_is_module(&self) -> bool {
        self.lexical_scope_kind == ExpansionLexicalScopeKind::Module
    }

    pub fn lexical_scope_kind(&self) -> ExpansionLexicalScopeKind {
        self.lexical_scope_kind
    }

    pub fn associated_namespace(&self) -> Option<&[String]> {
        self.associated_namespace.as_deref()
    }

    pub fn lexical_scope_bounds(&self) -> Range<usize> {
        self.lexical_scope_bounds.clone()
    }

    pub fn effective_cfg(&self) -> Option<&str> {
        self.effective_cfg.as_deref()
    }

    pub fn provider_resolution_root(&self) -> Option<&str> {
        self.provider_resolution_root.as_deref()
    }

    pub fn provider_resolution_symbols(&self) -> &[SymbolRecord] {
        &self.provider_resolution_symbols
    }

    pub fn parent_expansion(&self) -> Option<&str> {
        self.parent_expansion.as_deref()
    }

    pub fn virtual_source(&self) -> &ParseOutput {
        &self.virtual_source
    }

    pub fn virtual_configured(&self) -> &ConfiguredAst {
        &self.virtual_configured
    }

    pub fn token_provenance(&self) -> &[MacroExpansionToken] {
        &self.token_provenance
    }

    pub fn macro_definition_source(&self) -> Option<&SourceFile> {
        self.macro_definition_source.as_deref()
    }

    pub fn macro_definition_expansion_id(&self) -> Option<&str> {
        self.macro_definition_expansion_id.as_deref()
    }

    pub fn item_count(&self) -> usize {
        self.item_count
    }

    pub fn expansion_depth(&self) -> usize {
        self.expansion_depth
    }

    pub fn module_namespace_for_node(&self, node_id: AstNodeId) -> Vec<String> {
        let mut inline_modules = Vec::new();
        let mut current = self
            .virtual_source
            .node(node_id)
            .and_then(SyntaxNode::parent);
        while let Some(id) = current {
            let Some(node) = self.virtual_source.node(id) else {
                break;
            };
            if let Some(item) = node.item_syntax() {
                if let ItemSyntaxKind::Module { name, inline: true } = item.kind() {
                    inline_modules.push(InlineModuleScope {
                        bounds: node.start()..node.end(),
                        name: name.clone(),
                        block_local: LocalModuleNamespace::is_block_local_module(
                            &self.virtual_source,
                            node,
                            self.lexical_scope_kind == ExpansionLexicalScopeKind::Block,
                        ),
                    });
                }
            }
            current = node.parent();
        }
        inline_modules.reverse();
        self.namespace_for_inline_modules(inline_modules)
    }

    pub(crate) fn local_module_namespace(&self, node_id: AstNodeId) -> Option<Vec<String>> {
        let node = self.virtual_source.node(node_id)?;
        let item = node.item_syntax()?;
        let ItemSyntaxKind::Module { name, .. } = item.kind() else {
            return None;
        };
        let mut namespace = self.module_namespace_for_node(node_id);
        if LocalModuleNamespace::is_block_local_module(
            &self.virtual_source,
            node,
            self.lexical_scope_kind == ExpansionLexicalScopeKind::Block,
        ) {
            namespace.push(LocalModuleNamespace::segment(self.id(), node.start()));
        }
        namespace.push(name.clone());
        Some(namespace)
    }

    fn namespace_for_inline_modules(
        &self,
        inline_modules: impl IntoIterator<Item = InlineModuleScope>,
    ) -> Vec<String> {
        let mut namespace = self.module_namespace.clone();
        for scope in inline_modules {
            if scope.block_local {
                namespace.push(LocalModuleNamespace::segment(self.id(), scope.bounds.start));
            }
            namespace.push(scope.name);
        }
        namespace
    }

    pub fn module_namespace_for_range(&self, bounds: Range<usize>) -> Vec<String> {
        self.namespace_for_inline_modules(
            self.inline_module_scopes
                .iter()
                .filter(|scope| {
                    scope.bounds.start <= bounds.start && bounds.end <= scope.bounds.end
                })
                .cloned(),
        )
    }
}

pub(super) struct LocalModuleNamespace;

impl LocalModuleNamespace {
    pub(super) fn segment(expansion_id: &str, node_start: usize) -> String {
        format!("\0cop-local-module:{expansion_id}:{node_start}")
    }

    pub(super) fn is_block_local_module(
        output: &ParseOutput,
        node: &SyntaxNode,
        expansion_root_is_block: bool,
    ) -> bool {
        if expansion_root_is_block
            && node.parent().is_some_and(|parent| {
                output
                    .node(parent)
                    .is_some_and(|ancestor| ancestor.kind() == SyntaxNodeKind::Crate)
            })
        {
            return true;
        }
        let mut current = node.parent();
        while let Some(id) = current {
            let Some(ancestor) = output.node(id) else {
                return false;
            };
            if ancestor.kind() == SyntaxNodeKind::Block {
                return true;
            }
            if ancestor
                .item_syntax()
                .is_some_and(|item| matches!(item.kind(), ItemSyntaxKind::Module { .. }))
            {
                return false;
            }
            current = ancestor.parent();
        }
        false
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct ExpansionBatch {
    pub(super) records: Vec<ExpansionRecord>,
    pub(super) modules: Vec<GeneratedModule>,
    pub(super) complete_calls: BTreeSet<CallsiteKey>,
    pub(super) limited_calls: BTreeSet<CallsiteKey>,
}

pub(super) struct MacroExpansionCollector;

pub(super) struct ExpansionCollectionContext<'a> {
    pub(super) module: &'a ModuleNode,
    pub(super) target: &'a TargetContext,
    pub(super) all_modules: &'a [ModuleNode],
    pub(super) all_expansions: &'a [ExpansionRecord],
    pub(super) workspace_macro_catalog: Option<&'a WorkspaceMacroCatalog>,
}

impl MacroExpansionCollector {
    pub(super) fn collect(
        context: ExpansionCollectionContext<'_>,
        budget: &mut ExpansionBudget,
        seen_expansion_ids: &mut BTreeSet<String>,
    ) -> Result<ExpansionBatch, RenderError> {
        let ExpansionCollectionContext {
            module,
            target,
            all_modules,
            all_expansions,
            workspace_macro_catalog,
        } = context;
        let mut batch = ExpansionBatch::default();
        for node in module.parse_output().syntax_nodes() {
            let invocation = match node.item_syntax().map(|item| item.kind()) {
                Some(ItemSyntaxKind::Macro(invocation)) => Some(invocation),
                _ if Self::is_foreign_macro_invocation(module.parse_output(), node) => {
                    node.macro_invocation()
                }
                _ => None,
            };
            let Some(invocation) = invocation else {
                continue;
            };
            if !Self::node_belongs_to_scope(module.parse_output(), node, module.scope_id()) {
                continue;
            }
            let callsite_key = CallsiteKey {
                file_path: module.file_path().to_path_buf(),
                start: invocation.start(),
                end: invocation.end(),
            };
            let parent_expansion = module
                .expansion_origin()
                .map(|origin| origin.expansion_id().to_owned());
            let expansion_depth = module
                .expansion_origin()
                .map_or(0, |origin| origin.expansion_depth().saturating_add(1));
            if expansion_depth > NestedMacroExpander::chain_limit() {
                batch.limited_calls.insert(callsite_key);
                continue;
            }
            let Some(configured) = module.configured_ast().node(node.id()) else {
                batch.limited_calls.insert(callsite_key);
                continue;
            };
            match configured.availability_decision() {
                CfgDecision::False => continue,
                CfgDecision::Unknown => {
                    batch.limited_calls.insert(callsite_key);
                    continue;
                }
                CfgDecision::True => {}
            }
            let Some(resolved) =
                module
                    .configured_ast()
                    .resolved_macros()
                    .iter()
                    .find(|resolved| {
                        resolved.binding().call_bounds() == (invocation.start()..invocation.end())
                    })
            else {
                batch.limited_calls.insert(callsite_key);
                continue;
            };
            let Some(binding) = Self::program(resolved.binding()) else {
                if Self::specific_matcher_failure(invocation.input().status()) {
                    continue;
                }
                if matches!(
                    invocation.input().status(),
                    MacroInputParseResult::Parsed(_)
                        | MacroInputParseResult::Limited(_)
                        | MacroInputParseResult::InvalidGrammar
                        | MacroInputParseResult::CfgCandidate(_)
                ) {
                    continue;
                }
                batch.limited_calls.insert(callsite_key);
                continue;
            };
            let (macro_definition_source, macro_definition_expansion_id) =
                ExpansionContextResolver::macro_definition_source(
                    resolved,
                    module,
                    all_modules,
                    workspace_macro_catalog,
                );
            let macro_identity = Self::macro_identity(
                &binding,
                module.source_instance(),
                resolved.canonical_path(),
            );
            let id = ExpansionIdentity::new(ExpansionIdentityData {
                macro_identity: &macro_identity,
                context_index: module.context_index(),
                compilation_unit_id: target.compilation_unit_id(),
                target_name: target.name(),
                target_triple: target.target_triple(),
                source_instance: module.source_instance(),
                callsite_start: invocation.start(),
                callsite_end: invocation.end(),
                scope_node_id: node.parent().map_or(0, |parent| parent.index()),
            })
            .stable_id();
            if seen_expansion_ids.contains(&id) {
                continue;
            }
            if !budget.begin_call() {
                batch.limited_calls.insert(callsite_key);
                continue;
            }
            seen_expansion_ids.insert(id.clone());
            let callsite = module
                .parse_output()
                .source()
                .span(invocation.start(), invocation.end())
                .ok();
            let Some(callsite) = callsite else {
                batch.limited_calls.insert(callsite_key);
                continue;
            };
            let mut expansion = match MacroExpander::expand(
                &binding,
                invocation.input(),
                module.parse_output().source(),
                binding.definition_crate_root(),
            ) {
                Ok(expansion) => expansion,
                Err(failure) => {
                    budget.charge(0, 0, 1, 0);
                    if Self::requires_expansion_warning(&failure) {
                        batch.limited_calls.insert(callsite_key);
                    }
                    continue;
                }
            };
            let uses_definition_crate = expansion.tokens().iter().any(|token| {
                matches!(
                    token.provenance(),
                    MacroTokenProvenance::DefinitionCrate { .. }
                )
            });
            let mut provider_resolution_root = None;
            let mut provider_resolution_symbols = Vec::new();
            if uses_definition_crate {
                if let Some(provider) = binding.provider_context() {
                    let Some(symbols) = workspace_macro_catalog
                        .and_then(|catalog| catalog.provider_resolution_symbols(provider))
                    else {
                        budget.charge(
                            expansion.text().len(),
                            expansion.tokens().len(),
                            expansion.operation_count(),
                            0,
                        );
                        batch.limited_calls.insert(callsite_key);
                        continue;
                    };
                    let root = provider_root_identifier(provider.stable_identity());
                    expansion.resolve_definition_crate(&root);
                    provider_resolution_root = Some(root);
                    provider_resolution_symbols = symbols.to_vec();
                } else {
                    expansion.resolve_definition_crate("crate");
                }
            }
            if !budget.charge(
                expansion.text().len(),
                expansion.tokens().len(),
                expansion.operation_count(),
                0,
            ) {
                batch.limited_calls.insert(callsite_key);
                continue;
            }
            let virtual_path = PathBuf::from(format!("<macro-expansion:{id}>"));
            let parsed_expansion = RustParser::parse_item_expansion(
                SourceFile::new(virtual_path, expansion.text()),
                ParseOptions::new(target.edition()),
            )?;
            if parsed_expansion.coverage() != ItemExpansionCoverage::Complete
                || !ExpansionBudget::item_count_within_limit(parsed_expansion.item_count())
            {
                budget.charge(0, 0, parsed_expansion.item_count(), 0);
                batch.limited_calls.insert(callsite_key);
                continue;
            }
            let virtual_output = Arc::new(parsed_expansion.into_output());
            let mut item_limit = ExpansionBudget::item_limit();
            let mut item_ordinal = 0;
            let lexical_scope_id =
                Self::nearest_scope(module.parse_output(), node).unwrap_or(module.scope_id());
            let (lexical_scope_kind, associated_namespace) =
                ExpansionContextResolver::lexical_scope(module, lexical_scope_id);
            let lexical_scope_bounds = module
                .parse_output()
                .node(lexical_scope_id)
                .map_or(0..0, |scope| scope.start()..scope.end());
            let mut expansion_limited = false;
            let mut generated_modules = Vec::new();
            let expansion_cfg = configured.availability_condition().map(str::to_owned);
            let nested_budget = NestedExpansionBudget::new(
                budget.remaining_output_bytes(),
                budget.remaining_output_tokens(),
                budget
                    .remaining_operations()
                    .saturating_sub(virtual_output.syntax_nodes().len()),
            );
            let macro_resolver =
                |virtual_output: &ParseOutput,
                 virtual_configured: &ConfiguredAst,
                 virtual_node_id: AstNodeId,
                 nested_invocation: &MacroInvocation| {
                    let profile = MacroResolver::resolve_expansion_call(ExpansionMacroRequest {
                        module,
                        callsite_node_id: node.id(),
                        virtual_node_id,
                        virtual_output,
                        virtual_configured,
                        invocation: nested_invocation,
                        modules: all_modules,
                        target,
                        workspace_macro_catalog,
                    })?;
                    let definition_source =
                        ExpansionContextResolver::nested_macro_definition_source(
                            &profile,
                            module,
                            all_modules,
                            all_expansions,
                            workspace_macro_catalog,
                        );
                    Some(NestedMacroBinding::new(profile, definition_source))
                };
            let nested = NestedMacroExpander::expand(
                virtual_output,
                expansion.tokens().to_vec(),
                NestedExpansionContext::new(NestedExpansionContextData {
                    target,
                    definition_crate_root: module.package_name(),
                    cfg_condition: expansion_cfg.as_deref(),
                    macro_use_context: module.macro_use_context(),
                    inherited_macro_definitions: module.inherited_macro_definitions().clone(),
                    budget: nested_budget,
                    macro_resolver: &macro_resolver,
                }),
            )?;
            let virtual_output = nested.output().clone();
            let virtual_configured = ConfiguredAst::project(
                &virtual_output,
                target,
                expansion_cfg.as_deref(),
                module.macro_use_context(),
                module.inherited_macro_definitions().clone(),
            );
            ItemCollectionWalker::collect_scope_items(
                &virtual_output,
                &virtual_configured,
                virtual_output
                    .syntax_nodes()
                    .iter()
                    .find(|candidate| candidate.kind() == SyntaxNodeKind::Crate)
                    .map(SyntaxNode::id)
                    .expect("expansion parse has a crate node"),
                ItemCollection {
                    callsite: &callsite,
                    macro_identity: &macro_identity,
                    expansion_id: &id,
                    module,
                    namespace: module.namespace().to_vec(),
                    default_module_dir: module
                        .module_dir()
                        .unwrap_or_else(|| module.file_path().parent().unwrap_or(Path::new(".")))
                        .to_path_buf(),
                    path_attribute_base: if module.is_inline() {
                        module
                            .module_dir()
                            .map(Path::to_path_buf)
                            .unwrap_or_else(|| {
                                module
                                    .file_path()
                                    .parent()
                                    .unwrap_or(Path::new("."))
                                    .to_path_buf()
                            })
                    } else {
                        module
                            .file_path()
                            .parent()
                            .unwrap_or(Path::new("."))
                            .to_path_buf()
                    },
                    next_ordinal: &mut item_ordinal,
                    item_limit: &mut item_limit,
                    limited: &mut expansion_limited,
                    modules: &mut generated_modules,
                    lexical_scope_kind,
                    expansion_root_is_block: lexical_scope_kind == ExpansionLexicalScopeKind::Block,
                },
            );
            if module.is_inline() && module.module_dir().is_none() && !generated_modules.is_empty()
            {
                expansion_limited = true;
            }
            expansion_limited |= nested.is_limited();
            let operation_count = nested
                .operation_count()
                .saturating_add(virtual_output.syntax_nodes().len());
            let item_count = virtual_output
                .syntax_nodes()
                .iter()
                .filter(|candidate| candidate.item_syntax().is_some())
                .count();
            if !ExpansionBudget::item_count_within_limit(item_count) {
                expansion_limited = true;
            }
            let overlay_item_count = if expansion_limited { 0 } else { item_count };
            if !budget.charge(
                nested.output_bytes(),
                nested.token_count(),
                operation_count,
                overlay_item_count,
            ) || expansion_limited
            {
                batch.limited_calls.insert(callsite_key);
                continue;
            }
            let mut inline_module_scopes = virtual_output
                .syntax_nodes()
                .iter()
                .filter_map(|node| {
                    let item = node.item_syntax()?;
                    let ItemSyntaxKind::Module { name, inline: true } = item.kind() else {
                        return None;
                    };
                    Some(InlineModuleScope {
                        bounds: node.start()..node.end(),
                        name: name.clone(),
                        block_local: LocalModuleNamespace::is_block_local_module(
                            &virtual_output,
                            node,
                            lexical_scope_kind == ExpansionLexicalScopeKind::Block,
                        ),
                    })
                })
                .collect::<Vec<_>>();
            inline_module_scopes
                .sort_by_key(|scope| Reverse(scope.bounds.end.saturating_sub(scope.bounds.start)));
            batch.complete_calls.insert(callsite_key);
            batch.modules.extend(generated_modules);
            batch.records.push(ExpansionRecord {
                id,
                macro_identity,
                callsite,
                target_triple: target.target_triple().to_owned(),
                context_index: module.context_index(),
                target_name: module.target_name().to_owned(),
                module_namespace: module.namespace().to_vec(),
                module_directory: module.module_dir().map(Path::to_path_buf),
                lexical_scope: AstScopeIdentity {
                    source_instance: module.source_instance(),
                    node_id: lexical_scope_id.index(),
                },
                lexical_scope_kind,
                associated_namespace,
                lexical_scope_bounds,
                callsite_node_id: node.id(),
                effective_cfg: expansion_cfg,
                virtual_source: virtual_output,
                virtual_configured,
                inline_module_scopes,
                token_provenance: nested.token_provenance().to_vec(),
                macro_definition_source,
                macro_definition_expansion_id,
                item_count,
                provider_resolution_root,
                provider_resolution_symbols,
                parent_expansion,
                expansion_depth,
            });
        }
        Ok(batch)
    }

    fn program(binding: &MacroProfileBinding) -> Option<MacroMatcherBinding> {
        binding
            .local_definition()
            .map(|local| local.matcher_binding())
            .or_else(|| binding.matcher_definition().cloned())
    }

    fn node_belongs_to_scope(output: &ParseOutput, node: &SyntaxNode, scope_id: AstNodeId) -> bool {
        let mut current = node.parent();
        while let Some(id) = current {
            if id == scope_id {
                return true;
            }
            current = output.node(id).and_then(SyntaxNode::parent);
        }
        false
    }

    pub(super) fn is_foreign_macro_invocation(output: &ParseOutput, node: &SyntaxNode) -> bool {
        if node.kind() != SyntaxNodeKind::Macro {
            return false;
        }
        node.parent()
            .and_then(|id| output.node(id))
            .and_then(SyntaxNode::parent)
            .and_then(|id| output.node(id))
            .and_then(SyntaxNode::item_syntax)
            .is_some_and(|item| matches!(item.kind(), ItemSyntaxKind::ExternBlock { .. }))
    }

    fn nearest_scope(output: &ParseOutput, node: &SyntaxNode) -> Option<AstNodeId> {
        let mut current = node.parent();
        while let Some(id) = current {
            let ancestor = output.node(id)?;
            if matches!(
                ancestor.kind(),
                SyntaxNodeKind::Scope | SyntaxNodeKind::Block
            ) {
                return Some(id);
            }
            current = ancestor.parent();
        }
        None
    }

    fn macro_identity(
        binding: &MacroMatcherBinding,
        source_instance: usize,
        canonical_path: &str,
    ) -> String {
        if let Some(provider) = binding.provider_context() {
            return provider.stable_identity().to_owned();
        }
        format!("local:{source_instance}:{canonical_path}")
    }

    fn specific_matcher_failure(status: &MacroInputParseResult) -> bool {
        matches!(
            status,
            MacroInputParseResult::Matcher(
                MacroMatcherOutcome::NoArm
                    | MacroMatcherOutcome::Ambiguous
                    | MacroMatcherOutcome::MatcherLimited { .. }
                    | MacroMatcherOutcome::BudgetExceeded
            )
        )
    }

    fn requires_expansion_warning(failure: &MacroExpansionFailure) -> bool {
        matches!(
            failure,
            MacroExpansionFailure::InputUnavailable
                | MacroExpansionFailure::InvalidRepetition
                | MacroExpansionFailure::InvalidTranscriber
                | MacroExpansionFailure::UnsupportedTranscriber
                | MacroExpansionFailure::OutputBudgetExceeded
        )
    }
}

fn provider_root_identifier(stable_identity: &str) -> String {
    let first = stable_identity
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        });
    let second = stable_identity
        .bytes()
        .fold(0x8422_2325_cbf2_9ce4_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        });
    format!("__cop_provider_{first:016x}{second:016x}")
}

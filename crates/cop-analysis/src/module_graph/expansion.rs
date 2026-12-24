mod nested;

use std::{
    collections::BTreeSet,
    fs::canonicalize,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

use cop_cargo::TargetContext;
use cop_i18n::RenderError;
use cop_model::SourceSpan;
use cop_syntax::{
    AstNodeId, ItemSyntaxKind, MacroExpander, MacroExpansionFailure, MacroExpansionToken,
    MacroInputParseResult, MacroMatcherBinding, MacroMatcherOutcome, MacroProfileBinding,
    MacroTokenProvenance, ParseOptions, ParseOutput, RustParser, SourceFile, SyntaxNode,
    SyntaxNodeKind,
};

use self::nested::{
    NestedExpansionBudget, NestedExpansionContext, NestedMacroExpander,
    NESTED_EXPANSION_CHAIN_LIMIT as EXPANSION_CHAIN_LIMIT,
};
use crate::{
    analysis::WorkspaceMacroCatalog,
    symbol_index::{SymbolIndexSupport, SymbolRecord},
    CfgDecision, ConfiguredAst, ModuleNode,
};

const EXPANSION_ITEM_LIMIT: usize = 20_000;
const EXPANSION_RECORD_LIMIT: usize = 10_000;
const EXPANSION_OVERLAY_ITEM_LIMIT: usize = 20_000;
const EXPANSION_OUTPUT_BYTE_LIMIT: usize = 8_000_000;
const EXPANSION_OUTPUT_TOKEN_LIMIT: usize = 160_000;
const EXPANSION_OPERATION_LIMIT: usize = 1_000_000;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct ExpansionBudget {
    expansion_calls: usize,
    output_bytes: usize,
    output_tokens: usize,
    operations: usize,
    overlay_items: usize,
}

impl ExpansionBudget {
    pub(super) fn can_start(&self) -> bool {
        self.expansion_calls < EXPANSION_RECORD_LIMIT
            && self.output_bytes < EXPANSION_OUTPUT_BYTE_LIMIT
            && self.output_tokens < EXPANSION_OUTPUT_TOKEN_LIMIT
            && self.operations < EXPANSION_OPERATION_LIMIT
            && self.overlay_items < EXPANSION_OVERLAY_ITEM_LIMIT
    }

    pub(super) fn begin_call(&mut self) -> bool {
        if !self.can_start() {
            return false;
        }
        self.expansion_calls += 1;
        true
    }

    pub(super) fn charge(
        &mut self,
        output_bytes: usize,
        output_tokens: usize,
        operations: usize,
        overlay_items: usize,
    ) -> bool {
        let within_output_budget = self.output_bytes.saturating_add(output_bytes)
            <= EXPANSION_OUTPUT_BYTE_LIMIT
            && self.output_tokens.saturating_add(output_tokens) <= EXPANSION_OUTPUT_TOKEN_LIMIT
            && self.operations.saturating_add(operations) <= EXPANSION_OPERATION_LIMIT;
        let within_overlay_budget =
            self.overlay_items.saturating_add(overlay_items) <= EXPANSION_OVERLAY_ITEM_LIMIT;
        self.output_bytes = self.output_bytes.saturating_add(output_bytes);
        self.output_tokens = self.output_tokens.saturating_add(output_tokens);
        self.operations = self.operations.saturating_add(operations);
        if within_output_budget {
            self.overlay_items = self.overlay_items.saturating_add(overlay_items);
        }
        within_output_budget && within_overlay_budget
    }

    pub(super) fn release_overlay_items(&mut self, item_count: usize) {
        self.overlay_items = self.overlay_items.saturating_sub(item_count);
    }

    pub(super) fn remaining_output_bytes(&self) -> usize {
        EXPANSION_OUTPUT_BYTE_LIMIT.saturating_sub(self.output_bytes)
    }

    pub(super) fn remaining_output_tokens(&self) -> usize {
        EXPANSION_OUTPUT_TOKEN_LIMIT.saturating_sub(self.output_tokens)
    }

    pub(super) fn remaining_operations(&self) -> usize {
        EXPANSION_OPERATION_LIMIT.saturating_sub(self.operations)
    }
}

struct ExpansionIdentity<'a> {
    macro_identity: &'a str,
    context_index: usize,
    compilation_unit_id: &'a str,
    target_name: &'a str,
    target_triple: &'a str,
    source_instance: usize,
    callsite_start: usize,
    callsite_end: usize,
    scope_node_id: usize,
}

impl ExpansionIdentity<'_> {
    fn stable_id(&self) -> String {
        format!(
            "{}:{}|context:{}|unit:{}:{}|target:{}:{}|triple:{}:{}|source:{}|{}..{}|scope:{}",
            self.macro_identity.len(),
            self.macro_identity,
            self.context_index,
            self.compilation_unit_id.len(),
            self.compilation_unit_id,
            self.target_name.len(),
            self.target_name,
            self.target_triple.len(),
            self.target_triple,
            self.source_instance,
            self.callsite_start,
            self.callsite_end,
            self.scope_node_id
        )
    }
}

#[cfg(test)]
#[test]
fn expansion_budget_limits_cumulative_bytes_tokens_and_operations() {
    let mut byte_budget = ExpansionBudget::default();
    assert!(byte_budget.begin_call());
    assert!(byte_budget.charge(EXPANSION_OUTPUT_BYTE_LIMIT - 1, 0, 0, 0));
    assert!(byte_budget.begin_call());
    assert!(!byte_budget.charge(2, 0, 0, 0));

    let mut token_budget = ExpansionBudget::default();
    assert!(token_budget.begin_call());
    assert!(token_budget.charge(0, EXPANSION_OUTPUT_TOKEN_LIMIT - 1, 0, 0));
    assert!(token_budget.begin_call());
    assert!(!token_budget.charge(0, 2, 0, 0));

    let mut operation_budget = ExpansionBudget::default();
    assert!(operation_budget.begin_call());
    assert!(operation_budget.charge(0, 0, EXPANSION_OPERATION_LIMIT - 1, 0));
    assert!(operation_budget.begin_call());
    assert!(!operation_budget.charge(0, 0, 2, 0));
    assert!(!operation_budget.can_start());
}

#[cfg(test)]
#[test]
fn expansion_identity_separates_compilation_contexts_for_the_same_callsite() {
    let library = ExpansionIdentity {
        macro_identity: "local:0:make",
        context_index: 0,
        compilation_unit_id: "unit-lib",
        target_name: "app",
        target_triple: "x86_64-unknown-linux-gnu",
        source_instance: 0,
        callsite_start: 100,
        callsite_end: 110,
        scope_node_id: 2,
    }
    .stable_id();
    let binary = ExpansionIdentity {
        macro_identity: "local:0:make",
        context_index: 1,
        compilation_unit_id: "unit-bin",
        target_name: "app-bin",
        target_triple: "x86_64-unknown-linux-gnu",
        source_instance: 0,
        callsite_start: 100,
        callsite_end: 110,
        scope_node_id: 2,
    }
    .stable_id();

    assert_ne!(library, binary);
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct CallsiteKey {
    pub(super) file_path: PathBuf,
    pub(super) start: usize,
    pub(super) end: usize,
}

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
pub(crate) struct AstScopeIdentity {
    pub(crate) source_instance: usize,
    pub(crate) node_id: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ExpansionRecord {
    pub(crate) id: String,
    pub(crate) macro_identity: String,
    pub(crate) callsite: SourceSpan,
    pub(crate) target_triple: String,
    pub(crate) context_index: usize,
    pub(crate) target_name: String,
    pub(crate) module_namespace: Vec<String>,
    pub(crate) module_directory: Option<PathBuf>,
    pub(crate) lexical_scope: AstScopeIdentity,
    pub(crate) lexical_scope_is_module: bool,
    pub(crate) lexical_scope_bounds: Range<usize>,
    pub(crate) callsite_node_id: AstNodeId,
    pub(crate) effective_cfg: Option<String>,
    pub(crate) virtual_source: Arc<ParseOutput>,
    pub(crate) virtual_configured: ConfiguredAst,
    pub(crate) token_provenance: Vec<MacroExpansionToken>,
    pub(crate) item_count: usize,
    pub(crate) provider_resolution_root: Option<String>,
    pub(crate) provider_resolution_symbols: Vec<SymbolRecord>,
    pub(crate) parent_expansion: Option<String>,
    pub(crate) expansion_depth: usize,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct ExpansionBatch {
    pub(super) records: Vec<ExpansionRecord>,
    pub(super) modules: Vec<GeneratedModule>,
    pub(super) complete_calls: BTreeSet<CallsiteKey>,
    pub(super) limited_calls: BTreeSet<CallsiteKey>,
}

struct ItemCollection<'a> {
    callsite: &'a SourceSpan,
    macro_identity: &'a str,
    expansion_id: &'a str,
    module: &'a ModuleNode,
    namespace: Vec<String>,
    default_module_dir: PathBuf,
    path_attribute_base: PathBuf,
    next_ordinal: &'a mut usize,
    item_limit: &'a mut usize,
    limited: &'a mut bool,
    modules: &'a mut Vec<GeneratedModule>,
    lexical_scope_is_module: bool,
}

pub(super) struct MacroExpansionCollector;

impl MacroExpansionCollector {
    pub(super) fn collect(
        module: &ModuleNode,
        target: &TargetContext,
        workspace_macro_catalog: Option<&WorkspaceMacroCatalog>,
        budget: &mut ExpansionBudget,
        seen_expansion_ids: &mut BTreeSet<String>,
    ) -> Result<ExpansionBatch, RenderError> {
        let mut batch = ExpansionBatch::default();
        for node in module.parse_output().syntax_nodes() {
            let Some(ItemSyntaxKind::Macro(invocation)) =
                node.item_syntax().map(|item| item.kind())
            else {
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
            if expansion_depth > EXPANSION_CHAIN_LIMIT {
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
            let macro_identity = Self::macro_identity(
                &binding,
                module.source_instance(),
                resolved.canonical_path(),
            );
            let id = ExpansionIdentity {
                macro_identity: &macro_identity,
                context_index: module.context_index(),
                compilation_unit_id: target.compilation_unit_id(),
                target_name: target.name(),
                target_triple: target.target_triple(),
                source_instance: module.source_instance(),
                callsite_start: invocation.start(),
                callsite_end: invocation.end(),
                scope_node_id: node.parent().map_or(0, |parent| parent.index()),
            }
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
            let virtual_output = Arc::new(RustParser::parse_structure(
                SourceFile::new(virtual_path, expansion.text()),
                ParseOptions::new(target.edition()),
            )?);
            if !NestedMacroExpander::structure_is_supported(&virtual_output) {
                budget.charge(0, 0, virtual_output.syntax_nodes().len(), 0);
                batch.limited_calls.insert(callsite_key);
                continue;
            }
            let mut item_limit = EXPANSION_ITEM_LIMIT;
            let mut item_ordinal = 0;
            let lexical_scope_id =
                Self::nearest_scope(module.parse_output(), node).unwrap_or(module.scope_id());
            let lexical_scope_is_module = lexical_scope_id == module.scope_id();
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
            let nested = NestedMacroExpander::expand(
                virtual_output,
                expansion.tokens().to_vec(),
                NestedExpansionContext::new(
                    target,
                    expansion_cfg.as_deref(),
                    module.macro_use_context(),
                    module.inherited_macro_definitions().clone(),
                    nested_budget,
                ),
            )?;
            let virtual_output = nested.output().clone();
            let virtual_configured = ConfiguredAst::project(
                &virtual_output,
                target,
                expansion_cfg.as_deref(),
                module.macro_use_context(),
                module.inherited_macro_definitions().clone(),
            );
            Self::collect_scope_items(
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
                    lexical_scope_is_module,
                },
            );
            if !lexical_scope_is_module && !generated_modules.is_empty() {
                expansion_limited = true;
            }
            if module.is_inline() && module.module_dir().is_none() && !generated_modules.is_empty()
            {
                expansion_limited = true;
            }
            expansion_limited |= nested.is_limited();
            let operation_count = nested
                .operation_count()
                .saturating_add(virtual_output.syntax_nodes().len());
            let item_count = EXPANSION_ITEM_LIMIT - item_limit;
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
                lexical_scope_is_module,
                lexical_scope_bounds,
                callsite_node_id: node.id(),
                effective_cfg: expansion_cfg,
                virtual_source: virtual_output,
                virtual_configured,
                token_provenance: nested.token_provenance().to_vec(),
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

    fn nearest_scope(output: &ParseOutput, node: &SyntaxNode) -> Option<AstNodeId> {
        let mut current = node.parent();
        while let Some(id) = current {
            let ancestor = output.node(id)?;
            if ancestor.kind() == SyntaxNodeKind::Scope {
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

    fn collect_scope_items(
        output: &ParseOutput,
        configured: &ConfiguredAst,
        scope_id: AstNodeId,
        collection: ItemCollection<'_>,
    ) {
        for item in output.projected_scope_children(scope_id) {
            if *collection.item_limit == 0 {
                *collection.limited = true;
                return;
            }
            *collection.item_limit -= 1;
            let Some(cnode) = configured.node(item.id()) else {
                *collection.limited = true;
                continue;
            };
            match cnode.availability_decision() {
                CfgDecision::False => continue,
                CfgDecision::Unknown => {
                    *collection.limited = true;
                    continue;
                }
                CfgDecision::True => {}
            }
            let item_ordinal = *collection.next_ordinal;
            *collection.next_ordinal += 1;
            let Some(item_syntax) = item.item_syntax() else {
                *collection.limited = true;
                continue;
            };
            let (name, inline) = match item_syntax.kind() {
                ItemSyntaxKind::Module { name, inline } => {
                    if !collection.lexical_scope_is_module {
                        *collection.limited = true;
                    }
                    (name, inline)
                }
                ItemSyntaxKind::Use => {
                    if !collection.lexical_scope_is_module {
                        *collection.limited = true;
                    }
                    continue;
                }
                ItemSyntaxKind::MacroDefinition(_) => {
                    *collection.limited = true;
                    continue;
                }
                kind if SymbolIndexSupport::named_item(kind).is_some() => {
                    if !collection.lexical_scope_is_module
                        && !matches!(
                            kind,
                            ItemSyntaxKind::Struct(_)
                                | ItemSyntaxKind::Enum(_)
                                | ItemSyntaxKind::Union(_)
                                | ItemSyntaxKind::Trait(_)
                        )
                    {
                        *collection.limited = true;
                    }
                    continue;
                }
                _ => {
                    *collection.limited = true;
                    continue;
                }
            };
            let effects = cnode.attribute_evaluation();
            if effects.path_unknown() {
                *collection.limited = true;
                continue;
            }
            let cfg_condition = cnode.availability_condition().map(str::to_owned);
            let mut namespace = collection.namespace.clone();
            namespace.push(name.clone());
            if *inline {
                let Some(inline_scope) = item
                    .children()
                    .iter()
                    .filter_map(|id| output.node(*id))
                    .find(|node| node.kind() == SyntaxNodeKind::Scope)
                else {
                    *collection.limited = true;
                    continue;
                };
                let module_dir = effects.path().map_or_else(
                    || collection.default_module_dir.join(name),
                    |path| resolve_expansion_path(&collection.path_attribute_base, path),
                );
                let nested = ItemCollection {
                    callsite: collection.callsite,
                    macro_identity: collection.macro_identity,
                    expansion_id: collection.expansion_id,
                    module: collection.module,
                    namespace,
                    default_module_dir: module_dir.clone(),
                    path_attribute_base: module_dir,
                    next_ordinal: collection.next_ordinal,
                    item_limit: collection.item_limit,
                    limited: collection.limited,
                    modules: collection.modules,
                    lexical_scope_is_module: collection.lexical_scope_is_module,
                };
                Self::collect_scope_items(output, configured, inline_scope.id(), nested);
                continue;
            }
            collection.modules.push(GeneratedModule {
                origin: ExpansionOrigin {
                    macro_identity: collection.macro_identity.to_owned(),
                    expansion_id: collection.expansion_id.to_owned(),
                    callsite: collection.callsite.clone(),
                    generated_item_ordinal: item_ordinal,
                    expansion_depth: collection
                        .module
                        .expansion_origin()
                        .map_or(1, |origin| origin.expansion_depth().saturating_add(1)),
                },
                name: name.clone(),
                namespace,
                default_module_dir: collection.default_module_dir.clone(),
                path_attribute_base: collection.path_attribute_base.clone(),
                path: effects.path().map(str::to_owned),
                cfg_condition,
                no_implicit_prelude: collection.module.no_implicit_prelude()
                    || effects.has_active_attribute("no_implicit_prelude"),
                macro_use_context: collection.module.macro_use_context()
                    || effects.has_active_attribute("macro_use"),
                inherited_macro_definitions: collection
                    .module
                    .inherited_macro_definitions()
                    .clone(),
                parent_source_instance: collection.module.source_instance(),
            });
        }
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

fn resolve_expansion_path(base: &Path, path: &str) -> PathBuf {
    let path = Path::new(path);
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    };
    canonicalize(&resolved).unwrap_or(resolved)
}

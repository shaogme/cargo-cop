use std::{
    fs::canonicalize,
    path::{Path, PathBuf},
};

use cop_model::SourceSpan;
use cop_syntax::{AstNodeId, ItemSyntaxKind, ParseOutput, SyntaxNode, SyntaxNodeKind};

use super::{
    metadata::ExpansionOriginData, ExpansionLexicalScopeKind, ExpansionOrigin, GeneratedModule,
    LocalModuleNamespace,
};
use crate::{cfg_eval::CfgDecision, ConfiguredAst, ModuleNode};

pub(super) struct ItemCollection<'a> {
    pub(super) callsite: &'a SourceSpan,
    pub(super) macro_identity: &'a str,
    pub(super) expansion_id: &'a str,
    pub(super) module: &'a ModuleNode,
    pub(super) namespace: Vec<String>,
    pub(super) default_module_dir: PathBuf,
    pub(super) path_attribute_base: PathBuf,
    pub(super) next_ordinal: &'a mut usize,
    pub(super) item_limit: &'a mut usize,
    pub(super) limited: &'a mut bool,
    pub(super) modules: &'a mut Vec<GeneratedModule>,
    pub(super) lexical_scope_kind: ExpansionLexicalScopeKind,
    pub(super) expansion_root_is_block: bool,
}

pub(super) struct ItemCollectionWalker;

impl ItemCollectionWalker {
    pub(super) fn collect_scope_items(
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
            if !Self::subtree_configuration_is_known(output, configured, item) {
                *collection.limited = true;
                continue;
            }
            let item_ordinal = *collection.next_ordinal;
            *collection.next_ordinal += 1;
            let Some(item_syntax) = item.item_syntax() else {
                *collection.limited = true;
                continue;
            };
            if !Self::item_is_legal_in_scope(item_syntax.kind(), collection.lexical_scope_kind) {
                *collection.limited = true;
                continue;
            }
            let item_kind = item_syntax.kind();
            let ItemSyntaxKind::Module { name, inline } = item_kind else {
                if matches!(item_kind, ItemSyntaxKind::Trait(_) | ItemSyntaxKind::Impl) {
                    let Some(associated_scope) = item
                        .children()
                        .iter()
                        .filter_map(|id| output.node(*id))
                        .find(|node| node.kind() == SyntaxNodeKind::Scope)
                    else {
                        *collection.limited = true;
                        continue;
                    };
                    let nested = ItemCollection {
                        callsite: collection.callsite,
                        macro_identity: collection.macro_identity,
                        expansion_id: collection.expansion_id,
                        module: collection.module,
                        namespace: collection.namespace.clone(),
                        default_module_dir: collection.default_module_dir.clone(),
                        path_attribute_base: collection.path_attribute_base.clone(),
                        next_ordinal: collection.next_ordinal,
                        item_limit: collection.item_limit,
                        limited: collection.limited,
                        modules: collection.modules,
                        lexical_scope_kind: ExpansionLexicalScopeKind::Associated,
                        expansion_root_is_block: collection.expansion_root_is_block,
                    };
                    Self::collect_scope_items(output, configured, associated_scope.id(), nested);
                }
                continue;
            };
            let effects = cnode.attribute_evaluation();
            if effects.path_unknown() {
                *collection.limited = true;
                continue;
            }
            let cfg_condition = cnode.availability_condition().map(str::to_owned);
            let mut namespace = collection.namespace.clone();
            if LocalModuleNamespace::is_block_local_module(
                output,
                item,
                collection.expansion_root_is_block,
            ) {
                namespace.push(LocalModuleNamespace::segment(
                    collection.expansion_id,
                    item.start(),
                ));
            }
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
                    lexical_scope_kind: ExpansionLexicalScopeKind::Module,
                    expansion_root_is_block: collection.expansion_root_is_block,
                };
                Self::collect_scope_items(output, configured, inline_scope.id(), nested);
                continue;
            }
            collection.modules.push(GeneratedModule {
                origin: ExpansionOrigin::new(ExpansionOriginData {
                    macro_identity: collection.macro_identity.to_owned(),
                    expansion_id: collection.expansion_id.to_owned(),
                    callsite: collection.callsite.clone(),
                    generated_item_ordinal: item_ordinal,
                    expansion_depth: collection
                        .module
                        .expansion_origin()
                        .map_or(1, |origin| origin.expansion_depth().saturating_add(1)),
                }),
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

    fn item_is_legal_in_scope(
        kind: &ItemSyntaxKind,
        lexical_scope_kind: ExpansionLexicalScopeKind,
    ) -> bool {
        match lexical_scope_kind {
            ExpansionLexicalScopeKind::Module => !matches!(
                kind,
                ItemSyntaxKind::Other | ItemSyntaxKind::MacroCapture(_)
            ),
            ExpansionLexicalScopeKind::Block => !matches!(
                kind,
                ItemSyntaxKind::Other | ItemSyntaxKind::MacroCapture(_)
            ),
            ExpansionLexicalScopeKind::Associated => matches!(
                kind,
                ItemSyntaxKind::TypeAlias(_)
                    | ItemSyntaxKind::Constant(_)
                    | ItemSyntaxKind::Function { .. }
                    | ItemSyntaxKind::Macro(_)
            ),
            ExpansionLexicalScopeKind::Foreign => matches!(
                kind,
                ItemSyntaxKind::Function { .. } | ItemSyntaxKind::Static(_)
            ),
        }
    }

    fn subtree_configuration_is_known(
        output: &ParseOutput,
        configured: &ConfiguredAst,
        item: &SyntaxNode,
    ) -> bool {
        let mut pending = item.children().to_vec();
        while let Some(id) = pending.pop() {
            let Some(node) = output.node(id) else {
                return false;
            };
            let Some(configured_node) = configured.node(id) else {
                return false;
            };
            match configured_node.availability_decision() {
                CfgDecision::Unknown => return false,
                CfgDecision::False => continue,
                CfgDecision::True => pending.extend(node.children().iter().copied()),
            }
        }
        true
    }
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

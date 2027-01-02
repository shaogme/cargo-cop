use std::{ops::Range, path::PathBuf};

use cop_cargo::SelectedPackage;
use cop_model::SourceSpan;
use cop_syntax::{ItemSyntaxKind, SyntaxNode, SyntaxNodeKind};

use crate::{cfg_eval::CfgDecision, module_graph::ModuleNode};

use super::super::{
    prelude::{PreludeConfig, PreludeProvider},
    SymbolIndex, SymbolKind, SymbolVisibility,
};

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct ProviderRootKey {
    pub(super) context_index: usize,
    pub(super) namespace: Vec<String>,
    pub(super) root: String,
}

pub(super) struct PendingAssociatedSymbol {
    pub(super) module_index: usize,
    pub(super) owner_path: Vec<String>,
    pub(super) owner_bounds: Range<usize>,
    pub(super) name: String,
    pub(super) visibility: SymbolVisibility,
    pub(super) context_index: usize,
    pub(super) target_name: String,
    pub(super) file_path: PathBuf,
    pub(super) span: Option<SourceSpan>,
    pub(super) cfg_condition: Option<String>,
}

pub(super) struct NodeSymbolRecord {
    pub(super) name: String,
    pub(super) kind: SymbolKind,
    pub(super) visibility: SymbolVisibility,
    pub(super) target_namespace: Option<Vec<String>>,
    pub(super) target_path: Option<Vec<String>>,
    pub(super) external_crate: Option<String>,
    pub(super) cfg_condition: Option<String>,
}

pub(super) struct ExpansionSymbolInput {
    pub(super) name: String,
    pub(super) kind: SymbolKind,
    pub(super) visibility: SymbolVisibility,
    pub(super) context_index: usize,
    pub(super) target_name: String,
    pub(super) namespace: Vec<String>,
    pub(super) target_namespace: Option<Vec<String>>,
    pub(super) target_path: Option<Vec<String>>,
    pub(super) external_crate: Option<String>,
    pub(super) file_path: PathBuf,
    pub(super) cfg_condition: Option<String>,
    pub(super) expansion_id: String,
    pub(super) resolution_offset: usize,
}

pub(super) struct PreludeConfigurationBuilder;

impl PreludeConfigurationBuilder {
    pub(super) fn apply(
        index: &mut SymbolIndex,
        package: &SelectedPackage,
        modules: &[ModuleNode],
    ) {
        for (context_index, target) in package.targets().iter().enumerate() {
            let crates = index
                .extern_prelude_crates_mut()
                .entry(context_index)
                .or_default();
            if target.edition() != "2015" {
                for edge in target.dependency_edges() {
                    if edge.availability() == CfgDecision::True {
                        crates.insert(edge.rust_name().to_owned());
                    }
                }
                // Unknown alternatives can change an otherwise active crate root binding.
                for edge in target.dependency_edges() {
                    if edge.availability() == CfgDecision::Unknown {
                        crates.remove(edge.rust_name());
                    }
                }
            }
            crates.insert("core".to_owned());
            let no_std = modules.iter().any(|module| {
                module.context_index() == context_index
                    && module.is_crate_root()
                    && module.is_no_std()
            });
            if !no_std {
                crates.insert("std".to_owned());
            }
            if target.crate_types().iter().any(|kind| kind == "proc-macro") {
                crates.insert("proc_macro".to_owned());
            }
            let provider = if no_std {
                PreludeProvider::Core
            } else {
                PreludeProvider::Std
            };
            index.prelude_configurations_mut().insert(
                context_index,
                PreludeConfig::new(target.edition(), provider),
            );
        }
    }
}

pub(super) struct SymbolIndexBuilderSupport;

impl SymbolIndexBuilderSupport {
    pub(super) fn belongs_to_module_scope(module: &ModuleNode, node: &SyntaxNode) -> bool {
        let output = module.parse_output();
        let mut current = Some(node.id());
        while let Some(id) = current {
            if id == module.scope_id() {
                return true;
            }
            let Some(ancestor) = output.node(id) else {
                return false;
            };
            if matches!(
                ancestor.kind(),
                SyntaxNodeKind::MacroInput
                    | SyntaxNodeKind::MacroCapture
                    | SyntaxNodeKind::MacroLiteral
            ) || id != node.id() && ancestor.kind() == SyntaxNodeKind::MacroDefinition
            {
                return false;
            }
            if id != node.id()
                && ancestor
                    .item_syntax()
                    .is_some_and(|item| matches!(item.kind(), ItemSyntaxKind::Module { .. }))
            {
                return false;
            }
            current = ancestor.parent();
        }
        false
    }

    pub(super) fn node_is_enabled(module: &ModuleNode, node: &SyntaxNode) -> bool {
        module
            .configured_ast()
            .node(node.id())
            .is_some_and(|configured| configured.availability_decision() != CfgDecision::False)
    }

    pub(super) fn configured_condition(module: &ModuleNode, node: &SyntaxNode) -> Option<String> {
        module
            .configured_ast()
            .node(node.id())
            .and_then(|configured| configured.availability_condition())
            .map(str::to_owned)
            .or_else(|| module.cfg_condition().map(str::to_owned))
    }
}

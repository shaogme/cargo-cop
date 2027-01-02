use std::{collections::BTreeSet, ops::Range, path::PathBuf};

use cop_model::SourceSpan;

pub(super) struct ExpansionOriginData {
    pub(super) macro_identity: String,
    pub(super) expansion_id: String,
    pub(super) callsite: SourceSpan,
    pub(super) generated_item_ordinal: usize,
    pub(super) expansion_depth: usize,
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
    pub(super) fn new(data: ExpansionOriginData) -> Self {
        Self {
            macro_identity: data.macro_identity,
            expansion_id: data.expansion_id,
            callsite: data.callsite,
            generated_item_ordinal: data.generated_item_ordinal,
            expansion_depth: data.expansion_depth,
        }
    }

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
pub(crate) struct GeneratedModule {
    pub(crate) origin: ExpansionOrigin,
    pub(crate) name: String,
    pub(crate) namespace: Vec<String>,
    pub(crate) default_module_dir: PathBuf,
    pub(crate) path_attribute_base: PathBuf,
    pub(crate) path: Option<String>,
    pub(crate) cfg_condition: Option<String>,
    pub(crate) no_implicit_prelude: bool,
    pub(crate) macro_use_context: bool,
    pub(crate) inherited_macro_definitions: BTreeSet<String>,
    pub(crate) parent_source_instance: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AstScopeIdentity {
    source_instance: usize,
    node_id: usize,
}

impl AstScopeIdentity {
    pub(super) fn new(source_instance: usize, node_id: usize) -> Self {
        Self {
            source_instance,
            node_id,
        }
    }

    pub fn source_instance(&self) -> usize {
        self.source_instance
    }

    pub fn node_id(&self) -> usize {
        self.node_id
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExpansionLexicalScopeKind {
    Module,
    Block,
    Associated,
    Foreign,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExpansionMacroSource {
    LocalDeclarative,
    WorkspaceDeclarative,
    Other,
}

impl ExpansionMacroSource {
    pub fn is_declarative(&self) -> bool {
        matches!(self, Self::LocalDeclarative | Self::WorkspaceDeclarative)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct InlineModuleScope {
    pub(super) bounds: Range<usize>,
    pub(super) name: String,
    pub(super) block_local: bool,
}

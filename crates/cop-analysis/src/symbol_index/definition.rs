use std::{
    ops::Range,
    path::{Path, PathBuf},
};

use cop_syntax::AstNodeId;

use crate::{DefinitionId, SymbolKind, SymbolRecord};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct LocalBindingId(usize);

impl LocalBindingId {
    pub(crate) fn new(index: usize) -> Self {
        Self(index)
    }

    pub fn index(self) -> usize {
        self.0
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ResolutionTarget {
    Definition(DefinitionId),
    LocalBinding(LocalBindingId),
    Primitive,
    External,
    NonType,
    Unresolved,
    Ambiguous,
    AliasCycle,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PathNamespace {
    Any,
    Type,
    Value,
    Macro,
    Import,
}

pub(super) struct LexicalDefinitionData {
    pub(super) context_index: usize,
    pub(super) module_namespace: Vec<String>,
    pub(super) target_name: String,
    pub(super) file_path: PathBuf,
    pub(super) node_id: AstNodeId,
    pub(super) name: String,
    pub(super) kind: SymbolKind,
    pub(super) declaration: Range<usize>,
    pub(super) resolution_anchor: usize,
    pub(super) scope: Range<usize>,
    pub(super) visible_from: usize,
    pub(super) cfg_condition: Option<String>,
    pub(super) target_path: Option<Vec<String>>,
    pub(super) target_namespace: Option<Vec<String>>,
    pub(super) resolution_overlay_id: Option<String>,
    pub(super) virtual_scope: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LexicalDefinitionRecord {
    definition_id: DefinitionId,
    context_index: usize,
    module_namespace: Vec<String>,
    target_name: String,
    file_path: PathBuf,
    node_id: AstNodeId,
    name: String,
    kind: SymbolKind,
    declaration: Range<usize>,
    resolution_anchor: usize,
    scope: Range<usize>,
    visible_from: usize,
    cfg_condition: Option<String>,
    target_path: Option<Vec<String>>,
    target_namespace: Option<Vec<String>>,
    resolution_overlay_id: Option<String>,
    virtual_scope: bool,
}

impl LexicalDefinitionRecord {
    pub(super) fn new(data: LexicalDefinitionData) -> Self {
        Self {
            definition_id: DefinitionId::new(usize::MAX),
            context_index: data.context_index,
            module_namespace: data.module_namespace,
            target_name: data.target_name,
            file_path: data.file_path,
            node_id: data.node_id,
            name: data.name,
            kind: data.kind,
            declaration: data.declaration,
            resolution_anchor: data.resolution_anchor,
            scope: data.scope,
            visible_from: data.visible_from,
            cfg_condition: data.cfg_condition,
            target_path: data.target_path,
            target_namespace: data.target_namespace,
            resolution_overlay_id: data.resolution_overlay_id,
            virtual_scope: data.virtual_scope,
        }
    }

    pub(crate) fn set_definition_id(&mut self, definition_id: DefinitionId) {
        self.definition_id = definition_id;
    }

    pub fn definition_id(&self) -> DefinitionId {
        self.definition_id
    }

    pub fn context_index(&self) -> usize {
        self.context_index
    }

    pub fn module_namespace(&self) -> &[String] {
        &self.module_namespace
    }

    pub fn target_name(&self) -> &str {
        &self.target_name
    }

    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    pub fn node_id(&self) -> AstNodeId {
        self.node_id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn kind(&self) -> SymbolKind {
        self.kind
    }

    pub fn declaration(&self) -> Range<usize> {
        self.declaration.clone()
    }

    pub(crate) const fn resolution_anchor(&self) -> usize {
        self.resolution_anchor
    }

    pub fn scope(&self) -> Range<usize> {
        self.scope.clone()
    }

    pub fn visible_from(&self) -> usize {
        self.visible_from
    }

    pub fn cfg_condition(&self) -> Option<&str> {
        self.cfg_condition.as_deref()
    }

    pub fn target_path(&self) -> Option<&[String]> {
        self.target_path.as_deref()
    }

    pub(crate) fn target_namespace(&self) -> Option<&[String]> {
        self.target_namespace.as_deref()
    }

    pub fn is_resolution_overlay(&self) -> bool {
        self.resolution_overlay_id.is_some()
    }

    pub(crate) const fn is_virtual_scope(&self) -> bool {
        self.virtual_scope
    }

    pub(crate) fn resolution_overlay_id(&self) -> Option<&str> {
        self.resolution_overlay_id.as_deref()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum DefinitionSource {
    Module(SymbolRecord),
    Lexical(LexicalDefinitionRecord),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DefinitionRecord {
    source: DefinitionSource,
}

impl DefinitionRecord {
    pub(crate) fn module(symbol: SymbolRecord) -> Self {
        Self {
            source: DefinitionSource::Module(symbol),
        }
    }

    pub(crate) fn lexical(definition: LexicalDefinitionRecord) -> Self {
        Self {
            source: DefinitionSource::Lexical(definition),
        }
    }

    pub fn definition_id(&self) -> DefinitionId {
        match &self.source {
            DefinitionSource::Module(symbol) => symbol.definition_id(),
            DefinitionSource::Lexical(definition) => definition.definition_id(),
        }
    }

    pub fn name(&self) -> &str {
        match &self.source {
            DefinitionSource::Module(symbol) => symbol.name(),
            DefinitionSource::Lexical(definition) => definition.name(),
        }
    }

    pub fn kind(&self) -> SymbolKind {
        match &self.source {
            DefinitionSource::Module(symbol) => symbol.kind(),
            DefinitionSource::Lexical(definition) => definition.kind(),
        }
    }

    pub fn cfg_condition(&self) -> Option<&str> {
        match &self.source {
            DefinitionSource::Module(symbol) => symbol.cfg_condition(),
            DefinitionSource::Lexical(definition) => definition.cfg_condition(),
        }
    }

    pub fn file_path(&self) -> &Path {
        match &self.source {
            DefinitionSource::Module(symbol) => symbol.file_path(),
            DefinitionSource::Lexical(definition) => definition.file_path(),
        }
    }

    pub fn module_symbol(&self) -> Option<&SymbolRecord> {
        match &self.source {
            DefinitionSource::Module(symbol) => Some(symbol),
            DefinitionSource::Lexical(_) => None,
        }
    }

    pub fn is_resolution_overlay(&self) -> bool {
        self.module_symbol()
            .is_some_and(SymbolRecord::is_resolution_overlay)
            || self
                .lexical_record()
                .is_some_and(LexicalDefinitionRecord::is_resolution_overlay)
    }

    pub(crate) fn resolution_overlay_id(&self) -> Option<&str> {
        self.module_symbol()
            .and_then(SymbolRecord::resolution_overlay_id)
            .or_else(|| {
                self.lexical_record()
                    .and_then(LexicalDefinitionRecord::resolution_overlay_id)
            })
    }

    pub fn lexical_record(&self) -> Option<&LexicalDefinitionRecord> {
        match &self.source {
            DefinitionSource::Module(_) => None,
            DefinitionSource::Lexical(definition) => Some(definition),
        }
    }
}

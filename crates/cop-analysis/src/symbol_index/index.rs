mod path_resolver;
mod resolution;
mod symbol_lookup;
mod type_candidates;

pub(crate) use type_candidates::TypeDefinitionCandidate;

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    path::PathBuf,
};

use super::{
    definition::{DefinitionRecord, LexicalDefinitionRecord, PathNamespace},
    local_bindings::{LocalBindings, LocalDefinitionQuery},
    path_resolution::PathResolution,
    prelude::PreludeConfig,
    DefinitionId, SymbolKind, SymbolRecord,
};

use crate::ModuleNode;

use path_resolver::{PathResolutionQuery, PathResolver, PathResolverData};
use type_candidates::{TypeDefinitionCandidateResolver, TypeDefinitionQuery};

pub struct ConditionedPathResolutionQuery<'a> {
    pub module: &'a ModuleNode,
    pub path: &'a [String],
    pub source_range: Option<Range<usize>>,
    pub path_namespace: PathNamespace,
    pub query_condition: &'a str,
}

pub struct ExpansionPathResolutionQuery<'a> {
    pub module: &'a ModuleNode,
    pub path: &'a [String],
    pub source_range: Option<Range<usize>>,
    pub fallback_source_range: Option<Range<usize>>,
    pub path_namespace: PathNamespace,
    pub query_condition: Option<&'a str>,
    pub expansion_id: &'a str,
}

pub(crate) struct ExpansionTypeDefinitionQuery<'a> {
    pub(crate) module: &'a ModuleNode,
    pub(crate) offset: usize,
    pub(crate) name: &'a str,
    pub(crate) query_condition: Option<&'a str>,
    pub(crate) expansion_id: &'a str,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SymbolIndex {
    symbols: Vec<SymbolRecord>,
    definitions: Vec<DefinitionRecord>,
    resolution_symbols: Vec<SymbolRecord>,
    expansion_definitions: Vec<DefinitionRecord>,
    extern_prelude_crates: BTreeMap<usize, BTreeSet<String>>,
    prelude_configurations: BTreeMap<usize, PreludeConfig>,
    no_implicit_prelude_scopes: BTreeSet<(usize, Vec<String>)>,
    local_bindings: LocalBindings,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct DefinitionSortKey {
    target_name: String,
    context_index: usize,
    module_namespace: Vec<String>,
    file_path: PathBuf,
    declaration_start: usize,
    declaration_end: usize,
    namespace_order: u8,
    name: String,
}

#[derive(Clone, Copy)]
enum IndexedDefinitionSource {
    Module(usize),
    Lexical(usize),
}

struct IndexedDefinition {
    key: DefinitionSortKey,
    source: IndexedDefinitionSource,
}

impl SymbolIndex {
    pub fn symbols(&self) -> &[SymbolRecord] {
        &self.symbols
    }

    pub fn definitions(&self) -> &[DefinitionRecord] {
        &self.definitions
    }

    pub(crate) fn expansion_definitions(&self) -> &[DefinitionRecord] {
        &self.expansion_definitions
    }

    pub fn expansion_definition(&self, definition: DefinitionId) -> Option<&DefinitionRecord> {
        let index = definition.index().checked_sub(self.definitions.len())?;
        self.expansion_definitions.get(index)
    }

    pub(crate) fn resolution_definition(
        &self,
        definition: DefinitionId,
    ) -> Option<&DefinitionRecord> {
        self.definitions
            .get(definition.index())
            .or_else(|| self.expansion_definition(definition))
    }

    pub(crate) fn resolution_symbols(&self) -> impl Iterator<Item = &SymbolRecord> {
        self.symbols.iter().chain(&self.resolution_symbols)
    }

    pub(super) fn push_resolution_symbol(&mut self, mut symbol: SymbolRecord) {
        let definition_id =
            DefinitionId::new(self.definitions.len() + self.expansion_definitions.len());
        symbol.set_definition_id(definition_id);
        self.expansion_definitions
            .push(DefinitionRecord::module(symbol.clone()));
        self.resolution_symbols.push(symbol);
    }

    pub(super) fn push_resolution_lexical(&mut self, mut definition: LexicalDefinitionRecord) {
        let definition_id =
            DefinitionId::new(self.definitions.len() + self.expansion_definitions.len());
        definition.set_definition_id(definition_id);
        self.expansion_definitions
            .push(DefinitionRecord::lexical(definition.clone()));
        self.local_bindings.push_resolution_definition(definition);
    }

    pub(crate) fn type_definition_candidates_at(
        &self,
        module: &ModuleNode,
        offset: usize,
        name: &str,
        query_condition: Option<&str>,
    ) -> Result<Vec<TypeDefinitionCandidate>, ()> {
        let lexical =
            self.local_bindings
                .find_type_definitions(module, offset, name, query_condition)?;
        TypeDefinitionCandidateResolver::candidates_at(TypeDefinitionQuery {
            index: self,
            module,
            name,
            query_condition,
            lexical,
        })
    }

    pub(crate) fn type_definition_candidates_at_in_expansion(
        &self,
        query: ExpansionTypeDefinitionQuery<'_>,
    ) -> Result<Vec<TypeDefinitionCandidate>, ()> {
        let lexical =
            self.local_bindings
                .find_type_definitions_in_expansion(LocalDefinitionQuery {
                    module: query.module,
                    offset: query.offset,
                    name: query.name,
                    query_condition: query.query_condition,
                    expansion_id: Some(query.expansion_id),
                })?;
        TypeDefinitionCandidateResolver::candidates_at(TypeDefinitionQuery {
            index: self,
            module: query.module,
            name: query.name,
            query_condition: query.query_condition,
            lexical,
        })
    }

    pub(super) fn push_symbol(&mut self, symbol: SymbolRecord) {
        self.symbols.push(symbol);
    }

    pub(super) fn last_symbol_mut(&mut self) -> Option<&mut SymbolRecord> {
        self.symbols.last_mut()
    }

    pub(super) fn local_bindings_mut(&mut self) -> &mut LocalBindings {
        &mut self.local_bindings
    }

    pub(super) fn extern_prelude_crates_mut(&mut self) -> &mut BTreeMap<usize, BTreeSet<String>> {
        &mut self.extern_prelude_crates
    }

    pub(super) fn prelude_configurations_mut(&mut self) -> &mut BTreeMap<usize, PreludeConfig> {
        &mut self.prelude_configurations
    }

    pub(super) fn add_no_implicit_prelude_scope(
        &mut self,
        context_index: usize,
        namespace: Vec<String>,
    ) {
        self.no_implicit_prelude_scopes
            .insert((context_index, namespace));
    }

    pub(super) fn sort_and_assign_definition_ids(&mut self) {
        self.symbols.sort_by_key(module_definition_sort_key);
        let definitions = self.local_bindings.definitions_mut();
        definitions.sort_by_key(lexical_definition_sort_key);
        let mut ordered =
            self.symbols
                .iter()
                .enumerate()
                .map(|(index, symbol)| IndexedDefinition {
                    key: module_definition_sort_key(symbol),
                    source: IndexedDefinitionSource::Module(index),
                })
                .chain(definitions.iter().enumerate().map(|(index, definition)| {
                    IndexedDefinition {
                        key: lexical_definition_sort_key(definition),
                        source: IndexedDefinitionSource::Lexical(index),
                    }
                }))
                .collect::<Vec<_>>();
        ordered.sort_by(|left, right| left.key.cmp(&right.key));
        self.definitions = ordered
            .into_iter()
            .enumerate()
            .map(|(index, entry)| {
                let definition_id = DefinitionId::new(index);
                match entry.source {
                    IndexedDefinitionSource::Module(symbol_index) => {
                        let symbol = &mut self.symbols[symbol_index];
                        symbol.set_definition_id(definition_id);
                        DefinitionRecord::module(symbol.clone())
                    }
                    IndexedDefinitionSource::Lexical(definition_index) => {
                        let definition =
                            &mut self.local_bindings.definitions_mut()[definition_index];
                        definition.set_definition_id(definition_id);
                        DefinitionRecord::lexical(definition.clone())
                    }
                }
            })
            .collect();
    }

    pub fn resolve_path(&self, module: &ModuleNode, path: &[String]) -> PathResolution {
        self.resolve_path_at(module, path, None)
    }

    pub fn resolve_path_at(
        &self,
        module: &ModuleNode,
        path: &[String],
        source_range: Option<Range<usize>>,
    ) -> PathResolution {
        self.resolve_path_at_in_namespace(module, path, source_range, PathNamespace::Any)
    }

    pub fn resolve_path_at_in_namespace(
        &self,
        module: &ModuleNode,
        path: &[String],
        source_range: Option<Range<usize>>,
        path_namespace: PathNamespace,
    ) -> PathResolution {
        let query_condition = source_range.as_ref().and_then(|range| {
            module
                .configured_ast()
                .condition_for_span(range.start, range.end)
                .map(str::to_owned)
        });
        self.path_resolver().resolve(PathResolutionQuery {
            module,
            path,
            source_range,
            path_namespace,
            query_condition: query_condition.as_deref(),
            expansion_id: None,
            fallback_source_range: None,
        })
    }

    pub fn resolve_path_at_in_namespace_with_condition(
        &self,
        query: ConditionedPathResolutionQuery<'_>,
    ) -> PathResolution {
        self.path_resolver().resolve(PathResolutionQuery {
            module: query.module,
            path: query.path,
            source_range: query.source_range,
            path_namespace: query.path_namespace,
            query_condition: Some(query.query_condition),
            expansion_id: None,
            fallback_source_range: None,
        })
    }

    pub fn resolve_path_at_in_namespace_for_expansion(
        &self,
        query: ExpansionPathResolutionQuery<'_>,
    ) -> PathResolution {
        let query_condition = query.query_condition.map(str::to_owned).or_else(|| {
            query
                .fallback_source_range
                .as_ref()
                .or(query.source_range.as_ref())
                .and_then(|range| {
                    query
                        .module
                        .configured_ast()
                        .condition_for_span(range.start, range.end)
                        .map(str::to_owned)
                })
        });
        self.path_resolver().resolve(PathResolutionQuery {
            module: query.module,
            path: query.path,
            source_range: query.source_range,
            path_namespace: query.path_namespace,
            query_condition: query_condition.as_deref(),
            expansion_id: Some(query.expansion_id),
            fallback_source_range: query.fallback_source_range,
        })
    }

    fn path_resolver(&self) -> PathResolver<'_> {
        PathResolver::new(PathResolverData {
            symbols: &self.symbols,
            resolution_symbols: &self.resolution_symbols,
            extern_prelude_crates: &self.extern_prelude_crates,
            prelude_configurations: &self.prelude_configurations,
            no_implicit_prelude_scopes: &self.no_implicit_prelude_scopes,
            local_bindings: &self.local_bindings,
        })
    }
}

fn module_definition_sort_key(symbol: &SymbolRecord) -> DefinitionSortKey {
    let declaration = symbol
        .span()
        .map(|span| span.byte_range())
        .unwrap_or(usize::MAX..usize::MAX);
    DefinitionSortKey {
        target_name: symbol.target_name().to_owned(),
        context_index: symbol.context_index(),
        module_namespace: symbol.namespace().to_vec(),
        file_path: symbol.file_path().to_path_buf(),
        declaration_start: declaration.start,
        declaration_end: declaration.end,
        namespace_order: definition_namespace_order(symbol.kind()),
        name: symbol.name().to_owned(),
    }
}

fn lexical_definition_sort_key(definition: &LexicalDefinitionRecord) -> DefinitionSortKey {
    let declaration = definition.declaration();
    DefinitionSortKey {
        target_name: definition.target_name().to_owned(),
        context_index: definition.context_index(),
        module_namespace: definition.module_namespace().to_vec(),
        file_path: definition.file_path().to_path_buf(),
        declaration_start: declaration.start,
        declaration_end: declaration.end,
        namespace_order: definition_namespace_order(definition.kind()),
        name: definition.name().to_owned(),
    }
}

fn definition_namespace_order(kind: SymbolKind) -> u8 {
    match kind {
        SymbolKind::Module
        | SymbolKind::Struct
        | SymbolKind::Enum
        | SymbolKind::Union
        | SymbolKind::TypeAlias
        | SymbolKind::Trait => 0,
        SymbolKind::Constant
        | SymbolKind::Static
        | SymbolKind::Function
        | SymbolKind::AssociatedItem => 1,
        SymbolKind::UseAlias | SymbolKind::ExternalCrate => 2,
    }
}

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

use super::{
    resolution::{ResolutionFactory, ResolveState},
    symbol_lookup::SymbolLookup,
};
use crate::{
    symbol_index::{
        definition::{LexicalDefinitionRecord, PathNamespace, ResolutionTarget},
        local_bindings::{LocalBindingMatch, LocalBindings, LocalDefinitionQuery},
        path_resolution::{PathResolution, PathRootKind},
        prelude::{ExternalItemCatalog, ExternalItemSource, PreludeConfig},
        PathResolutionKind, SymbolIndexSupport, SymbolKind, SymbolRecord, VisibilityResult,
    },
    ModuleNode,
};

pub(super) struct PathResolutionQuery<'a> {
    pub(super) module: &'a ModuleNode,
    pub(super) path: &'a [String],
    pub(super) source_range: Option<Range<usize>>,
    pub(super) path_namespace: PathNamespace,
    pub(super) query_condition: Option<&'a str>,
    pub(super) expansion_id: Option<&'a str>,
    pub(super) fallback_source_range: Option<Range<usize>>,
}

pub(super) struct PathResolver<'a> {
    symbol_lookup: SymbolLookup<'a>,
    extern_prelude_crates: &'a BTreeMap<usize, BTreeSet<String>>,
    prelude_configurations: &'a BTreeMap<usize, PreludeConfig>,
    no_implicit_prelude_scopes: &'a BTreeSet<(usize, Vec<String>)>,
    local_bindings: &'a LocalBindings,
}

pub(super) struct PathResolverData<'a> {
    pub(super) symbols: &'a [SymbolRecord],
    pub(super) resolution_symbols: &'a [SymbolRecord],
    pub(super) extern_prelude_crates: &'a BTreeMap<usize, BTreeSet<String>>,
    pub(super) prelude_configurations: &'a BTreeMap<usize, PreludeConfig>,
    pub(super) no_implicit_prelude_scopes: &'a BTreeSet<(usize, Vec<String>)>,
    pub(super) local_bindings: &'a LocalBindings,
}

impl<'a> PathResolver<'a> {
    pub(super) fn new(data: PathResolverData<'a>) -> Self {
        Self {
            symbol_lookup: SymbolLookup::new(
                data.symbols,
                data.resolution_symbols,
                data.extern_prelude_crates,
            ),
            extern_prelude_crates: data.extern_prelude_crates,
            prelude_configurations: data.prelude_configurations,
            no_implicit_prelude_scopes: data.no_implicit_prelude_scopes,
            local_bindings: data.local_bindings,
        }
    }

    pub(super) fn resolve(&self, query: PathResolutionQuery<'_>) -> PathResolution {
        let PathResolutionQuery {
            module,
            path,
            source_range,
            path_namespace,
            query_condition,
            expansion_id,
            fallback_source_range,
        } = query;
        let mut state = ResolveState {
            module,
            context_index: module.context_index(),
            requester: module.namespace(),
            offset: source_range.map(|range| range.start),
            expansion_id,
            fallback_offset: fallback_source_range.map(|range| range.start),
            query_condition: query_condition.map(str::to_owned),
            no_implicit_prelude: module.no_implicit_prelude(),
            alias_chain: Vec::new(),
            alias_definitions: Vec::new(),
            seen_aliases: BTreeSet::new(),
            seen_local_aliases: BTreeSet::new(),
            seen_lexical_aliases: BTreeSet::new(),
            path_namespace,
        };
        self.resolve_inner(&mut state, module.namespace(), path)
    }

    fn find_type_definition<'b>(
        &'b self,
        state: &ResolveState<'_>,
        name: &str,
    ) -> Result<Option<&'b LexicalDefinitionRecord>, ()> {
        if let (Some(expansion_id), Some(offset)) = (state.expansion_id, state.offset) {
            let definitions =
                self.local_bindings
                    .find_type_definitions_in_expansion(LocalDefinitionQuery {
                        module: state.module,
                        offset,
                        name,
                        query_condition: state.query_condition.as_deref(),
                        expansion_id: Some(expansion_id),
                    })?;
            if let Some(definition) = definitions.first() {
                return Ok(Some(*definition));
            }
        }
        let Some(offset) = state.fallback_offset.or(state.offset) else {
            return Ok(None);
        };
        self.local_bindings.find_type_definition(
            state.module,
            offset,
            name,
            state.query_condition.as_deref(),
        )
    }

    fn find_macro_alias_definition<'b>(
        &'b self,
        state: &ResolveState<'_>,
        offset: usize,
        name: &str,
    ) -> Result<Option<&'b LexicalDefinitionRecord>, ()> {
        let definition = self.local_bindings.find_macro_alias_definition(
            state.module,
            offset,
            name,
            state.query_condition.as_deref(),
        )?;
        if definition.is_some() {
            return Ok(definition);
        }
        let Some(fallback_offset) = state.fallback_offset.filter(|value| *value != offset) else {
            return Ok(None);
        };
        self.local_bindings.find_macro_alias_definition(
            state.module,
            fallback_offset,
            name,
            state.query_condition.as_deref(),
        )
    }

    fn find_local_binding(
        &self,
        state: &ResolveState<'_>,
        offset: usize,
        name: &str,
    ) -> Option<LocalBindingMatch> {
        let primary =
            self.local_bindings
                .find(state.module, offset, name, state.query_condition.as_deref());
        primary.or_else(|| {
            state
                .fallback_offset
                .filter(|fallback_offset| *fallback_offset != offset)
                .and_then(|offset| {
                    self.local_bindings.find(
                        state.module,
                        offset,
                        name,
                        state.query_condition.as_deref(),
                    )
                })
        })
    }

    fn find_value_definition<'b>(
        &'b self,
        state: &ResolveState<'_>,
        offset: usize,
        name: &str,
    ) -> Result<Option<&'b LexicalDefinitionRecord>, ()> {
        let definition = self.local_bindings.find_value_definition(
            state.module,
            offset,
            name,
            state.query_condition.as_deref(),
        )?;
        if definition.is_some() {
            return Ok(definition);
        }
        let Some(fallback_offset) = state.fallback_offset.filter(|value| *value != offset) else {
            return Ok(None);
        };
        self.local_bindings.find_value_definition(
            state.module,
            fallback_offset,
            name,
            state.query_condition.as_deref(),
        )
    }

    fn resolve_inner(
        &self,
        state: &mut ResolveState<'_>,
        base_namespace: &[String],
        path: &[String],
    ) -> PathResolution {
        let mut base = base_namespace.to_vec();
        let mut rest = path;
        let rooted = rest
            .first()
            .is_some_and(|segment| segment == "crate" || segment == "::");
        if rest
            .first()
            .is_some_and(|segment| segment == "crate" || segment == "::")
        {
            base.clear();
            rest = &rest[1..];
        } else if rest.first().is_some_and(|segment| segment == "self") {
            rest = &rest[1..];
        } else {
            while rest.first().is_some_and(|segment| segment == "super") {
                if base.pop().is_none() {
                    return ResolutionFactory::unresolved_for_path(
                        PathResolutionKind::Unresolved,
                        state,
                        path,
                    );
                }
                rest = &rest[1..];
            }
        }
        let Some(first) = rest.first() else {
            return ResolutionFactory::empty_scope_resolution(state, path);
        };
        if rooted
            && path.first().is_some_and(|segment| segment == "::")
            && !state.no_implicit_prelude
            && self
                .extern_prelude_crates
                .get(&state.context_index)
                .is_some_and(|crates| crates.contains(SymbolIndexSupport::identifier_name(first)))
        {
            return ResolutionFactory::external_resolution(
                state,
                SymbolIndexSupport::identifier_name(first),
                &rest[1..],
                true,
                ExternalItemSource::ExplicitPath,
            );
        }
        let has_explicit_scope = path
            .first()
            .is_some_and(|segment| matches!(segment.as_str(), "crate" | "::" | "self" | "super"));
        if !has_explicit_scope && base == state.requester {
            if let Some(offset) = state.offset {
                if matches!(
                    state.path_namespace,
                    PathNamespace::Type
                        | PathNamespace::Value
                        | PathNamespace::Any
                        | PathNamespace::Import
                ) {
                    match self.find_type_definition(state, first) {
                        Ok(Some(definition))
                            if definition.kind() == SymbolKind::Module
                                && definition.target_namespace().is_some() =>
                        {
                            if rest.len() == 1 {
                                return ResolutionFactory::local_definition_resolution(
                                    state,
                                    definition.definition_id(),
                                );
                            }
                            let Some(target_namespace) = definition.target_namespace() else {
                                return ResolutionFactory::unresolved_for_path(
                                    PathResolutionKind::Unresolved,
                                    state,
                                    path,
                                );
                            };
                            let resolution =
                                self.resolve_inner(state, target_namespace, &rest[1..]);
                            return resolution.with_root(PathRootKind::LocalDefinition, None);
                        }
                        Err(()) => {
                            return ResolutionFactory::unresolved_for_path(
                                PathResolutionKind::Ambiguous,
                                state,
                                path,
                            );
                        }
                        Ok(Some(_)) | Ok(None) => {}
                    }
                }
                let local_definition = if state.path_namespace == PathNamespace::Macro {
                    self.find_macro_alias_definition(state, offset, first)
                } else if matches!(
                    state.path_namespace,
                    PathNamespace::Type | PathNamespace::Any | PathNamespace::Import
                ) {
                    self.find_type_definition(state, first)
                } else {
                    Ok(None)
                };
                match local_definition {
                    Ok(Some(definition)) if definition.kind() == SymbolKind::UseAlias => {
                        let resolution = self.resolve_local_alias(state, path, rest, definition);
                        if !matches!(resolution.target(), ResolutionTarget::NonType) {
                            return resolution;
                        }
                    }
                    Ok(Some(definition)) if definition.kind() == SymbolKind::ExternalCrate => {
                        let Some(crate_name) =
                            definition.target_path().and_then(|path| path.first())
                        else {
                            return ResolutionFactory::unresolved_for_path(
                                PathResolutionKind::Unresolved,
                                state,
                                path,
                            );
                        };
                        return ResolutionFactory::external_resolution(
                            state,
                            crate_name,
                            rest,
                            true,
                            ExternalItemSource::ExplicitPath,
                        );
                    }
                    Ok(Some(definition)) => {
                        if rest.len() > 1 {
                            return ResolutionFactory::unresolved_for_path(
                                PathResolutionKind::Unresolved,
                                state,
                                path,
                            );
                        }
                        return ResolutionFactory::local_definition_resolution(
                            state,
                            definition.definition_id(),
                        );
                    }
                    Err(()) => {
                        return ResolutionFactory::unresolved_for_path(
                            PathResolutionKind::Ambiguous,
                            state,
                            path,
                        );
                    }
                    Ok(None) => {}
                }
                if state.path_namespace == PathNamespace::Value {
                    if let Some(binding) = self.find_local_binding(state, offset, first) {
                        if let Some(target_path) = binding.target_path() {
                            let key = binding.id();
                            if !state.seen_local_aliases.insert(key) {
                                return ResolutionFactory::unresolved_for_path(
                                    PathResolutionKind::AliasCycle,
                                    state,
                                    path,
                                );
                            }
                            state.alias_chain.push(binding.name().to_owned());
                            let mut redirected = target_path.to_vec();
                            let suffix_length = rest.len().saturating_sub(1);
                            redirected.extend(rest.iter().skip(1).cloned());
                            let mut resolution =
                                self.resolve_inner(state, state.requester, &redirected);
                            if resolution.external_path_depth() == Some(suffix_length) {
                                resolution.set_external_crate_qualifier(true);
                            } else if resolution.external_crate().is_some() {
                                resolution.set_external_crate_qualifier(false);
                            }
                            state.seen_local_aliases.remove(&key);
                            return resolution.with_alias_root();
                        }
                        return ResolutionFactory::local_binding_resolution(state, binding.id());
                    }
                    match self.find_value_definition(state, offset, first) {
                        Ok(Some(definition)) => {
                            return ResolutionFactory::local_definition_resolution(
                                state,
                                definition.definition_id(),
                            );
                        }
                        Err(()) => {
                            return ResolutionFactory::unresolved_for_path(
                                PathResolutionKind::Ambiguous,
                                state,
                                path,
                            );
                        }
                        Ok(None) => {}
                    }
                    match self.find_type_definition(state, first) {
                        Ok(Some(definition))
                            if matches!(
                                definition.kind(),
                                SymbolKind::Struct | SymbolKind::Enum
                            ) =>
                        {
                            return ResolutionFactory::local_definition_resolution(
                                state,
                                definition.definition_id(),
                            );
                        }
                        Err(()) => {
                            return ResolutionFactory::unresolved_for_path(
                                PathResolutionKind::Ambiguous,
                                state,
                                path,
                            );
                        }
                        Ok(Some(_)) | Ok(None) => {}
                    }
                }
                if state.path_namespace == PathNamespace::Any {
                    if let Some(binding) = self.find_local_binding(state, offset, first) {
                        if let Some(target_path) = binding.target_path() {
                            let key = binding.id();
                            if !state.seen_local_aliases.insert(key) {
                                return ResolutionFactory::unresolved_for_path(
                                    PathResolutionKind::AliasCycle,
                                    state,
                                    path,
                                );
                            }
                            state.alias_chain.push(binding.name().to_owned());
                            let mut redirected = target_path.to_vec();
                            let suffix_length = rest.len().saturating_sub(1);
                            redirected.extend(rest.iter().skip(1).cloned());
                            let mut resolution =
                                self.resolve_inner(state, state.requester, &redirected);
                            if resolution.external_path_depth() == Some(suffix_length) {
                                resolution.set_external_crate_qualifier(true);
                            } else if resolution.external_crate().is_some() {
                                resolution.set_external_crate_qualifier(false);
                            }
                            state.seen_local_aliases.remove(&key);
                            return resolution.with_alias_root();
                        }
                        return ResolutionFactory::local_binding_resolution(state, binding.id());
                    }
                    match self.find_value_definition(state, offset, first) {
                        Ok(Some(definition)) => {
                            return ResolutionFactory::local_definition_resolution(
                                state,
                                definition.definition_id(),
                            );
                        }
                        Err(()) => {
                            return ResolutionFactory::unresolved_for_path(
                                PathResolutionKind::Ambiguous,
                                state,
                                path,
                            );
                        }
                        Ok(None) => {}
                    }
                }
            }
        }
        let candidate = match self.symbol_lookup.find_symbol(state, &base, first) {
            Ok(Some(candidate)) => candidate,
            Err(()) => {
                return ResolutionFactory::unresolved_for_path(
                    PathResolutionKind::Ambiguous,
                    state,
                    path,
                )
            }
            Ok(None) => {
                if !has_explicit_scope
                    && rest.len() == 1
                    && SymbolIndexSupport::is_primitive_type(first)
                {
                    return ResolutionFactory::primitive_resolution(state);
                }
                if !has_explicit_scope && rest.len() == 1 && !state.no_implicit_prelude {
                    if let Some(configuration) =
                        self.prelude_configurations.get(&state.context_index)
                    {
                        if let Some(item) = ExternalItemCatalog::prelude_item(
                            SymbolIndexSupport::identifier_name(first),
                            configuration,
                        ) {
                            return ResolutionFactory::prelude_resolution(
                                state,
                                configuration.provider_crate(),
                                item,
                            );
                        }
                    }
                }
                if (rooted || base == base_namespace)
                    && !state.no_implicit_prelude
                    && self
                        .extern_prelude_crates
                        .get(&state.context_index)
                        .is_some_and(|crates| {
                            crates.contains(SymbolIndexSupport::identifier_name(first))
                        })
                {
                    return ResolutionFactory::external_resolution(
                        state,
                        SymbolIndexSupport::identifier_name(first),
                        &rest[1..],
                        true,
                        ExternalItemSource::ExplicitPath,
                    );
                }
                if state.path_namespace == PathNamespace::Type
                    && !has_explicit_scope
                    && base == state.requester
                    && state.offset.is_some_and(|offset| {
                        self.local_bindings
                            .find(
                                state.module,
                                offset,
                                first,
                                state.query_condition.as_deref(),
                            )
                            .is_some()
                    })
                {
                    return ResolutionFactory::non_type_resolution(state);
                }
                return ResolutionFactory::unresolved_for_path(
                    PathResolutionKind::Unresolved,
                    state,
                    path,
                );
            }
        };
        if candidate.kind() == SymbolKind::UseAlias {
            let visibility = candidate.is_visible_from(state.requester);
            if visibility == VisibilityResult::Private {
                return ResolutionFactory::definition_resolution(
                    state,
                    candidate.definition_id(),
                    PathRootKind::UseAlias,
                    visibility,
                );
            }
            let key = (candidate.namespace().to_vec(), candidate.name().to_owned());
            if !state.seen_aliases.insert(key) {
                if let Some(external_crate) = self
                    .symbol_lookup
                    .self_reexported_external_crate(candidate, state.context_index)
                {
                    let mut resolution = ResolutionFactory::external_resolution(
                        state,
                        &external_crate,
                        &rest[1..],
                        true,
                        ExternalItemSource::ExplicitPath,
                    );
                    resolution.set_target(ResolutionTarget::Definition(candidate.definition_id()));
                    resolution.set_visibility(candidate.is_visible_from(state.requester));
                    return resolution;
                }
                return ResolutionFactory::unresolved_for_path(
                    PathResolutionKind::AliasCycle,
                    state,
                    path,
                );
            }
            state.alias_chain.push(candidate.name().to_owned());
            state.alias_definitions.push(candidate.definition_id());
            let mut redirected = candidate.target_path().unwrap_or_default().to_vec();
            let suffix_length = rest.len().saturating_sub(1);
            redirected.extend(rest.iter().skip(1).cloned());
            let request_offset = state.offset.take();
            let request_no_implicit_prelude = state.no_implicit_prelude;
            state.no_implicit_prelude = self
                .no_implicit_prelude_scopes
                .contains(&(candidate.context_index(), candidate.namespace().to_vec()));
            let mut resolution = self.resolve_inner(state, candidate.namespace(), &redirected);
            state.offset = request_offset;
            state.no_implicit_prelude = request_no_implicit_prelude;
            if resolution.external_path_depth() == Some(suffix_length) {
                resolution.set_external_crate_qualifier(true);
            } else if resolution.external_crate().is_some() {
                resolution.set_external_crate_qualifier(false);
            }
            state
                .seen_aliases
                .remove(&(candidate.namespace().to_vec(), candidate.name().to_owned()));
            state.alias_definitions.pop();
            return resolution.with_alias_root();
        }
        if !SymbolIndexSupport::symbol_matches_namespace(candidate.kind(), state.path_namespace) {
            return ResolutionFactory::non_type_resolution(state);
        }
        if let Some(external) = candidate.external_crate() {
            let resolution = ResolutionFactory::external_resolution(
                state,
                external,
                &rest[1..],
                true,
                ExternalItemSource::ExplicitPath,
            );
            return resolution;
        }
        let visibility = candidate.is_visible_from(state.requester);
        if visibility == VisibilityResult::Private {
            return ResolutionFactory::definition_resolution(
                state,
                candidate.definition_id(),
                PathRootKind::LocalDefinition,
                visibility,
            );
        }
        if rest.len() > 1 {
            if let Some(next_namespace) = candidate.target_namespace() {
                let resolution = self.resolve_inner(state, next_namespace, &rest[1..]);
                if has_explicit_scope {
                    return resolution.with_root(PathRootKind::ExplicitScope, None);
                }
                return resolution.with_root(PathRootKind::LocalDefinition, None);
            }
            return ResolutionFactory::unresolved_for_path(
                PathResolutionKind::Unresolved,
                state,
                path,
            );
        }
        ResolutionFactory::final_definition_resolution(
            state,
            candidate.definition_id(),
            path,
            visibility,
        )
    }

    fn resolve_local_alias(
        &self,
        state: &mut ResolveState<'_>,
        original_path: &[String],
        rest: &[String],
        definition: &LexicalDefinitionRecord,
    ) -> PathResolution {
        let id = definition.definition_id();
        if !state.seen_lexical_aliases.insert(id) {
            return ResolutionFactory::unresolved_for_path(
                PathResolutionKind::AliasCycle,
                state,
                original_path,
            );
        }
        let Some(target_path) = definition.target_path() else {
            state.seen_lexical_aliases.remove(&id);
            return ResolutionFactory::non_type_resolution(state);
        };
        state.alias_chain.push(definition.name().to_owned());
        state.alias_definitions.push(id);
        let mut redirected = target_path.to_vec();
        let suffix_length = rest.len().saturating_sub(1);
        redirected.extend(rest.iter().skip(1).cloned());
        let request_offset = state.offset;
        let request_condition = state.query_condition.clone();
        state.offset = Some(definition.resolution_anchor());
        state.query_condition = SymbolIndexSupport::combine_conditions(
            request_condition.as_deref(),
            definition.cfg_condition(),
        );
        let mut resolution = self.resolve_inner(state, state.requester, &redirected);
        state.offset = request_offset;
        state.query_condition = request_condition;
        if resolution.external_path_depth() == Some(suffix_length) {
            resolution.set_external_crate_qualifier(true);
        } else if resolution.external_crate().is_some() {
            resolution.set_external_crate_qualifier(false);
        }
        state.seen_lexical_aliases.remove(&id);
        state.alias_definitions.pop();
        state.alias_chain.pop();
        if matches!(resolution.target(), ResolutionTarget::Unresolved) {
            return ResolutionFactory::unresolved_for_path(
                PathResolutionKind::Unresolved,
                state,
                original_path,
            );
        }
        resolution.with_alias_root()
    }
}

use std::collections::BTreeSet;

use crate::{
    symbol_index::{
        path_resolution::{PathResolution, PathResolutionFactory, PathRootKind, ResolutionContext},
        prelude::{ExternalItemIdentity, ExternalItemSource},
        DefinitionId, LocalBindingId, PathNamespace, PathResolutionKind, VisibilityResult,
    },
    ModuleNode,
};

pub(super) struct ResolveState<'a> {
    pub(super) module: &'a ModuleNode,
    pub(super) context_index: usize,
    pub(super) requester: &'a [String],
    pub(super) offset: Option<usize>,
    pub(super) expansion_id: Option<&'a str>,
    pub(super) fallback_offset: Option<usize>,
    pub(super) query_condition: Option<String>,
    pub(super) no_implicit_prelude: bool,
    pub(super) alias_chain: Vec<String>,
    pub(super) alias_definitions: Vec<DefinitionId>,
    pub(super) seen_aliases: BTreeSet<(Vec<String>, String)>,
    pub(super) seen_local_aliases: BTreeSet<LocalBindingId>,
    pub(super) seen_lexical_aliases: BTreeSet<DefinitionId>,
    pub(super) path_namespace: PathNamespace,
}

pub(super) struct ResolutionFactory;

impl ResolutionFactory {
    pub(super) fn local_definition_resolution(
        state: &ResolveState<'_>,
        definition: DefinitionId,
    ) -> PathResolution {
        PathResolutionFactory::local_definition(&Self::resolution_context(state), definition)
    }

    pub(super) fn non_type_resolution(state: &ResolveState<'_>) -> PathResolution {
        PathResolutionFactory::non_type(&Self::resolution_context(state))
    }

    pub(super) fn external_resolution(
        state: &ResolveState<'_>,
        crate_name: &str,
        path: &[String],
        crate_qualifier: bool,
        source: ExternalItemSource,
    ) -> PathResolution {
        PathResolutionFactory::external(
            &Self::resolution_context(state),
            crate_name,
            path,
            crate_qualifier,
            source,
        )
    }

    pub(super) fn prelude_resolution(
        state: &ResolveState<'_>,
        crate_name: &str,
        item: ExternalItemIdentity,
    ) -> PathResolution {
        PathResolutionFactory::prelude(&Self::resolution_context(state), crate_name, item)
    }

    pub(super) fn unresolved_for_path(
        kind: PathResolutionKind,
        state: &ResolveState<'_>,
        path: &[String],
    ) -> PathResolution {
        PathResolutionFactory::unresolved_for_path(kind, &Self::resolution_context(state), path)
    }

    pub(super) fn primitive_resolution(state: &ResolveState<'_>) -> PathResolution {
        PathResolutionFactory::primitive(&Self::resolution_context(state))
    }

    pub(super) fn empty_scope_resolution(
        state: &ResolveState<'_>,
        path: &[String],
    ) -> PathResolution {
        PathResolutionFactory::empty_scope(&Self::resolution_context(state), path)
    }

    pub(super) fn local_binding_resolution(
        state: &ResolveState<'_>,
        binding: LocalBindingId,
    ) -> PathResolution {
        PathResolutionFactory::local_binding(&Self::resolution_context(state), binding)
    }

    pub(super) fn definition_resolution(
        state: &ResolveState<'_>,
        definition: DefinitionId,
        root_kind: PathRootKind,
        visibility: VisibilityResult,
    ) -> PathResolution {
        PathResolutionFactory::definition(
            &Self::resolution_context(state),
            definition,
            root_kind,
            visibility,
        )
    }

    pub(super) fn final_definition_resolution(
        state: &ResolveState<'_>,
        definition: DefinitionId,
        path: &[String],
        visibility: VisibilityResult,
    ) -> PathResolution {
        PathResolutionFactory::final_definition(
            &Self::resolution_context(state),
            definition,
            path,
            visibility,
        )
    }

    fn resolution_context<'a>(state: &'a ResolveState<'_>) -> ResolutionContext<'a> {
        ResolutionContext::new(&state.alias_chain, &state.alias_definitions)
    }
}

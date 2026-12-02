use super::{
    prelude::{ExternalItemCatalog, ExternalItemIdentity, ExternalItemSource},
    DefinitionId, LocalBindingId, PathResolutionKind, ResolutionTarget, VisibilityResult,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PathRootKind {
    ExternPreludeCrate,
    ExplicitScope,
    LocalDefinition,
    Primitive,
    UseAlias,
    Unresolved,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PathRootIdentity {
    kind: PathRootKind,
    external_crate: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PathResolution {
    kind: PathResolutionKind,
    target: ResolutionTarget,
    root: PathRootIdentity,
    external_crate: Option<String>,
    external_path: Vec<String>,
    external_path_depth: Option<usize>,
    external_item: Option<ExternalItemIdentity>,
    external_item_source: Option<ExternalItemSource>,
    external_crate_qualifier: bool,
    visibility: VisibilityResult,
    alias_chain: Vec<String>,
    alias_definitions: Vec<DefinitionId>,
}

pub(super) struct ResolutionContext<'a> {
    alias_chain: &'a [String],
    alias_definitions: &'a [DefinitionId],
}

impl<'a> ResolutionContext<'a> {
    pub(super) fn new(alias_chain: &'a [String], alias_definitions: &'a [DefinitionId]) -> Self {
        Self {
            alias_chain,
            alias_definitions,
        }
    }
}

pub(super) struct PathResolutionFactory;

impl PathResolutionFactory {
    pub(super) fn empty_scope(context: &ResolutionContext<'_>, path: &[String]) -> PathResolution {
        empty_scope_resolution(context, path)
    }

    pub(super) fn local_binding(
        context: &ResolutionContext<'_>,
        binding: LocalBindingId,
    ) -> PathResolution {
        local_binding_resolution(context, binding)
    }

    pub(super) fn definition(
        context: &ResolutionContext<'_>,
        definition: DefinitionId,
        root_kind: PathRootKind,
        visibility: VisibilityResult,
    ) -> PathResolution {
        definition_resolution(context, definition, root_kind, visibility)
    }

    pub(super) fn final_definition(
        context: &ResolutionContext<'_>,
        definition: DefinitionId,
        path: &[String],
        visibility: VisibilityResult,
    ) -> PathResolution {
        final_definition_resolution(context, definition, path, visibility)
    }

    pub(super) fn local_definition(
        context: &ResolutionContext<'_>,
        definition: DefinitionId,
    ) -> PathResolution {
        local_definition_resolution(context, definition)
    }

    pub(super) fn non_type(context: &ResolutionContext<'_>) -> PathResolution {
        non_type_resolution(context)
    }

    pub(super) fn external(
        context: &ResolutionContext<'_>,
        crate_name: &str,
        path: &[String],
        crate_qualifier: bool,
        source: ExternalItemSource,
    ) -> PathResolution {
        external_resolution(context, crate_name, path, crate_qualifier, source)
    }

    pub(super) fn prelude(
        context: &ResolutionContext<'_>,
        crate_name: &str,
        item: ExternalItemIdentity,
    ) -> PathResolution {
        prelude_resolution(context, crate_name, item)
    }

    pub(super) fn unresolved_for_path(
        kind: PathResolutionKind,
        context: &ResolutionContext<'_>,
        path: &[String],
    ) -> PathResolution {
        unresolved_for_path(kind, context, path)
    }

    pub(super) fn primitive(context: &ResolutionContext<'_>) -> PathResolution {
        primitive_resolution(context)
    }
}

impl PathResolution {
    pub fn kind(&self) -> PathResolutionKind {
        self.kind
    }

    pub fn target(&self) -> &ResolutionTarget {
        &self.target
    }

    pub fn root(&self) -> &PathRootIdentity {
        &self.root
    }

    pub fn external_crate(&self) -> Option<&str> {
        self.external_crate.as_deref()
    }

    pub fn external_path(&self) -> &[String] {
        &self.external_path
    }

    pub fn external_item_identity(&self) -> Option<&ExternalItemIdentity> {
        self.external_item.as_ref()
    }

    pub fn external_item_source(&self) -> Option<ExternalItemSource> {
        self.external_item_source
    }

    pub fn visibility(&self) -> VisibilityResult {
        self.visibility
    }

    pub fn alias_chain(&self) -> &[String] {
        &self.alias_chain
    }

    pub fn alias_definitions(&self) -> &[DefinitionId] {
        &self.alias_definitions
    }

    pub fn is_external_crate_qualifier(&self) -> bool {
        self.external_crate_qualifier
    }

    pub(super) fn external_path_depth(&self) -> Option<usize> {
        self.external_path_depth
    }

    pub(super) fn set_external_crate_qualifier(&mut self, value: bool) {
        self.external_crate_qualifier = value;
    }

    pub(super) fn set_target(&mut self, target: ResolutionTarget) {
        self.target = target;
    }

    pub(super) fn set_visibility(&mut self, visibility: VisibilityResult) {
        self.visibility = visibility;
    }

    pub(super) fn with_root(mut self, kind: PathRootKind, external_crate: Option<String>) -> Self {
        self.root = PathRootIdentity {
            kind,
            external_crate,
        };
        self
    }

    pub(super) fn with_alias_root(mut self) -> Self {
        let external_crate = self.root.external_crate.clone();
        self.root = PathRootIdentity {
            kind: PathRootKind::UseAlias,
            external_crate,
        };
        if self.external_item.is_some() {
            self.external_item_source = Some(ExternalItemSource::UseAlias);
        }
        self
    }
}

impl PathRootIdentity {
    pub fn kind(&self) -> PathRootKind {
        self.kind
    }

    pub fn external_crate(&self) -> Option<&str> {
        self.external_crate.as_deref()
    }
}

fn empty_scope_resolution(context: &ResolutionContext<'_>, path: &[String]) -> PathResolution {
    PathResolution {
        kind: PathResolutionKind::Local,
        target: ResolutionTarget::Unresolved,
        root: root_identity_for_explicit_scope(path),
        external_crate: None,
        external_path: Vec::new(),
        external_path_depth: None,
        external_item: None,
        external_item_source: None,
        external_crate_qualifier: false,
        visibility: VisibilityResult::Reachable,
        alias_chain: context.alias_chain.to_vec(),
        alias_definitions: context.alias_definitions.to_vec(),
    }
}

fn local_binding_resolution(
    context: &ResolutionContext<'_>,
    binding: LocalBindingId,
) -> PathResolution {
    PathResolution {
        kind: PathResolutionKind::Local,
        target: ResolutionTarget::LocalBinding(binding),
        root: PathRootIdentity {
            kind: PathRootKind::LocalDefinition,
            external_crate: None,
        },
        external_crate: None,
        external_path: Vec::new(),
        external_path_depth: None,
        external_item: None,
        external_item_source: None,
        external_crate_qualifier: false,
        visibility: VisibilityResult::Reachable,
        alias_chain: context.alias_chain.to_vec(),
        alias_definitions: context.alias_definitions.to_vec(),
    }
}

fn definition_resolution(
    context: &ResolutionContext<'_>,
    definition: DefinitionId,
    root_kind: PathRootKind,
    visibility: VisibilityResult,
) -> PathResolution {
    PathResolution {
        kind: PathResolutionKind::Local,
        target: ResolutionTarget::Definition(definition),
        root: PathRootIdentity {
            kind: root_kind,
            external_crate: None,
        },
        external_crate: None,
        external_path: Vec::new(),
        external_path_depth: None,
        external_item: None,
        external_item_source: None,
        external_crate_qualifier: false,
        visibility,
        alias_chain: context.alias_chain.to_vec(),
        alias_definitions: context.alias_definitions.to_vec(),
    }
}

fn final_definition_resolution(
    context: &ResolutionContext<'_>,
    definition: DefinitionId,
    path: &[String],
    visibility: VisibilityResult,
) -> PathResolution {
    definition_resolution(
        context,
        definition,
        root_identity_for_explicit_scope(path).kind,
        visibility,
    )
}

fn local_definition_resolution(
    context: &ResolutionContext<'_>,
    definition: DefinitionId,
) -> PathResolution {
    definition_resolution(
        context,
        definition,
        PathRootKind::LocalDefinition,
        VisibilityResult::Reachable,
    )
}

fn non_type_resolution(context: &ResolutionContext<'_>) -> PathResolution {
    PathResolution {
        kind: PathResolutionKind::Local,
        target: ResolutionTarget::NonType,
        root: PathRootIdentity {
            kind: PathRootKind::LocalDefinition,
            external_crate: None,
        },
        external_crate: None,
        external_path: Vec::new(),
        external_path_depth: None,
        external_item: None,
        external_item_source: None,
        external_crate_qualifier: false,
        visibility: VisibilityResult::Reachable,
        alias_chain: context.alias_chain.to_vec(),
        alias_definitions: context.alias_definitions.to_vec(),
    }
}

fn external_resolution(
    context: &ResolutionContext<'_>,
    crate_name: &str,
    path: &[String],
    crate_qualifier: bool,
    source: ExternalItemSource,
) -> PathResolution {
    let item = ExternalItemCatalog::explicit_item(crate_name, path);
    PathResolution {
        kind: PathResolutionKind::ExternalCrate,
        target: ResolutionTarget::External,
        root: external_crate_root(crate_name),
        external_crate: Some(crate_name.to_owned()),
        external_path: path.to_vec(),
        external_path_depth: Some(path.len()),
        external_item_source: item.as_ref().map(|_| source),
        external_item: item,
        external_crate_qualifier: crate_qualifier,
        visibility: VisibilityResult::Public,
        alias_chain: context.alias_chain.to_vec(),
        alias_definitions: context.alias_definitions.to_vec(),
    }
}

fn prelude_resolution(
    context: &ResolutionContext<'_>,
    crate_name: &str,
    item: ExternalItemIdentity,
) -> PathResolution {
    PathResolution {
        kind: PathResolutionKind::ExternalCrate,
        target: ResolutionTarget::External,
        root: external_crate_root(crate_name),
        external_crate: Some(crate_name.to_owned()),
        external_path: Vec::new(),
        external_path_depth: Some(0),
        external_item: Some(item),
        external_item_source: Some(ExternalItemSource::ImplicitPrelude),
        external_crate_qualifier: false,
        visibility: VisibilityResult::Public,
        alias_chain: context.alias_chain.to_vec(),
        alias_definitions: context.alias_definitions.to_vec(),
    }
}

fn unresolved(kind: PathResolutionKind, context: &ResolutionContext<'_>) -> PathResolution {
    PathResolution {
        kind,
        root: PathRootIdentity {
            kind: PathRootKind::Unresolved,
            external_crate: None,
        },
        target: match kind {
            PathResolutionKind::Unresolved => ResolutionTarget::Unresolved,
            PathResolutionKind::Ambiguous => ResolutionTarget::Ambiguous,
            PathResolutionKind::AliasCycle => ResolutionTarget::AliasCycle,
            PathResolutionKind::Local | PathResolutionKind::ExternalCrate => {
                ResolutionTarget::Unresolved
            }
        },
        external_crate: None,
        external_path: Vec::new(),
        external_path_depth: None,
        external_item: None,
        external_item_source: None,
        external_crate_qualifier: false,
        visibility: VisibilityResult::Unknown,
        alias_chain: context.alias_chain.to_vec(),
        alias_definitions: context.alias_definitions.to_vec(),
    }
}

fn unresolved_for_path(
    kind: PathResolutionKind,
    context: &ResolutionContext<'_>,
    path: &[String],
) -> PathResolution {
    let mut resolution = unresolved(kind, context);
    if is_explicit_scope(path) {
        resolution.root = PathRootIdentity {
            kind: PathRootKind::ExplicitScope,
            external_crate: None,
        };
    }
    resolution
}

fn primitive_resolution(context: &ResolutionContext<'_>) -> PathResolution {
    PathResolution {
        kind: PathResolutionKind::Local,
        target: ResolutionTarget::Primitive,
        root: PathRootIdentity {
            kind: PathRootKind::Primitive,
            external_crate: None,
        },
        external_crate: None,
        external_path: Vec::new(),
        external_path_depth: None,
        external_item: None,
        external_item_source: None,
        external_crate_qualifier: false,
        visibility: VisibilityResult::Reachable,
        alias_chain: context.alias_chain.to_vec(),
        alias_definitions: context.alias_definitions.to_vec(),
    }
}

fn root_identity_for_explicit_scope(path: &[String]) -> PathRootIdentity {
    let kind = if is_explicit_scope(path) {
        PathRootKind::ExplicitScope
    } else {
        PathRootKind::LocalDefinition
    };
    PathRootIdentity {
        kind,
        external_crate: None,
    }
}

fn external_crate_root(name: &str) -> PathRootIdentity {
    PathRootIdentity {
        kind: PathRootKind::ExternPreludeCrate,
        external_crate: Some(name.to_owned()),
    }
}

fn is_explicit_scope(path: &[String]) -> bool {
    path.first()
        .is_some_and(|segment| matches!(segment.as_str(), "crate" | "::" | "self" | "super"))
}

mod builder;
mod definition;
mod index;
mod local_bindings;
mod path_resolution;
mod prelude;
mod support;

pub use definition::{
    DefinitionRecord, LexicalDefinitionRecord, LocalBindingId, PathNamespace, ResolutionTarget,
};
pub use index::{ConditionedPathResolutionQuery, ExpansionPathResolutionQuery, SymbolIndex};
pub use path_resolution::{PathResolution, PathRootIdentity, PathRootKind};
pub use prelude::{ExternalItemIdentity, ExternalItemKind, ExternalItemSource};

pub(crate) use builder::SymbolIndexBuilder;
pub(crate) use index::{ExpansionTypeDefinitionQuery, TypeDefinitionCandidate};
pub(crate) use support::SymbolIndexSupport;

use std::{
    iter::repeat_n,
    path::{Path, PathBuf},
};

use cop_model::SourceSpan;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SymbolKind {
    Module,
    Struct,
    Enum,
    Union,
    TypeAlias,
    Trait,
    Constant,
    Static,
    Function,
    AssociatedItem,
    UseAlias,
    ExternalCrate,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SymbolVisibility {
    Private,
    Public,
    Restricted(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PathResolutionKind {
    Local,
    ExternalCrate,
    Unresolved,
    Ambiguous,
    AliasCycle,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VisibilityResult {
    Public,
    Reachable,
    Private,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct DefinitionId(usize);

impl DefinitionId {
    pub fn index(self) -> usize {
        self.0
    }

    pub(crate) fn new(index: usize) -> Self {
        Self(index)
    }
}

pub(super) struct SymbolRecordData {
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
    pub(super) span: Option<SourceSpan>,
    pub(super) cfg_condition: Option<String>,
}

pub(super) struct ProviderExpansionRebase<'a> {
    pub(super) context_index: usize,
    pub(super) target_name: &'a str,
    pub(super) provider_namespace: &'a [String],
    pub(super) resolution_root: &'a str,
    pub(super) expansion_id: &'a str,
    pub(super) resolution_offset: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SymbolRecord {
    definition_id: DefinitionId,
    name: String,
    kind: SymbolKind,
    visibility: SymbolVisibility,
    context_index: usize,
    target_name: String,
    namespace: Vec<String>,
    target_namespace: Option<Vec<String>>,
    target_path: Option<Vec<String>>,
    external_crate: Option<String>,
    file_path: PathBuf,
    span: Option<SourceSpan>,
    cfg_condition: Option<String>,
    resolution_overlay_id: Option<String>,
    resolution_offset: Option<usize>,
}

impl SymbolRecord {
    pub(super) fn new(data: SymbolRecordData) -> Self {
        Self {
            definition_id: DefinitionId(usize::MAX),
            name: data.name,
            kind: data.kind,
            visibility: data.visibility,
            context_index: data.context_index,
            target_name: data.target_name,
            namespace: data.namespace,
            target_namespace: data.target_namespace,
            target_path: data.target_path,
            external_crate: data.external_crate,
            file_path: data.file_path,
            span: data.span,
            cfg_condition: data.cfg_condition,
            resolution_overlay_id: None,
            resolution_offset: None,
        }
    }

    pub(super) fn into_resolution_overlay(
        mut self,
        expansion_id: String,
        resolution_offset: usize,
    ) -> Self {
        self.span = None;
        self.resolution_overlay_id = Some(expansion_id);
        self.resolution_offset = Some(resolution_offset);
        self
    }

    pub(super) fn rebase_provider_for_expansion(
        &self,
        rebase: ProviderExpansionRebase<'_>,
    ) -> Self {
        let mut namespace = rebase.provider_namespace.to_vec();
        namespace.extend(self.namespace.iter().cloned());
        let target_namespace = self.target_namespace.as_ref().map(|target| {
            let mut namespace = rebase.provider_namespace.to_vec();
            namespace.extend(target.iter().cloned());
            namespace
        });
        let target_path = self.target_path.as_ref().map(|path| {
            let mut path = path.clone();
            if path.first().is_some_and(|segment| segment == "crate") {
                path[0] = rebase.resolution_root.to_owned();
            }
            path
        });
        Self::new(SymbolRecordData {
            name: self.name.clone(),
            kind: self.kind,
            visibility: self.visibility_for_provider_expansion(),
            context_index: rebase.context_index,
            target_name: rebase.target_name.to_owned(),
            namespace,
            target_namespace,
            target_path,
            external_crate: self.external_crate.clone(),
            file_path: self.file_path.clone(),
            span: None,
            cfg_condition: self.cfg_condition.clone(),
        })
        .into_resolution_overlay(rebase.expansion_id.to_owned(), rebase.resolution_offset)
    }

    fn visibility_for_provider_expansion(&self) -> SymbolVisibility {
        let SymbolVisibility::Restricted(scope) = &self.visibility else {
            return self.visibility.clone();
        };
        let restriction = scope.trim_matches(['(', ')', ' ']);
        let crate_relative_path = if restriction == "crate" {
            Some("")
        } else if let Some(path) = restriction.strip_prefix("in crate") {
            if path.is_empty() || path.starts_with("::") {
                Some(path.strip_prefix("::").unwrap_or(path))
            } else {
                None
            }
        } else {
            None
        };
        let Some(crate_relative_path) = crate_relative_path else {
            return self.visibility.clone();
        };
        let declaration_namespace = if self.kind == SymbolKind::AssociatedItem {
            &self.namespace[..self.namespace.len().saturating_sub(1)]
        } else {
            &self.namespace
        };
        let mut relative_scope = repeat_n("super", declaration_namespace.len())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if relative_scope.is_empty() {
            relative_scope.push("self".to_owned());
        }
        relative_scope.extend(
            crate_relative_path
                .split("::")
                .filter(|segment| !segment.is_empty())
                .map(str::to_owned),
        );
        SymbolVisibility::Restricted(format!("(in {})", relative_scope.join("::")))
    }

    pub fn definition_id(&self) -> DefinitionId {
        self.definition_id
    }

    fn set_definition_id(&mut self, definition_id: DefinitionId) {
        self.definition_id = definition_id;
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn kind(&self) -> SymbolKind {
        self.kind
    }

    pub fn visibility(&self) -> &SymbolVisibility {
        &self.visibility
    }

    pub fn target_name(&self) -> &str {
        &self.target_name
    }

    pub fn context_index(&self) -> usize {
        self.context_index
    }

    pub fn namespace(&self) -> &[String] {
        &self.namespace
    }

    pub fn target_namespace(&self) -> Option<&[String]> {
        self.target_namespace.as_deref()
    }

    pub fn target_path(&self) -> Option<&[String]> {
        self.target_path.as_deref()
    }

    pub fn external_crate(&self) -> Option<&str> {
        self.external_crate.as_deref()
    }

    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    pub fn span(&self) -> Option<&SourceSpan> {
        self.span.as_ref()
    }

    pub fn cfg_condition(&self) -> Option<&str> {
        self.cfg_condition.as_deref()
    }

    pub fn is_resolution_overlay(&self) -> bool {
        self.resolution_overlay_id.is_some()
    }

    pub fn resolution_overlay_id(&self) -> Option<&str> {
        self.resolution_overlay_id.as_deref()
    }

    pub(crate) fn resolution_offset(&self) -> Option<usize> {
        self.resolution_offset
    }

    pub fn is_visible_from(&self, namespace: &[String]) -> VisibilityResult {
        let visibility_namespace = if self.kind == SymbolKind::AssociatedItem {
            &self.namespace[..self.namespace.len().saturating_sub(1)]
        } else {
            &self.namespace
        };
        let Some(visible_scope) = self.visibility.visible_scope(visibility_namespace) else {
            return VisibilityResult::Unknown;
        };
        if matches!(self.visibility, SymbolVisibility::Public) {
            VisibilityResult::Public
        } else if namespace.starts_with(&visible_scope) {
            VisibilityResult::Reachable
        } else {
            VisibilityResult::Private
        }
    }
}

impl SymbolVisibility {
    pub(crate) fn visible_scope(&self, declaration_namespace: &[String]) -> Option<Vec<String>> {
        match self {
            Self::Private => Some(declaration_namespace.to_vec()),
            Self::Public => Some(Vec::new()),
            Self::Restricted(scope) => restricted_namespace(scope, declaration_namespace),
        }
    }
}

fn restricted_namespace(scope: &str, declaration_namespace: &[String]) -> Option<Vec<String>> {
    let restriction = scope.trim_matches(['(', ')', ' ']);
    match restriction {
        "crate" => Some(Vec::new()),
        "self" => Some(declaration_namespace.to_vec()),
        "super" => {
            Some(declaration_namespace[..declaration_namespace.len().saturating_sub(1)].to_vec())
        }
        value if value.starts_with("in ") => {
            let path = value.strip_prefix("in ")?.trim();
            if path == "crate" {
                return Some(Vec::new());
            }
            if path == "self" {
                return Some(declaration_namespace.to_vec());
            }
            let mut namespace = declaration_namespace.to_vec();
            for segment in path.split("::") {
                match segment {
                    "crate" => namespace.clear(),
                    "self" => {}
                    "super" => {
                        namespace.pop()?;
                    }
                    "" => {}
                    name => namespace.push(name.to_owned()),
                }
            }
            Some(namespace)
        }
        _ => None,
    }
}

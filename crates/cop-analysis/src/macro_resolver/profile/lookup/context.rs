use std::ops::Range;

use cop_cargo::{DependencyKind, TargetContext, WorkspaceDependencyProvider};
use cop_syntax::{MacroGrammar, MacroInputBinding, MacroInputLimit, ParseOutput};

use super::catalog::MacroIdentityRecord;
use crate::{
    cfg_eval::CfgDecision,
    macro_resolver::index::{MacroResolverCatalog, MacroResolverIndex},
    module_graph::ModuleNode,
    ConfiguredAst,
};

#[derive(Clone, Eq, PartialEq)]
pub(super) struct MacroIdentity {
    owner: String,
    path: Vec<String>,
    standard: Option<&'static MacroIdentityRecord>,
}

#[derive(Clone)]
pub(super) struct ResolvedPublicPath {
    name: String,
    stable_since: [u32; 3],
}

#[derive(Clone)]
pub(crate) struct ResolvedMacroProfile {
    identity: MacroIdentity,
    profile: MacroGrammar,
    path: Option<ResolvedPublicPath>,
    unavailability: Option<MacroInputLimit>,
}

pub(crate) struct ResolvedMacroInputParts {
    pub(crate) binding: MacroInputBinding,
    pub(crate) canonical_path: String,
    pub(crate) public_path: Option<String>,
    pub(crate) stable_since: Option<[u32; 3]>,
}

#[derive(Clone)]
pub(crate) enum ImportedProfile {
    Absent,
    Blocked,
    Resolved(ResolvedMacroProfile),
}

#[derive(Clone, Copy)]
pub(crate) struct MacroLookupContext<'a> {
    pub(crate) output: &'a ParseOutput,
    pub(crate) index: &'a MacroResolverIndex,
    pub(crate) catalog: &'a MacroResolverCatalog,
    pub(crate) configured_ast: &'a ConfiguredAst,
    pub(crate) module: &'a ModuleNode,
    pub(crate) modules: &'a [ModuleNode],
    pub(crate) no_std: bool,
    pub(crate) target: &'a TargetContext,
    pub(crate) call_condition: Option<&'a str>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExternalMacroIdentity {
    pub dependency: String,
    pub dependency_alias: String,
    pub dependency_declaration_id: Option<String>,
    pub dependency_key: Option<String>,
    pub canonical_path: String,
    pub provider: WorkspaceDependencyProvider,
    pub target_condition: CfgDecision,
    pub dependency_kind: DependencyKind,
    pub identity_uncertain: bool,
    pub requested_path: Vec<String>,
    pub provider_compilation_unit_id: Option<String>,
}

impl ResolvedPublicPath {
    pub(super) fn new(name: String, stable_since: [u32; 3]) -> Self {
        Self { name, stable_since }
    }
}

impl ResolvedMacroProfile {
    pub(super) fn new(owner: &str, path: &[&str], profile: MacroGrammar) -> Self {
        Self {
            identity: MacroIdentity {
                owner: owner.to_owned(),
                standard: None,
                path: path.iter().map(|segment| (*segment).to_owned()).collect(),
            },
            profile,
            path: None,
            unavailability: None,
        }
    }

    pub(super) fn standard(
        identity: &'static MacroIdentityRecord,
        path: Option<ResolvedPublicPath>,
        unavailability: Option<MacroInputLimit>,
    ) -> Self {
        Self {
            identity: MacroIdentity {
                owner: String::new(),
                path: Vec::new(),
                standard: Some(identity),
            },
            profile: identity.grammar,
            path,
            unavailability,
        }
    }

    pub(super) fn identity(&self) -> &MacroIdentity {
        &self.identity
    }

    pub(super) fn bind_parts(self, call: Range<usize>) -> ResolvedMacroInputParts {
        let canonical_path = self.identity.standard.map_or_else(
            || format!("{}::{}", self.identity.owner, self.identity.path.join("::")),
            |identity| identity.canonical_path.to_owned(),
        );
        let binding = self.unavailability.map_or_else(
            || MacroInputBinding::new(call.clone(), self.profile),
            |limit| MacroInputBinding::limited(call.clone(), self.profile, limit),
        );
        ResolvedMacroInputParts {
            binding,
            canonical_path,
            public_path: self.path.as_ref().map(|path| path.name.clone()),
            stable_since: self.path.map(|path| path.stable_since),
        }
    }
}

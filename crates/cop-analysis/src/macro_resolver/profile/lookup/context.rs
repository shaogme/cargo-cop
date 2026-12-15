use std::ops::Range;

use cop_cargo::{
    DependencyKind, ResolvedPackageIdentity, TargetContext, WorkspaceDependencyProvider,
};
use cop_syntax::{MacroInputLimit, MacroParserProfile, MacroProfileBinding, ParseOutput};

use super::catalog::{MacroExpansionEffects, MacroIdentityRecord};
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
    third_party: Option<ResolvedPackageIdentity>,
}

#[derive(Clone)]
pub(super) struct ResolvedPublicPath {
    name: String,
    stable_since: [u32; 3],
}

#[derive(Clone)]
pub(crate) struct ResolvedMacroProfile {
    identity: MacroIdentity,
    profile: MacroParserProfile,
    path: Option<ResolvedPublicPath>,
    unavailability: Option<MacroInputLimit>,
    public_path: Option<String>,
    coverage_limits: Vec<MacroInputLimit>,
}

pub(crate) struct ResolvedMacroInputParts {
    pub(crate) binding: MacroProfileBinding,
    pub(crate) canonical_path: String,
    pub(crate) public_path: Option<String>,
    pub(crate) stable_since: Option<[u32; 3]>,
    pub(crate) resolved_package: Option<ResolvedPackageIdentity>,
}

#[derive(Clone)]
pub(crate) enum ImportedProfile {
    Absent,
    Blocked,
    Resolved(Box<ResolvedMacroProfile>),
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
    pub(super) fn third_party(
        package: &ResolvedPackageIdentity,
        path: &[&str],
        profile: MacroParserProfile,
        supported: bool,
        effects: MacroExpansionEffects,
    ) -> Self {
        let public_path = format!("{}::{}", package.name(), path.join("::"));
        Self {
            identity: MacroIdentity {
                owner: package.name().to_owned(),
                path: path.iter().map(|segment| (*segment).to_owned()).collect(),
                standard: None,
                third_party: Some(package.clone()),
            },
            profile: if supported {
                profile
            } else {
                MacroParserProfile::Tokens
            },
            path: None,
            unavailability: (!supported).then_some(MacroInputLimit::UnsupportedVersion),
            public_path: Some(public_path),
            coverage_limits: effects.coverage_limits(),
        }
    }

    pub(super) fn require_feature(mut self, feature: CfgDecision) -> Self {
        if self.unavailability.is_none() {
            match feature {
                CfgDecision::True => self
                    .coverage_limits
                    .retain(|limit| *limit != MacroInputLimit::FeatureVariant),
                CfgDecision::False => {
                    self.unavailability = Some(MacroInputLimit::DependencyFeatureUnavailable)
                }
                CfgDecision::Unknown => {}
            }
        }
        self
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
                third_party: None,
            },
            profile: identity.grammar,
            path,
            unavailability,
            public_path: None,
            coverage_limits: identity.expansion.coverage_limits(),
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
        let binding = self
            .unavailability
            .map_or_else(
                || MacroProfileBinding::new(call.clone(), self.profile),
                |limit| MacroProfileBinding::limited(call.clone(), self.profile, limit),
            )
            .with_coverage_limits(self.coverage_limits.clone());
        ResolvedMacroInputParts {
            binding,
            canonical_path,
            public_path: self
                .path
                .as_ref()
                .map(|path| path.name.clone())
                .or_else(|| self.public_path.clone()),
            stable_since: self.path.map(|path| path.stable_since),
            resolved_package: self.identity.third_party.clone(),
        }
    }
}

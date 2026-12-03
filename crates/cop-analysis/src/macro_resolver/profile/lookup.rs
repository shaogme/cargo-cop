mod availability;
mod catalog;
mod context;
mod imports;
mod path;
mod standard;
mod visibility;

pub(super) use self::context::{ImportedProfile, MacroLookupContext, ResolvedMacroProfile};

use std::{collections::BTreeSet, ops::Range};

use cop_syntax::{AstNodeId, MacroInputBinding, PathSyntax};

use self::{
    availability::MacroAvailability, imports::MacroImportResolver, path::PathResolver,
    standard::StandardPathResolver,
};
use crate::{
    cfg_eval::CfgDecision, macro_resolver::index::MacroResolverIndex, module_graph::ModuleNode,
    ConfiguredAst,
};

pub(super) struct MacroPathResolver;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedMacroInput {
    binding: MacroInputBinding,
    canonical_path: String,
    public_path: Option<String>,
    stable_since: Option<[u32; 3]>,
}

impl ResolvedMacroInput {
    pub fn binding(&self) -> &MacroInputBinding {
        &self.binding
    }

    pub fn canonical_path(&self) -> &str {
        &self.canonical_path
    }

    pub fn public_path(&self) -> Option<&str> {
        self.public_path.as_deref()
    }

    pub fn stable_since(&self) -> Option<[u32; 3]> {
        self.stable_since
    }
}

impl MacroPathResolver {
    pub(super) fn bind(profile: ResolvedMacroProfile, call: Range<usize>) -> ResolvedMacroInput {
        let parts = profile.bind_parts(call);
        ResolvedMacroInput {
            binding: parts.binding,
            canonical_path: parts.canonical_path,
            public_path: parts.public_path,
            stable_since: parts.stable_since,
        }
    }

    pub(super) fn availability(context: MacroLookupContext<'_>, id: AstNodeId) -> CfgDecision {
        MacroAvailability::availability(context, id)
    }

    pub(super) fn module_for_invocation<'a>(
        modules: &'a [&ModuleNode],
        scopes: &BTreeSet<AstNodeId>,
    ) -> &'a ModuleNode {
        MacroAvailability::module_for_invocation(modules, scopes)
    }

    pub(super) fn profile_for_prelude(
        context: MacroLookupContext<'_>,
        name: &str,
        no_implicit_prelude: bool,
    ) -> Option<ResolvedMacroProfile> {
        StandardPathResolver::profile_for_prelude(context, name, no_implicit_prelude)
    }

    pub(super) fn resolve_path_profile(
        context: MacroLookupContext<'_>,
        path: &PathSyntax,
        scopes: &[AstNodeId],
    ) -> Option<ResolvedMacroProfile> {
        PathResolver::resolve_path_profile(context, path, scopes)
    }

    pub(super) fn imported_profile(
        context: MacroLookupContext<'_>,
        scope_chain: &[AstNodeId],
        name: &str,
    ) -> ImportedProfile {
        MacroImportResolver::imported_profile(context, scope_chain, name)
    }

    pub(super) fn has_macro_use_import(
        index: &MacroResolverIndex,
        configured_ast: &ConfiguredAst,
        scopes: &[AstNodeId],
        invocation_start: usize,
        inherited_macro_use: bool,
    ) -> bool {
        MacroImportResolver::has_macro_use_import(
            index,
            configured_ast,
            scopes,
            invocation_start,
            inherited_macro_use,
        )
    }
}

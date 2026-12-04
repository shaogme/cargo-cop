mod availability;
mod catalog;
mod context;
mod external;
mod imports;
mod local;
mod path;
mod standard;
mod visibility;

pub(super) use self::{
    context::{ImportedProfile, MacroLookupContext, ResolvedMacroProfile},
    external::ExternalMacroResolver,
};

use std::{collections::BTreeSet, ops::Range};

use cop_syntax::{
    AstNodeId, LocalMacroBinding, MacroDefinitionId, MacroInputBinding, MacroInvocation,
    MacroMatcherBinding, PathSyntax,
};

use self::{
    availability::MacroAvailability, imports::MacroImportResolver, local::LocalMacroResolver,
    path::PathResolver, standard::StandardPathResolver,
};
use crate::{
    cfg_eval::CfgDecision, macro_resolver::index::MacroResolverIndex, module_graph::ModuleNode,
    ConfiguredAst,
};

pub(super) struct MacroPathResolver;

#[derive(Clone, Debug, Eq, PartialEq)]
enum ResolvedMacroIdentity {
    Standard {
        canonical_path: String,
        public_path: Option<String>,
        stable_since: Option<[u32; 3]>,
    },
    Local {
        definition: MacroDefinitionId,
        canonical_path: String,
    },
    ExternalUnavailable {
        dependency: String,
        canonical_path: String,
    },
    ExternalUncertain {
        dependency: String,
        canonical_path: String,
    },
    Workspace {
        definition_id: String,
        canonical_path: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedMacroInput {
    binding: MacroInputBinding,
    identity: ResolvedMacroIdentity,
}

impl ResolvedMacroInput {
    pub fn binding(&self) -> &MacroInputBinding {
        &self.binding
    }

    pub fn canonical_path(&self) -> &str {
        match &self.identity {
            ResolvedMacroIdentity::Standard { canonical_path, .. }
            | ResolvedMacroIdentity::Local { canonical_path, .. }
            | ResolvedMacroIdentity::ExternalUnavailable { canonical_path, .. }
            | ResolvedMacroIdentity::ExternalUncertain { canonical_path, .. }
            | ResolvedMacroIdentity::Workspace { canonical_path, .. } => canonical_path,
        }
    }

    pub fn public_path(&self) -> Option<&str> {
        match &self.identity {
            ResolvedMacroIdentity::Standard { public_path, .. } => public_path.as_deref(),
            ResolvedMacroIdentity::Local { .. }
            | ResolvedMacroIdentity::ExternalUnavailable { .. }
            | ResolvedMacroIdentity::ExternalUncertain { .. }
            | ResolvedMacroIdentity::Workspace { .. } => None,
        }
    }

    pub fn stable_since(&self) -> Option<[u32; 3]> {
        match &self.identity {
            ResolvedMacroIdentity::Standard { stable_since, .. } => *stable_since,
            ResolvedMacroIdentity::Local { .. }
            | ResolvedMacroIdentity::ExternalUnavailable { .. }
            | ResolvedMacroIdentity::ExternalUncertain { .. }
            | ResolvedMacroIdentity::Workspace { .. } => None,
        }
    }

    pub fn local_definition(&self) -> Option<&MacroDefinitionId> {
        match &self.identity {
            ResolvedMacroIdentity::Standard { .. } | ResolvedMacroIdentity::Workspace { .. } => {
                None
            }
            ResolvedMacroIdentity::Local { definition, .. } => Some(definition),
            ResolvedMacroIdentity::ExternalUnavailable { .. }
            | ResolvedMacroIdentity::ExternalUncertain { .. } => None,
        }
    }

    pub fn external_dependency(&self) -> Option<&str> {
        match &self.identity {
            ResolvedMacroIdentity::ExternalUnavailable { dependency, .. }
            | ResolvedMacroIdentity::ExternalUncertain { dependency, .. } => Some(dependency),
            ResolvedMacroIdentity::Standard { .. }
            | ResolvedMacroIdentity::Local { .. }
            | ResolvedMacroIdentity::Workspace { .. } => None,
        }
    }

    pub fn workspace_definition_id(&self) -> Option<&str> {
        match &self.identity {
            ResolvedMacroIdentity::Workspace { definition_id, .. } => Some(definition_id),
            ResolvedMacroIdentity::Standard { .. }
            | ResolvedMacroIdentity::Local { .. }
            | ResolvedMacroIdentity::ExternalUnavailable { .. }
            | ResolvedMacroIdentity::ExternalUncertain { .. } => None,
        }
    }
}

impl MacroPathResolver {
    pub(super) fn resolve_local_macro(
        context: MacroLookupContext<'_>,
        invocation: &MacroInvocation,
        scope_chain: &[AstNodeId],
    ) -> Option<LocalMacroBinding> {
        LocalMacroResolver::resolve_call(context, invocation, scope_chain)
    }

    pub(super) fn bind_local(
        binding: LocalMacroBinding,
        call: Range<usize>,
        name: &str,
    ) -> ResolvedMacroInput {
        let definition = binding.definition().clone();
        let bounds = definition.bounds();
        let canonical_path = format!(
            "local::{}::{}::{}..{}",
            definition.source_instance(),
            name,
            bounds.start,
            bounds.end
        );
        ResolvedMacroInput {
            binding: MacroInputBinding::local_matcher(call, binding),
            identity: ResolvedMacroIdentity::Local {
                definition,
                canonical_path,
            },
        }
    }

    pub(super) fn bind_external_unavailable(
        dependency: String,
        canonical_path: String,
        call: Range<usize>,
    ) -> ResolvedMacroInput {
        ResolvedMacroInput {
            binding: MacroInputBinding::external_definition_unavailable(call, dependency.clone()),
            identity: ResolvedMacroIdentity::ExternalUnavailable {
                dependency,
                canonical_path,
            },
        }
    }

    pub(super) fn bind_external_uncertain(
        dependency: String,
        canonical_path: String,
        call: Range<usize>,
    ) -> ResolvedMacroInput {
        ResolvedMacroInput {
            binding: MacroInputBinding::external_identity_uncertain(call, dependency.clone()),
            identity: ResolvedMacroIdentity::ExternalUncertain {
                dependency,
                canonical_path,
            },
        }
    }

    pub(super) fn bind_workspace(
        canonical_path: String,
        definition_id: String,
        binding: MacroMatcherBinding,
        call: Range<usize>,
    ) -> ResolvedMacroInput {
        ResolvedMacroInput {
            binding: MacroInputBinding::macro_matcher(call, binding),
            identity: ResolvedMacroIdentity::Workspace {
                definition_id,
                canonical_path,
            },
        }
    }

    pub(super) fn bind(profile: ResolvedMacroProfile, call: Range<usize>) -> ResolvedMacroInput {
        let parts = profile.bind_parts(call);
        ResolvedMacroInput {
            binding: parts.binding,
            identity: ResolvedMacroIdentity::Standard {
                canonical_path: parts.canonical_path,
                public_path: parts.public_path,
                stable_since: parts.stable_since,
            },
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

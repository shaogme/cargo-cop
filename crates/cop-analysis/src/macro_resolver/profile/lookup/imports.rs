use std::collections::BTreeSet;

use cop_syntax::AstNodeId;

use super::{
    availability::MacroAvailability,
    context::{ImportedProfile, MacroLookupContext},
    path::PathResolver,
};
use crate::{
    cfg_eval::CfgDecision,
    macro_resolver::index::{IndexedMacroUseKind, IndexedUse, MacroResolverIndex},
    ConfiguredAst,
};

pub(super) struct MacroImportResolver;

impl MacroImportResolver {
    pub(super) fn imported_profile(
        context: MacroLookupContext<'_>,
        scope_chain: &[AstNodeId],
        name: &str,
    ) -> ImportedProfile {
        for scope in scope_chain {
            let Some(entries) = context.index.scope(*scope) else {
                continue;
            };
            let mut uses = entries.uses.get(name).cloned().unwrap_or_default();
            uses.extend(entries.glob_uses.iter().map(|usage| IndexedUse {
                node_id: usage.node_id,
                path: usage.path.clone(),
                is_glob: true,
            }));
            if uses.is_empty() {
                continue;
            }
            let mut profiles = Vec::new();
            for usage in uses {
                let decision = MacroAvailability::availability(context, usage.node_id);
                if decision == CfgDecision::False {
                    continue;
                }
                if usage.is_glob || decision != CfgDecision::True {
                    profiles.push(None);
                    continue;
                }
                let Some(path) = usage.path.as_deref() else {
                    profiles.push(None);
                    continue;
                };
                let use_scopes = context.index.scope_chain(usage.node_id);
                profiles.push(PathResolver::resolve_known_use_path(
                    context,
                    &path.iter().map(String::as_str).collect::<Vec<_>>(),
                    &use_scopes,
                    0,
                    &mut BTreeSet::new(),
                ));
            }
            if profiles.is_empty() {
                continue;
            }
            return match profiles.as_slice() {
                [Some(profile)] => ImportedProfile::Resolved(Box::new(profile.clone())),
                _ => ImportedProfile::Blocked,
            };
        }
        ImportedProfile::Absent
    }

    pub(super) fn has_macro_use_import(
        index: &MacroResolverIndex,
        configured_ast: &ConfiguredAst,
        scopes: &[AstNodeId],
        invocation_start: usize,
        inherited_macro_use: bool,
    ) -> bool {
        inherited_macro_use
            || scopes.iter().any(|scope| {
                index.scope(*scope).is_some_and(|entries| {
                    entries.macro_use_items.iter().any(|item| {
                        let declaration_is_visible = match item.kind {
                            IndexedMacroUseKind::ExternCrate => true,
                            IndexedMacroUseKind::Module => item.start <= invocation_start,
                        };
                        declaration_is_visible
                            && Self::macro_use_item_is_active(configured_ast, item.node_id)
                    })
                })
            })
    }

    fn macro_use_item_is_active(configured_ast: &ConfiguredAst, node_id: AstNodeId) -> bool {
        configured_ast.node(node_id).is_some_and(|configured| {
            configured.availability_decision() != CfgDecision::False
                && configured
                    .attribute_evaluation()
                    .has_active_attribute("macro_use")
        })
    }
}

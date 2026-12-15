use std::collections::BTreeSet;

use cop_syntax::{AstNodeId, ItemSyntaxKind, PathSyntax};

use super::{
    availability::MacroAvailability,
    context::{ImportedProfile, MacroLookupContext, ResolvedMacroProfile},
    standard::StandardPathResolver,
    visibility::MacroVisibility,
};
use crate::{cfg_eval::CfgDecision, macro_resolver::index::MacroResolverIndex};

enum RootAliasResolution {
    Absent,
    Shadowed,
    Crate(String),
}

pub(super) struct PathResolver;

impl PathResolver {
    pub(super) fn resolve_path_profile(
        context: MacroLookupContext<'_>,
        path: &PathSyntax,
        scopes: &[AstNodeId],
    ) -> Option<ResolvedMacroProfile> {
        let mut segments = path
            .segments()
            .iter()
            .map(|segment| segment.name())
            .collect::<Vec<_>>();
        if path.has_leading_colon() {
            segments.insert(0, "::");
        }
        Self::resolve_known_use_path(context, &segments, scopes, 0, &mut BTreeSet::new())
    }

    fn imported_module_profile_inner(
        context: MacroLookupContext<'_>,
        scope_chain: &[AstNodeId],
        path: &[&str],
        depth: usize,
        visited: &mut BTreeSet<(Vec<String>, String)>,
    ) -> ImportedProfile {
        if depth > context.modules.len().saturating_add(16) {
            return ImportedProfile::Blocked;
        }
        let Some(root) = path.first() else {
            return ImportedProfile::Absent;
        };
        for scope in scope_chain {
            let Some(entries) = context.index.scope(*scope) else {
                continue;
            };
            let Some(uses) = entries.uses.get(*root) else {
                continue;
            };
            let mut profiles = Vec::new();
            for usage in uses {
                let decision = MacroAvailability::availability(context, usage.node_id);
                if decision == CfgDecision::False {
                    continue;
                }
                if decision != CfgDecision::True {
                    profiles.push(None);
                    continue;
                }
                let Some(imported_path) = usage.path.as_deref() else {
                    profiles.push(None);
                    continue;
                };
                let mut expanded = imported_path.iter().map(String::as_str).collect::<Vec<_>>();
                expanded.extend(path.iter().skip(1).copied());
                let use_scopes = context.index.scope_chain(usage.node_id);
                let mut candidate_visited = visited.clone();
                if !candidate_visited
                    .insert((context.module.namespace().to_vec(), format!("alias:{root}")))
                {
                    profiles.push(None);
                    continue;
                }
                profiles.push(Self::resolve_known_use_path(
                    context,
                    &expanded,
                    &use_scopes,
                    depth + 1,
                    &mut candidate_visited,
                ));
            }
            if profiles.is_empty() {
                continue;
            }
            let Some(resolved) = profiles.first().and_then(Option::as_ref) else {
                return ImportedProfile::Blocked;
            };
            return if profiles.iter().all(|candidate| {
                candidate
                    .as_ref()
                    .is_some_and(|candidate| candidate.identity() == resolved.identity())
            }) {
                ImportedProfile::Resolved(Box::new(resolved.clone()))
            } else {
                ImportedProfile::Blocked
            };
        }
        ImportedProfile::Absent
    }

    pub(super) fn resolve_known_use_path(
        context: MacroLookupContext<'_>,
        path: &[&str],
        scopes: &[AstNodeId],
        depth: usize,
        visited: &mut BTreeSet<(Vec<String>, String)>,
    ) -> Option<ResolvedMacroProfile> {
        let normalized_path = path
            .iter()
            .map(|segment| segment.strip_prefix("r#").unwrap_or(segment))
            .collect::<Vec<_>>();
        let path = normalized_path.as_slice();
        let leading_colon = path.first().is_some_and(|segment| *segment == "::");
        let path = if leading_colon { &path[1..] } else { path };
        let root = path.first().copied()?;
        match Self::root_alias_resolution(context, scopes, root) {
            RootAliasResolution::Crate(target) => {
                let std_available = MacroAvailability::std_is_available(context, scopes);
                let alloc_available = MacroAvailability::alloc_is_available(context, scopes);
                let mut rewritten = vec![target.as_str()];
                rewritten.extend(path.iter().skip(1).copied());
                return StandardPathResolver::profile_for_known_path(
                    context,
                    &rewritten,
                    std_available,
                    alloc_available,
                );
            }
            RootAliasResolution::Absent | RootAliasResolution::Shadowed => {}
        }
        let direct_path_is_unshadowed = leading_colon
            || (!MacroAvailability::has_root_shadow(
                context,
                context.configured_ast,
                context.module,
                scopes,
                root,
            ) && !MacroAvailability::has_active_glob_import(context, scopes));
        if direct_path_is_unshadowed {
            let std_available = MacroAvailability::std_root_is_available(context, scopes);
            let alloc_available = MacroAvailability::alloc_root_is_available(context, scopes);
            if let Some(profile) = StandardPathResolver::profile_for_known_path(
                context,
                path,
                std_available,
                alloc_available,
            ) {
                return Some(profile);
            }
        }
        match Self::imported_module_profile_inner(context, scopes, path, depth, visited) {
            ImportedProfile::Resolved(profile) => return Some(*profile),
            ImportedProfile::Blocked => return None,
            ImportedProfile::Absent => {}
        }
        Self::resolve_module_reexport(context, path, depth, visited)
    }

    fn root_alias_resolution(
        context: MacroLookupContext<'_>,
        scope_chain: &[AstNodeId],
        root: &str,
    ) -> RootAliasResolution {
        for scope in scope_chain {
            let Some(entries) = context.index.scope(*scope) else {
                continue;
            };
            let Some(candidates) = entries.root_shadows.get(root) else {
                continue;
            };
            let mut crate_roots = Vec::new();
            for candidate_id in candidates {
                match MacroAvailability::availability(context, *candidate_id) {
                    CfgDecision::False => continue,
                    CfgDecision::Unknown => return RootAliasResolution::Shadowed,
                    CfgDecision::True => {}
                }
                let Some(node) = context.output.node(*candidate_id) else {
                    return RootAliasResolution::Shadowed;
                };
                if let Some(ItemSyntaxKind::ExternCrate { name, alias }) =
                    node.item_syntax().map(|item| item.kind())
                {
                    if alias.as_deref().or(name.as_deref()) != Some(root) {
                        return RootAliasResolution::Shadowed;
                    }
                    let Some(name) = name else {
                        return RootAliasResolution::Shadowed;
                    };
                    crate_roots.push(name.to_owned());
                } else if node.use_tree().is_some() {
                    let Some(usage) = entries
                        .uses
                        .get(root)
                        .into_iter()
                        .flatten()
                        .find(|usage| usage.node_id == *candidate_id)
                    else {
                        return RootAliasResolution::Shadowed;
                    };
                    let Some(path) = usage.path.as_deref() else {
                        return RootAliasResolution::Shadowed;
                    };
                    let path = if path.first().is_some_and(|segment| segment == "::") {
                        &path[1..]
                    } else {
                        path
                    };
                    let [crate_root] = path else {
                        return RootAliasResolution::Shadowed;
                    };
                    if !Self::is_known_crate_root(context, scope_chain, crate_root)
                        || MacroAvailability::has_root_shadow(
                            context,
                            context.configured_ast,
                            context.module,
                            scope_chain,
                            crate_root,
                        )
                    {
                        return RootAliasResolution::Shadowed;
                    }
                    crate_roots.push(crate_root.clone());
                } else {
                    return RootAliasResolution::Shadowed;
                }
            }
            let Some(crate_root) = crate_roots.first() else {
                continue;
            };
            if !Self::is_known_crate_root(context, scope_chain, crate_root) {
                return RootAliasResolution::Shadowed;
            }
            if crate_roots.iter().all(|candidate| candidate == crate_root) {
                return RootAliasResolution::Crate(crate_root.clone());
            }
            return RootAliasResolution::Shadowed;
        }
        RootAliasResolution::Absent
    }

    fn is_known_crate_root(
        context: MacroLookupContext<'_>,
        scopes: &[AstNodeId],
        root: &str,
    ) -> bool {
        match root {
            "core" => true,
            "std" => MacroAvailability::std_is_available(context, scopes),
            "alloc" => MacroAvailability::alloc_is_available(context, scopes),
            _ => !context
                .module
                .workspace_macro_dependencies_for_alias(root)
                .is_empty(),
        }
    }

    fn resolve_module_reexport(
        context: MacroLookupContext<'_>,
        path: &[&str],
        depth: usize,
        visited: &mut BTreeSet<(Vec<String>, String)>,
    ) -> Option<ResolvedMacroProfile> {
        let module = context.module;
        let modules = context.modules;
        if depth > modules.len() || path.len() < 2 {
            return None;
        }
        let name = path.last()?.to_string();
        let mut namespace = module.namespace().to_vec();
        let mut path_start = 0;
        match path.first().copied()? {
            "crate" => {
                namespace.clear();
                path_start = 1;
            }
            "self" => path_start = 1,
            "super" => {
                while path.get(path_start) == Some(&"super") {
                    namespace.pop()?;
                    path_start += 1;
                }
            }
            _ => {}
        }
        let module_segments = &path[path_start..path.len().saturating_sub(1)];
        namespace.extend(module_segments.iter().map(|segment| (*segment).to_owned()));
        if !visited.insert((namespace.clone(), name.clone())) {
            return None;
        }
        let target = modules.iter().find(|candidate| {
            candidate.context_index() == module.context_index()
                && candidate.namespace() == namespace
        })?;
        if !MacroVisibility::module_path_is_accessible(context, &namespace) {
            return None;
        }
        let target_index = context.catalog.index(target.source_instance())?;
        let target_context = MacroLookupContext {
            output: target.parse_output(),
            index: target_index,
            catalog: context.catalog,
            configured_ast: target.configured_ast(),
            module: target,
            modules,
            no_std: context.no_std,
            target: context.target,
            call_condition: context.call_condition,
        };
        let output = target_context.output;
        let mut profiles = Vec::new();
        let entries = target_index.scope(target.scope_id())?;
        for usage in &entries.glob_uses {
            if MacroAvailability::availability(target_context, usage.node_id) != CfgDecision::False
            {
                return None;
            }
        }
        for usage in MacroResolverIndex::named_macro_imports(entries, &name) {
            let imported_path = usage.path.as_deref()?;
            let node = output.node(usage.node_id)?;
            if !MacroVisibility::is_reexport_accessible(context, target, output, node) {
                continue;
            }
            match MacroAvailability::availability(target_context, usage.node_id) {
                CfgDecision::False => continue,
                CfgDecision::Unknown => return None,
                CfgDecision::True => {}
            }
            let ancestors = target_index.scope_chain(usage.node_id);
            let imported_path = imported_path.iter().map(String::as_str).collect::<Vec<_>>();
            let profile = Self::resolve_known_use_path(
                target_context,
                &imported_path,
                &ancestors,
                depth + 1,
                visited,
            )?;
            profiles.push(profile);
        }
        let resolved = profiles.first()?;
        profiles
            .iter()
            .all(|candidate| candidate.identity() == resolved.identity())
            .then(|| resolved.clone())
    }
}

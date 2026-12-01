mod catalog;
mod visibility;

use std::collections::BTreeSet;

use cop_syntax::{AstNodeId, ItemSyntaxKind, MacroSyntaxProfile, ParseOutput, PathSyntax};

use self::{
    catalog::{
        MacroExpansionImpact, MacroSyntaxSupport, StandardMacroRecord, STANDARD_MACRO_RECORDS,
    },
    visibility::MacroVisibility,
};
use crate::{
    cfg_eval::CfgDecision,
    macro_resolver::index::{
        IndexedMacroUseKind, IndexedUse, MacroResolverCatalog, MacroResolverIndex,
    },
    module_graph::ModuleNode,
    ConfiguredAst,
};

#[derive(Clone, Eq, PartialEq)]
pub(super) struct MacroIdentity {
    owner: String,
    path: Vec<String>,
}

#[derive(Clone)]
pub(super) struct ResolvedMacroProfile {
    identity: MacroIdentity,
    profile: MacroSyntaxProfile,
}

impl ResolvedMacroProfile {
    fn new(owner: &str, path: &[&str], profile: MacroSyntaxProfile) -> Self {
        Self {
            identity: MacroIdentity {
                owner: owner.to_owned(),
                path: path.iter().map(|segment| (*segment).to_owned()).collect(),
            },
            profile,
        }
    }

    pub(super) fn profile(&self) -> MacroSyntaxProfile {
        self.profile
    }
}

#[derive(Clone)]
pub(super) enum ImportedProfile {
    Absent,
    Blocked,
    Resolved(ResolvedMacroProfile),
}

enum RootAliasResolution {
    Absent,
    Shadowed,
    Crate(String),
}

#[derive(Clone, Copy)]
pub(super) struct MacroLookupContext<'a> {
    pub(super) output: &'a ParseOutput,
    pub(super) index: &'a MacroResolverIndex,
    pub(super) catalog: &'a MacroResolverCatalog,
    pub(super) configured_ast: &'a ConfiguredAst,
    pub(super) module: &'a ModuleNode,
    pub(super) modules: &'a [ModuleNode],
    pub(super) no_std: bool,
}

pub(super) struct MacroPathResolver;

fn record_is_audited(record: &StandardMacroRecord) -> bool {
    !record.path.is_empty()
        && !record.stable_since.is_empty()
        && !matches!(
            record.expansion,
            MacroExpansionImpact::SourceExpansion | MacroExpansionImpact::ItemDeclaration
        )
        && match record.syntax {
            MacroSyntaxSupport::Parsed(_) => true,
            MacroSyntaxSupport::Opaque(reason) => !reason.is_empty(),
        }
}

impl MacroPathResolver {
    fn standard_profile<'a>(
        segments: impl Iterator<Item = &'a str>,
        std_available: bool,
        alloc_available: bool,
    ) -> Option<ResolvedMacroProfile> {
        let segments = segments.collect::<Vec<_>>();
        let segments = segments.strip_prefix(&["::"]).unwrap_or(&segments);
        let root = segments.first().copied()?;
        if !matches!(root, "std" | "core" | "alloc") {
            return None;
        }
        if (root == "std" && !std_available) || (root == "alloc" && !alloc_available) {
            return None;
        }
        let canonical_path = segments.join("::");
        let record = STANDARD_MACRO_RECORDS
            .iter()
            .find(|record| record.path == canonical_path)?;
        if !record_is_audited(record) {
            return None;
        }
        let MacroSyntaxSupport::Parsed(profile) = record.syntax else {
            return None;
        };
        Some(ResolvedMacroProfile::new(root, &segments[1..], profile))
    }

    fn profile_for_known_path(
        module: &ModuleNode,
        segments: &[&str],
        std_available: bool,
        alloc_available: bool,
    ) -> Option<ResolvedMacroProfile> {
        if let Some(profile) =
            Self::standard_profile(segments.iter().copied(), std_available, alloc_available)
        {
            return Some(profile);
        }
        let [root, name] = segments else {
            return None;
        };
        let (package, profile) = match (module.macro_dependency_package(root)?, *name) {
            ("serde_json", "json") => ("serde_json", MacroSyntaxProfile::Json),
            ("log", "error") => ("log", MacroSyntaxProfile::Error),
            _ => return None,
        };
        Some(ResolvedMacroProfile::new(package, &[name], profile))
    }

    pub(super) fn profile_for_prelude(
        name: &str,
        edition: &str,
        no_std: bool,
        no_implicit_prelude: bool,
    ) -> Option<MacroSyntaxProfile> {
        if !matches!(edition, "2015" | "2018" | "2021" | "2024") {
            return None;
        }
        let records = STANDARD_MACRO_RECORDS.iter().filter(|record| {
            record.path.rsplit("::").next() == Some(name)
                && record_is_audited(record)
                && matches!(record.syntax, MacroSyntaxSupport::Parsed(_))
                && if no_std {
                    record.prelude.includes_core()
                } else {
                    record.prelude.includes_standard()
                }
                && (!no_implicit_prelude
                    || edition == "2015"
                    || record.prelude.available_with_no_implicit_prelude())
        });
        let mut profiles = records.filter_map(|record| match record.syntax {
            MacroSyntaxSupport::Parsed(profile) => Some(profile),
            MacroSyntaxSupport::Opaque(_) => None,
        });
        let profile = profiles.next()?;
        profiles
            .all(|candidate| candidate == profile)
            .then_some(profile)
    }

    pub(super) fn module_for_invocation<'a>(
        modules: &'a [&ModuleNode],
        scopes: &BTreeSet<AstNodeId>,
    ) -> &'a ModuleNode {
        modules
            .iter()
            .filter(|candidate| scopes.contains(&candidate.scope_id()))
            .max_by_key(|candidate| candidate.namespace().len())
            .copied()
            .expect("macro invocation belongs to a module scope in its source instance")
    }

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
                let decision = context
                    .configured_ast
                    .node(usage.node_id)
                    .map(|configured| configured.availability_decision());
                if decision == Some(CfgDecision::False) {
                    continue;
                }
                if decision != Some(CfgDecision::True) {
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
                    .is_some_and(|candidate| candidate.identity == resolved.identity)
            }) {
                ImportedProfile::Resolved(resolved.clone())
            } else {
                ImportedProfile::Blocked
            };
        }
        ImportedProfile::Absent
    }

    fn resolve_known_use_path(
        context: MacroLookupContext<'_>,
        path: &[&str],
        scopes: &[AstNodeId],
        depth: usize,
        visited: &mut BTreeSet<(Vec<String>, String)>,
    ) -> Option<ResolvedMacroProfile> {
        let leading_colon = path.first().is_some_and(|segment| *segment == "::");
        let path = if leading_colon { &path[1..] } else { path };
        let root = path.first().copied()?;
        match Self::root_alias_resolution(context, scopes, root) {
            RootAliasResolution::Crate(target) => {
                let std_available = Self::std_is_available(context, scopes);
                let alloc_available = Self::alloc_is_available(context, scopes);
                let mut rewritten = vec![target.as_str()];
                rewritten.extend(path.iter().skip(1).copied());
                return Self::profile_for_known_path(
                    context.module,
                    &rewritten,
                    std_available,
                    alloc_available,
                );
            }
            RootAliasResolution::Absent | RootAliasResolution::Shadowed => {}
        }
        let direct_path_is_unshadowed = leading_colon
            || (!Self::has_root_shadow(
                context,
                context.configured_ast,
                context.module,
                scopes,
                root,
            ) && !Self::has_active_glob_import(context, scopes));
        if direct_path_is_unshadowed {
            let std_available = Self::std_root_is_available(context, scopes);
            let alloc_available = Self::alloc_root_is_available(context, scopes);
            if let Some(profile) =
                Self::profile_for_known_path(context.module, path, std_available, alloc_available)
            {
                return Some(profile);
            }
        }
        match Self::imported_module_profile_inner(context, scopes, path, depth, visited) {
            ImportedProfile::Resolved(profile) => return Some(profile),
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
                let Some(configured) = context.configured_ast.node(*candidate_id) else {
                    return RootAliasResolution::Shadowed;
                };
                match configured.availability_decision() {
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
                        || Self::has_root_shadow(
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
            "std" => Self::std_is_available(context, scopes),
            "alloc" => Self::alloc_is_available(context, scopes),
            _ => context.module.macro_dependency_package(root).is_some(),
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
        };
        let output = target_context.output;
        let mut profiles = Vec::new();
        let entries = target_index.scope(target.scope_id())?;
        for usage in &entries.glob_uses {
            let configured = target.configured_ast().node(usage.node_id)?;
            if configured.availability_decision() != CfgDecision::False {
                return None;
            }
        }
        let uses = entries.uses.get(&name)?;
        for usage in uses {
            let imported_path = usage.path.as_deref()?;
            let node = output.node(usage.node_id)?;
            if !MacroVisibility::is_reexport_accessible(context, target, output, node) {
                continue;
            }
            let configured = target.configured_ast().node(usage.node_id)?;
            match configured.availability_decision() {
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
            .all(|candidate| candidate.identity == resolved.identity)
            .then(|| ResolvedMacroProfile {
                identity: resolved.identity.clone(),
                profile: resolved.profile,
            })
    }

    fn has_root_shadow(
        context: MacroLookupContext<'_>,
        configured_ast: &ConfiguredAst,
        module: &ModuleNode,
        scopes: &[AstNodeId],
        root: &str,
    ) -> bool {
        scopes.iter().any(|scope| {
            context
                .index
                .scope(*scope)
                .and_then(|entries| entries.root_shadows.get(root))
                .is_some_and(|candidates| {
                    candidates.iter().any(|candidate_id| {
                        if configured_ast
                            .node(*candidate_id)
                            .is_some_and(|configured| {
                                configured.availability_decision() == CfgDecision::False
                            })
                        {
                            return false;
                        }
                        let Some(node) = context.output.node(*candidate_id) else {
                            return false;
                        };
                        match node.item_syntax().map(|item| item.kind()) {
                            Some(ItemSyntaxKind::Module { name, .. }) => name == root,
                            Some(ItemSyntaxKind::Struct(Some(name)))
                            | Some(ItemSyntaxKind::Enum(Some(name)))
                            | Some(ItemSyntaxKind::Union(Some(name)))
                            | Some(ItemSyntaxKind::Trait(Some(name)))
                            | Some(ItemSyntaxKind::TypeAlias(Some(name))) => name == root,
                            Some(ItemSyntaxKind::ExternCrate { name, alias }) => {
                                alias.as_deref().or(name.as_deref()) == Some(root)
                                    && !name.as_deref().is_some_and(|name| {
                                        name == root
                                            || module.macro_dependency_package(root) == Some(name)
                                    })
                            }
                            Some(ItemSyntaxKind::Use) => true,
                            _ => false,
                        }
                    })
                })
        })
    }

    fn has_active_glob_import(context: MacroLookupContext<'_>, scopes: &[AstNodeId]) -> bool {
        scopes.iter().any(|scope| {
            context.index.scope(*scope).is_some_and(|entries| {
                entries.glob_uses.iter().any(|usage| {
                    context
                        .configured_ast
                        .node(usage.node_id)
                        .is_none_or(|configured| {
                            configured.availability_decision() != CfgDecision::False
                        })
                })
            })
        })
    }

    pub(super) fn imported_profile(
        context: MacroLookupContext<'_>,
        scope_chain: &[AstNodeId],
        name: &str,
    ) -> ImportedProfile {
        let MacroLookupContext {
            output: _,
            configured_ast,
            ..
        } = context;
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
                let decision = configured_ast
                    .node(usage.node_id)
                    .map(|configured| configured.availability_decision());
                if decision == Some(CfgDecision::False) {
                    continue;
                }
                if usage.is_glob || decision != Some(CfgDecision::True) {
                    profiles.push(None);
                    continue;
                }
                let Some(path) = usage.path.as_deref() else {
                    profiles.push(None);
                    continue;
                };
                let use_scopes = context.index.scope_chain(usage.node_id);
                profiles.push(Self::resolve_known_use_path(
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
            let Some(profile) = profiles.first().and_then(Option::as_ref) else {
                return ImportedProfile::Blocked;
            };
            return if profiles.iter().all(|candidate| {
                candidate
                    .as_ref()
                    .is_some_and(|candidate| candidate.identity == profile.identity)
            }) {
                ImportedProfile::Resolved(ResolvedMacroProfile {
                    identity: profile.identity.clone(),
                    profile: profile.profile,
                })
            } else {
                ImportedProfile::Blocked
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

    fn std_is_available(context: MacroLookupContext<'_>, scopes: &[AstNodeId]) -> bool {
        !context.no_std || Self::has_explicit_crate_import(context, scopes, "std", None)
    }

    fn alloc_is_available(context: MacroLookupContext<'_>, scopes: &[AstNodeId]) -> bool {
        Self::has_explicit_crate_import(context, scopes, "alloc", None)
    }

    fn std_root_is_available(context: MacroLookupContext<'_>, scopes: &[AstNodeId]) -> bool {
        !context.no_std || Self::has_explicit_crate_import(context, scopes, "std", Some("std"))
    }

    fn alloc_root_is_available(context: MacroLookupContext<'_>, scopes: &[AstNodeId]) -> bool {
        Self::has_explicit_crate_import(context, scopes, "alloc", Some("alloc"))
    }

    fn has_explicit_crate_import(
        context: MacroLookupContext<'_>,
        scopes: &[AstNodeId],
        crate_name: &str,
        root_name: Option<&str>,
    ) -> bool {
        let inherited_import = context.modules.iter().any(|candidate| {
            candidate.context_index() == context.module.context_index()
                && context
                    .module
                    .namespace()
                    .starts_with(candidate.namespace())
                && context
                    .catalog
                    .index(candidate.source_instance())
                    .and_then(|index| index.scope(candidate.scope_id()))
                    .is_some_and(|entries| {
                        entries.crate_imports.iter().any(|import| {
                            import.crate_name == crate_name
                                && root_name.is_none_or(|root| import.root_name == root)
                                && candidate.configured_ast().node(import.node_id).is_some_and(
                                    |configured| {
                                        configured.availability_decision() == CfgDecision::True
                                    },
                                )
                        })
                    })
        });
        let local_import = scopes.iter().any(|scope| {
            context.index.scope(*scope).is_some_and(|entries| {
                entries.crate_imports.iter().any(|import| {
                    import.crate_name == crate_name
                        && root_name.is_none_or(|root| import.root_name == root)
                        && context
                            .configured_ast
                            .node(import.node_id)
                            .is_some_and(|configured| {
                                configured.availability_decision() == CfgDecision::True
                            })
                })
            })
        });
        inherited_import || local_import
    }
}

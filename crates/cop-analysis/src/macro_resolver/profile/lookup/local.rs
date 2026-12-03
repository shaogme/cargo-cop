use std::collections::BTreeSet;

use cop_syntax::{
    AstNodeId, ItemSyntaxKind, LocalMacroBinding, MacroDefinitionId, MacroInvocation, PathSyntax,
    RustEdition,
};

use super::{
    availability::MacroAvailability, context::MacroLookupContext, external::ExternalMacroResolver,
    visibility::MacroVisibility,
};
use crate::{
    cfg_eval::CfgDecision,
    macro_resolver::index::{IndexedMacroUseKind, IndexedUse},
    module_graph::ModuleNode,
};

struct AvailableMacroDefinition {
    start: usize,
    id: AstNodeId,
    availability: CfgDecision,
}

pub(super) struct LocalMacroResolver;

impl LocalMacroResolver {
    pub(super) fn resolve_call(
        context: MacroLookupContext<'_>,
        invocation: &MacroInvocation,
        scope_chain: &[AstNodeId],
    ) -> Option<LocalMacroBinding> {
        let path = invocation.path();
        if path.segments().len() == 1 && !path.has_leading_colon() {
            let name = Self::normalize(path.segments().last()?.name());
            let textual =
                Self::resolve_textual_with_start(context, scope_chain, name, invocation.start());
            let macro_use =
                Self::resolve_macro_use_in_scope(context, scope_chain, name, invocation.start());
            match (textual, macro_use) {
                (Some((textual_start, binding)), Some((import_start, imported_binding))) => {
                    return Some(if import_start > textual_start {
                        imported_binding
                    } else {
                        binding
                    });
                }
                (Some((_, binding)), None) => return Some(binding),
                (None, Some((_, binding))) => return Some(binding),
                (None, None) => {}
            }
            return context
                .index
                .inherited_macro_definitions()
                .contains(name)
                .then(|| Self::resolve_inherited_textual(context, name))
                .flatten()
                .or_else(|| Self::resolve_imported(context, scope_chain, name))
                .or_else(|| Self::resolve_inherited_macro_use(context, name));
        }
        Self::resolve_path(context, path, scope_chain, 0, &mut BTreeSet::new())
    }

    pub(super) fn resolve_imported(
        context: MacroLookupContext<'_>,
        scope_chain: &[AstNodeId],
        name: &str,
    ) -> Option<LocalMacroBinding> {
        for scope in scope_chain {
            let Some(entries) = context.index.scope(*scope) else {
                continue;
            };
            let mut uses = entries.uses.get(name).cloned().unwrap_or_default();
            uses.extend(entries.glob_uses.iter().cloned());
            if uses.is_empty() {
                continue;
            }
            let mut candidates = Vec::new();
            let mut has_available_use = false;
            let mut has_external_candidate = false;
            for usage in uses {
                let availability = MacroAvailability::availability(context, usage.node_id);
                if availability == CfgDecision::False {
                    continue;
                }
                has_available_use = true;
                has_external_candidate |= ExternalMacroResolver::imported_candidate_is_external(
                    context,
                    &usage,
                    scope_chain,
                    name,
                );
                let resolve = || {
                    if usage.is_glob {
                        Self::resolve_glob_use(context, &usage, name, 0, &mut BTreeSet::new())
                    } else {
                        Self::resolve_use(context, &usage, 0, &mut BTreeSet::new())
                    }
                };
                match availability {
                    CfgDecision::False => continue,
                    CfgDecision::Unknown => {
                        let imported = resolve();
                        if let Some(mut binding) = imported {
                            binding = binding.with_uncertain_identity();
                            candidates.push(binding);
                        }
                    }
                    CfgDecision::True => {
                        if let Some(binding) = resolve() {
                            candidates.push(binding);
                        }
                    }
                }
            }
            if !has_available_use {
                continue;
            }
            let binding = Self::unique_candidate(candidates)?;
            return Some(if has_external_candidate {
                binding.with_uncertain_identity()
            } else {
                binding
            });
        }
        None
    }

    fn resolve_glob_use(
        context: MacroLookupContext<'_>,
        usage: &IndexedUse,
        name: &str,
        depth: usize,
        visited: &mut BTreeSet<String>,
    ) -> Option<LocalMacroBinding> {
        if depth > context.modules.len().saturating_add(16) {
            return None;
        }
        let mut path = usage
            .path
            .as_deref()?
            .iter()
            .map(|segment| Self::normalize(segment).to_owned())
            .collect::<Vec<_>>();
        if path.first().is_some_and(|segment| segment == "::") {
            path.remove(0);
        }
        path.push(Self::normalize(name).to_owned());
        let use_scopes = context.index.scope_chain(usage.node_id);
        Self::resolve_path_segments(context, &path, &use_scopes, depth + 1, visited)
    }

    fn resolve_use(
        context: MacroLookupContext<'_>,
        usage: &IndexedUse,
        depth: usize,
        visited: &mut BTreeSet<String>,
    ) -> Option<LocalMacroBinding> {
        if depth > context.modules.len().saturating_add(16) {
            return None;
        }
        let path = usage.path.as_deref()?;
        let mut path = path
            .iter()
            .map(|segment| Self::normalize(segment).to_owned())
            .collect::<Vec<_>>();
        if path.first().is_some_and(|segment| segment == "::") {
            path.remove(0);
        }
        let use_scopes = context.index.scope_chain(usage.node_id);
        if path.len() == 1 {
            if let Some(binding) = Self::resolve_textual(
                context,
                &use_scopes,
                &path[0],
                context.output.node(usage.node_id)?.start(),
            ) {
                return Some(binding);
            }
        }
        Self::resolve_path_segments(context, &path, &use_scopes, depth + 1, visited)
    }

    fn resolve_path(
        context: MacroLookupContext<'_>,
        path: &PathSyntax,
        scope_chain: &[AstNodeId],
        depth: usize,
        visited: &mut BTreeSet<String>,
    ) -> Option<LocalMacroBinding> {
        let mut segments = path
            .segments()
            .iter()
            .map(|segment| Self::normalize(segment.name()).to_owned())
            .collect::<Vec<_>>();
        if path.has_leading_colon() {
            segments.insert(0, "::".to_owned());
        }
        Self::resolve_path_segments(context, &segments, scope_chain, depth, visited)
    }

    fn resolve_path_segments(
        context: MacroLookupContext<'_>,
        path: &[String],
        scope_chain: &[AstNodeId],
        depth: usize,
        visited: &mut BTreeSet<String>,
    ) -> Option<LocalMacroBinding> {
        if depth > context.modules.len().saturating_add(16) || path.is_empty() {
            return None;
        }
        let terminal = path.last()?.as_str();
        let mut namespace = context.module.namespace().to_vec();
        let mut offset = 0;
        match path.first()?.as_str() {
            "::" | "crate" => {
                namespace.clear();
                offset = 1;
            }
            "self" => offset = 1,
            "super" => {
                while path.get(offset).is_some_and(|segment| segment == "super") {
                    namespace.pop()?;
                    offset += 1;
                }
            }
            _ => {
                if let Some(binding) =
                    Self::resolve_module_alias(context, path, scope_chain, depth, visited)
                {
                    return Some(binding);
                }
            }
        }
        let module_segments = &path[offset..path.len().saturating_sub(1)];
        namespace.extend(module_segments.iter().cloned());
        let key = format!("{}::{}", namespace.join("::"), terminal);
        if !visited.insert(key) {
            return None;
        }
        if namespace.is_empty() {
            if let Some(binding) = Self::exported_macro(context, terminal) {
                return Some(binding);
            }
        }
        let target = context.modules.iter().find(|module| {
            module.context_index() == context.module.context_index()
                && module.namespace() == namespace
        })?;
        if !MacroVisibility::module_path_is_accessible(context, &namespace) {
            return None;
        }
        let target_context = Self::context_for_module(context, target)?;
        let target_index = target_context.index;
        let entries = target_index.scope(target.scope_id())?;
        let mut candidates = Vec::new();
        if let Some(uses) = entries.uses.get(terminal) {
            for usage in uses {
                let Some(node) = target_context.output.node(usage.node_id) else {
                    continue;
                };
                if !MacroVisibility::is_reexport_accessible(
                    context,
                    target,
                    target_context.output,
                    node,
                ) {
                    continue;
                }
                match MacroAvailability::availability(target_context, usage.node_id) {
                    CfgDecision::False => continue,
                    CfgDecision::Unknown => {
                        let mut candidate_visited = visited.clone();
                        if let Some(binding) = Self::resolve_use(
                            target_context,
                            usage,
                            depth + 1,
                            &mut candidate_visited,
                        ) {
                            candidates.push(binding.with_uncertain_identity());
                        }
                    }
                    CfgDecision::True => {
                        let mut candidate_visited = visited.clone();
                        if let Some(binding) = Self::resolve_use(
                            target_context,
                            usage,
                            depth + 1,
                            &mut candidate_visited,
                        ) {
                            candidates.push(binding);
                        }
                    }
                }
            }
        }
        for usage in &entries.glob_uses {
            let Some(node) = target_context.output.node(usage.node_id) else {
                continue;
            };
            if !MacroVisibility::is_reexport_accessible(
                context,
                target,
                target_context.output,
                node,
            ) {
                continue;
            }
            match MacroAvailability::availability(target_context, usage.node_id) {
                CfgDecision::False => continue,
                CfgDecision::Unknown => {
                    let mut candidate_visited = visited.clone();
                    if let Some(binding) = Self::resolve_glob_use(
                        target_context,
                        usage,
                        terminal,
                        depth + 1,
                        &mut candidate_visited,
                    ) {
                        candidates.push(binding.with_uncertain_identity());
                    }
                }
                CfgDecision::True => {
                    let mut candidate_visited = visited.clone();
                    if let Some(binding) = Self::resolve_glob_use(
                        target_context,
                        usage,
                        terminal,
                        depth + 1,
                        &mut candidate_visited,
                    ) {
                        candidates.push(binding);
                    }
                }
            }
        }
        Self::unique_candidate(candidates)
    }

    fn resolve_module_alias(
        context: MacroLookupContext<'_>,
        path: &[String],
        scope_chain: &[AstNodeId],
        depth: usize,
        visited: &mut BTreeSet<String>,
    ) -> Option<LocalMacroBinding> {
        let root = path.first()?;
        for scope in scope_chain {
            let uses = context
                .index
                .scope(*scope)?
                .uses
                .get(root)
                .cloned()
                .unwrap_or_default();
            if uses.is_empty() {
                continue;
            }
            let mut candidates = Vec::new();
            for usage in uses {
                let availability = MacroAvailability::availability(context, usage.node_id);
                if availability == CfgDecision::False {
                    continue;
                }
                let Some(imported_path) = usage.path else {
                    continue;
                };
                let mut expanded = imported_path;
                expanded.extend(path.iter().skip(1).cloned());
                let use_scopes = context.index.scope_chain(usage.node_id);
                let mut candidate_visited = visited.clone();
                if !candidate_visited.insert(format!("alias:{root}")) {
                    continue;
                }
                if let Some(mut binding) = Self::resolve_path_segments(
                    context,
                    &expanded,
                    &use_scopes,
                    depth + 1,
                    &mut candidate_visited,
                ) {
                    if availability == CfgDecision::Unknown {
                        binding = binding.with_uncertain_identity();
                    }
                    candidates.push(binding);
                }
            }
            if !candidates.is_empty() {
                return Self::unique_candidate(candidates);
            }
        }
        None
    }

    fn exported_macro(context: MacroLookupContext<'_>, name: &str) -> Option<LocalMacroBinding> {
        let mut candidates = Vec::new();
        for module in context
            .modules
            .iter()
            .filter(|module| module.context_index() == context.module.context_index())
        {
            let module_context = Self::context_for_module(context, module)?;
            let entries = module_context.index.scope(module.scope_id())?;
            let Some(definitions) = entries.definitions.get(name) else {
                continue;
            };
            for (_, id) in definitions {
                let Some(node) = module_context.output.node(*id) else {
                    continue;
                };
                if !module_context
                    .configured_ast
                    .node(*id)
                    .is_some_and(|configured| {
                        configured
                            .attribute_evaluation()
                            .has_active_attribute("macro_export")
                    })
                {
                    continue;
                }
                match MacroAvailability::availability(module_context, *id) {
                    CfgDecision::False => continue,
                    decision => {
                        if let Some(mut binding) =
                            Self::binding_from_node(module_context, *id, module.source_instance())
                        {
                            if decision == CfgDecision::Unknown {
                                binding = binding.with_uncertain_identity();
                            }
                            candidates.push(binding);
                        }
                    }
                }
                let _ = node;
            }
        }
        Self::unique_candidate(candidates)
    }

    pub(super) fn resolve_inherited_textual(
        context: MacroLookupContext<'_>,
        name: &str,
    ) -> Option<LocalMacroBinding> {
        let mut child = context.module;
        while let Some(declaration) = child.declared_at() {
            let parent = context.modules.iter().find(|module| {
                module.context_index() == child.context_index()
                    && module.namespace() == child.parent_namespace()
                    && module.parse_output().source().path() == declaration.path()
            })?;
            let parent_context = Self::context_for_module(context, parent)?;
            let declaration_bounds = declaration.byte_range();
            let declaration_node = parent_context
                .output
                .syntax_nodes()
                .iter()
                .find(|node| (node.start()..node.end()) == declaration_bounds)?;
            let scope_chain = parent_context.index.scope_chain(declaration_node.id());
            if let Some(binding) =
                Self::resolve_textual(parent_context, &scope_chain, name, declaration_bounds.start)
            {
                return Some(binding);
            }
            child = parent;
        }
        None
    }

    fn resolve_inherited_macro_use(
        context: MacroLookupContext<'_>,
        name: &str,
    ) -> Option<LocalMacroBinding> {
        let mut candidates = Vec::new();
        if context.module.macro_use_context() {
            for owner in context.modules.iter().filter(|module| {
                module.context_index() == context.module.context_index()
                    && context.module.namespace().starts_with(module.namespace())
                    && module.namespace().len() < context.module.namespace().len()
            }) {
                let child_depth = owner.namespace().len() + 1;
                let Some(child) = context.modules.iter().find(|module| {
                    module.context_index() == owner.context_index()
                        && module.namespace().len() == child_depth
                        && module.namespace().starts_with(owner.namespace())
                        && context.module.namespace().starts_with(module.namespace())
                }) else {
                    continue;
                };
                let Some(child_declaration) = child.declared_at() else {
                    continue;
                };
                let Some(owner_context) = Self::context_for_module(context, owner) else {
                    continue;
                };
                candidates.extend(Self::macro_use_candidates(
                    owner_context,
                    &[owner.scope_id()],
                    name,
                    child_declaration.byte_range().start,
                ));
            }
        }
        Self::unique_candidate(candidates.into_iter().map(|(_, binding)| binding).collect())
    }

    fn resolve_macro_use_in_scope(
        context: MacroLookupContext<'_>,
        scope_chain: &[AstNodeId],
        name: &str,
        before: usize,
    ) -> Option<(usize, LocalMacroBinding)> {
        let candidates = Self::macro_use_candidates(context, scope_chain, name, before);
        let latest = candidates.iter().map(|(start, _)| *start).max()?;
        let binding = Self::unique_candidate(
            candidates
                .into_iter()
                .filter_map(|(start, binding)| (start == latest).then_some(binding))
                .collect(),
        )?;
        Some((latest, binding))
    }

    fn macro_use_candidates(
        context: MacroLookupContext<'_>,
        scope_chain: &[AstNodeId],
        name: &str,
        before: usize,
    ) -> Vec<(usize, LocalMacroBinding)> {
        let mut candidates = Vec::new();
        for scope in scope_chain {
            let Some(entries) = context.index.scope(*scope) else {
                continue;
            };
            for imported in entries
                .macro_use_items
                .iter()
                .filter(|item| item.kind == IndexedMacroUseKind::Module && item.start < before)
            {
                let availability = MacroAvailability::availability(context, imported.node_id);
                if availability == CfgDecision::False {
                    continue;
                }
                let Some(configured) = context.configured_ast.node(imported.node_id) else {
                    continue;
                };
                if !configured
                    .attribute_evaluation()
                    .has_active_attribute("macro_use")
                {
                    continue;
                }
                let Some(node) = context.output.node(imported.node_id) else {
                    continue;
                };
                let Some(ItemSyntaxKind::Module {
                    name: module_name, ..
                }) = node.item_syntax().map(|item| item.kind())
                else {
                    continue;
                };
                let mut namespace = context.module.namespace().to_vec();
                namespace.push(module_name.clone());
                for module in context.modules.iter().filter(|module| {
                    module.context_index() == context.module.context_index()
                        && module.namespace() == namespace
                        && module.declared_at().is_some_and(|declaration| {
                            declaration.byte_range() == (node.start()..node.end())
                                && declaration.path() == context.output.source().path()
                        })
                }) {
                    let Some(module_context) = Self::context_for_module(context, module) else {
                        continue;
                    };
                    let Some(scope) = module_context.index.scope(module.scope_id()) else {
                        continue;
                    };
                    let Some(definitions) = scope.definitions.get(name) else {
                        continue;
                    };
                    let mut available = definitions
                        .iter()
                        .filter_map(|(start, id)| {
                            let decision = MacroAvailability::availability(module_context, *id);
                            (decision != CfgDecision::False).then_some(AvailableMacroDefinition {
                                start: *start,
                                id: *id,
                                availability: decision,
                            })
                        })
                        .collect::<Vec<_>>();
                    let Some(latest) = available.iter().map(|entry| entry.start).max() else {
                        continue;
                    };
                    available.retain(|entry| entry.start == latest);
                    for entry in available {
                        if let Some(mut binding) = Self::binding_from_node(
                            module_context,
                            entry.id,
                            module.source_instance(),
                        ) {
                            if availability == CfgDecision::Unknown
                                || entry.availability == CfgDecision::Unknown
                            {
                                binding = binding.with_uncertain_identity();
                            }
                            candidates.push((imported.start, binding));
                        }
                    }
                }
            }
        }
        candidates
    }

    fn unique_candidate(candidates: Vec<LocalMacroBinding>) -> Option<LocalMacroBinding> {
        let first = candidates.first()?.clone();
        let uncertain = candidates.iter().any(|candidate| {
            candidate.definition() != first.definition() || candidate.identity_is_uncertain()
        });
        let identities = candidates
            .iter()
            .flat_map(|candidate| candidate.identity_candidates().iter().cloned())
            .collect();
        let binding = first.with_identity_candidates(identities);
        Some(if uncertain {
            binding.with_uncertain_identity()
        } else {
            binding
        })
    }

    fn resolve_textual(
        context: MacroLookupContext<'_>,
        scope_chain: &[AstNodeId],
        name: &str,
        before: usize,
    ) -> Option<LocalMacroBinding> {
        Self::resolve_textual_with_start(context, scope_chain, name, before)
            .map(|(_, binding)| binding)
    }

    fn resolve_textual_with_start(
        context: MacroLookupContext<'_>,
        scope_chain: &[AstNodeId],
        name: &str,
        before: usize,
    ) -> Option<(usize, LocalMacroBinding)> {
        for scope in scope_chain {
            let Some(definitions) = context
                .index
                .scope(*scope)
                .and_then(|entries| entries.definitions.get(name))
            else {
                continue;
            };
            let mut candidates = definitions
                .iter()
                .filter(|(start, _)| *start < before)
                .filter_map(|(start, id)| {
                    let availability = MacroAvailability::availability(context, *id);
                    (availability != CfgDecision::False).then_some(AvailableMacroDefinition {
                        start: *start,
                        id: *id,
                        availability,
                    })
                })
                .collect::<Vec<_>>();
            if candidates.is_empty() {
                continue;
            }
            let latest = candidates.iter().map(|candidate| candidate.start).max()?;
            candidates.retain(|candidate| candidate.start == latest);
            let first = candidates.first()?;
            let mut binding =
                Self::binding_from_node(context, first.id, context.module.source_instance())?;
            let identity_candidates = candidates
                .iter()
                .filter_map(|candidate| {
                    Self::binding_from_node(context, candidate.id, context.module.source_instance())
                        .map(|candidate| candidate.definition().clone())
                })
                .collect();
            binding = binding.with_identity_candidates(identity_candidates);
            if first.availability == CfgDecision::Unknown || candidates.len() > 1 {
                binding = binding.with_uncertain_identity();
            }
            return Some((latest, binding));
        }
        None
    }

    fn binding_from_node(
        context: MacroLookupContext<'_>,
        id: AstNodeId,
        source_instance: usize,
    ) -> Option<LocalMacroBinding> {
        let node = context.output.node(id)?;
        let Some(ItemSyntaxKind::MacroDefinition(definition)) =
            node.item_syntax().map(|item| item.kind())
        else {
            return None;
        };
        let edition = RustEdition::parse(context.target.edition())?;
        Some(LocalMacroBinding::from_shared(
            MacroDefinitionId::new(source_instance, definition.start()..definition.end()),
            definition.state(),
            edition,
            definition.matcher_program(),
        ))
    }

    fn context_for_module<'a>(
        context: MacroLookupContext<'a>,
        module: &'a ModuleNode,
    ) -> Option<MacroLookupContext<'a>> {
        let index = context.catalog.index(module.source_instance())?;
        let configured_ast = module.configured_ast();
        Some(MacroLookupContext {
            output: module.parse_output(),
            index,
            catalog: context.catalog,
            configured_ast,
            module,
            modules: context.modules,
            no_std: context.no_std,
            target: context.target,
            call_condition: context.call_condition,
        })
    }

    fn normalize(name: &str) -> &str {
        name.strip_prefix("r#").unwrap_or(name)
    }
}

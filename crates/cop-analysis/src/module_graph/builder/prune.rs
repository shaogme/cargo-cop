use std::collections::{BTreeMap, BTreeSet};

use crate::{
    module_graph::{ExpansionRecord, ModuleNode},
    CfgDecision, ConfiguredAst,
};

use super::super::scope::ScopeSupport;

pub(super) struct MacroModulePruneInput<'a> {
    pub(super) nodes: &'a mut Vec<ModuleNode>,
    pub(super) expansion_records: &'a BTreeMap<String, ExpansionRecord>,
    pub(super) visited_declarations: &'a mut BTreeSet<(usize, usize)>,
    pub(super) configured: &'a mut BTreeMap<usize, ConfiguredAst>,
}

pub(super) struct MacroModulePruner;

impl MacroModulePruner {
    pub(super) fn prune(input: MacroModulePruneInput<'_>) {
        let MacroModulePruneInput {
            nodes,
            expansion_records,
            visited_declarations,
            configured,
        } = input;
        let mut retained = vec![false; nodes.len()];
        let mut indices = (0..nodes.len()).collect::<Vec<_>>();
        indices.sort_by_key(|index| nodes[*index].namespace().len());
        for index in indices {
            let node = &nodes[index];
            let Some(parent_instance) = node.parent_source_instance() else {
                retained[index] = true;
                continue;
            };
            if let Some(origin) = node.expansion_origin() {
                let has_source_parent = nodes.iter().enumerate().any(|(parent_index, parent)| {
                    retained[parent_index]
                        && parent.source_instance() == parent_instance
                        && parent.namespace() == node.parent_namespace()
                });
                let has_virtual_parent =
                    expansion_records
                        .get(origin.expansion_id())
                        .is_some_and(|expansion| {
                            expansion.lexical_scope().source_instance() == parent_instance
                                && node
                                    .parent_namespace()
                                    .starts_with(expansion.module_namespace())
                                && nodes.iter().enumerate().any(|(parent_index, parent)| {
                                    retained[parent_index]
                                        && parent.source_instance() == parent_instance
                                        && parent.namespace() == expansion.module_namespace()
                                })
                        });
                retained[index] = has_source_parent || has_virtual_parent;
                continue;
            }
            let Some(span) = node.declared_at() else {
                continue;
            };
            retained[index] = nodes.iter().enumerate().any(|(parent_index, parent)| {
                retained[parent_index]
                    && parent.source_instance() == parent_instance
                    && parent.namespace() == node.parent_namespace()
                    && ScopeSupport::scope_children(parent.parse_output(), parent.scope_id())
                        .into_iter()
                        .any(|item| {
                            (item.start()..item.end()) == span.byte_range()
                                && (node.is_inline()
                                    || parent.configured_ast().node(item.id()).is_some_and(
                                        |configured| {
                                            configured.availability_decision() != CfgDecision::False
                                        },
                                    ))
                        })
            });
            if !retained[index] {
                visited_declarations.remove(&(parent_instance, span.start().byte_offset()));
                if !node.is_inline() {
                    configured.remove(&node.source_instance());
                }
            }
        }
        let mut retained = retained.into_iter();
        nodes.retain(|_| retained.next().unwrap_or(false));
    }
}

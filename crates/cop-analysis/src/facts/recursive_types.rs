mod cfg_solver;

use std::collections::{BTreeMap, BTreeSet};

use cop_cargo::TargetContext;
use cop_cfg::{CfgCondition, CfgDecision, CfgEvaluator, CfgExpression};
use cop_syntax::{AstNodeId, ItemSyntaxKind};

use super::{AnalysisReference, ModuleId, ReferenceId, ReferenceKind};
use crate::{
    module_graph::ModuleNode, DefinitionId, PathNamespace, ResolutionTarget, SymbolIndex,
    SymbolKind,
};

use self::cfg_solver::{CfgSatisfiability, Satisfiability};

struct TypeNode {
    condition: CfgCondition,
}

struct TypeEdge {
    reference: ReferenceId,
    source: usize,
    target: usize,
    condition: CfgCondition,
}

struct RouteSearch<'a, Evaluate> {
    component: usize,
    components: &'a [usize],
    nodes: &'a [TypeNode],
    edges: &'a [TypeEdge],
    outgoing: &'a [Vec<usize>],
    satisfiability: &'a CfgSatisfiability<Evaluate>,
    visited: Vec<bool>,
    budget: usize,
}

pub(super) struct RecursiveTypeInput<'a> {
    pub(super) module: &'a ModuleNode,
    pub(super) module_id: ModuleId,
    pub(super) target: &'a TargetContext,
    pub(super) references: &'a [AnalysisReference],
    pub(super) definitions_by_node: &'a BTreeMap<AstNodeId, DefinitionId>,
    pub(super) symbols: &'a SymbolIndex,
}

pub(super) struct RecursiveTypeAnalysis;

impl RecursiveTypeAnalysis {
    pub(super) fn recursive_references(input: RecursiveTypeInput<'_>) -> BTreeSet<ReferenceId> {
        let RecursiveTypeInput {
            module,
            module_id,
            target,
            references,
            definitions_by_node,
            symbols,
        } = input;
        let module_condition = match module.cfg_condition() {
            Some(condition) => match CfgCondition::parse(condition) {
                Ok(condition) => condition,
                Err(_) => return BTreeSet::new(),
            },
            None => CfgCondition::Constant(true),
        };
        let mut nodes = Vec::new();
        let mut node_indices = BTreeMap::new();
        for item in module.source_item_nodes() {
            let Some(configured) = module.configured_ast().node(item.id()) else {
                continue;
            };
            if configured.availability_decision() == CfgDecision::False
                || !module.configured_ast().is_supported_range(
                    module.parse_output(),
                    item.start(),
                    item.end(),
                )
            {
                continue;
            }
            let Some(kind) = item.item_syntax().map(|syntax| syntax.kind()) else {
                continue;
            };
            if !matches!(
                kind,
                ItemSyntaxKind::Struct(_)
                    | ItemSyntaxKind::Enum(_)
                    | ItemSyntaxKind::Union(_)
                    | ItemSyntaxKind::TypeAlias(_)
            ) {
                continue;
            }
            let Some(definition) = definitions_by_node.get(&item.id()).copied() else {
                continue;
            };
            if !is_local_type(symbols, definition, module) {
                continue;
            }
            let condition = match configured.availability_condition() {
                Some(condition) => match CfgCondition::parse(condition) {
                    Ok(condition) => CfgCondition::all([module_condition.clone(), condition]),
                    Err(_) => continue,
                },
                None => module_condition.clone(),
            };
            node_indices.insert(definition, nodes.len());
            nodes.push(TypeNode { condition });
        }
        let mut edges = Vec::new();
        for reference in references.iter().filter(|reference| {
            reference.module_id() == module_id
                && reference.is_supported()
                && reference.kind() == ReferenceKind::Path
                && reference.namespace() == PathNamespace::Type
        }) {
            let Some(owner) = reference.type_structure_owner() else {
                continue;
            };
            let Some(source_definition) = definitions_by_node.get(&owner) else {
                continue;
            };
            let Some(source) = node_indices.get(source_definition).copied() else {
                continue;
            };
            let ResolutionTarget::Definition(target_definition) = reference.resolution().target()
            else {
                continue;
            };
            let Some(destination) = node_indices.get(target_definition).copied() else {
                continue;
            };
            if !is_local_type(symbols, *target_definition, module) {
                continue;
            }
            let condition = match reference.condition() {
                Some(condition) => match CfgCondition::parse(condition) {
                    Ok(condition) => condition,
                    Err(_) => continue,
                },
                None => CfgCondition::Constant(true),
            };
            edges.push(TypeEdge {
                reference: reference.id(),
                source,
                target: destination,
                condition,
            });
        }
        if edges.is_empty() {
            return BTreeSet::new();
        }

        let components = strongly_connected_components(nodes.len(), &edges);
        let mut outgoing = vec![Vec::new(); nodes.len()];
        for (edge_index, edge) in edges.iter().enumerate() {
            outgoing[edge.source].push(edge_index);
        }
        let cfg_context = target.source_cfg_context();
        let evaluator = CfgEvaluator::new(&cfg_context);
        let satisfiability = CfgSatisfiability::new(|expression| evaluator.evaluate(expression));
        let mut recursive = BTreeSet::new();
        for edge in &edges {
            if components[edge.source] != components[edge.target] {
                continue;
            }
            let conditions = vec![
                nodes[edge.source].condition.clone(),
                nodes[edge.target].condition.clone(),
                edge.condition.clone(),
            ];
            if satisfiability.check(&conditions) != Satisfiability::Satisfiable {
                continue;
            }
            let mut search = RouteSearch {
                component: components[edge.source],
                components: &components,
                nodes: &nodes,
                edges: &edges,
                outgoing: &outgoing,
                satisfiability: &satisfiability,
                visited: vec![false; nodes.len()],
                budget: 4_096,
            };
            search.visited[edge.target] = true;
            let route = search.find(edge.target, edge.source, &conditions);
            if route == RouteResult::Found {
                recursive.insert(edge.reference);
            }
        }
        recursive
    }
}

fn is_local_type(symbols: &SymbolIndex, definition: DefinitionId, module: &ModuleNode) -> bool {
    symbols
        .definitions()
        .get(definition.index())
        .and_then(|record| record.module_symbol())
        .is_some_and(|symbol| {
            matches!(
                symbol.kind(),
                SymbolKind::Struct | SymbolKind::Enum | SymbolKind::Union | SymbolKind::TypeAlias
            ) && symbol.context_index() == module.context_index()
                && symbol.target_name() == module.target_name()
                && symbol.namespace() == module.namespace()
                && symbol.file_path() == module.file_path()
        })
}

fn strongly_connected_components(node_count: usize, edges: &[TypeEdge]) -> Vec<usize> {
    let mut outgoing = vec![Vec::new(); node_count];
    let mut incoming = vec![Vec::new(); node_count];
    for edge in edges {
        outgoing[edge.source].push(edge.target);
        incoming[edge.target].push(edge.source);
    }
    let mut visited = vec![false; node_count];
    let mut finished = Vec::with_capacity(node_count);
    for start in 0..node_count {
        if visited[start] {
            continue;
        }
        visited[start] = true;
        let mut stack = vec![(start, 0usize)];
        while let Some((node, cursor)) = stack.last_mut() {
            if *cursor < outgoing[*node].len() {
                let next = outgoing[*node][*cursor];
                *cursor += 1;
                if !visited[next] {
                    visited[next] = true;
                    stack.push((next, 0));
                }
            } else if let Some((completed, _)) = stack.pop() {
                finished.push(completed);
            }
        }
    }
    let mut components = vec![usize::MAX; node_count];
    let mut component = 0usize;
    for start in finished.into_iter().rev() {
        if components[start] != usize::MAX {
            continue;
        }
        components[start] = component;
        let mut stack = vec![start];
        while let Some(node) = stack.pop() {
            for next in &incoming[node] {
                if components[*next] == usize::MAX {
                    components[*next] = component;
                    stack.push(*next);
                }
            }
        }
        component += 1;
    }
    components
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RouteResult {
    Found,
    Missing,
    Unknown,
}

impl<Evaluate> RouteSearch<'_, Evaluate>
where
    Evaluate: Fn(&CfgExpression) -> CfgDecision,
{
    fn find(&mut self, current: usize, goal: usize, conditions: &[CfgCondition]) -> RouteResult {
        if current == goal {
            return if self.satisfiability.check(conditions) == Satisfiability::Satisfiable {
                RouteResult::Found
            } else {
                RouteResult::Missing
            };
        }
        if self.budget == 0 {
            return RouteResult::Unknown;
        }
        self.budget -= 1;
        let mut uncertain = false;
        for edge_index in &self.outgoing[current] {
            let edge = &self.edges[*edge_index];
            if self.components[edge.target] != self.component || self.visited[edge.target] {
                continue;
            }
            let mut candidate = conditions.to_vec();
            candidate.push(edge.condition.clone());
            candidate.push(self.nodes[edge.target].condition.clone());
            match self.satisfiability.check(&candidate) {
                Satisfiability::Unsatisfiable => continue,
                Satisfiability::Unknown => {
                    uncertain = true;
                    continue;
                }
                Satisfiability::Satisfiable => {}
            }
            self.visited[edge.target] = true;
            let route = self.find(edge.target, goal, &candidate);
            self.visited[edge.target] = false;
            match route {
                RouteResult::Found => return RouteResult::Found,
                RouteResult::Unknown => uncertain = true,
                RouteResult::Missing => {}
            }
        }
        if uncertain {
            RouteResult::Unknown
        } else {
            RouteResult::Missing
        }
    }
}

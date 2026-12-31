mod cfg_solver;

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    slice::from_ref,
};

use cop_cargo::TargetContext;
use cop_cfg::{CfgCondition, CfgDecision, CfgEvaluator, CfgExpression};
use cop_syntax::ItemSyntaxKind;

use super::{AnalysisReference, ReferenceId, ReferenceKind};
use crate::{
    module_graph::ModuleNode, DefinitionId, PathNamespace, ResolutionTarget, SymbolIndex,
    SymbolKind, SymbolRecord,
};

use self::cfg_solver::{CfgSatisfiability, Satisfiability};

struct DeclarationNode {
    context_index: usize,
    target_name: String,
    target_triple: String,
    condition: CfgCondition,
}

struct DeclarationEdge {
    reference: ReferenceId,
    source: usize,
    target: usize,
    context_index: usize,
    condition: CfgCondition,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct ModuleIdentity {
    context_index: usize,
    target_name: String,
    namespace: Vec<String>,
    file_path: PathBuf,
}

impl ModuleIdentity {
    fn from_module(module: &ModuleNode) -> Self {
        Self {
            context_index: module.context_index(),
            target_name: module.target_name().to_owned(),
            namespace: module.namespace().to_vec(),
            file_path: module.file_path().to_path_buf(),
        }
    }

    fn from_symbol(symbol: &SymbolRecord) -> Self {
        Self {
            context_index: symbol.context_index(),
            target_name: symbol.target_name().to_owned(),
            namespace: symbol.namespace().to_vec(),
            file_path: symbol.file_path().to_path_buf(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct DefinitionLocation {
    module_index: usize,
    start: usize,
    end: usize,
}

impl DefinitionLocation {
    fn new(module_index: usize, start: usize, end: usize) -> Self {
        Self {
            module_index,
            start,
            end,
        }
    }
}

struct ClosedPathSearch<'a, Evaluate> {
    nodes: &'a [DeclarationNode],
    edges: &'a [DeclarationEdge],
    outgoing: &'a [Vec<usize>],
    components: &'a [usize],
    satisfiability: &'a CfgSatisfiability<Evaluate>,
}

pub(super) struct DeclarationCycleInput<'a> {
    pub(super) modules: &'a [ModuleNode],
    pub(super) targets: &'a [TargetContext],
    pub(super) references: &'a [AnalysisReference],
    pub(super) symbols: &'a SymbolIndex,
}

pub(super) struct ClosedDeclarationCycleAnalysis;

impl ClosedDeclarationCycleAnalysis {
    pub(super) fn closed_references(input: DeclarationCycleInput<'_>) -> BTreeSet<ReferenceId> {
        let DeclarationCycleInput {
            modules,
            targets,
            references,
            symbols,
        } = input;
        let mut nodes = Vec::new();
        let mut node_by_definition = BTreeMap::new();
        let mut node_by_owner = BTreeMap::new();
        let definitions_by_location = definitions_by_location(modules, symbols);

        for (module_index, module) in modules.iter().enumerate() {
            let Some(module_condition) = module_condition(module) else {
                continue;
            };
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
                if !is_declaration_node(kind) {
                    continue;
                }
                let Some(definition) = definitions_by_location
                    .get(&DefinitionLocation::new(
                        module_index,
                        item.start(),
                        item.end(),
                    ))
                    .copied()
                else {
                    continue;
                };
                let condition = match configured.availability_condition() {
                    Some(condition) => match CfgCondition::parse(condition) {
                        Ok(condition) => CfgCondition::all([module_condition.clone(), condition]),
                        Err(_) => continue,
                    },
                    None => module_condition.clone(),
                };
                let node_index = nodes.len();
                node_by_definition.insert(definition, node_index);
                node_by_owner.insert((module_index, item.id()), node_index);
                nodes.push(DeclarationNode {
                    context_index: module.context_index(),
                    target_name: module.target_name().to_owned(),
                    target_triple: module.target_triple().to_owned(),
                    condition,
                });
            }
        }

        let mut edges = Vec::new();
        for reference in references.iter().filter(|reference| {
            reference.is_supported()
                && reference.kind() == ReferenceKind::Path
                && reference.namespace() == PathNamespace::Type
        }) {
            let module_index = reference.module_id().index();
            let Some(module) = modules.get(module_index) else {
                continue;
            };
            let Some(owner) = reference.declaration_dependency_owner() else {
                continue;
            };
            let Some(source) = node_by_owner.get(&(module_index, owner)).copied() else {
                continue;
            };
            let ResolutionTarget::Definition(target_definition) = reference.resolution().target()
            else {
                continue;
            };
            let Some(target) = node_by_definition.get(target_definition).copied() else {
                continue;
            };
            if !same_analysis_target(&nodes[source], &nodes[target]) {
                continue;
            }
            let condition = match reference.condition() {
                Some(condition) => match CfgCondition::parse(condition) {
                    Ok(condition) => condition,
                    Err(_) => continue,
                },
                None => CfgCondition::Constant(true),
            };
            edges.push(DeclarationEdge {
                reference: reference.id(),
                source,
                target,
                context_index: module.context_index(),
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
        let mut closed = BTreeSet::new();
        for (context_index, target) in targets.iter().enumerate() {
            let cfg_context = target.source_cfg_context();
            let evaluator = CfgEvaluator::new(&cfg_context);
            let satisfiability =
                CfgSatisfiability::new(|expression: &CfgExpression| evaluator.evaluate(expression));
            let search = ClosedPathSearch {
                nodes: &nodes,
                edges: &edges,
                outgoing: &outgoing,
                components: &components,
                satisfiability: &satisfiability,
            };
            for edge in edges
                .iter()
                .filter(|edge| edge.context_index == context_index)
            {
                if components[edge.source] != components[edge.target] {
                    continue;
                }
                if search.has_satisfiable_closed_path(edge) {
                    closed.insert(edge.reference);
                }
            }
        }
        closed
    }
}

fn is_declaration_node(kind: &ItemSyntaxKind) -> bool {
    matches!(
        kind,
        ItemSyntaxKind::Struct(_)
            | ItemSyntaxKind::Enum(_)
            | ItemSyntaxKind::Union(_)
            | ItemSyntaxKind::TypeAlias(_)
            | ItemSyntaxKind::Trait(_)
    )
}

fn module_condition(module: &ModuleNode) -> Option<CfgCondition> {
    match module.cfg_condition() {
        Some(condition) => CfgCondition::parse(condition).ok(),
        None => Some(CfgCondition::Constant(true)),
    }
}

fn definitions_by_location(
    modules: &[ModuleNode],
    symbols: &SymbolIndex,
) -> BTreeMap<DefinitionLocation, DefinitionId> {
    let module_indices = modules
        .iter()
        .enumerate()
        .map(|(index, module)| (ModuleIdentity::from_module(module), index))
        .collect::<BTreeMap<_, _>>();
    let mut definitions = BTreeMap::new();
    for definition in symbols.definitions() {
        let Some(symbol) = definition.module_symbol() else {
            continue;
        };
        if !matches!(
            symbol.kind(),
            SymbolKind::Struct
                | SymbolKind::Enum
                | SymbolKind::Union
                | SymbolKind::TypeAlias
                | SymbolKind::Trait
        ) {
            continue;
        }
        let Some(module_index) = module_indices
            .get(&ModuleIdentity::from_symbol(symbol))
            .copied()
        else {
            continue;
        };
        let Some(span) = symbol.span() else {
            continue;
        };
        let bounds = span.byte_range();
        definitions.insert(
            DefinitionLocation::new(module_index, bounds.start, bounds.end),
            definition.definition_id(),
        );
    }
    definitions
}

fn same_analysis_target(source: &DeclarationNode, target: &DeclarationNode) -> bool {
    source.context_index == target.context_index
        && source.target_name == target.target_name
        && source.target_triple == target.target_triple
}

fn strongly_connected_components(node_count: usize, edges: &[DeclarationEdge]) -> Vec<usize> {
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

impl<Evaluate> ClosedPathSearch<'_, Evaluate>
where
    Evaluate: Fn(&CfgExpression) -> CfgDecision,
{
    fn has_satisfiable_closed_path(&self, edge: &DeclarationEdge) -> bool {
        let initial = CfgCondition::all([
            self.nodes[edge.source].condition.clone(),
            self.nodes[edge.target].condition.clone(),
            edge.condition.clone(),
        ]);
        if self.satisfiability.check(from_ref(&initial)) != Satisfiability::Satisfiable {
            return false;
        }
        if edge.target == edge.source {
            return true;
        }

        let component = self.components[edge.source];
        let mut pending = vec![(edge.target, initial.clone())];
        let mut visited = BTreeSet::from([(edge.target, initial.normalized())]);
        while let Some((current, conditions)) = pending.pop() {
            for edge_index in &self.outgoing[current] {
                let next_edge = &self.edges[*edge_index];
                if self.components[next_edge.target] != component {
                    continue;
                }
                let candidate = CfgCondition::all([
                    conditions.clone(),
                    next_edge.condition.clone(),
                    self.nodes[next_edge.target].condition.clone(),
                ]);
                if self.satisfiability.check(from_ref(&candidate)) != Satisfiability::Satisfiable {
                    continue;
                }
                if next_edge.target == edge.source {
                    return true;
                }
                let state = (next_edge.target, candidate.normalized());
                if visited.insert(state) {
                    pending.push((next_edge.target, candidate));
                }
            }
        }
        false
    }
}

#[cfg(test)]
#[test]
fn finds_closed_paths_longer_than_the_old_search_limit() {
    let node_count = 4_200;
    let nodes = (0..node_count)
        .map(|_| DeclarationNode {
            context_index: 0,
            target_name: "library".to_owned(),
            target_triple: "test-target".to_owned(),
            condition: CfgCondition::Constant(true),
        })
        .collect::<Vec<_>>();
    let edges = (0..node_count)
        .map(|source| DeclarationEdge {
            reference: ReferenceId::new(source),
            source,
            target: (source + 1) % node_count,
            context_index: 0,
            condition: CfgCondition::Constant(true),
        })
        .collect::<Vec<_>>();
    let mut outgoing = vec![Vec::new(); node_count];
    for (index, edge) in edges.iter().enumerate() {
        outgoing[edge.source].push(index);
    }
    let components = strongly_connected_components(node_count, &edges);
    let satisfiability = CfgSatisfiability::new(|_| CfgDecision::Unknown);
    let search = ClosedPathSearch {
        nodes: &nodes,
        edges: &edges,
        outgoing: &outgoing,
        components: &components,
        satisfiability: &satisfiability,
    };

    assert!(search.has_satisfiable_closed_path(&edges[0]));
}

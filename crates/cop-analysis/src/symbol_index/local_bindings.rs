use std::{collections::BTreeMap, mem, ops::Range};

use cop_cfg::CfgCondition;
use cop_syntax::{
    AstNodeId, ExpressionSyntax, ExpressionSyntaxKind, ItemSyntaxKind, PatternSyntaxKind,
    StatementSyntaxKind, SyntaxNode, SyntaxNodeKind,
};

use crate::{
    use_leaf::UseLeaf, CfgDecision, LexicalDefinitionRecord, LocalBindingId, ModuleNode, SymbolKind,
};

use super::definition::LexicalDefinitionData;

#[derive(Clone, Debug, Eq, PartialEq)]
struct LocalBinding {
    id: LocalBindingId,
    context_index: usize,
    namespace: Vec<String>,
    name: String,
    target_path: Option<Vec<String>>,
    scope: Range<usize>,
    visible_from: usize,
    condition: Option<String>,
}

struct LocalBindingInput<'a> {
    module: &'a ModuleNode,
    node: &'a SyntaxNode,
    name: String,
    target_path: Option<Vec<String>>,
    scope: &'a Range<usize>,
    visible_from: usize,
}

pub(super) struct LocalBindingData {
    pub(super) context_index: usize,
    pub(super) namespace: Vec<String>,
    pub(super) name: String,
    pub(super) target_path: Option<Vec<String>>,
    pub(super) scope: Range<usize>,
    pub(super) visible_from: usize,
    pub(super) condition: Option<String>,
}

pub(super) struct LocalDefinitionQuery<'a> {
    pub(super) module: &'a ModuleNode,
    pub(super) offset: usize,
    pub(super) name: &'a str,
    pub(super) query_condition: Option<&'a str>,
    pub(super) expansion_id: Option<&'a str>,
}

struct LocalDefinitionInput {
    name: String,
    kind: SymbolKind,
    scope: Range<usize>,
    visible_from: usize,
    target_path: Option<Vec<String>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PatternBindingSeed {
    node_id: AstNodeId,
    name: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PatternScopeRequest {
    bounds: Range<usize>,
    visible_from: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct LocalBindingMatch {
    id: LocalBindingId,
    name: String,
    target_path: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct LocalBindings {
    bindings: Vec<LocalBinding>,
    definitions: Vec<LexicalDefinitionRecord>,
    resolution_definitions: Vec<LexicalDefinitionRecord>,
    special_pattern_scopes: BTreeMap<(usize, usize), PatternScopeRequest>,
    pattern_seeds: Vec<PatternBindingSeed>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PatternBindingRequest {
    bounds: Range<usize>,
    visible_from: usize,
}

impl LocalBindingMatch {
    pub(super) fn id(&self) -> LocalBindingId {
        self.id
    }

    pub(super) fn name(&self) -> &str {
        &self.name
    }

    pub(super) fn target_path(&self) -> Option<&[String]> {
        self.target_path.as_deref()
    }
}

impl LocalBindings {
    pub(crate) fn begin_module(&mut self) {
        self.special_pattern_scopes.clear();
        self.pattern_seeds.clear();
    }

    pub(crate) fn visit_node(&mut self, module: &ModuleNode, node: &SyntaxNode) {
        if !belongs_to_module_scope(module, node) || !node_is_potentially_enabled(module, node) {
            return;
        }
        if node.kind() == SyntaxNodeKind::LocalItem && is_inside_macro_syntax(module, node) {
            return;
        }
        if let Some(expression) = node.expression_syntax() {
            collect_special_pattern_scopes(expression, &mut self.special_pattern_scopes);
        }
        if let Some(pattern) = node.pattern_syntax() {
            if let PatternSyntaxKind::Binding { name, .. } = pattern.kind() {
                self.pattern_seeds.push(PatternBindingSeed {
                    node_id: node.id(),
                    name: name.clone(),
                });
            }
        }
        if node.kind() == SyntaxNodeKind::LocalItem {
            if let Some(scope) = nearest_lexical_scope(module, node) {
                if let Some((name, kind)) = local_type_definition(node) {
                    self.push_definition(
                        module,
                        node,
                        LocalDefinitionInput {
                            name,
                            kind,
                            scope: scope.clone(),
                            visible_from: scope.start,
                            target_path: None,
                        },
                    );
                } else if let Some((name, target_path)) = local_item_binding(node) {
                    self.push_binding(LocalBindingInput {
                        module,
                        node,
                        name,
                        target_path,
                        scope: &scope,
                        visible_from: scope.start,
                    });
                }
            }
        }
        if node.use_tree().is_some_and(|tree| tree.is_import_leaf()) {
            let Some(statement) = nearest_use_statement(module, node) else {
                return;
            };
            let Some(scope) = nearest_lexical_scope(module, statement) else {
                return;
            };
            let Some((name, path)) =
                UseLeaf::project(module.parse_output(), node).and_then(UseLeaf::into_binding)
            else {
                return;
            };
            self.push_binding(LocalBindingInput {
                module,
                node,
                name: name.clone(),
                target_path: Some(path.clone()),
                scope: &scope,
                visible_from: statement.end(),
            });
            self.push_definition(
                module,
                node,
                LocalDefinitionInput {
                    name,
                    kind: SymbolKind::UseAlias,
                    scope,
                    visible_from: statement.end(),
                    target_path: Some(path),
                },
            );
        }
    }

    pub(crate) fn finish_module(&mut self, module: &ModuleNode) {
        let seeds = mem::take(&mut self.pattern_seeds);
        for seed in seeds {
            let Some(node) = module.parse_output().node(seed.node_id) else {
                continue;
            };
            let Some(scope) = pattern_binding_scope(module, node, &self.special_pattern_scopes)
            else {
                continue;
            };
            self.push_binding(LocalBindingInput {
                module,
                node,
                name: seed.name,
                target_path: None,
                scope: &scope.bounds,
                visible_from: scope.visible_from,
            });
        }
    }

    pub(super) fn find(
        &self,
        module: &ModuleNode,
        offset: usize,
        name: &str,
        query_condition: Option<&str>,
    ) -> Option<LocalBindingMatch> {
        self.bindings
            .iter()
            .filter(|binding| {
                binding.context_index == module.context_index()
                    && binding.namespace == module.namespace()
                    && identifier_name(&binding.name) == identifier_name(name)
                    && binding.scope.contains(&offset)
                    && binding.visible_from <= offset
                    && conditions_may_coexist(binding.condition.as_deref(), query_condition)
            })
            .min_by_key(|binding| {
                (
                    binding.scope.end.saturating_sub(binding.scope.start),
                    usize::MAX - binding.visible_from,
                )
            })
            .map(|binding| LocalBindingMatch {
                id: binding.id,
                name: binding.name.clone(),
                target_path: binding.target_path.clone(),
            })
    }

    fn push_binding(&mut self, input: LocalBindingInput<'_>) {
        let LocalBindingInput {
            module,
            node,
            name,
            target_path,
            scope,
            visible_from,
        } = input;
        let Some(configured) = module.configured_ast().node(node.id()) else {
            return;
        };
        if configured.availability_decision() == CfgDecision::False {
            return;
        }
        self.bindings.push(LocalBinding {
            id: LocalBindingId::new(self.bindings.len()),
            context_index: module.context_index(),
            namespace: module.namespace().to_vec(),
            name,
            target_path,
            scope: scope.clone(),
            visible_from,
            condition: configured.availability_condition().map(str::to_owned),
        });
    }

    pub(crate) fn definitions_mut(&mut self) -> &mut [LexicalDefinitionRecord] {
        &mut self.definitions
    }

    pub(crate) fn push_resolution_definition(&mut self, definition: LexicalDefinitionRecord) {
        self.resolution_definitions.push(definition);
    }

    pub(super) fn push_resolution_binding(&mut self, data: LocalBindingData) {
        self.bindings.push(LocalBinding {
            id: LocalBindingId::new(self.bindings.len()),
            context_index: data.context_index,
            namespace: data.namespace,
            name: data.name,
            target_path: data.target_path,
            scope: data.scope,
            visible_from: data.visible_from,
            condition: data.condition,
        });
    }

    pub(super) fn find_type_definition(
        &self,
        module: &ModuleNode,
        offset: usize,
        name: &str,
        query_condition: Option<&str>,
    ) -> Result<Option<&LexicalDefinitionRecord>, ()> {
        let definitions = self.find_type_definitions(module, offset, name, query_condition)?;
        let Some(first) = definitions.first() else {
            return Ok(None);
        };
        Ok(Some(*first))
    }

    pub(super) fn find_type_definitions(
        &self,
        module: &ModuleNode,
        offset: usize,
        name: &str,
        query_condition: Option<&str>,
    ) -> Result<Vec<&LexicalDefinitionRecord>, ()> {
        self.find_definitions(
            LocalDefinitionQuery {
                module,
                offset,
                name,
                query_condition,
                expansion_id: None,
            },
            is_type_namespace_kind,
        )
    }

    pub(super) fn find_type_definitions_in_expansion(
        &self,
        query: LocalDefinitionQuery<'_>,
    ) -> Result<Vec<&LexicalDefinitionRecord>, ()> {
        let expansion_id = query.expansion_id;
        self.find_definitions_matching(query, is_type_namespace_kind, |definition| {
            definition.is_virtual_scope() && definition.resolution_overlay_id() == expansion_id
        })
    }

    pub(super) fn find_macro_alias_definition(
        &self,
        module: &ModuleNode,
        offset: usize,
        name: &str,
        query_condition: Option<&str>,
    ) -> Result<Option<&LexicalDefinitionRecord>, ()> {
        Ok(self
            .find_definitions(
                LocalDefinitionQuery {
                    module,
                    offset,
                    name,
                    query_condition,
                    expansion_id: None,
                },
                |kind| kind == SymbolKind::UseAlias,
            )?
            .into_iter()
            .next())
    }

    pub(super) fn find_value_definition(
        &self,
        module: &ModuleNode,
        offset: usize,
        name: &str,
        query_condition: Option<&str>,
    ) -> Result<Option<&LexicalDefinitionRecord>, ()> {
        let definitions = self.find_definitions(
            LocalDefinitionQuery {
                module,
                offset,
                name,
                query_condition,
                expansion_id: None,
            },
            |kind| {
                matches!(
                    kind,
                    SymbolKind::Function | SymbolKind::Constant | SymbolKind::Static
                )
            },
        )?;
        let Some(first) = definitions.first() else {
            return Ok(None);
        };
        Ok(Some(*first))
    }

    fn find_definitions(
        &self,
        query: LocalDefinitionQuery<'_>,
        kind_matches: impl Fn(SymbolKind) -> bool,
    ) -> Result<Vec<&LexicalDefinitionRecord>, ()> {
        self.find_definitions_matching(query, kind_matches, |definition| {
            !definition.is_virtual_scope()
        })
    }

    fn find_definitions_matching(
        &self,
        query: LocalDefinitionQuery<'_>,
        kind_matches: impl Fn(SymbolKind) -> bool,
        definition_matches: impl Fn(&LexicalDefinitionRecord) -> bool,
    ) -> Result<Vec<&LexicalDefinitionRecord>, ()> {
        let mut candidates = self
            .definitions
            .iter()
            .chain(&self.resolution_definitions)
            .filter(|definition| {
                definition.context_index() == query.module.context_index()
                    && definition.module_namespace() == query.module.namespace()
                    && definition_matches(definition)
                    && kind_matches(definition.kind())
                    && identifier_name(definition.name()) == identifier_name(query.name)
                    && definition.scope().contains(&query.offset)
                    && definition.visible_from() <= query.offset
                    && conditions_may_coexist(definition.cfg_condition(), query.query_condition)
            })
            .collect::<Vec<_>>();
        let Some(minimum_scope) = candidates
            .iter()
            .map(|definition| definition.scope().end - definition.scope().start)
            .min()
        else {
            return Ok(Vec::new());
        };
        candidates.retain(|definition| {
            definition.scope().end - definition.scope().start == minimum_scope
        });
        if candidates.iter().enumerate().any(|(index, candidate)| {
            candidates.iter().skip(index + 1).any(|other| {
                conditions_may_coexist(candidate.cfg_condition(), other.cfg_condition())
            })
        }) {
            return Err(());
        }
        Ok(candidates)
    }

    fn push_definition(
        &mut self,
        module: &ModuleNode,
        node: &SyntaxNode,
        input: LocalDefinitionInput,
    ) {
        let LocalDefinitionInput {
            name,
            kind,
            scope,
            visible_from,
            target_path,
        } = input;
        let Some(configured) = module.configured_ast().node(node.id()) else {
            return;
        };
        if configured.availability_decision() == CfgDecision::False {
            return;
        }
        self.definitions
            .push(LexicalDefinitionRecord::new(LexicalDefinitionData {
                context_index: module.context_index(),
                module_namespace: module.namespace().to_vec(),
                target_name: module.target_name().to_owned(),
                file_path: module.file_path().to_path_buf(),
                node_id: node.id(),
                name,
                kind,
                declaration: node.start()..node.end(),
                resolution_anchor: node.start(),
                scope,
                visible_from,
                cfg_condition: configured.availability_condition().map(str::to_owned),
                target_path,
                target_namespace: None,
                resolution_overlay_id: None,
                virtual_scope: false,
            }));
    }
}

fn belongs_to_module_scope(module: &ModuleNode, node: &SyntaxNode) -> bool {
    let output = module.parse_output();
    let mut current = Some(node.id());
    while let Some(id) = current {
        if id == module.scope_id() {
            return true;
        }
        let Some(ancestor) = output.node(id) else {
            return false;
        };
        if id != node.id()
            && ancestor
                .item_syntax()
                .is_some_and(|item| matches!(item.kind(), ItemSyntaxKind::Module { .. }))
        {
            return false;
        }
        current = ancestor.parent();
    }
    false
}

fn is_inside_macro_syntax(module: &ModuleNode, node: &SyntaxNode) -> bool {
    let output = module.parse_output();
    let mut current = Some(node.id());
    while let Some(id) = current {
        let Some(ancestor) = output.node(id) else {
            return true;
        };
        if matches!(
            ancestor.kind(),
            SyntaxNodeKind::MacroInput
                | SyntaxNodeKind::MacroCapture
                | SyntaxNodeKind::MacroLiteral
                | SyntaxNodeKind::MacroDefinition
        ) {
            return true;
        }
        current = ancestor.parent();
    }
    false
}

fn collect_special_pattern_scopes(
    expression: &ExpressionSyntax,
    scopes: &mut BTreeMap<(usize, usize), PatternScopeRequest>,
) {
    match expression.kind() {
        ExpressionSyntaxKind::For { pattern, body, .. } => {
            let bounds = pattern.bounds();
            scopes.insert(
                (bounds.start, bounds.end),
                PatternScopeRequest {
                    bounds: body.clone(),
                    visible_from: body.start,
                },
            );
        }
        ExpressionSyntaxKind::If {
            condition,
            then_block,
            ..
        } => collect_condition_pattern_scopes(condition, then_block, scopes),
        ExpressionSyntaxKind::While {
            condition, body, ..
        } => collect_condition_pattern_scopes(condition, body, scopes),
        _ => {}
    }
}

fn collect_condition_pattern_scopes(
    expression: &ExpressionSyntax,
    scope: &Range<usize>,
    scopes: &mut BTreeMap<(usize, usize), PatternScopeRequest>,
) {
    if let ExpressionSyntaxKind::Let { pattern, .. } = expression.kind() {
        let bounds = pattern.bounds();
        scopes.insert(
            (bounds.start, bounds.end),
            PatternScopeRequest {
                bounds: scope.clone(),
                visible_from: scope.start,
            },
        );
    }
    match expression.kind() {
        ExpressionSyntaxKind::Group(inner)
        | ExpressionSyntaxKind::Unary { operand: inner, .. }
        | ExpressionSyntaxKind::Await(inner)
        | ExpressionSyntaxKind::Try(inner) => {
            collect_condition_pattern_scopes(inner, scope, scopes);
        }
        ExpressionSyntaxKind::Binary { left, right, .. }
        | ExpressionSyntaxKind::Assignment { left, right, .. } => {
            collect_condition_pattern_scopes(left, scope, scopes);
            collect_condition_pattern_scopes(right, scope, scopes);
        }
        _ => {}
    }
}

fn pattern_binding_scope(
    module: &ModuleNode,
    pattern: &SyntaxNode,
    special_scopes: &BTreeMap<(usize, usize), PatternScopeRequest>,
) -> Option<PatternBindingRequest> {
    if let Some(request) = special_scopes.get(&(pattern.start(), pattern.end())) {
        return Some(PatternBindingRequest {
            bounds: request.bounds.clone(),
            visible_from: request.visible_from,
        });
    }
    let output = module.parse_output();
    let mut current = pattern.parent();
    while let Some(id) = current {
        let ancestor = output.node(id)?;
        if ancestor.kind() == SyntaxNodeKind::Pattern {
            if let Some(request) = special_scopes.get(&(ancestor.start(), ancestor.end())) {
                return Some(PatternBindingRequest {
                    bounds: request.bounds.clone(),
                    visible_from: request.visible_from,
                });
            }
        }
        if ancestor.kind() == SyntaxNodeKind::MacroSelectArm {
            // Only the arm's first child can declare its pattern. Patterns
            // nested inside a future, guard or handler are not arm bindings.
            let first = ancestor
                .children()
                .first()
                .and_then(|id| output.node(*id))?;
            if first.kind() != SyntaxNodeKind::Pattern
                || !(first.start() <= pattern.start() && pattern.end() <= first.end())
            {
                return None;
            }
            let handler = ancestor.children().last().and_then(|id| output.node(*id))?;
            return Some(PatternBindingRequest {
                bounds: handler.start()..handler.end(),
                visible_from: handler.start(),
            });
        }
        if ancestor.kind() == SyntaxNodeKind::MatchArm {
            return Some(PatternBindingRequest {
                bounds: ancestor.start()..ancestor.end(),
                visible_from: ancestor.start(),
            });
        }
        if ancestor.kind() == SyntaxNodeKind::Statement
            && ancestor.statement_kind() == Some(StatementSyntaxKind::Let)
        {
            let scope = nearest_lexical_scope(module, ancestor)?;
            return Some(PatternBindingRequest {
                bounds: scope,
                visible_from: ancestor.end(),
            });
        }
        if ancestor.kind() == SyntaxNodeKind::Parameter {
            if let Some(closure) = enclosing_closure(module, ancestor) {
                return Some(PatternBindingRequest {
                    bounds: closure.start()..closure.end(),
                    visible_from: closure.start(),
                });
            }
            let function = enclosing_function(module, ancestor)?;
            let body = function
                .children()
                .iter()
                .filter_map(|child| output.node(*child))
                .find(|child| child.kind() == SyntaxNodeKind::Block)?;
            return Some(PatternBindingRequest {
                bounds: body.start()..body.end(),
                visible_from: body.start(),
            });
        }
        if id != pattern.id()
            && ancestor
                .item_syntax()
                .is_some_and(|item| matches!(item.kind(), ItemSyntaxKind::Module { .. }))
        {
            return None;
        }
        current = ancestor.parent();
    }
    None
}

fn enclosing_closure<'a>(module: &'a ModuleNode, node: &'a SyntaxNode) -> Option<&'a SyntaxNode> {
    enclosing_node(module, node, |ancestor| {
        ancestor.kind() == SyntaxNodeKind::Closure
    })
}

fn enclosing_function<'a>(module: &'a ModuleNode, node: &'a SyntaxNode) -> Option<&'a SyntaxNode> {
    enclosing_node(module, node, |ancestor| {
        ancestor
            .item_syntax()
            .is_some_and(|item| matches!(item.kind(), ItemSyntaxKind::Function { .. }))
    })
}

fn enclosing_node<'a>(
    module: &'a ModuleNode,
    node: &'a SyntaxNode,
    predicate: impl Fn(&SyntaxNode) -> bool,
) -> Option<&'a SyntaxNode> {
    let output = module.parse_output();
    let mut current = node.parent();
    while let Some(id) = current {
        let ancestor = output.node(id)?;
        if predicate(ancestor) {
            return Some(ancestor);
        }
        if id != node.id()
            && ancestor
                .item_syntax()
                .is_some_and(|item| matches!(item.kind(), ItemSyntaxKind::Module { .. }))
        {
            return None;
        }
        current = ancestor.parent();
    }
    None
}

fn nearest_lexical_scope(module: &ModuleNode, node: &SyntaxNode) -> Option<Range<usize>> {
    let output = module.parse_output();
    let mut current = Some(node.id());
    while let Some(id) = current {
        let ancestor = output.node(id)?;
        if matches!(
            ancestor.kind(),
            SyntaxNodeKind::Block | SyntaxNodeKind::Closure
        ) {
            return Some(ancestor.start()..ancestor.end());
        }
        if id != node.id()
            && ancestor
                .item_syntax()
                .is_some_and(|item| matches!(item.kind(), ItemSyntaxKind::Module { .. }))
        {
            return None;
        }
        current = ancestor.parent();
    }
    None
}

fn nearest_use_statement<'a>(
    module: &'a ModuleNode,
    node: &'a SyntaxNode,
) -> Option<&'a SyntaxNode> {
    let output = module.parse_output();
    let mut current = node.parent();
    while let Some(id) = current {
        let ancestor = output.node(id)?;
        if ancestor.kind() == SyntaxNodeKind::Statement {
            return (ancestor.statement_kind() == Some(StatementSyntaxKind::Use))
                .then_some(ancestor);
        }
        current = ancestor.parent();
    }
    None
}

fn node_is_potentially_enabled(module: &ModuleNode, node: &SyntaxNode) -> bool {
    module
        .configured_ast()
        .node(node.id())
        .is_some_and(|configured| configured.availability_decision() != CfgDecision::False)
}

fn local_item_binding(item: &SyntaxNode) -> Option<(String, Option<Vec<String>>)> {
    let item_data = item.item_syntax()?;
    let name = match item_data.kind() {
        ItemSyntaxKind::Module { name, .. } => Some(name.as_str()),
        ItemSyntaxKind::Struct(Some(name))
        | ItemSyntaxKind::Enum(Some(name))
        | ItemSyntaxKind::Union(Some(name))
        | ItemSyntaxKind::TypeAlias(Some(name))
        | ItemSyntaxKind::Trait(Some(name))
        | ItemSyntaxKind::Constant(Some(name))
        | ItemSyntaxKind::Static(Some(name))
        | ItemSyntaxKind::Function {
            name: Some(name), ..
        } => Some(name.as_str()),
        _ => None,
    }?;
    Some((name.to_owned(), None))
}

fn local_type_definition(item: &SyntaxNode) -> Option<(String, SymbolKind)> {
    let item_data = item.item_syntax()?;
    let definition = match item_data.kind() {
        ItemSyntaxKind::Struct(Some(name)) => (name, SymbolKind::Struct),
        ItemSyntaxKind::Enum(Some(name)) => (name, SymbolKind::Enum),
        ItemSyntaxKind::Union(Some(name)) => (name, SymbolKind::Union),
        ItemSyntaxKind::TypeAlias(Some(name)) => (name, SymbolKind::TypeAlias),
        ItemSyntaxKind::Trait(Some(name)) => (name, SymbolKind::Trait),
        _ => return None,
    };
    Some((definition.0.clone(), definition.1))
}

fn is_type_namespace_kind(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Module
            | SymbolKind::Struct
            | SymbolKind::Enum
            | SymbolKind::Union
            | SymbolKind::TypeAlias
            | SymbolKind::Trait
            | SymbolKind::UseAlias
            | SymbolKind::ExternalCrate
    )
}

fn identifier_name(name: &str) -> &str {
    name.strip_prefix("r#").unwrap_or(name)
}

fn conditions_may_coexist(left: Option<&str>, right: Option<&str>) -> bool {
    let Some(left) = left else {
        return true;
    };
    let Some(right) = right else {
        return true;
    };
    match (CfgCondition::parse(left), CfgCondition::parse(right)) {
        (Ok(left), Ok(right)) => CfgCondition::may_coexist(&left, &right),
        _ => true,
    }
}

mod path_references;

use std::ops::Range;

use cop_syntax::{
    AstNodeId, ExpressionSyntax, ExpressionSyntaxKind, ItemSyntaxKind, MacroCaptureCoverage,
    MacroInputParseResult, MacroMatcherOutcome, ParseOutput, SyntaxNode, SyntaxNodeKind,
    WherePredicateKind,
};

use crate::{use_leaf::UseLeaf, CfgDecision, ConfiguredAst, ModuleNode, PathNamespace};

use self::path_references::PathReferenceCollector;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReferenceKind {
    Path,
    Call,
    MethodCall,
    Macro,
    Use,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct RawReference {
    pub(super) kind: ReferenceKind,
    pub(super) namespace: PathNamespace,
    pub(super) segments: Vec<String>,
    pub(super) bounds: Range<usize>,
    pub(super) condition: Option<String>,
    pub(super) supported: bool,
    pub(super) declaration_dependency_owner: Option<AstNodeId>,
    pub(super) alias: Option<String>,
    pub(super) glob: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TypedSyntaxOwnership {
    CurrentFragment,
    Ancestor,
    KnownMacroFragment,
    OpaqueMacroInput,
    CfgCandidateInput,
    UnresolvedMacroInput,
}

#[derive(Clone, Debug, Default)]
pub(super) struct SyntaxFactCollector {
    references: Vec<RawReference>,
}

impl SyntaxFactCollector {
    pub(super) fn is_disabled(module: &ModuleNode, start: usize, end: usize) -> bool {
        range_is_disabled(module, start, end)
    }

    pub(super) fn is_in_module_scope(module: &ModuleNode, node: &SyntaxNode) -> bool {
        node_is_in_module_scope(module, node)
    }

    pub(super) fn visit_node(&mut self, module: &ModuleNode, node: &SyntaxNode) {
        if !node_is_in_module_scope(module, node)
            || range_is_disabled(module, node.start(), node.end())
        {
            return;
        }
        if matches!(
            typed_syntax_ownership(module, node),
            TypedSyntaxOwnership::CurrentFragment | TypedSyntaxOwnership::KnownMacroFragment
        ) {
            if node.item_syntax().is_some_and(|item| {
                matches!(
                    item.kind(),
                    ItemSyntaxKind::Struct(_) | ItemSyntaxKind::Enum(_) | ItemSyntaxKind::Union(_)
                )
            }) {
                PathReferenceCollector::collect_derive_attribute_paths(
                    node.attributes(),
                    &mut self.references,
                );
            }
            if let Some(expression) = node.expression_syntax() {
                PathReferenceCollector::collect_expression_paths(expression, &mut self.references);
            }
            if let Some(syntax) = node.impl_syntax() {
                if let Some(path) = syntax.trait_path() {
                    PathReferenceCollector::collect_path_paths_in_namespace(
                        path,
                        ReferenceKind::Path,
                        PathNamespace::Type,
                        &mut self.references,
                    );
                }
                if let Some(target) = syntax.self_type() {
                    PathReferenceCollector::collect_type_paths(target, &mut self.references);
                }
            }
            if let Some(syntax) = node.type_syntax() {
                let reference_start = self.references.len();
                PathReferenceCollector::collect_type_paths(syntax, &mut self.references);
                if let Some(owner) = declaration_dependency_owner(module, node) {
                    for reference in &mut self.references[reference_start..] {
                        reference.declaration_dependency_owner = Some(owner);
                    }
                }
            }
            if let Some(syntax) = node.pattern_syntax() {
                PathReferenceCollector::collect_pattern_paths(syntax, &mut self.references);
            }
            if let Some(parameter) = node.generic_parameter_syntax() {
                let reference_start = self.references.len();
                for bound in parameter.bounds() {
                    PathReferenceCollector::collect_trait_bound_paths(bound, &mut self.references);
                }
                if let Some(ty) = parameter.declared_type() {
                    PathReferenceCollector::collect_type_paths(ty, &mut self.references);
                }
                if let Some(ty) = parameter.default_type() {
                    PathReferenceCollector::collect_type_paths(ty, &mut self.references);
                }
                if let Some(owner) = declaration_dependency_owner(module, node) {
                    for reference in &mut self.references[reference_start..] {
                        reference.declaration_dependency_owner = Some(owner);
                    }
                }
            }
            if let Some(predicate) = node.where_predicate_syntax() {
                if let WherePredicateKind::Type {
                    bounded_type,
                    bounds,
                    ..
                } = predicate.kind()
                {
                    let reference_start = self.references.len();
                    PathReferenceCollector::collect_type_paths(bounded_type, &mut self.references);
                    for bound in bounds {
                        PathReferenceCollector::collect_trait_bound_paths(
                            bound,
                            &mut self.references,
                        );
                    }
                    if let Some(owner) = declaration_dependency_owner(module, node) {
                        for reference in &mut self.references[reference_start..] {
                            reference.declaration_dependency_owner = Some(owner);
                        }
                    }
                }
            }
        }
        if let Some(invocation) = node.macro_invocation() {
            let path = invocation.path();
            self.references.push(RawReference {
                kind: ReferenceKind::Macro,
                namespace: PathNamespace::Macro,
                segments: PathReferenceCollector::path_segments(path),
                condition: None,
                supported: true,
                declaration_dependency_owner: None,
                bounds: path.bounds(),
                alias: None,
                glob: false,
            });
        }
        if let Some(leaf) = UseLeaf::project(module.parse_output(), node) {
            let Some(configured) = module.configured_ast().node(leaf.id()) else {
                return;
            };
            if configured.availability_decision() != CfgDecision::False
                && module.configured_ast().is_supported_range(
                    module.parse_output(),
                    node.start(),
                    node.end(),
                )
            {
                self.references.push(RawReference {
                    kind: ReferenceKind::Use,
                    namespace: PathNamespace::Import,
                    bounds: leaf.bounds(),
                    condition: configured.availability_condition().map(str::to_owned),
                    supported: true,
                    declaration_dependency_owner: None,
                    alias: leaf.alias().map(str::to_owned),
                    glob: leaf.is_glob(),
                    segments: leaf.into_path(),
                });
            }
        }
    }

    pub(super) fn collect_expansion_node(
        output: &ParseOutput,
        configured: &ConfiguredAst,
        node: &SyntaxNode,
        condition: Option<String>,
    ) -> Vec<RawReference> {
        let mut references = Vec::new();
        if let Some(expression) = node.expression_syntax() {
            PathReferenceCollector::collect_expression_paths(expression, &mut references);
        }
        if let Some(implementation) = node.impl_syntax() {
            if let Some(path) = implementation.trait_path() {
                PathReferenceCollector::collect_path_paths_in_namespace(
                    path,
                    ReferenceKind::Path,
                    PathNamespace::Type,
                    &mut references,
                );
            }
            if let Some(target) = implementation.self_type() {
                PathReferenceCollector::collect_type_paths(target, &mut references);
            }
        }
        if let Some(ty) = node.type_syntax() {
            PathReferenceCollector::collect_type_paths(ty, &mut references);
        }
        if let Some(pattern) = node.pattern_syntax() {
            PathReferenceCollector::collect_pattern_paths(pattern, &mut references);
        }
        if let Some(parameter) = node.generic_parameter_syntax() {
            for bound in parameter.bounds() {
                PathReferenceCollector::collect_trait_bound_paths(bound, &mut references);
            }
            if let Some(ty) = parameter.declared_type() {
                PathReferenceCollector::collect_type_paths(ty, &mut references);
            }
            if let Some(ty) = parameter.default_type() {
                PathReferenceCollector::collect_type_paths(ty, &mut references);
            }
        }
        if let Some(predicate) = node.where_predicate_syntax() {
            if let WherePredicateKind::Type {
                bounded_type,
                bounds,
                ..
            } = predicate.kind()
            {
                PathReferenceCollector::collect_type_paths(bounded_type, &mut references);
                for bound in bounds {
                    PathReferenceCollector::collect_trait_bound_paths(bound, &mut references);
                }
            }
        }
        if let Some(invocation) = node.macro_invocation() {
            PathReferenceCollector::collect_macro_path_paths(invocation.path(), &mut references);
        }
        if let Some(leaf) = UseLeaf::project(output, node) {
            let bounds = leaf.bounds();
            let alias = leaf.alias().map(str::to_owned);
            let glob = leaf.is_glob();
            let segments = leaf.into_path();
            references.push(RawReference {
                kind: ReferenceKind::Use,
                namespace: PathNamespace::Import,
                segments,
                bounds,
                condition: condition.clone(),
                supported: true,
                declaration_dependency_owner: None,
                alias,
                glob,
            });
        }
        for reference in &mut references {
            if reference.condition.is_none() {
                reference.condition.clone_from(&condition);
            }
            reference.supported &=
                configured.is_supported_range(output, reference.bounds.start, reference.bounds.end);
        }
        references.sort_unstable_by(|left, right| {
            left.bounds
                .start
                .cmp(&right.bounds.start)
                .then_with(|| left.bounds.end.cmp(&right.bounds.end))
                .then_with(|| (left.kind as u8).cmp(&(right.kind as u8)))
                .then_with(|| left.segments.cmp(&right.segments))
        });
        let mut deduplicated = Vec::<RawReference>::with_capacity(references.len());
        for reference in references {
            if let Some(previous) = deduplicated.last_mut().filter(|previous| {
                previous.bounds == reference.bounds
                    && previous.segments == reference.segments
                    && previous.kind == reference.kind
                    && previous.namespace == reference.namespace
                    && previous.alias == reference.alias
                    && previous.glob == reference.glob
            }) {
                previous.supported &= reference.supported;
            } else {
                deduplicated.push(reference);
            }
        }
        deduplicated
    }

    pub(super) fn finish(mut self, module: &ModuleNode) -> Vec<RawReference> {
        let output = module.parse_output();
        for reference in &mut self.references {
            if reference.condition.is_none() {
                reference.condition = condition_for_range(module, &reference.bounds);
            }
            reference.supported &= module.configured_ast().is_supported_range(
                output,
                reference.bounds.start,
                reference.bounds.end,
            );
        }
        self.references.retain(|reference| {
            !range_is_disabled(module, reference.bounds.start, reference.bounds.end)
        });
        self.references.sort_unstable_by(|left, right| {
            left.bounds
                .start
                .cmp(&right.bounds.start)
                .then_with(|| left.bounds.end.cmp(&right.bounds.end))
                .then_with(|| (left.kind as u8).cmp(&(right.kind as u8)))
                .then_with(|| left.segments.cmp(&right.segments))
        });
        let mut deduplicated = Vec::<RawReference>::with_capacity(self.references.len());
        for reference in self.references {
            if let Some(previous) = deduplicated.last_mut().filter(|previous| {
                previous.bounds == reference.bounds
                    && previous.segments == reference.segments
                    && previous.kind == reference.kind
                    && previous.namespace == reference.namespace
                    && previous.alias == reference.alias
                    && previous.glob == reference.glob
            }) {
                previous.declaration_dependency_owner = previous
                    .declaration_dependency_owner
                    .or(reference.declaration_dependency_owner);
                previous.supported &= reference.supported;
            } else {
                deduplicated.push(reference);
            }
        }
        deduplicated
    }
}

fn declaration_dependency_owner(module: &ModuleNode, node: &SyntaxNode) -> Option<AstNodeId> {
    let output = module.parse_output();
    let mut current = Some(node.id());
    while let Some(id) = current {
        if id == module.scope_id() {
            return None;
        }
        let ancestor = output.node(id)?;
        if ancestor.kind() == SyntaxNodeKind::Block || ancestor.expression_syntax().is_some() {
            return None;
        }
        if ancestor.parent() == Some(module.scope_id()) {
            let item = ancestor.item_syntax()?;
            return matches!(
                item.kind(),
                ItemSyntaxKind::Struct(_)
                    | ItemSyntaxKind::Union(_)
                    | ItemSyntaxKind::Enum(_)
                    | ItemSyntaxKind::TypeAlias(_)
                    | ItemSyntaxKind::Trait(_)
            )
            .then_some(id);
        }
        current = ancestor.parent();
    }
    None
}

fn typed_syntax_ownership(module: &ModuleNode, node: &SyntaxNode) -> TypedSyntaxOwnership {
    let output = module.parse_output();
    let node_bounds = node.start()..node.end();
    let mut current = node.parent();
    let mut capture_bounds = None;
    while let Some(id) = current {
        let Some(ancestor) = output.node(id) else {
            return TypedSyntaxOwnership::UnresolvedMacroInput;
        };
        if ancestor.kind() == SyntaxNodeKind::MacroCapture {
            capture_bounds = Some(ancestor.start()..ancestor.end());
        }
        if ancestor.kind() == SyntaxNodeKind::MacroInput {
            let status = ancestor
                .parent()
                .and_then(|parent| output.node(parent))
                .and_then(SyntaxNode::macro_invocation)
                .map(|invocation| invocation.input().status());
            return match status {
                Some(MacroInputParseResult::Parsed(_)) => TypedSyntaxOwnership::KnownMacroFragment,
                Some(
                    MacroInputParseResult::Unbound
                    | MacroInputParseResult::ExternalDefinitionUnavailable { .. }
                    | MacroInputParseResult::ExternalIdentityUncertain { .. }
                    | MacroInputParseResult::ThirdPartyIdentityUnknown { .. }
                    | MacroInputParseResult::InvalidGrammar
                    | MacroInputParseResult::Limited(_),
                ) => TypedSyntaxOwnership::OpaqueMacroInput,
                Some(MacroInputParseResult::CfgCandidate(_)) => {
                    TypedSyntaxOwnership::CfgCandidateInput
                }
                Some(MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                    capture_coverage,
                    ..
                })) if *capture_coverage == MacroCaptureCoverage::Complete
                    || capture_bounds.is_some_and(|bounds| {
                        module
                            .configured_ast()
                            .is_supported_range(output, bounds.start, bounds.end)
                    }) =>
                {
                    TypedSyntaxOwnership::KnownMacroFragment
                }
                Some(MacroInputParseResult::Matcher(_)) => TypedSyntaxOwnership::OpaqueMacroInput,
                None => TypedSyntaxOwnership::UnresolvedMacroInput,
            };
        }
        let has_typed_data = ancestor.expression_syntax().is_some()
            || ancestor.type_syntax().is_some()
            || ancestor.pattern_syntax().is_some()
            || ancestor.generic_parameter_syntax().is_some()
            || ancestor.where_predicate_syntax().is_some();
        if has_typed_data && ancestor.start() <= node.start() && node.end() <= ancestor.end() {
            return if ancestor
                .expression_syntax()
                .is_some_and(|expression| expression_body_omits_paths(expression, &node_bounds))
            {
                TypedSyntaxOwnership::CurrentFragment
            } else {
                TypedSyntaxOwnership::Ancestor
            };
        }
        current = ancestor.parent();
    }
    TypedSyntaxOwnership::CurrentFragment
}

fn expression_body_omits_paths(expression: &ExpressionSyntax, node_bounds: &Range<usize>) -> bool {
    let body = match expression.kind() {
        ExpressionSyntaxKind::Block { body, .. }
        | ExpressionSyntaxKind::LabelBlock { body, .. }
        | ExpressionSyntaxKind::Loop { body, .. }
        | ExpressionSyntaxKind::While { body, .. }
        | ExpressionSyntaxKind::For { body, .. } => Some(body),
        ExpressionSyntaxKind::If { then_block, .. } => Some(then_block),
        _ => None,
    };
    body.is_some_and(|body| body.start <= node_bounds.start && node_bounds.end <= body.end)
}

fn node_is_in_module_scope(module: &ModuleNode, node: &SyntaxNode) -> bool {
    let output = module.parse_output();
    let mut current = Some(node.id());
    while let Some(id) = current {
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
        if id == module.scope_id() {
            return true;
        }
        current = ancestor.parent();
    }
    false
}

fn condition_for_range(module: &ModuleNode, bounds: &Range<usize>) -> Option<String> {
    module
        .configured_ast()
        .condition_for_span(bounds.start, bounds.end)
        .map(str::to_owned)
}

fn range_is_disabled(module: &ModuleNode, start: usize, end: usize) -> bool {
    module
        .configured_ast()
        .node_for_range(start, end)
        .is_some_and(|node| node.availability_decision() == CfgDecision::False)
}

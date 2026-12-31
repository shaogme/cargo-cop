use std::ops::Range;

use cop_syntax::{
    AssociatedRelationSyntax, AstNodeId, ExpressionSyntax, ExpressionSyntaxKind,
    GenericArgumentSyntax, ItemSyntaxKind, MacroCaptureCoverage, MacroInputParseResult,
    MacroMatcherOutcome, PathSyntax, PatternSyntax, PatternSyntaxKind, SyntaxNode, SyntaxNodeKind,
    TraitBoundKind, TraitBoundSyntax, TypeSyntax, TypeSyntaxKind, WherePredicateKind,
};

use crate::{use_leaf::UseLeaf, CfgDecision, ModuleNode, PathNamespace};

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
            if let Some(expression) = node.expression_syntax() {
                collect_expression_paths(expression, &mut self.references);
            }
            if let Some(syntax) = node.impl_syntax() {
                if let Some(path) = syntax.trait_path() {
                    collect_path_paths_in_namespace(
                        path,
                        ReferenceKind::Path,
                        PathNamespace::Type,
                        &mut self.references,
                    );
                }
                if let Some(target) = syntax.self_type() {
                    collect_type_paths(target, &mut self.references);
                }
            }
            if let Some(syntax) = node.type_syntax() {
                let reference_start = self.references.len();
                collect_type_paths(syntax, &mut self.references);
                if let Some(owner) = declaration_dependency_owner(module, node) {
                    for reference in &mut self.references[reference_start..] {
                        reference.declaration_dependency_owner = Some(owner);
                    }
                }
            }
            if let Some(syntax) = node.pattern_syntax() {
                collect_pattern_paths(syntax, &mut self.references);
            }
            if let Some(parameter) = node.generic_parameter_syntax() {
                let reference_start = self.references.len();
                for bound in parameter.bounds() {
                    collect_trait_bound_paths(bound, &mut self.references);
                }
                if let Some(ty) = parameter.declared_type() {
                    collect_type_paths(ty, &mut self.references);
                }
                if let Some(ty) = parameter.default_type() {
                    collect_type_paths(ty, &mut self.references);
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
                    collect_type_paths(bounded_type, &mut self.references);
                    for bound in bounds {
                        collect_trait_bound_paths(bound, &mut self.references);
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
                segments: path_segments(path),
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

fn collect_expression_paths(expression: &ExpressionSyntax, references: &mut Vec<RawReference>) {
    match expression.kind() {
        ExpressionSyntaxKind::Path(path) => collect_path_paths(path, references),
        ExpressionSyntaxKind::Group(inner)
        | ExpressionSyntaxKind::Unary { operand: inner, .. }
        | ExpressionSyntaxKind::Await(inner)
        | ExpressionSyntaxKind::Try(inner) => collect_expression_paths(inner, references),
        ExpressionSyntaxKind::Tuple(values) | ExpressionSyntaxKind::Array(values) => {
            for value in values {
                collect_expression_paths(value, references);
            }
        }
        ExpressionSyntaxKind::Repeat { value, count } => {
            collect_expression_paths(value, references);
            collect_expression_paths(count, references);
        }
        ExpressionSyntaxKind::Struct { path, fields } => {
            collect_path_paths_in_namespace(
                path,
                ReferenceKind::Path,
                PathNamespace::Type,
                references,
            );
            for field in fields {
                if let Some(value) = field.value() {
                    collect_expression_paths(value, references);
                }
            }
        }
        ExpressionSyntaxKind::Binary { left, right, .. }
        | ExpressionSyntaxKind::Assignment { left, right, .. } => {
            collect_expression_paths(left, references);
            collect_expression_paths(right, references);
        }
        ExpressionSyntaxKind::Range { start, end, .. } => {
            for value in start.iter().chain(end.iter()) {
                collect_expression_paths(value, references);
            }
        }
        ExpressionSyntaxKind::Call { callee, arguments } => {
            if let ExpressionSyntaxKind::Path(path) = callee.kind() {
                collect_path_paths_with_kind(path, ReferenceKind::Call, references);
            } else {
                collect_expression_paths(callee, references);
            }
            for argument in arguments {
                collect_expression_paths(argument, references);
            }
        }
        ExpressionSyntaxKind::MethodCall {
            receiver,
            method,
            generic_arguments,
            arguments,
        } => {
            references.push(RawReference {
                kind: ReferenceKind::MethodCall,
                namespace: PathNamespace::Value,
                segments: vec![method.clone()],
                bounds: expression.bounds(),
                condition: None,
                supported: true,
                declaration_dependency_owner: None,
                alias: None,
                glob: false,
            });
            collect_expression_paths(receiver, references);
            for argument in generic_arguments {
                collect_generic_argument_paths(argument, references);
            }
            for argument in arguments {
                collect_expression_paths(argument, references);
            }
        }
        ExpressionSyntaxKind::Field { base, .. }
        | ExpressionSyntaxKind::TupleField { base, .. } => {
            collect_expression_paths(base, references)
        }
        ExpressionSyntaxKind::Index { base, index } => {
            collect_expression_paths(base, references);
            collect_expression_paths(index, references);
        }
        ExpressionSyntaxKind::Cast { expression, target } => {
            collect_expression_paths(expression, references);
            collect_type_paths(target, references);
        }
        ExpressionSyntaxKind::Closure {
            parameters, body, ..
        } => {
            for parameter in parameters {
                collect_pattern_paths(parameter.pattern(), references);
                if let Some(ty) = parameter.ty() {
                    collect_type_paths(ty, references);
                }
            }
            collect_expression_paths(body, references);
        }
        ExpressionSyntaxKind::If {
            condition,
            else_expression,
            ..
        } => {
            collect_expression_paths(condition, references);
            if let Some(expression) = else_expression {
                collect_expression_paths(expression, references);
            }
        }
        ExpressionSyntaxKind::Match { scrutinee, arms } => {
            collect_expression_paths(scrutinee, references);
            for arm in arms {
                if let Some(pattern) = arm.pattern() {
                    collect_pattern_paths(pattern, references);
                }
                if let Some(guard) = arm.guard() {
                    collect_expression_paths(guard, references);
                }
                collect_expression_paths(arm.body(), references);
            }
        }
        ExpressionSyntaxKind::While { condition, .. } => {
            collect_expression_paths(condition, references);
        }
        ExpressionSyntaxKind::For {
            pattern, iterator, ..
        } => {
            collect_pattern_paths(pattern, references);
            collect_expression_paths(iterator, references);
        }
        ExpressionSyntaxKind::Return(value) => {
            if let Some(value) = value {
                collect_expression_paths(value, references);
            }
        }
        ExpressionSyntaxKind::Break { value, .. } => {
            if let Some(value) = value {
                collect_expression_paths(value, references);
            }
        }
        ExpressionSyntaxKind::Let { pattern, value } => {
            collect_pattern_paths(pattern, references);
            collect_expression_paths(value, references);
        }
        ExpressionSyntaxKind::Macro { path, .. } => collect_macro_path_paths(path, references),
        ExpressionSyntaxKind::Literal
        | ExpressionSyntaxKind::Block { .. }
        | ExpressionSyntaxKind::LabelBlock { .. }
        | ExpressionSyntaxKind::Loop { .. }
        | ExpressionSyntaxKind::Continue(_)
        | ExpressionSyntaxKind::Underscore
        | ExpressionSyntaxKind::Error(_)
        | ExpressionSyntaxKind::Unsupported(_) => {}
    }
}

fn collect_pattern_paths(pattern: &PatternSyntax, references: &mut Vec<RawReference>) {
    match pattern.kind() {
        PatternSyntaxKind::Reference { pattern, .. } => collect_pattern_paths(pattern, references),
        PatternSyntaxKind::Range { start, end, .. } => {
            for value in start.iter().chain(end.iter()) {
                collect_pattern_paths(value, references);
            }
        }
        PatternSyntaxKind::Tuple(elements)
        | PatternSyntaxKind::Slice(elements)
        | PatternSyntaxKind::Or(elements) => {
            for element in elements {
                collect_pattern_paths(element, references);
            }
        }
        PatternSyntaxKind::TupleStruct { path, elements } => {
            collect_path_paths(path, references);
            for element in elements {
                collect_pattern_paths(element, references);
            }
        }
        PatternSyntaxKind::Struct { path, fields, .. } => {
            collect_path_paths_in_namespace(
                path,
                ReferenceKind::Path,
                PathNamespace::Type,
                references,
            );
            for field in fields {
                if let Some(pattern) = field.pattern() {
                    collect_pattern_paths(pattern, references);
                }
            }
        }
        PatternSyntaxKind::Macro { path, .. } => collect_macro_path_paths(path, references),
        PatternSyntaxKind::Path(path) => collect_path_paths(path, references),
        PatternSyntaxKind::Binding { subpattern, .. } => {
            if let Some(pattern) = subpattern {
                collect_pattern_paths(pattern, references);
            }
        }
        PatternSyntaxKind::Wildcard | PatternSyntaxKind::Literal(_) | PatternSyntaxKind::Rest => {}
    }
}

fn collect_type_paths(ty: &TypeSyntax, references: &mut Vec<RawReference>) {
    match ty.kind() {
        TypeSyntaxKind::Path(path) => collect_path_paths_in_namespace(
            path,
            ReferenceKind::Path,
            PathNamespace::Type,
            references,
        ),
        TypeSyntaxKind::Reference { target, .. }
        | TypeSyntaxKind::Pointer { target, .. }
        | TypeSyntaxKind::Parenthesized(target)
        | TypeSyntaxKind::Slice(target) => collect_type_paths(target, references),
        TypeSyntaxKind::Tuple(types) => {
            for ty in types {
                collect_type_paths(ty, references);
            }
        }
        TypeSyntaxKind::Array { element, .. } => collect_type_paths(element, references),
        TypeSyntaxKind::FunctionPointer {
            parameters,
            return_type,
            ..
        } => {
            for parameter in parameters {
                collect_type_paths(parameter, references);
            }
            if let Some(return_type) = return_type {
                collect_type_paths(return_type, references);
            }
        }
        TypeSyntaxKind::ImplTrait(bounds)
        | TypeSyntaxKind::DynTrait(bounds)
        | TypeSyntaxKind::TraitBounds(bounds) => {
            for bound in bounds {
                collect_trait_bound_paths(bound, references);
            }
        }
        TypeSyntaxKind::Macro { path, .. } => collect_macro_path_paths(path, references),
        TypeSyntaxKind::Never | TypeSyntaxKind::Infer => {}
    }
}

fn collect_trait_bound_paths(bound: &TraitBoundSyntax, references: &mut Vec<RawReference>) {
    if let TraitBoundKind::Trait(path) = bound.kind() {
        collect_path_paths_in_namespace(path, ReferenceKind::Path, PathNamespace::Type, references);
    }
    if let Some(arguments) = bound.function_arguments() {
        for parameter in arguments.parameters() {
            collect_type_paths(parameter, references);
        }
        if let Some(return_type) = arguments.return_type() {
            collect_type_paths(return_type, references);
        }
    }
}

fn collect_generic_argument_paths(
    argument: &GenericArgumentSyntax,
    references: &mut Vec<RawReference>,
) {
    match argument {
        GenericArgumentSyntax::Type(ty) => collect_type_paths(ty, references),
        GenericArgumentSyntax::Associated { head, relation, .. } => {
            for arg in head.arguments().unwrap_or_default() {
                collect_generic_argument_paths(arg, references);
            }
            match relation {
                AssociatedRelationSyntax::TypeEq(ty) => collect_type_paths(ty, references),
                AssociatedRelationSyntax::Bounds(bounds) => {
                    for bound in bounds {
                        collect_trait_bound_paths(bound, references);
                    }
                }
                AssociatedRelationSyntax::ConstEq(_) => {}
            }
        }
        GenericArgumentSyntax::Lifetime(_) | GenericArgumentSyntax::Const(_) => {}
    }
}

fn collect_path_paths(path: &PathSyntax, references: &mut Vec<RawReference>) {
    collect_path_paths_in_namespace(path, ReferenceKind::Path, PathNamespace::Value, references);
}

fn collect_path_paths_with_kind(
    path: &PathSyntax,
    kind: ReferenceKind,
    references: &mut Vec<RawReference>,
) {
    let namespace = match kind {
        ReferenceKind::Call | ReferenceKind::MethodCall => PathNamespace::Value,
        ReferenceKind::Macro => PathNamespace::Macro,
        ReferenceKind::Use => PathNamespace::Import,
        ReferenceKind::Path => PathNamespace::Value,
    };
    collect_path_paths_in_namespace(path, kind, namespace, references);
}

fn collect_path_paths_in_namespace(
    path: &PathSyntax,
    kind: ReferenceKind,
    namespace: PathNamespace,
    references: &mut Vec<RawReference>,
) {
    if let Some(self_type) = path.qualified_self() {
        collect_type_paths(self_type, references);
    }
    if let Some(trait_path) = path.qualified_trait() {
        collect_path_paths_in_namespace(
            trait_path,
            ReferenceKind::Path,
            PathNamespace::Type,
            references,
        );
    }
    let bounds = path.bounds();
    references.push(RawReference {
        kind,
        namespace,
        segments: path_segments(path),
        condition: None,
        supported: true,
        declaration_dependency_owner: None,
        bounds,
        alias: None,
        glob: false,
    });
    for segment in path.segments() {
        for argument in segment.arguments() {
            collect_generic_argument_paths(argument, references);
        }
    }
}

fn collect_macro_path_paths(path: &PathSyntax, references: &mut Vec<RawReference>) {
    if let Some(self_type) = path.qualified_self() {
        collect_type_paths(self_type, references);
    }
    if let Some(trait_path) = path.qualified_trait() {
        collect_path_paths_in_namespace(
            trait_path,
            ReferenceKind::Path,
            PathNamespace::Type,
            references,
        );
    }
    let bounds = path.bounds();
    references.push(RawReference {
        kind: ReferenceKind::Macro,
        namespace: PathNamespace::Macro,
        segments: path_segments(path),
        condition: None,
        supported: true,
        declaration_dependency_owner: None,
        bounds,
        alias: None,
        glob: false,
    });
    for segment in path.segments() {
        for argument in segment.arguments() {
            collect_generic_argument_paths(argument, references);
        }
    }
}

fn path_segments(path: &PathSyntax) -> Vec<String> {
    let mut segments = path
        .segments()
        .iter()
        .map(|segment| segment.name().to_owned())
        .collect::<Vec<_>>();
    if path.has_leading_colon() {
        segments.insert(0, "::".to_owned());
    }
    segments
}

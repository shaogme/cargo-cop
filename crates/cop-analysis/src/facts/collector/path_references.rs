use cop_syntax::{
    AssociatedRelationSyntax, Attribute, AttributeMeta, AttributeMetaArgument, AttributeMetaKind,
    ExpressionSyntax, ExpressionSyntaxKind, GenericArgumentSyntax, PathSyntax, PatternSyntax,
    PatternSyntaxKind, TraitBoundKind, TraitBoundSyntax, TypeSyntax, TypeSyntaxKind,
};

use crate::PathNamespace;

use super::{RawReference, ReferenceKind};

pub(super) struct PathReferenceCollector;

impl PathReferenceCollector {
    pub(super) fn collect_derive_attribute_paths(
        attributes: &[Attribute],
        references: &mut Vec<RawReference>,
    ) {
        for attribute in attributes {
            let meta = attribute.meta();
            if meta.path() == ["derive"] {
                Self::collect_derive_paths(meta, references);
            } else if meta.path() == ["cfg_attr"] {
                Self::collect_cfg_attr_derive_paths(meta, references);
            }
        }
    }

    fn collect_cfg_attr_derive_paths(meta: &AttributeMeta, references: &mut Vec<RawReference>) {
        if meta.path() == ["derive"] {
            Self::collect_derive_paths(meta, references);
            return;
        }
        if meta.path() != ["cfg_attr"] {
            return;
        }
        let AttributeMetaKind::List(arguments) = meta.kind() else {
            return;
        };
        for argument in arguments.iter().skip(1) {
            if let Some(nested) = argument.meta() {
                Self::collect_cfg_attr_derive_paths(nested, references);
            }
        }
    }

    fn collect_derive_paths(meta: &AttributeMeta, references: &mut Vec<RawReference>) {
        let AttributeMetaKind::List(arguments) = meta.kind() else {
            return;
        };
        for path in arguments.iter().filter_map(AttributeMetaArgument::meta) {
            references.push(RawReference {
                kind: ReferenceKind::Macro,
                namespace: PathNamespace::Macro,
                segments: path.path().to_vec(),
                bounds: path.bounds(),
                condition: None,
                supported: true,
                declaration_dependency_owner: None,
                alias: None,
                glob: false,
            });
        }
    }

    pub(super) fn collect_expression_paths(
        expression: &ExpressionSyntax,
        references: &mut Vec<RawReference>,
    ) {
        match expression.kind() {
            ExpressionSyntaxKind::Path(path) => Self::collect_path_paths(path, references),
            ExpressionSyntaxKind::Group(inner)
            | ExpressionSyntaxKind::Unary { operand: inner, .. }
            | ExpressionSyntaxKind::Await(inner)
            | ExpressionSyntaxKind::Try(inner) => Self::collect_expression_paths(inner, references),
            ExpressionSyntaxKind::Tuple(values) | ExpressionSyntaxKind::Array(values) => {
                for value in values {
                    Self::collect_expression_paths(value, references);
                }
            }
            ExpressionSyntaxKind::Repeat { value, count } => {
                Self::collect_expression_paths(value, references);
                Self::collect_expression_paths(count, references);
            }
            ExpressionSyntaxKind::Struct { path, fields } => {
                Self::collect_path_paths_in_namespace(
                    path,
                    ReferenceKind::Path,
                    PathNamespace::Type,
                    references,
                );
                for field in fields {
                    if let Some(value) = field.value() {
                        Self::collect_expression_paths(value, references);
                    }
                }
            }
            ExpressionSyntaxKind::Binary { left, right, .. }
            | ExpressionSyntaxKind::Assignment { left, right, .. } => {
                Self::collect_expression_paths(left, references);
                Self::collect_expression_paths(right, references);
            }
            ExpressionSyntaxKind::Range { start, end, .. } => {
                for value in start.iter().chain(end.iter()) {
                    Self::collect_expression_paths(value, references);
                }
            }
            ExpressionSyntaxKind::Call { callee, arguments } => {
                if let ExpressionSyntaxKind::Path(path) = callee.kind() {
                    Self::collect_path_paths_with_kind(path, ReferenceKind::Call, references);
                } else {
                    Self::collect_expression_paths(callee, references);
                }
                for argument in arguments {
                    Self::collect_expression_paths(argument, references);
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
                Self::collect_expression_paths(receiver, references);
                for argument in generic_arguments {
                    Self::collect_generic_argument_paths(argument, references);
                }
                for argument in arguments {
                    Self::collect_expression_paths(argument, references);
                }
            }
            ExpressionSyntaxKind::Field { base, .. }
            | ExpressionSyntaxKind::TupleField { base, .. } => {
                Self::collect_expression_paths(base, references)
            }
            ExpressionSyntaxKind::Index { base, index } => {
                Self::collect_expression_paths(base, references);
                Self::collect_expression_paths(index, references);
            }
            ExpressionSyntaxKind::Cast { expression, target } => {
                Self::collect_expression_paths(expression, references);
                Self::collect_type_paths(target, references);
            }
            ExpressionSyntaxKind::Closure {
                parameters, body, ..
            } => {
                for parameter in parameters {
                    Self::collect_pattern_paths(parameter.pattern(), references);
                    if let Some(ty) = parameter.ty() {
                        Self::collect_type_paths(ty, references);
                    }
                }
                Self::collect_expression_paths(body, references);
            }
            ExpressionSyntaxKind::If {
                condition,
                else_expression,
                ..
            } => {
                Self::collect_expression_paths(condition, references);
                if let Some(expression) = else_expression {
                    Self::collect_expression_paths(expression, references);
                }
            }
            ExpressionSyntaxKind::Match { scrutinee, arms } => {
                Self::collect_expression_paths(scrutinee, references);
                for arm in arms {
                    if let Some(pattern) = arm.pattern() {
                        Self::collect_pattern_paths(pattern, references);
                    }
                    if let Some(guard) = arm.guard() {
                        Self::collect_expression_paths(guard, references);
                    }
                    Self::collect_expression_paths(arm.body(), references);
                }
            }
            ExpressionSyntaxKind::While { condition, .. } => {
                Self::collect_expression_paths(condition, references);
            }
            ExpressionSyntaxKind::For {
                pattern, iterator, ..
            } => {
                Self::collect_pattern_paths(pattern, references);
                Self::collect_expression_paths(iterator, references);
            }
            ExpressionSyntaxKind::Return(value) => {
                if let Some(value) = value {
                    Self::collect_expression_paths(value, references);
                }
            }
            ExpressionSyntaxKind::Break { value, .. } => {
                if let Some(value) = value {
                    Self::collect_expression_paths(value, references);
                }
            }
            ExpressionSyntaxKind::Let { pattern, value } => {
                Self::collect_pattern_paths(pattern, references);
                Self::collect_expression_paths(value, references);
            }
            ExpressionSyntaxKind::Macro { path, .. } => {
                Self::collect_macro_path_paths(path, references)
            }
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

    pub(super) fn collect_pattern_paths(
        pattern: &PatternSyntax,
        references: &mut Vec<RawReference>,
    ) {
        match pattern.kind() {
            PatternSyntaxKind::Reference { pattern, .. } => {
                Self::collect_pattern_paths(pattern, references)
            }
            PatternSyntaxKind::Range { start, end, .. } => {
                for value in start.iter().chain(end.iter()) {
                    Self::collect_pattern_paths(value, references);
                }
            }
            PatternSyntaxKind::Tuple(elements)
            | PatternSyntaxKind::Slice(elements)
            | PatternSyntaxKind::Or(elements) => {
                for element in elements {
                    Self::collect_pattern_paths(element, references);
                }
            }
            PatternSyntaxKind::TupleStruct { path, elements } => {
                Self::collect_path_paths(path, references);
                for element in elements {
                    Self::collect_pattern_paths(element, references);
                }
            }
            PatternSyntaxKind::Struct { path, fields, .. } => {
                Self::collect_path_paths_in_namespace(
                    path,
                    ReferenceKind::Path,
                    PathNamespace::Type,
                    references,
                );
                for field in fields {
                    if let Some(pattern) = field.pattern() {
                        Self::collect_pattern_paths(pattern, references);
                    }
                }
            }
            PatternSyntaxKind::Macro { path, .. } => {
                Self::collect_macro_path_paths(path, references)
            }
            PatternSyntaxKind::Path(path) => Self::collect_path_paths(path, references),
            PatternSyntaxKind::Binding { subpattern, .. } => {
                if let Some(pattern) = subpattern {
                    Self::collect_pattern_paths(pattern, references);
                }
            }
            PatternSyntaxKind::Wildcard
            | PatternSyntaxKind::Literal(_)
            | PatternSyntaxKind::Rest => {}
        }
    }

    pub(super) fn collect_type_paths(ty: &TypeSyntax, references: &mut Vec<RawReference>) {
        match ty.kind() {
            TypeSyntaxKind::Path(path) => Self::collect_path_paths_in_namespace(
                path,
                ReferenceKind::Path,
                PathNamespace::Type,
                references,
            ),
            TypeSyntaxKind::Reference { target, .. }
            | TypeSyntaxKind::Pointer { target, .. }
            | TypeSyntaxKind::Parenthesized(target)
            | TypeSyntaxKind::Slice(target) => Self::collect_type_paths(target, references),
            TypeSyntaxKind::Tuple(types) => {
                for ty in types {
                    Self::collect_type_paths(ty, references);
                }
            }
            TypeSyntaxKind::Array { element, .. } => Self::collect_type_paths(element, references),
            TypeSyntaxKind::FunctionPointer {
                parameters,
                return_type,
                ..
            } => {
                for parameter in parameters {
                    Self::collect_type_paths(parameter, references);
                }
                if let Some(return_type) = return_type {
                    Self::collect_type_paths(return_type, references);
                }
            }
            TypeSyntaxKind::ImplTrait(bounds)
            | TypeSyntaxKind::DynTrait(bounds)
            | TypeSyntaxKind::TraitBounds(bounds) => {
                for bound in bounds {
                    Self::collect_trait_bound_paths(bound, references);
                }
            }
            TypeSyntaxKind::Macro { path, .. } => Self::collect_macro_path_paths(path, references),
            TypeSyntaxKind::Never | TypeSyntaxKind::Infer => {}
        }
    }

    pub(super) fn collect_trait_bound_paths(
        bound: &TraitBoundSyntax,
        references: &mut Vec<RawReference>,
    ) {
        if let TraitBoundKind::Trait(path) = bound.kind() {
            Self::collect_path_paths_in_namespace(
                path,
                ReferenceKind::Path,
                PathNamespace::Type,
                references,
            );
        }
        if let Some(arguments) = bound.function_arguments() {
            for parameter in arguments.parameters() {
                Self::collect_type_paths(parameter, references);
            }
            if let Some(return_type) = arguments.return_type() {
                Self::collect_type_paths(return_type, references);
            }
        }
    }

    fn collect_generic_argument_paths(
        argument: &GenericArgumentSyntax,
        references: &mut Vec<RawReference>,
    ) {
        match argument {
            GenericArgumentSyntax::Type(ty) => Self::collect_type_paths(ty, references),
            GenericArgumentSyntax::Associated { head, relation, .. } => {
                for arg in head.arguments().unwrap_or_default() {
                    Self::collect_generic_argument_paths(arg, references);
                }
                match relation {
                    AssociatedRelationSyntax::TypeEq(ty) => {
                        Self::collect_type_paths(ty, references)
                    }
                    AssociatedRelationSyntax::Bounds(bounds) => {
                        for bound in bounds {
                            Self::collect_trait_bound_paths(bound, references);
                        }
                    }
                    AssociatedRelationSyntax::ConstEq(_) => {}
                }
            }
            GenericArgumentSyntax::Lifetime(_) | GenericArgumentSyntax::Const(_) => {}
        }
    }

    fn collect_path_paths(path: &PathSyntax, references: &mut Vec<RawReference>) {
        Self::collect_path_paths_in_namespace(
            path,
            ReferenceKind::Path,
            PathNamespace::Value,
            references,
        );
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
        Self::collect_path_paths_in_namespace(path, kind, namespace, references);
    }

    pub(super) fn collect_path_paths_in_namespace(
        path: &PathSyntax,
        kind: ReferenceKind,
        namespace: PathNamespace,
        references: &mut Vec<RawReference>,
    ) {
        if let Some(self_type) = path.qualified_self() {
            Self::collect_type_paths(self_type, references);
        }
        if let Some(trait_path) = path.qualified_trait() {
            Self::collect_path_paths_in_namespace(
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
            segments: Self::path_segments(path),
            condition: None,
            supported: true,
            declaration_dependency_owner: None,
            bounds,
            alias: None,
            glob: false,
        });
        for segment in path.segments() {
            for argument in segment.arguments() {
                Self::collect_generic_argument_paths(argument, references);
            }
        }
    }

    pub(super) fn collect_macro_path_paths(path: &PathSyntax, references: &mut Vec<RawReference>) {
        if let Some(self_type) = path.qualified_self() {
            Self::collect_type_paths(self_type, references);
        }
        if let Some(trait_path) = path.qualified_trait() {
            Self::collect_path_paths_in_namespace(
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
            segments: Self::path_segments(path),
            condition: None,
            supported: true,
            declaration_dependency_owner: None,
            bounds,
            alias: None,
            glob: false,
        });
        for segment in path.segments() {
            for argument in segment.arguments() {
                Self::collect_generic_argument_paths(argument, references);
            }
        }
    }

    pub(super) fn path_segments(path: &PathSyntax) -> Vec<String> {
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
}

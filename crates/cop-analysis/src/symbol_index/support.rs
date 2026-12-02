use cop_cfg::CfgCondition;
use cop_syntax::{ItemSyntaxKind, PathSyntax, TypeSyntax, TypeSyntaxKind, VisibilityKind};

use super::{PathNamespace, SymbolKind, SymbolVisibility};

pub(crate) struct SymbolIndexSupport;

impl SymbolIndexSupport {
    pub(super) fn combine_conditions(left: Option<&str>, right: Option<&str>) -> Option<String> {
        match (left, right) {
            (Some(left), Some(right)) => {
                match (CfgCondition::parse(left), CfgCondition::parse(right)) {
                    (Ok(left), Ok(right)) => Some(CfgCondition::all([left, right]).normalized()),
                    _ => Some(left.to_owned()),
                }
            }
            (Some(condition), None) | (None, Some(condition)) => Some(condition.to_owned()),
            (None, None) => None,
        }
    }

    pub(super) fn identifier_name(name: &str) -> &str {
        name.strip_prefix("r#").unwrap_or(name)
    }

    pub(super) fn symbol_matches_namespace(
        kind: SymbolKind,
        path_namespace: PathNamespace,
    ) -> bool {
        match path_namespace {
            PathNamespace::Any | PathNamespace::Import => true,
            PathNamespace::Type => matches!(
                kind,
                SymbolKind::Module
                    | SymbolKind::Struct
                    | SymbolKind::Enum
                    | SymbolKind::Union
                    | SymbolKind::TypeAlias
                    | SymbolKind::Trait
                    | SymbolKind::UseAlias
                    | SymbolKind::ExternalCrate
            ),
            PathNamespace::Value => matches!(
                kind,
                SymbolKind::Module
                    | SymbolKind::Struct
                    | SymbolKind::Enum
                    | SymbolKind::Constant
                    | SymbolKind::Static
                    | SymbolKind::Function
                    | SymbolKind::AssociatedItem
                    | SymbolKind::UseAlias
                    | SymbolKind::ExternalCrate
            ),
            PathNamespace::Macro => matches!(
                kind,
                SymbolKind::Module | SymbolKind::UseAlias | SymbolKind::ExternalCrate
            ),
        }
    }

    pub(super) fn is_primitive_type(name: &str) -> bool {
        matches!(
            name,
            "bool"
                | "char"
                | "str"
                | "i8"
                | "i16"
                | "i32"
                | "i64"
                | "i128"
                | "isize"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "u128"
                | "usize"
                | "f32"
                | "f64"
        )
    }

    pub(crate) fn conditions_may_coexist(left: Option<&str>, right: Option<&str>) -> bool {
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

    pub(crate) fn conditions_may_coexist_all<'a>(
        conditions: impl IntoIterator<Item = Option<&'a str>>,
    ) -> bool {
        let mut parsed = Vec::new();
        for condition in conditions.into_iter().flatten() {
            let Ok(condition) = CfgCondition::parse(condition) else {
                return true;
            };
            parsed.push(condition);
        }
        !matches!(CfgCondition::all(parsed), CfgCondition::Constant(false))
    }

    pub(crate) fn visibility(kind: &VisibilityKind) -> SymbolVisibility {
        match kind {
            VisibilityKind::Private => SymbolVisibility::Private,
            VisibilityKind::Public => SymbolVisibility::Public,
            VisibilityKind::Restricted(scope) | VisibilityKind::RestrictedIn(scope) => {
                SymbolVisibility::Restricted(scope.clone())
            }
            VisibilityKind::RestrictedSuper => SymbolVisibility::Restricted("(super)".to_owned()),
            VisibilityKind::RestrictedSelf => SymbolVisibility::Restricted("(self)".to_owned()),
        }
    }

    pub(crate) fn associated_namespace(
        kind: &ItemSyntaxKind,
        module_namespace: &[String],
        name: &str,
    ) -> Option<Vec<String>> {
        if !matches!(
            kind,
            ItemSyntaxKind::Struct(_)
                | ItemSyntaxKind::Enum(_)
                | ItemSyntaxKind::Union(_)
                | ItemSyntaxKind::Trait(_)
        ) {
            return None;
        }
        let mut namespace = module_namespace.to_vec();
        namespace.push(name.to_owned());
        Some(namespace)
    }

    pub(crate) fn associated_item_name(kind: &ItemSyntaxKind) -> Option<String> {
        match kind {
            ItemSyntaxKind::Function {
                name: Some(name), ..
            }
            | ItemSyntaxKind::TypeAlias(Some(name))
            | ItemSyntaxKind::Constant(Some(name))
            | ItemSyntaxKind::Static(Some(name)) => Some(name.clone()),
            _ => None,
        }
    }

    pub(crate) fn type_path(ty: &TypeSyntax) -> Option<Vec<String>> {
        match ty.kind() {
            TypeSyntaxKind::Path(path) if path.qualified_self().is_none() => {
                Some(Self::path_segments(path))
            }
            TypeSyntaxKind::Reference { target, .. }
            | TypeSyntaxKind::Pointer { target, .. }
            | TypeSyntaxKind::Parenthesized(target) => Self::type_path(target),
            _ => None,
        }
    }

    pub(crate) fn path_segments(path: &PathSyntax) -> Vec<String> {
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

    pub(crate) fn named_item(kind: &ItemSyntaxKind) -> Option<(String, SymbolKind)> {
        match kind {
            ItemSyntaxKind::Struct(name) => Some((name.as_ref()?.to_owned(), SymbolKind::Struct)),
            ItemSyntaxKind::Enum(name) => Some((name.as_ref()?.to_owned(), SymbolKind::Enum)),
            ItemSyntaxKind::Union(name) => Some((name.as_ref()?.to_owned(), SymbolKind::Union)),
            ItemSyntaxKind::TypeAlias(name) => {
                Some((name.as_ref()?.to_owned(), SymbolKind::TypeAlias))
            }
            ItemSyntaxKind::Trait(name) => Some((name.as_ref()?.to_owned(), SymbolKind::Trait)),
            ItemSyntaxKind::Constant(name) => {
                Some((name.as_ref()?.to_owned(), SymbolKind::Constant))
            }
            ItemSyntaxKind::Static(name) => Some((name.as_ref()?.to_owned(), SymbolKind::Static)),
            ItemSyntaxKind::Function { name, .. } => {
                Some((name.as_ref()?.to_owned(), SymbolKind::Function))
            }
            _ => None,
        }
    }
}

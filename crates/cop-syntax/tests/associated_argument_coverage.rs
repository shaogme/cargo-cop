use cop_syntax::{
    AssociatedRelationSyntax, CoverageStatus, ExpressionSyntaxKind, GenericArgumentSyntax,
    ParseIssueCode, ParseOptions, ParseOutput, PathSegmentSyntax, PathSyntax, RustParser,
    SourceFile, TraitBoundKind, TraitBoundSyntax, TypeSyntax, TypeSyntaxKind,
};

fn parse(source: &str) -> ParseOutput {
    RustParser::parse(
        SourceFile::new("src/lib.rs", source),
        ParseOptions::new("2024"),
    )
    .expect("catalog messages render")
}

fn complete(source: &str) -> ParseOutput {
    let parsed = parse(source);
    assert!(
        parsed.issues().is_empty(),
        "{source}: {:?}",
        parsed.issues()
    );
    assert_eq!(parsed.coverage(), CoverageStatus::Complete, "{source}");
    parsed
}

fn bound_path(bound: &TraitBoundSyntax) -> &PathSyntax {
    let TraitBoundKind::Trait(path) = bound.kind() else {
        panic!("expected a trait: {bound:?}");
    };
    path
}

fn type_path(ty: &TypeSyntax) -> &PathSyntax {
    let TypeSyntaxKind::Path(path) = ty.kind() else {
        panic!("expected a type path: {ty:?}");
    };
    path
}

fn trait_segment<'a>(parsed: &'a ParseOutput, name: &str) -> &'a PathSegmentSyntax {
    parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.type_syntax())
        .find_map(|ty| {
            let TypeSyntaxKind::TraitBounds(bounds) = ty.kind() else {
                return None;
            };
            bounds.iter().find_map(|bound| {
                let TraitBoundKind::Trait(path) = bound.kind() else {
                    return None;
                };
                path.segments()
                    .last()
                    .filter(|segment| segment.name() == name)
            })
        })
        .unwrap_or_else(|| panic!("expected bound {name}: {:?}", parsed.issues()))
}

#[test]
fn distinguishes_an_associated_bound_from_a_type_equality() {
    let source = "pub trait T: Iterator<Item: Copy> {}";
    let parsed = complete(source);
    let iterator = trait_segment(&parsed, "Iterator");
    let [GenericArgumentSyntax::Associated {
        head,
        operator,
        relation: AssociatedRelationSyntax::Bounds(bounds),
        bounds: span,
    }] = iterator.arguments()
    else {
        panic!("expected one associated constraint: {iterator:?}");
    };
    assert_eq!(head.name(), "Item");
    assert_eq!(&source[head.name_bounds()], "Item");
    assert!(head.arguments().is_none());
    assert_eq!(&source[operator.clone()], ":");
    assert_eq!(&source[span.clone()], "Item: Copy");
    assert_eq!(bounds.len(), 1);
    assert_eq!(&source[bound_path(&bounds[0]).bounds()], "Copy");
}

#[test]
fn retains_the_three_recover_build_arguments_and_their_paths() {
    let source = r#"pub trait RecoverBuild { type Partial; type Remaining; type Failed; }
pub trait TryFromIterIn: Sized {
    type Item;
    type Error<I: Iterator<Item = Self::Item>>: RecoverBuild<Partial = Self, Remaining = I, Failed: Into<Option<Self::Item>>>;
}"#;
    let parsed = complete(source);
    let segment = trait_segment(&parsed, "RecoverBuild");
    let arguments = segment.arguments();
    assert_eq!(arguments.len(), 3);
    for (arg, (label, value)) in arguments[..2]
        .iter()
        .zip([("Partial", "Self"), ("Remaining", "I")])
    {
        let GenericArgumentSyntax::Associated {
            head,
            relation: AssociatedRelationSyntax::TypeEq(ty),
            operator,
            bounds,
        } = arg
        else {
            panic!("{arg:?}");
        };
        assert_eq!(head.name(), label);
        assert_eq!(&source[operator.clone()], "=");
        assert_eq!(&source[ty.bounds()], value);
        assert_eq!(&source[bounds.clone()], format!("{label} = {value}"));
    }
    let GenericArgumentSyntax::Associated {
        head,
        relation: AssociatedRelationSyntax::Bounds(bounds),
        operator,
        bounds: span,
    } = &arguments[2]
    else {
        panic!("{arguments:?}");
    };
    assert_eq!(head.name(), "Failed");
    assert_eq!(&source[operator.clone()], ":");
    assert_eq!(&source[span.clone()], "Failed: Into<Option<Self::Item>>");
    assert_eq!(bounds.len(), 1);
    let into = bound_path(&bounds[0]);
    assert_eq!(&source[into.bounds()], "Into<Option<Self::Item>>");
    let [GenericArgumentSyntax::Type(option)] = into.segments()[0].arguments() else {
        panic!("{into:?}");
    };
    assert_eq!(&source[option.bounds()], "Option<Self::Item>");
    let [GenericArgumentSyntax::Type(item)] = type_path(option).segments()[0].arguments() else {
        panic!("{option:?}");
    };
    assert_eq!(&source[item.bounds()], "Self::Item");
    assert_eq!(type_path(item).segments()[1].name(), "Item");
}

#[test]
fn accepts_nested_equality_with_the_same_closing_angles() {
    let source = r#"pub trait RecoverBuild { type Partial; type Remaining; type Failed; }
pub trait TryFromIterIn: Sized {
    type Item;
    type Error<I: Iterator<Item = Self::Item>>: RecoverBuild<Partial = Self, Remaining = I, Failed = Option<Option<Self::Item>>>;
}"#;
    let parsed = complete(source);
    assert!(matches!(
        trait_segment(&parsed, "RecoverBuild").arguments()[2],
        GenericArgumentSyntax::Associated {
            relation: AssociatedRelationSyntax::TypeEq(_),
            ..
        }
    ));
}

#[test]
fn accepts_constraints_in_all_type_contexts_and_at_argument_boundaries() {
    for source in [
        "pub trait T: Iterator<Item: Copy,> {}",
        "pub trait T: Iterator<Item: Send + Sync> {}",
        "pub trait T: Iterator<Item: 'static> {}",
        "pub trait T: Iterator<Item: ::core::fmt::Debug> {}",
        "pub trait T: Iterator<Item: Iterator<Item: Copy>> {}",
        "pub fn f<I>() where I: Iterator<Item: Copy> {}",
        "pub fn f<I: Iterator<Item: Copy>>() {}",
        "pub fn f(_: impl Iterator<Item: Copy>) {}",
        "pub trait T: Iterator<Item: Send +> {}",
        "pub trait T: Iterator<Item: Copy +,> {}",
        "pub trait T: (Copy) {}",
        "pub trait T: Family<Out<'static>: Copy> {}",
        "pub trait T: Family<Out<'static> = u8> {}",
        "pub trait T: Family<Out<'static>=u8> {}",
        "pub fn f<T: Family<Out<Option<u8>>=u8>, U>() {}",
        "pub fn f<T>() where T: Family<Out<Option<u8>>=u8> {}",
        "pub trait T: Family<Out<A, B>: Copy, Next = u8> {}",
    ] {
        complete(source);
    }
}

#[test]
fn preserves_binders_parentheses_and_empty_constraints() {
    let source = "trait T: Family<Empty:, Out: (Copy) + for<'a> Fn(&'a u8) -> u8 + 'static> {}";
    let parsed = complete(source);
    let args = trait_segment(&parsed, "Family").arguments();
    let [GenericArgumentSyntax::Associated {
        relation: AssociatedRelationSyntax::Bounds(empty),
        bounds: span,
        ..
    }, GenericArgumentSyntax::Associated {
        relation: AssociatedRelationSyntax::Bounds(bounds),
        ..
    }] = args
    else {
        panic!("{args:?}");
    };
    assert!(empty.is_empty());
    assert_eq!(&source[span.clone()], "Empty:");
    assert_eq!(bounds.len(), 3);
    assert_eq!(&source[bounds[0].bounds()], "(Copy)");
    assert_eq!(&source[bound_path(&bounds[0]).bounds()], "Copy");
    assert_eq!(bounds[1].lifetimes(), ["'a"]);
    let call = bounds[1].function_arguments().expect("Fn arguments");
    assert_eq!(&source[call.parameters()[0].bounds()], "&'a u8");
    assert_eq!(
        &source[call.return_type().expect("Fn result").bounds()],
        "u8"
    );
    assert!(matches!(bounds[2].kind(), TraitBoundKind::Lifetime(name) if name == "'static"));
}

#[test]
fn separates_glued_equals_and_tracks_utf8_gat_spans() {
    let source = "trait T: Family<输出<Option<u8>>=u8, Next<>: Copy, N = { 2 >> 1 }, K = -1> {}";
    let parsed = complete(source);
    let args = trait_segment(&parsed, "Family").arguments();
    let [GenericArgumentSyntax::Associated {
        head,
        operator,
        relation: AssociatedRelationSyntax::TypeEq(value),
        bounds,
    }, GenericArgumentSyntax::Associated { head: next, .. }, GenericArgumentSyntax::Associated {
        relation: AssociatedRelationSyntax::ConstEq(braced),
        ..
    }, GenericArgumentSyntax::Associated {
        relation: AssociatedRelationSyntax::ConstEq(negative),
        ..
    }] = args
    else {
        panic!("{args:?}");
    };
    assert_eq!(head.name(), "输出");
    assert_eq!(&source[head.name_bounds()], "输出");
    assert_eq!(&source[head.bounds()], "输出<Option<u8>>");
    assert_eq!(&source[operator.clone()], "=");
    assert_eq!(&source[bounds.clone()], "输出<Option<u8>>=u8");
    assert_eq!(&source[value.bounds()], "u8");
    let Some([GenericArgumentSyntax::Type(nested)]) = head.arguments() else {
        panic!("{head:?}");
    };
    assert_eq!(&source[nested.bounds()], "Option<u8>");
    assert_eq!(next.arguments(), Some([].as_slice()));
    assert_eq!(&source[braced.clone()], "{ 2 >> 1 }");
    assert_eq!(&source[negative.clone()], "-1");
}

#[test]
fn keeps_qualified_and_positional_arguments_out_of_associated_heads() {
    let parsed = complete(
        "trait T: Family<'a, Outer<T>::Assoc, Self::Item, <T as X>::Y, 3, Out<Item = A>: Copy> {}",
    );
    let segment = trait_segment(&parsed, "Family");
    assert_eq!(segment.positional_arguments().count(), 5);
    assert!(matches!(segment.arguments(), [
        GenericArgumentSyntax::Lifetime(_), GenericArgumentSyntax::Type(_), GenericArgumentSyntax::Type(_),
        GenericArgumentSyntax::Type(qualified), GenericArgumentSyntax::Const(_), GenericArgumentSyntax::Associated { .. }
    ] if type_path(qualified).qualified_self().is_some()));
}

#[test]
fn emits_each_opaque_macro_once_on_both_sides_of_a_relation() {
    for (args, names) in [
        ("Item: Into<ty!()>", vec!["ty"]),
        (
            "Out<head!()>: Fn(arg!()) -> ret!(), Other = eq!()",
            vec!["head", "arg", "ret", "eq"],
        ),
    ] {
        let source = format!("trait T: Family<{args}> {{}}");
        let parsed = parse(&source);
        let found = parsed
            .syntax_nodes()
            .iter()
            .filter_map(|node| node.macro_invocation())
            .map(|invocation| invocation.path().segments()[0].name())
            .collect::<Vec<_>>();
        assert_eq!(found, names, "{args}: {:?}", parsed.issues());
        assert_eq!(parsed.issues().len(), names.len());
        assert!(parsed
            .issues()
            .iter()
            .all(|issue| issue.code() == ParseIssueCode::OpaqueMacroInput));
    }
}

#[test]
fn reports_the_first_illegal_token_and_retains_the_next_member() {
    for (args, marker) in [
        ("Item: Copy = u8", "="),
        ("Item = ", ">"),
        ("Item: Copy + + Send", "+ Send"),
        ("Item: (Copy, Send)", ","),
        ("Item = u8: Copy", ": Copy"),
        ("Item == u8", "=="),
        ("Item => u8", "=>"),
        ("Self::Item: Copy", ": Copy"),
    ] {
        let source = format!("trait T {{ type X: Family<{args}>; type Next: Kept; }}");
        let parsed = parse(&source);
        assert_eq!(parsed.coverage(), CoverageStatus::Partial, "{source}");
        let [issue] = parsed.issues() else {
            panic!("{args}: {:?}", parsed.issues());
        };
        let offset = source.find(marker).expect("marker");
        assert_eq!(issue.code(), ParseIssueCode::UnexpectedToken, "{args}");
        assert_eq!(issue.start(), offset, "{source}");
        assert_eq!(
            issue.end(),
            offset + if matches!(marker, "==" | "=>") { 2 } else { 1 }
        );
        trait_segment(&parsed, "Kept");
    }
    for source in [
        "trait T { type X: Family<Item: Copy; type Next: Kept; }",
        "trait T: Family<Item: Copy",
    ] {
        let parsed = parse(source);
        assert!(!parsed.issues().is_empty(), "{source}");
        if source.contains("Kept") {
            trait_segment(&parsed, "Kept");
        }
    }
}

#[test]
fn preserves_sibling_arguments_after_a_malformed_association() {
    let source = "trait T: Family<First = A, Bad<T>: Bound<A, B> = C, Last: Send> {}";
    let parsed = parse(source);
    assert_eq!(parsed.issues().len(), 1);
    assert_eq!(
        parsed.issues()[0].start(),
        source.find("= C").expect("extra equality")
    );
    let args = trait_segment(&parsed, "Family").arguments();
    assert!(
        matches!(args, [GenericArgumentSyntax::Associated { head: first, .. }, GenericArgumentSyntax::Associated { head: last, .. }] if first.name() == "First" && last.name() == "Last")
    );
}

#[test]
fn leaves_expression_operators_intact() {
    let parsed = complete("fn f(mut x: u32) { let _ = x >= 1; let _ = x >> 1; x >>= 1; }");
    for expected in [">=", ">>", ">>="] {
        assert!(parsed.syntax_nodes().iter().filter_map(|node| node.expression_syntax()).any(|expr| matches!(expr.kind(), ExpressionSyntaxKind::Binary { operator, .. } | ExpressionSyntaxKind::Assignment { operator, .. } if operator == expected)), "{expected}");
    }
}

#[test]
fn each_declaration_emits_the_constraint_macro_exactly_once() {
    for source in [
        "pub trait A: Family<Item: Into<ty!()>> {}",
        "pub fn f<V: Family<Item: Into<ty!()>>>() {}",
        "pub fn g<V>() where V: Family<Item: Into<ty!()>> {}",
        "pub trait B { type Item: Family<Item: Into<ty!()>>; }",
    ] {
        let parsed = parse(source);
        let count = parsed
            .syntax_nodes()
            .iter()
            .filter_map(|n| n.macro_invocation())
            .count();
        assert_eq!(count, 1, "{source}: {:?}", parsed.issues());
        assert_eq!(parsed.issues().len(), 1, "{source}: {:?}", parsed.issues());
        assert_eq!(parsed.issues()[0].code(), ParseIssueCode::OpaqueMacroInput);
    }
}

#[test]
fn preserves_an_operator_after_a_turbofish_and_a_declaration_after_a_generic() {
    for (source, expected) in [
        ("fn f() -> bool { None::<u8>>=None }", ">="),
        ("fn f() -> bool { None::<u8>>None }", ">"),
    ] {
        let parsed = complete(source);
        assert!(parsed.syntax_nodes().iter().filter_map(|node| node.expression_syntax()).any(|expr| {
            matches!(expr.kind(), ExpressionSyntaxKind::Binary { operator, .. } if operator == expected)
        }), "{source}");
    }
    let source = "pub type Alias<T>=Option<T>; const X: Option<Option<u8>>=None;";
    let parsed = complete(source);
    let types = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.type_syntax())
        .map(|ty| &source[ty.bounds()])
        .collect::<Vec<_>>();
    assert_eq!(types, ["Option<T>", "Option<Option<u8>>"]);
}

use cop_syntax::{
    AttributeMetaArgument, AttributeMetaValueKind, CoverageStatus, ExpressionSyntax,
    ExpressionSyntaxKind, ForeignItemSyntaxKind, GenericArgumentSyntax, ItemSyntaxKind,
    LiteralKind, MacroInputStatus, ParseIssueCode, ParseIssueKind, ParseOptions, ParseOutput,
    PatternSyntaxKind, RustParser, SourceFile, SyntaxNodeKind, TypeSyntaxKind, UnaryOperator,
    VisibilityKind,
};

struct UnaryExpressionInfo<'a> {
    text: &'a str,
    operator: &'a UnaryOperator,
    operand: &'a ExpressionSyntax,
}

fn parse(source: &str, edition: &str) -> ParseOutput {
    RustParser::parse(
        SourceFile::new("src/parser_regressions.rs", source),
        ParseOptions::new(edition),
    )
    .expect("catalog messages render")
}

#[test]
fn classifies_super_and_self_visibility_from_tokens() {
    let source = "pub( super ) use a::A;\npub( /* comment */ super ) use b::B;\npub( self ) use c::C;\npub( /* comment */ self ) use d::D;\npub(in super) use e::E;\n";
    let parsed = parse(source, "2021");
    let kinds = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.item_syntax())
        .filter(|item| matches!(item.kind(), ItemSyntaxKind::Use))
        .map(|item| item.visibility().kind())
        .collect::<Vec<_>>();

    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert_eq!(
        kinds,
        vec![
            &VisibilityKind::RestrictedSuper,
            &VisibilityKind::RestrictedSuper,
            &VisibilityKind::RestrictedSelf,
            &VisibilityKind::RestrictedSelf,
            &VisibilityKind::RestrictedIn("(in super)".to_owned()),
        ]
    );
}

#[test]
fn parses_unsafe_extern_block_inside_function_body() {
    let source = r#"
fn environ() {
    unsafe extern "C" {
        static mut environ: *const *const u8;
    }
}
"#;
    let parsed = parse(source, "2024");

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.kind() == SyntaxNodeKind::LocalItem
            && matches!(
                node.item_syntax().map(|item| item.kind()),
                Some(ItemSyntaxKind::ExternBlock {
                    unsafe_: true,
                    abi: Some(abi),
                }) if abi == "C"
            )
    }));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        matches!(
            node.foreign_item_syntax().map(|item| item.kind()),
            Some(ForeignItemSyntaxKind::Static { mutable: true, .. })
        )
    }));
}

#[test]
fn classifies_safe_local_extern_blocks_and_keeps_edition_validation() {
    let source = "fn inspect() { extern { static VALUE: u8; } }";
    let parsed_2021 = parse(source, "2021");
    let parsed_2024 = parse(source, "2024");
    let extern_start = source.find("extern").expect("extern 块位置");

    assert_eq!(parsed_2021.coverage(), CoverageStatus::Complete);
    assert!(
        parsed_2021.issues().is_empty(),
        "{:?}",
        parsed_2021.issues()
    );
    assert!(parsed_2021.syntax_nodes().iter().any(|node| {
        node.kind() == SyntaxNodeKind::LocalItem
            && matches!(
                node.item_syntax().map(|item| item.kind()),
                Some(ItemSyntaxKind::ExternBlock {
                    unsafe_: false,
                    abi: None,
                })
            )
    }));

    assert!(parsed_2024.syntax_nodes().iter().any(|node| {
        node.kind() == SyntaxNodeKind::LocalItem
            && matches!(
                node.item_syntax().map(|item| item.kind()),
                Some(ItemSyntaxKind::ExternBlock {
                    unsafe_: false,
                    abi: None,
                })
            )
    }));
    assert!(unexpected_issues(&parsed_2024)
        .iter()
        .any(|(start, _)| *start == extern_start));
}

#[test]
fn classifies_local_extern_functions_as_functions() {
    let source = r#"
fn inspect() {
    extern "C" fn safe_foreign() {}
    unsafe extern "C" fn unsafe_foreign() {}
}
"#;
    let parsed = parse(source, "2024");
    let function_names = parsed
        .syntax_nodes()
        .iter()
        .filter(|node| node.kind() == SyntaxNodeKind::LocalItem)
        .filter_map(|node| node.item_syntax())
        .filter_map(|item| match item.kind() {
            ItemSyntaxKind::Function {
                name: Some(name),
                has_extern_modifier: true,
            } => Some(name.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();

    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert_eq!(function_names, vec!["safe_foreign", "unsafe_foreign"]);
    assert!(!parsed.syntax_nodes().iter().any(|node| {
        node.kind() == SyntaxNodeKind::LocalItem
            && matches!(
                node.item_syntax().map(|item| item.kind()),
                Some(ItemSyntaxKind::ExternBlock { .. })
            )
    }));
}

#[test]
fn parses_method_calls_after_tuple_field_access() {
    let source = "fn f() { tuple.0.extend_from_slice(bytes); }";
    let parsed = parse(source, "2021");

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
}

#[test]
fn parses_chained_tuple_field_accesses() {
    let source = "struct Inner(u8, u8); struct Outer(Inner); impl Outer { fn first(&self) -> u8 { self.0.0 } fn second(&self) -> u8 { self.0.1 } } fn main() {}";
    let parsed = parse(source, "2021");

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());

    for (expression_text, expected_index) in [("self.0.0", 0), ("self.0.1", 1)] {
        let expression = parsed
            .syntax_nodes()
            .iter()
            .filter_map(|node| node.expression_syntax())
            .find(|expression| source.get(expression.bounds()) == Some(expression_text))
            .expect("链式 tuple 字段访问表达式");

        assert!(matches!(
            expression.kind(),
            ExpressionSyntaxKind::TupleField { base, index }
                if *index == expected_index
                    && matches!(base.kind(), ExpressionSyntaxKind::TupleField { base, index: 0 }
                        if matches!(base.kind(), ExpressionSyntaxKind::Path(path)
                            if path.segments().first().is_some_and(|segment| segment.name() == "self")))
        ));
    }
}

#[test]
fn parses_three_level_tuple_field_access_with_trivia() {
    let expression_text = "tuple. /* first index */ 0. // second index\n 1.2";
    let source = format!("fn f() {{ {expression_text}; }}");
    let parsed = parse(&source, "2021");

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());

    let expression = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .find(|expression| source.get(expression.bounds()) == Some(expression_text))
        .expect("带 trivia 的三层 tuple 字段访问表达式");

    assert!(matches!(
        expression.kind(),
        ExpressionSyntaxKind::TupleField { base, index: 2 }
            if matches!(base.kind(), ExpressionSyntaxKind::TupleField { base, index: 1 }
                if matches!(base.kind(), ExpressionSyntaxKind::TupleField { base, index: 0 }
                    if matches!(base.kind(), ExpressionSyntaxKind::Path(path)
                        if path.segments().first().is_some_and(|segment| segment.name() == "tuple"))))
    ));
}

#[test]
fn parses_tuple_field_methods_starting_with_float_suffix_letters() {
    let source =
        "fn f() { tuple.0.extend(); tuple.0.example(); tuple.0.f64(); tuple.0.Example(); }";
    let parsed = parse(source, "2021");
    let methods = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .filter_map(|expression| match expression.kind() {
            ExpressionSyntaxKind::MethodCall { method, .. } => Some(method.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert_eq!(methods, vec!["extend", "example", "f64", "Example"]);
}

#[test]
fn parses_borrow_of_identifier_raw_in_generated_test_body() {
    let source = r#"
#[test]
fn generated_byte_strings_round_trip() {
    let rounds = if cfg!(miri) { 50 } else { 20_000 };
    let mut rng = XorShift {
        state: 0x9e37_79b9_7f4a_7c15,
    };
    for round in 0..rounds {
        let raw = rng.bytes();
        for codec in [PercentCodec::path(), PercentCodec::name()] {
            let encoded = codec.encode(&raw);
            assert_eq!(
                PercentCodec::decode(&encoded),
                Decoded {
                    bytes: raw.clone(),
                    malformed: 0
                },
                "round {round}"
            );
        }
    }
}
"#;
    let parsed = parse(source, "2021");
    let raw_end = source.find("&raw").expect("&raw 借用位置") + "&raw".len();

    assert!(
        !parsed.issues().iter().any(|issue| {
            issue.code() == ParseIssueCode::UnexpectedEof
                && issue.start() == raw_end
                && issue.end() == raw_end
        }),
        "{:?}",
        parsed.issues()
    );
    let argument = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .find_map(|expression| match expression.kind() {
            ExpressionSyntaxKind::MethodCall {
                method, arguments, ..
            } if method == "encode" => arguments.first(),
            _ => None,
        })
        .expect("encode 参数");

    assert!(matches!(
        argument.kind(),
        ExpressionSyntaxKind::Unary {
            operator: UnaryOperator::SharedBorrow,
            operand,
        } if matches!(operand.kind(), ExpressionSyntaxKind::Path(path)
            if path.segments().first().is_some_and(|segment| segment.name() == "raw"))
    ));
}

#[test]
fn distinguishes_raw_borrows_from_mutable_borrows_and_field_borrows() {
    let source = "fn inspect(ptr: *const u8) { let raw_const = &raw const ptr; let raw_mut = &raw mut ptr; let mutable = &mut raw; let field = &raw.field; }";
    let parsed = parse(source, "2021");
    let unary_expressions = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .filter_map(|expression| {
            let ExpressionSyntaxKind::Unary { operator, operand } = expression.kind() else {
                return None;
            };
            source
                .get(expression.bounds())
                .map(|text| UnaryExpressionInfo {
                    text,
                    operator,
                    operand: operand.as_ref(),
                })
        })
        .collect::<Vec<_>>();

    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert!(unary_expressions.iter().any(|unary| {
        unary.text == "&raw const ptr"
            && *unary.operator == UnaryOperator::RawConstBorrow
            && matches!(unary.operand.kind(), ExpressionSyntaxKind::Path(path)
                if path.segments().first().is_some_and(|segment| segment.name() == "ptr"))
    }));
    assert!(unary_expressions.iter().any(|unary| {
        unary.text == "&raw mut ptr"
            && *unary.operator == UnaryOperator::RawMutableBorrow
            && matches!(unary.operand.kind(), ExpressionSyntaxKind::Path(path)
                if path.segments().first().is_some_and(|segment| segment.name() == "ptr"))
    }));
    assert!(unary_expressions.iter().any(|unary| {
        unary.text == "&mut raw"
            && *unary.operator == UnaryOperator::MutableBorrow
            && matches!(unary.operand.kind(), ExpressionSyntaxKind::Path(path)
                if path.segments().first().is_some_and(|segment| segment.name() == "raw"))
    }));
    assert!(unary_expressions.iter().any(|unary| {
        unary.text == "&raw.field"
            && *unary.operator == UnaryOperator::SharedBorrow
            && matches!(unary.operand.kind(), ExpressionSyntaxKind::Field { field, .. } if field == "field")
    }));
}

fn unexpected_issues(parsed: &ParseOutput) -> Vec<(usize, usize)> {
    parsed
        .issues()
        .iter()
        .filter(|issue| issue.kind() == ParseIssueKind::UnexpectedToken)
        .map(|issue| (issue.start(), issue.end()))
        .collect()
}

#[test]
fn keeps_shift_discriminants_separate_from_enum_variants() {
    let parsed = parse("enum E { A = 1 << 0, B = 2 }", "2021");
    let variants = parsed
        .syntax_nodes()
        .iter()
        .filter(|node| node.kind() == SyntaxNodeKind::EnumVariant)
        .filter_map(|node| node.enum_variant_name())
        .collect::<Vec<_>>();

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert_eq!(variants, vec!["A", "B"]);
}

#[test]
fn parses_explicit_lifetime_receivers_and_preserves_parameter_ranges() {
    let source = "struct S; impl S { fn src<'src>(&'src mut self) {} fn env<'env>(&'env mut self) {} fn a<'a>(&'a mut self) {} fn storage<'storage>(&'storage self) {} fn child<'child>(&'child mut self) {} fn b<'b>(&'b mut self) {} fn index<'index>(&'index mut self) {} fn index_shared<'index>(&'index self) {} fn shared(&self) {} fn mutable(&mut self) {} fn value(mut self) {} fn plain(self) {} }";
    let parsed = parse(source, "2021");
    let parameters = parsed
        .syntax_nodes()
        .iter()
        .filter(|node| node.kind() == SyntaxNodeKind::Parameter)
        .collect::<Vec<_>>();

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert_eq!(parameters.len(), 12);
    assert!(parameters
        .iter()
        .all(|node| node.is_receiver_parameter() == Some(true)));
    assert!(parameters.iter().all(|node| {
        node.children()
            .iter()
            .filter_map(|id| parsed.node(*id))
            .find(|child| child.kind() == SyntaxNodeKind::Pattern)
            .and_then(|child| child.pattern_syntax())
            .is_some_and(|pattern| pattern.bounds() == (node.start()..node.end()))
    }));
    assert_eq!(
        parameters
            .iter()
            .filter_map(|node| {
                node.children()
                    .iter()
                    .filter_map(|id| parsed.node(*id))
                    .find(|child| child.kind() == SyntaxNodeKind::Pattern)
                    .and_then(|child| child.pattern_syntax())
            })
            .filter(|pattern| matches!(pattern.kind(), PatternSyntaxKind::Reference { .. }))
            .count(),
        10
    );
    assert!(parameters.iter().all(|node| {
        source
            .get(node.start()..node.end())
            .is_some_and(|text| text.contains("self"))
    }));
}

#[test]
fn parses_closure_parameters_with_nested_reference_patterns() {
    let source = "fn inspect(path: &[u8]) { let _ = path.iter().take_while(|&&byte| byte == b'/').count(); }";
    let parsed = parse(source, "2021");

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    let closure = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .find_map(|expression| match expression.kind() {
            ExpressionSyntaxKind::Closure { parameters, .. } => Some(parameters),
            _ => None,
        })
        .expect("闭包语法节点");
    let pattern = closure.first().expect("闭包参数").pattern();
    assert_eq!(source.get(pattern.bounds()), Some("&&byte"));

    let PatternSyntaxKind::Reference { pattern, .. } = pattern.kind() else {
        panic!("第一个 & 应解析为引用模式");
    };
    let PatternSyntaxKind::Reference { pattern, .. } = pattern.kind() else {
        panic!("第二个 & 应解析为嵌套引用模式");
    };
    assert!(matches!(
        pattern.kind(),
        PatternSyntaxKind::Binding { name, .. } if name == "byte"
    ));
}

#[test]
fn preserves_single_and_repeated_reference_patterns_and_logical_and() {
    let source = "fn inspect(left: bool, right: bool) { let _ = |&single| single; let _ = |&&&triple| triple; let _ = left && right; }";
    let parsed = parse(source, "2021");
    let patterns = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .filter_map(|expression| match expression.kind() {
            ExpressionSyntaxKind::Closure { parameters, .. } => Some(parameters),
            _ => None,
        })
        .flat_map(|parameters| parameters.iter().map(|parameter| parameter.pattern()))
        .collect::<Vec<_>>();

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert_eq!(patterns.len(), 2);
    assert_eq!(source.get(patterns[0].bounds()), Some("&single"));
    let PatternSyntaxKind::Reference {
        pattern: single_inner,
        ..
    } = patterns[0].kind()
    else {
        panic!("单层 & 应解析为引用模式");
    };
    assert!(matches!(
        single_inner.kind(),
        PatternSyntaxKind::Binding { name, .. } if name == "single"
    ));

    assert_eq!(source.get(patterns[1].bounds()), Some("&&&triple"));
    let mut triple_inner = patterns[1];
    for _ in 0..3 {
        let PatternSyntaxKind::Reference { pattern, .. } = triple_inner.kind() else {
            panic!("连续的 & 应分别解析为嵌套引用模式");
        };
        triple_inner = pattern;
    }
    assert!(matches!(
        triple_inner.kind(),
        PatternSyntaxKind::Binding { name, .. } if name == "triple"
    ));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.expression_syntax().is_some_and(|expression| {
            matches!(
                expression.kind(),
                ExpressionSyntaxKind::Binary { operator, .. } if operator == "&&"
            )
        })
    }));
}

#[test]
fn parses_2024_let_chains_and_keeps_the_2021_edition_diagnostic() {
    let source = "fn inspect(ready: bool, visit: Visit) { if ready && let Some(field) = visit.target.field { let _ = field; } }";
    let parsed_2024 = parse(source, "2024");
    let parsed_2021 = parse(source, "2021");
    let let_start = source.find("let Some(field)").expect("let 条件位置");
    let let_end = source[let_start..]
        .find(" {")
        .map(|offset| let_start + offset)
        .expect("条件结束位置");

    assert!(
        parsed_2024.issues().is_empty(),
        "{:?}",
        parsed_2024.issues()
    );
    assert!(parsed_2024.syntax_nodes().iter().any(|node| {
        node.expression_syntax()
            .is_some_and(|syntax| matches!(syntax.kind(), ExpressionSyntaxKind::Let { .. }))
    }));
    assert!(unexpected_issues(&parsed_2021)
        .iter()
        .any(|(start, end)| *start >= let_start && *end <= let_end));
}

#[test]
fn rejects_let_conditions_outside_and_chains_in_2024() {
    let source = "fn inspect(ready: bool, visit: Visit) { if ready || let Some(field) = visit.target.field {} }";
    let parsed = parse(source, "2024");
    let let_start = source.find("let Some(field)").expect("let 条件位置");

    assert!(unexpected_issues(&parsed)
        .iter()
        .any(|(start, _)| *start == let_start));
}

#[test]
fn parses_foreign_variadics_only_as_final_parameter_markers() {
    let source = "type Callback = unsafe extern \"C\" fn(i32, ...); extern \"C\" { fn printf(format: *const i8, ...); fn malformed(..., value: i32); fn after(value: i32); } fn ordinary(..., value: i32) {} fn kept() {}";
    let parsed = parse(source, "2021");
    let foreign_start = source.find("fn printf").expect("foreign 函数位置");
    let valid_ellipsis = source[foreign_start..]
        .find("...")
        .map(|offset| foreign_start + offset)
        .expect("variadic 标记");
    let malformed_ellipsis = source[valid_ellipsis + 3..]
        .find("...")
        .map(|offset| valid_ellipsis + 3 + offset)
        .expect("非末尾 variadic 标记");
    let ordinary_ellipsis = source[malformed_ellipsis + 3..]
        .find("...")
        .map(|offset| malformed_ellipsis + 3 + offset)
        .expect("普通函数中的非法标记");
    let foreign_functions = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.foreign_item_syntax())
        .filter(|item| matches!(item.kind(), ForeignItemSyntaxKind::Function { .. }))
        .count();
    let foreign_names = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.foreign_item_syntax())
        .filter_map(|item| match item.kind() {
            ForeignItemSyntaxKind::Function { name, .. } => name.as_deref(),
            ForeignItemSyntaxKind::Static { .. } => None,
        })
        .collect::<Vec<_>>();

    assert!(foreign_functions >= 3, "{:?}", parsed.syntax_nodes());
    assert!(foreign_names.contains(&"printf"));
    assert!(foreign_names.contains(&"malformed"));
    assert!(foreign_names.contains(&"after"));
    assert!(unexpected_issues(&parsed)
        .iter()
        .any(|(start, end)| { *start == malformed_ellipsis && *end == malformed_ellipsis + 3 }));
    assert!(unexpected_issues(&parsed)
        .iter()
        .any(|(start, end)| { *start == ordinary_ellipsis && *end == ordinary_ellipsis + 3 }));
    assert!(!unexpected_issues(&parsed)
        .iter()
        .any(|(start, _)| *start == valid_ellipsis));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        matches!(
            node.type_syntax().map(|syntax| syntax.kind()),
            Some(TypeSyntaxKind::FunctionPointer { variadic: true, .. })
        )
    }));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.item_syntax().is_some_and(|item| {
            matches!(item.kind(), ItemSyntaxKind::Function { name: Some(name), .. } if name == "kept")
        })
    }));
    assert!(!parsed.syntax_nodes().iter().any(|node| {
        node.kind() == SyntaxNodeKind::Parameter
            && source.get(node.start()..node.end()) == Some("...")
            && node
                .parent()
                .and_then(|id| parsed.node(id))
                .is_some_and(|parent| parent.kind() == SyntaxNodeKind::ForeignItem)
    }));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.kind() == SyntaxNodeKind::Parameter
            && source.get(node.start()..node.end()) == Some("...")
            && node
                .parent()
                .and_then(|id| parsed.node(id))
                .is_some_and(|parent| parent.kind() == SyntaxNodeKind::Item)
    }));
}

#[test]
fn parses_mutable_static_in_unsafe_foreign_block_with_nested_raw_pointers() {
    let source = "unsafe extern \"C\" { static mut environ: *const *const libc::c_char; }";
    let parsed = parse(source, "2021");

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert!(parsed.syntax_nodes().iter().any(|node| {
        matches!(
            node.foreign_item_syntax().map(|item| item.kind()),
            Some(ForeignItemSyntaxKind::Static {
                name: Some(name),
                mutable: true,
            }) if name == "environ"
        )
    }));
}

#[test]
fn reuses_let_type_annotation_ranges_for_ast_collection() {
    let source = "fn inspect(errors: Errors, meta: Meta) { let keys: Vec<_> = errors; let value: LitStr = meta.value()?.parse()?; }";
    let parsed = parse(source, "2021");
    let types = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.type_syntax())
        .collect::<Vec<_>>();

    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert!(types.iter().any(|syntax| {
        matches!(syntax.kind(), TypeSyntaxKind::Path(path) if path.segments().first().is_some_and(|segment| segment.name() == "Vec"))
            && parsed.source().slice(syntax.bounds().start, syntax.bounds().end) == Some("Vec<_>")
    }));
    assert!(types.iter().any(|syntax| {
        matches!(syntax.kind(), TypeSyntaxKind::Path(path) if path.segments().first().is_some_and(|segment| segment.name() == "LitStr"))
            && parsed.source().slice(syntax.bounds().start, syntax.bounds().end) == Some("LitStr")
    }));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        matches!(
            node.type_syntax().map(|syntax| syntax.kind()),
            Some(TypeSyntaxKind::Path(_))
        )
    }));
}

#[test]
fn retains_diagnostics_for_incomplete_let_annotations() {
    let source = "fn inspect() { let missing_type: = value; let missing_equals: u8 value; }";
    let parsed = parse(source, "2021");
    let missing_type = source.find(": =").expect("缺失类型") + 2;
    let missing_equals = source.rfind("value;").expect("缺少赋值符");

    assert!(!parsed.issues().is_empty());
    assert!(parsed
        .issues()
        .iter()
        .all(|issue| issue.kind() == ParseIssueKind::UnexpectedToken));
    assert!(parsed
        .issues()
        .iter()
        .any(|issue| issue.start() == missing_type && issue.end() == missing_type + 1));
    assert!(parsed
        .issues()
        .iter()
        .any(|issue| issue.start() == missing_equals));
}

#[test]
fn parses_nested_qualified_associated_types_without_spacing() {
    let source = r#"
trait Fs { type Dir; }
trait Platform { type Fs: Fs; }
struct TrashDirs<T>(T);
struct Error;

pub(crate) fn discover<P: Platform>(
    platform: &P,
    include_network: bool,
) -> Result<Vec<TrashDirs<<<P as Platform>::Fs as Fs>::Dir>>, Error> {}

pub(crate) fn project<P: Platform>() -> <<P as Platform>::Fs as Fs>::Dir {}
"#;
    let parsed = parse(source, "2021");
    let expected_type = "Result<Vec<TrashDirs<<<P as Platform>::Fs as Fs>::Dir>>, Error>";
    let direct_type = "<<P as Platform>::Fs as Fs>::Dir";

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "issues: {:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "issues: {:?}", parsed.issues());
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.type_syntax().is_some_and(|syntax| {
            parsed
                .source()
                .slice(syntax.bounds().start, syntax.bounds().end)
                == Some(expected_type)
        })
    }));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.type_syntax().is_some_and(|syntax| {
            parsed
                .source()
                .slice(syntax.bounds().start, syntax.bounds().end)
                == Some(direct_type)
        })
    }));
}

#[test]
fn parses_turbofish_arguments_on_qualified_associated_types() {
    let source = "fn f() { <AtomicStorage as Storage>::OptionPtr::<i32>::new(); }";
    let expected_path = "<AtomicStorage as Storage>::OptionPtr::<i32>::new";
    let parsed = parse(source, "2021");

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "issues: {:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "issues: {:?}", parsed.issues());

    let call = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .find(|expression| {
            matches!(
                expression.kind(),
                ExpressionSyntaxKind::Call { callee, .. }
                    if parsed.source().slice(callee.bounds().start, callee.bounds().end)
                        == Some(expected_path)
            )
        })
        .expect("限定 GAT 构造器调用");
    let ExpressionSyntaxKind::Call { callee, .. } = call.kind() else {
        unreachable!("匹配到的表达式应为调用")
    };
    let ExpressionSyntaxKind::Path(path) = callee.kind() else {
        panic!("构造器被解析为路径")
    };

    assert!(path.qualified_self().is_some());
    assert_eq!(
        path.segments()
            .iter()
            .map(|segment| segment.name())
            .collect::<Vec<_>>(),
        vec!["OptionPtr", "new"]
    );
    let arguments = path.segments()[0].arguments();
    assert_eq!(arguments.len(), 1);
    let GenericArgumentSyntax::Type(argument) = &arguments[0] else {
        panic!("GAT 参数应解析为类型")
    };
    assert_eq!(
        parsed
            .source()
            .slice(argument.bounds().start, argument.bounds().end),
        Some("i32")
    );
}

#[test]
fn preserves_qualified_path_turbofish_boundaries() {
    let source = "fn f() { <S as T>::Assoc::new(); <S as T>::Assoc::<i32>::new(); <S as T>::Assoc::<i32, u8>::new(); <S as T>::Assoc::<Vec<Vec<u8>>>::new(); <S as T>::Assoc::<i32>::nested::new(); Vec::<Vec<u8>>::new(); }";
    let parsed = parse(source, "2021");
    let call_paths = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .filter_map(|expression| {
            let ExpressionSyntaxKind::Call { callee, .. } = expression.kind() else {
                return None;
            };
            let ExpressionSyntaxKind::Path(path) = callee.kind() else {
                return None;
            };
            Some((
                parsed
                    .source()
                    .slice(callee.bounds().start, callee.bounds().end)?,
                path,
            ))
        })
        .collect::<Vec<_>>();

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "issues: {:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "issues: {:?}", parsed.issues());

    let without_turbofish = call_paths
        .iter()
        .find(|(text, _)| *text == "<S as T>::Assoc::new")
        .expect("无 turbofish 的限定关联路径")
        .1;
    assert_eq!(without_turbofish.segments()[0].arguments().len(), 0);

    let one_argument = call_paths
        .iter()
        .find(|(text, _)| *text == "<S as T>::Assoc::<i32>::new")
        .expect("单参数限定关联路径")
        .1;
    assert_eq!(one_argument.segments()[0].arguments().len(), 1);
    assert_eq!(
        parsed.source().slice(
            one_argument.segments()[0].bounds().start,
            one_argument.segments()[0].bounds().end
        ),
        Some("Assoc::<i32>")
    );

    let multiple_arguments = call_paths
        .iter()
        .find(|(text, _)| *text == "<S as T>::Assoc::<i32, u8>::new")
        .expect("多参数限定关联路径")
        .1;
    assert_eq!(multiple_arguments.segments()[0].arguments().len(), 2);

    let nested_argument = call_paths
        .iter()
        .find(|(text, _)| *text == "<S as T>::Assoc::<Vec<Vec<u8>>>::new")
        .expect("嵌套类型参数的限定关联路径")
        .1;
    let GenericArgumentSyntax::Type(argument) = &nested_argument.segments()[0].arguments()[0]
    else {
        panic!("嵌套参数应解析为类型")
    };
    assert_eq!(
        parsed
            .source()
            .slice(argument.bounds().start, argument.bounds().end),
        Some("Vec<Vec<u8>>")
    );

    let continued_path = call_paths
        .iter()
        .find(|(text, _)| *text == "<S as T>::Assoc::<i32>::nested::new")
        .expect("turbofish 后继续解析路径段")
        .1;
    assert_eq!(
        continued_path
            .segments()
            .iter()
            .map(|segment| segment.name())
            .collect::<Vec<_>>(),
        vec!["Assoc", "nested", "new"]
    );

    let unqualified_path = call_paths
        .iter()
        .find(|(text, _)| *text == "Vec::<Vec<u8>>::new")
        .expect("非限定路径 turbofish")
        .1;
    assert_eq!(
        unqualified_path
            .segments()
            .iter()
            .map(|segment| segment.name())
            .collect::<Vec<_>>(),
        vec!["Vec", "new"]
    );
}

#[test]
fn parses_real_world_2024_let_chain_condition() {
    let source = r#"
fn inspect(mut visit: Visit, context: &mut Context, mut out: Output) {
    if visit.value.source() == ValueSource::SchemaDefault
        && visit.target.span.is_none()
        && let Some(field) = visit.target.field
    {
        visit.target.span = Some(
            TreeSupport::schema_call(
                &mut context.resources.schema_access_errors,
                |schema_out| field.span(schema_out),
                out.reborrow(),
            )?
            .into(),
        );
    }
}
"#;
    let parsed = parse(source, "2024");

    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
}

#[test]
fn parses_real_world_let_binding_with_nested_generic_type() {
    let source = r#"
fn inspect(errors: Errors) -> TestResult<()> {
    let keys: Vec<_> = errors
        .diagnostics()
        .iter()
        .map(|d| -> TestResult<_> {
            d.path()
                .test_value()?
                .segments()
                .last()
                .test_value()?
                .as_map_key()
                .test_value()
        })
        .collect::<TestResult<Vec<_>>>()?;
    let _ = keys;
    Ok(())
}
"#;
    let parsed = parse(source, "2021");

    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
}

#[test]
fn parses_real_world_let_binding_with_explicit_path_type() {
    let source = r#"
fn inspect(meta: Meta) -> TestResult<()> {
    let value: LitStr = meta.value()?.parse()?;
    Self::validate_name(&value.value(), value.span())?;
    result.rename = Some(value);
    Ok(())
}
"#;
    let parsed = parse(source, "2021");

    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
}

#[test]
fn parses_explicit_let_type_inside_a_closure_if_branch() {
    let source = r#"
fn inspect(attribute: Attribute, result: &mut State) -> Result<()> {
    attribute.parse_nested_meta(|meta| {
        if meta.path.is_ident("rename") {
            if result.rename.is_some() {
                return Err(meta.error("rename cannot repeat"));
            }
            let value: LitStr = meta.value()?.parse()?;
            Self::validate_name(&value.value(), value.span())?;
            result.rename = Some(value);
        }
        Ok(())
    })?;
    Ok(())
}
"#;
    let parsed = parse(source, "2021");
    let colon = source.find("let value: LitStr").expect("显式类型绑定") + 9;
    let value_statement_count = parsed
        .syntax_nodes()
        .iter()
        .filter(|node| {
            node.kind() == SyntaxNodeKind::Statement
                && source.get(node.start()..node.end())
                    == Some("let value: LitStr = meta.value()?.parse()?;")
        })
        .count();

    assert!(
        !unexpected_issues(&parsed)
            .iter()
            .any(|(start, end)| *start == colon && *end == colon + 1),
        "{:?}",
        parsed.issues()
    );
    assert_eq!(value_statement_count, 1, "{:?}", parsed.syntax_nodes());
}

#[test]
fn parses_nested_generic_let_type_in_an_if_else_branch() {
    let source = r#"
fn map_failures_keep_source_order_and_diagnostic_budget_stops_later_reads() -> TestResult<()> {
    let schema = compile(&ALL_TYPES)?;
    let text = replace(&ALL_TYPES, "labels: {\"tier\": \"production\"}", "labels: {\"z\": \"\", \"a\": \"\"}")?;
    for budget in [0, 1, 2, 3] {
        let mut limits = ConfigLimits::default();
        limits = limits.with_max_diagnostics(budget);
        let mut provider = MemoryEnvironment::required(&ALL_TYPES);
        let errors = parse(&ALL_TYPES, &schema, &text, &mut provider, &limits).test_error()?;
        test_eq!(errors.diagnostics().len(), budget.clamp(1, 2))?;
        if budget <= 1 {
            assert_code(&errors, DiagnosticCode::CONFIG_VALIDATION_ERROR)?;
            test_assert!(errors.is_truncated())?;
            test_assert!(!provider.calls.contains_key("TYPOL_NOTIFY_TOKEN"))?;
        } else if budget == 2 {
            test_eq!(
                errors.diagnostics().last().test_value()?.code(),
                DiagnosticCode::DIAGNOSTIC_LIMIT_REACHED
            )?;
            test_assert!(errors.is_truncated())?;
            test_assert!(!provider.calls.contains_key("TYPOL_NOTIFY_TOKEN"))?;
        } else {
            assert_code(&errors, DiagnosticCode::CONFIG_VALIDATION_ERROR)?;
            test_assert!(!errors.is_truncated())?;
            let keys: Vec<_> = errors
                .diagnostics()
                .iter()
                .map(|d| -> TestResult<_> {
                    d.path()
                        .test_value()?
                        .segments()
                        .last()
                        .test_value()?
                        .as_map_key()
                        .test_value()
                })
                .collect::<TestResult<Vec<_>>>()?;
            test_eq!(keys, ["z", "a"])?;
            let positions: Vec<_> = errors
                .diagnostics()
                .iter()
                .map(|d| Ok(d.primary().test_value()?.span().start()))
                .collect::<TestResult<Vec<_>>>()?;
            test_assert!(TestCheck::item(&positions, 0)? < TestCheck::item(&positions, 1)?)?;
            test_eq!(
                provider
                    .calls
                    .get("TYPOL_NOTIFY_TOKEN")
                    .copied()
                    .test_value()?,
                1
            )?;
        }
    }
    Ok(())
}
"#;
    let parsed = parse(source, "2021");
    let colon = source.find("let keys: Vec<_>").expect("显式类型绑定") + 8;

    assert!(
        !unexpected_issues(&parsed)
            .iter()
            .any(|(start, end)| *start == colon && *end == colon + 1),
        "{:?}",
        parsed.issues()
    );
}

#[test]
fn parses_repr_align_attributes_on_global_and_local_types() {
    let source = r#"
#[repr(align(256))]
struct Aligned(u8);

fn local_type() {
    #[repr(align(64))]
    struct LocalAligned(u64);
}
"#;
    let parsed = parse(source, "2021");
    let repr_attributes = parsed
        .syntax_nodes()
        .iter()
        .flat_map(|node| node.attributes())
        .filter(|attribute| attribute.path() == ["repr"])
        .collect::<Vec<_>>();

    assert_eq!(repr_attributes.len(), 2, "{:?}", parsed.syntax_nodes());
    assert!(
        parsed
            .issues()
            .iter()
            .all(|issue| issue.kind() != ParseIssueKind::InvalidAttribute),
        "{:?}",
        parsed.issues()
    );
    assert_eq!(
        repr_attributes
            .iter()
            .map(|attribute| attribute.meta().normalized())
            .collect::<Vec<_>>(),
        ["repr(align(256))", "repr(align(64))"]
    );
    for (attribute, expected_value) in repr_attributes.iter().zip(["256", "64"]) {
        let [AttributeMetaArgument::Meta(align)] = attribute.meta().arguments() else {
            panic!("repr 列表应保留 align 元数据")
        };
        assert_eq!(align.path(), ["align"]);
        let [AttributeMetaArgument::Value(value)] = align.arguments() else {
            panic!("align 列表应保留直接值参数")
        };
        assert!(matches!(
            value.kind(),
            AttributeMetaValueKind::Literal {
                kind: LiteralKind::Number,
                ..
            }
        ));
        assert_eq!(source.get(value.bounds()), Some(expected_value));
    }
}

#[test]
fn keeps_attribute_diagnostics_for_missing_values_and_unclosed_groups() {
    let parsed = parse(
        "#[meta(,)] struct MissingListValue;\n#[meta(=1)] struct InvalidSeparator;\n#[meta =] struct MissingNamedValue;\n#[meta((1)] struct UnclosedGroup;",
        "2021",
    );
    let invalid_attributes = parsed
        .issues()
        .iter()
        .filter(|issue| issue.code() == ParseIssueCode::InvalidAttribute)
        .count();

    assert_eq!(invalid_attributes, 4, "{:?}", parsed.issues());
    assert!(parsed
        .issues()
        .iter()
        .any(|issue| issue.code() == ParseIssueCode::UnclosedDelimiter));
}

#[test]
fn scans_quote_interpolations_as_opaque_tokens_and_keeps_nested_macros() {
    let source =
        "fn inspect() { quote!(#name!(); #(#repeat_name!(); nested!())*; #[invalid(,)] #![=]); }";
    let parsed = RustParser::parse_structure(
        SourceFile::new("src/parser_regressions.rs", source),
        ParseOptions::default(),
    )
    .expect("structural parse succeeds");
    let macro_names = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .filter_map(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .map(|segment| segment.name())
        })
        .collect::<Vec<_>>();

    assert!(parsed
        .issues()
        .iter()
        .all(|issue| issue.code() != ParseIssueCode::InvalidAttribute));
    assert_eq!(macro_names, ["quote", "nested"]);
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.macro_invocation().is_some_and(|invocation| {
            invocation.path().segments().last().is_some_and(|segment| {
                segment.name() == "quote"
                    && invocation.input().status() == &MacroInputStatus::Unbound
            })
        })
    }));
}

#[test]
fn retains_invalid_attribute_diagnostics_in_source_ranges() {
    let parsed = parse("fn malformed() #name {}", "2021");

    assert!(parsed
        .issues()
        .iter()
        .any(|issue| issue.code() == ParseIssueCode::InvalidAttribute));
}

#[test]
fn parses_closure_parameters_with_generic_type_arguments() {
    let source = r#"
fn sort_fields() {
    slots.sort_by(
        |left, right, mut sort_out: Out<'_, '_, BuildError>| {
            let left_id = ty
                .record()
                .fields
                .get(*left)
                .ok_or(BudgetError::invariant(&INDEX_SORT_INVARIANT))
                .store_err_into(sort_out.reborrow())?;
            let right_id = ty
                .record()
                .fields
                .get(*right)
                .ok_or(BudgetError::invariant(&INDEX_SORT_INVARIANT))
                .store_err_into(sort_out.reborrow())?;
            let left = fields
                .get(left_id.index())
                .ok_or(BudgetError::invariant(&INDEX_SORT_INVARIANT))
                .store_err_into(sort_out.reborrow())?;
            let right = fields
                .get(right_id.index())
                .ok_or(BudgetError::invariant(&INDEX_SORT_INVARIANT))
                .store_err_into(sort_out.reborrow())?;
            let order = execution.compare_text(
                &left.record().name,
                &right.record().name,
                sort_out.reborrow(),
            )?;
            Ok(order)
        },
        out.reborrow(),
    )?;
}

fn sort_variants() {
    ordered.sort_by(
        |left, right, mut sort_out: Out<'_, '_, BuildError>| {
            let left_id = ty
                .record()
                .variants
                .get(*left)
                .ok_or(BudgetError::invariant(&VARIANT_INDEX_INVARIANT))
                .store_err_into(sort_out.reborrow())?;
            let right_id = ty
                .record()
                .variants
                .get(*right)
                .ok_or(BudgetError::invariant(&VARIANT_INDEX_INVARIANT))
                .store_err_into(sort_out.reborrow())?;
            let left = variant_records
                .get(left_id.index())
                .ok_or(BudgetError::invariant(&VARIANT_INDEX_INVARIANT))
                .store_err_into(sort_out.reborrow())?;
            let right = variant_records
                .get(right_id.index())
                .ok_or(BudgetError::invariant(&VARIANT_INDEX_INVARIANT))
                .store_err_into(sort_out.reborrow())?;
            execution.compare_text(
                &left.record().name,
                &right.record().name,
                sort_out.reborrow(),
            )
        },
        out.reborrow(),
    )?;
}

fn read_schema(kind: Kind) {
    let _ = |out: Out<'_, '_, HostError>| {
        Err(out.fail(HostError::new(HostOperation::SchemaRead, kind)))
    };
}
"#;
    let parsed = parse(source, "2021");
    let closures = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .filter_map(|expression| match expression.kind() {
            ExpressionSyntaxKind::Closure { parameters, .. } => Some(parameters.as_slice()),
            _ => None,
        })
        .collect::<Vec<_>>();

    assert!(
        parsed
            .issues()
            .iter()
            .all(|issue| issue.code() != ParseIssueCode::UnexpectedEof),
        "{:?}",
        parsed.issues()
    );
    assert_eq!(
        closures
            .iter()
            .map(|parameters| parameters.len())
            .collect::<Vec<_>>(),
        [3, 3, 1]
    );
    assert_eq!(
        closures
            .iter()
            .map(|parameters| {
                parameters
                    .last()
                    .and_then(|parameter| parameter.ty())
                    .and_then(|ty| source.get(ty.bounds()))
                    .unwrap_or("")
            })
            .collect::<Vec<_>>(),
        [
            "Out<'_, '_, BuildError>",
            "Out<'_, '_, BuildError>",
            "Out<'_, '_, HostError>"
        ]
    );
}

#[test]
fn parses_repeated_reference_types_without_changing_logical_and_or_patterns() {
    let source = r#"
fn pass(value: &&str) -> &&str { let local: &&str = value; local }
fn f(left: bool, right: bool) {
    let _ = |value: &str| value;
    let _ = |value: &&str| value;
    let _ = |value: &&&str| value;
    let _ = |&single| single;
    let _ = |&&&triple| triple;
    let _ = left && right;
}
"#;
    let parsed = parse(source, "2021");
    let double_reference_start = source
        .find("value: &&str|")
        .map(|start| start + "value: ".len())
        .expect("闭包中的双重引用类型位置");
    let mut closures = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .filter_map(|expression| match expression.kind() {
            ExpressionSyntaxKind::Closure { parameters, .. } => Some(parameters),
            _ => None,
        })
        .collect::<Vec<_>>();
    closures.sort_by_key(|parameters| {
        parameters
            .first()
            .map(|parameter| parameter.bounds().start)
            .unwrap_or(usize::MAX)
    });
    let mut closure_types = closures
        .iter()
        .filter_map(|parameters| parameters.first()?.ty())
        .collect::<Vec<_>>();
    closure_types.sort_by_key(|ty| ty.bounds().start);

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert!(!parsed.issues().iter().any(|issue| {
        issue.code() == ParseIssueCode::UnexpectedToken
            && issue.start() < double_reference_start + 2
            && double_reference_start < issue.end()
    }));
    assert_eq!(closure_types.len(), 3);

    for (ty, (expected, expected_depth)) in
        closure_types
            .iter()
            .zip([("&str", 1), ("&&str", 2), ("&&&str", 3)])
    {
        let bounds = ty.bounds();
        assert_eq!(source.get(bounds.clone()), Some(expected));
        let mut current = *ty;
        let mut depth = 0;
        while let TypeSyntaxKind::Reference { target, .. } = current.kind() {
            assert_eq!(source.get(current.bounds()), Some(&expected[depth..]));
            current = target;
            depth += 1;
        }
        assert_eq!(depth, expected_depth);
        assert_eq!(source.get(current.bounds()), Some("str"));
    }

    assert_eq!(closures.len(), 5);
    assert_eq!(
        source.get(closures[3][0].pattern().bounds()),
        Some("&single")
    );
    assert_eq!(
        source.get(closures[4][0].pattern().bounds()),
        Some("&&&triple")
    );
    let mut triple_pattern = closures[4][0].pattern();
    for _ in 0..3 {
        let PatternSyntaxKind::Reference { pattern, .. } = triple_pattern.kind() else {
            panic!("连续的 & 应分别解析为嵌套引用模式");
        };
        triple_pattern = pattern;
    }
    assert!(matches!(
        triple_pattern.kind(),
        PatternSyntaxKind::Binding { name, .. } if name == "triple"
    ));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.expression_syntax().is_some_and(|expression| {
            matches!(
                expression.kind(),
                ExpressionSyntaxKind::Binary { operator, .. } if operator == "&&"
            )
        })
    }));
}

#[test]
fn splits_closure_parameters_after_nested_generic_closers() {
    let source = "fn inspect() { let _ = |value: Outer<Inner<Left, Right>>, tail: u8| (); }";
    let parsed = parse(source, "2021");
    let parameters = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .find_map(|expression| match expression.kind() {
            ExpressionSyntaxKind::Closure { parameters, .. } => Some(parameters),
            _ => None,
        })
        .expect("闭包参数");

    assert!(parsed
        .issues()
        .iter()
        .all(|issue| issue.code() != ParseIssueCode::UnexpectedEof));
    assert_eq!(parameters.len(), 2);
    assert_eq!(
        parameters
            .first()
            .and_then(|parameter| parameter.ty())
            .and_then(|ty| source.get(ty.bounds())),
        Some("Outer<Inner<Left, Right>>")
    );
}

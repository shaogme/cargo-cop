use cop_syntax::{
    AssemblyMacroKind, CoverageStatus, ExpressionBlockKind, ExpressionSyntax, ExpressionSyntaxKind,
    ExpressionUnsupportedKind, FieldPathSegmentKind, FieldPathSegmentSyntax, MacroGrammar,
    MacroInputBinding, MacroInputLimit, MacroInputStatus, ParseIssueCode, ParseIssueKind,
    ParseOptions, ParseOutput, RustParser, SourceFile, StatementSyntaxKind, SyntaxNodeKind,
    TypeSyntaxKind, UnaryOperator,
};

fn parse(source: SourceFile) -> ParseOutput {
    RustParser::parse(source, ParseOptions::default()).expect("catalog messages render")
}

fn parse_with_macro_grammars(
    text: &str,
    edition: &str,
    grammars: &[(&str, MacroGrammar)],
) -> ParseOutput {
    let source = SourceFile::new("src/macro_grammars.rs", text);
    let structural = RustParser::parse_structure(source.clone(), ParseOptions::new(edition))
        .expect("structural parse succeeds");
    let bindings = structural
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .filter_map(|invocation| {
            let name = invocation.path().segments().last()?.name();
            let name = name.strip_prefix("r#").unwrap_or(name);
            let grammar = grammars
                .iter()
                .find_map(|(candidate, grammar)| (*candidate == name).then_some(*grammar))?;
            Some(MacroInputBinding::new(
                invocation.start()..invocation.end(),
                grammar,
            ))
        })
        .collect();
    RustParser::parse(
        source,
        ParseOptions::new(edition).with_macro_input_bindings(bindings),
    )
    .expect("macro grammar parse succeeds")
}

fn expression_with_text<'a>(parsed: &'a ParseOutput, expected: &str) -> &'a ExpressionSyntax {
    parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .find(|expression| {
            let bounds = expression.bounds();
            parsed.source().slice(bounds.start, bounds.end) == Some(expected)
        })
        .expect("源码范围对应的表达式语法节点")
}

fn macro_profile_statuses(parsed: &ParseOutput) -> Vec<(String, MacroInputStatus)> {
    parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .filter_map(|invocation| {
            let name = invocation.path().segments().last()?.name().to_owned();
            Some((name, invocation.input().status().clone()))
        })
        .collect()
}

fn assembly_macro_bindings(parsed: &ParseOutput) -> Vec<MacroInputBinding> {
    parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .filter_map(|invocation| {
            let segments = invocation
                .path()
                .segments()
                .iter()
                .map(|segment| segment.name())
                .collect::<Vec<_>>();
            if segments.len() != 3 || segments[1] != "arch" {
                return None;
            }
            let kind = match segments[2] {
                "asm" => AssemblyMacroKind::Inline,
                "global_asm" => AssemblyMacroKind::Global,
                "naked_asm" => AssemblyMacroKind::Naked,
                _ => return None,
            };
            Some(MacroInputBinding::new(
                invocation.start()..invocation.end(),
                MacroGrammar::Assembly(kind),
            ))
        })
        .collect()
}

#[test]
fn parses_precedence_postfix_control_flow_and_block_expressions() {
    let text = r#"
fn model(mut value: Option<Box<Thing>>, xs: &[i32]) {
    let borrowed = &mut *value.as_mut().unwrap();
    let accessed = borrowed.field.method::<i32>(xs[0])?.tuple.0;
    let assigned = accessed += 1 * 2 + 3;
    let shifted_left = 1 << 2;
    let shifted_right = shifted_left >> 1;
    let ranged = ..=xs.len();
    let array = [1, 2, 3];
    let repeated = [0; LENGTH];
    let object = Thing { field: value.as_ref()?.field, other: 2 };
    let closure = move |item: &Thing| item.field + 1;
    let branches = if let Some(item) = value.as_ref() { item.field } else { 0 };
    let record_pattern = if let Thing { field: item } = value { item } else { value };
    let Some(_present) = value.as_ref() else { return; };
    match xs.len() {
        0..=1 => return,
        n if n > 1 => { continue 'outer; },
        _ => (),
    }
    match value.as_ref() { Some(_) => { let no_comma = 1; } None => { let no_comma = 2; } }
    let café = 'outer: loop { break 'outer 3; };
    for item in xs { let _ = item; }
    unsafe { let _ = assigned; }
    let _ = (borrowed, accessed, shifted_left, shifted_right, ranged, array, repeated, object, closure, branches, record_pattern, café);
}

"#;
    let parsed = parse(SourceFile::new("src/expressions.rs", text));

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert!(!parsed
        .syntax_nodes()
        .iter()
        .any(|node| node.kind() == SyntaxNodeKind::Opaque));

    let expressions = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .map(|syntax| syntax.kind())
        .collect::<Vec<_>>();
    assert!(expressions
        .iter()
        .any(|kind| matches!(kind, ExpressionSyntaxKind::Field { field, .. } if field == "field")));
    assert!(expressions.iter().any(|kind| matches!(kind, ExpressionSyntaxKind::MethodCall { method, generic_arguments, .. } if method == "method" && !generic_arguments.is_empty())));
    assert!(expressions
        .iter()
        .any(|kind| matches!(kind, ExpressionSyntaxKind::Try(_))));
    assert!(expressions
        .iter()
        .any(|kind| matches!(kind, ExpressionSyntaxKind::Index { .. })));
    assert!(expressions
        .iter()
        .any(|kind| matches!(kind, ExpressionSyntaxKind::TupleField { index: 0, .. })));
    assert!(expressions
        .iter()
        .any(|kind| matches!(kind, ExpressionSyntaxKind::Assignment { .. })));
    assert!(expressions.iter().any(
        |kind| matches!(kind, ExpressionSyntaxKind::Binary { operator, .. } if operator == "*")
    ));
    assert!(expressions.iter().any(
        |kind| matches!(kind, ExpressionSyntaxKind::Binary { operator, .. } if operator == "<<")
    ));
    assert!(expressions.iter().any(
        |kind| matches!(kind, ExpressionSyntaxKind::Binary { operator, .. } if operator == ">>")
    ));
    assert!(expressions.iter().any(|kind| matches!(
        kind,
        ExpressionSyntaxKind::Range {
            inclusive: true,
            ..
        }
    )));
    assert!(expressions
        .iter()
        .any(|kind| matches!(kind, ExpressionSyntaxKind::Repeat { .. })));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        matches!(node.expression_syntax().map(|syntax| syntax.kind()),
            Some(ExpressionSyntaxKind::Path(path)) if path.segments()[0].name() == "LENGTH")
    }));
    assert!(expressions
        .iter()
        .any(|kind| matches!(kind, ExpressionSyntaxKind::Struct { .. })));
    assert!(expressions
        .iter()
        .any(|kind| matches!(kind, ExpressionSyntaxKind::Closure { is_move: true, .. })));
    assert!(expressions
        .iter()
        .any(|kind| matches!(kind, ExpressionSyntaxKind::If { .. })));
    assert!(expressions
        .iter()
        .any(|kind| matches!(kind, ExpressionSyntaxKind::Match { arms, .. } if arms.len() == 3)));
    assert!(expressions
        .iter()
        .any(|kind| matches!(kind, ExpressionSyntaxKind::Match { arms, .. } if arms.len() == 2)));
    assert!(expressions.iter().any(|kind| matches!(kind, ExpressionSyntaxKind::Loop { label: Some(label), .. } if label == "'outer")));
    assert!(expressions
        .iter()
        .any(|kind| matches!(kind, ExpressionSyntaxKind::For { .. })));

    assert!(parsed
        .syntax_nodes()
        .iter()
        .any(|node| node.kind() == SyntaxNodeKind::MatchArm));
    assert!(
        parsed
            .syntax_nodes()
            .iter()
            .filter(|node| node.kind() == SyntaxNodeKind::Block)
            .count()
            >= 6
    );
    assert!(parsed
        .issues()
        .iter()
        .all(|issue| issue.kind() != ParseIssueKind::UnsupportedSyntax));
    for node in parsed.syntax_nodes() {
        assert!(text.is_char_boundary(node.start()));
        assert!(text.is_char_boundary(node.end()));
        assert!(parsed.source().slice(node.start(), node.end()).is_some());
        if let Some(parent) = node.parent().and_then(|id| parsed.node(id)) {
            assert!(
                parent.start() <= node.start() && node.end() <= parent.end(),
                "parent {:?} {}..{}, child {:?} {}..{}: {}",
                parent.kind(),
                parent.start(),
                parent.end(),
                node.kind(),
                node.start(),
                node.end(),
                parsed
                    .source()
                    .slice(node.start(), node.end())
                    .unwrap_or("")
            );
        }
    }
}

#[test]
fn keeps_shift_assignment_operators_as_expression_tokens() {
    let text = "fn shift(mut left: u8, right: u8) { let _ = left >> 1; let _ = left << 1; left >>= right; left <<= right; }";
    let parsed = parse(SourceFile::new("src/shift_assignment.rs", text));
    let assignments = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .filter_map(|expression| match expression.kind() {
            ExpressionSyntaxKind::Assignment { operator, .. } => Some(operator.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    let binaries = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .filter_map(|expression| match expression.kind() {
            ExpressionSyntaxKind::Binary { operator, .. } => Some(operator.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();

    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert_eq!(parsed.coverage(), CoverageStatus::Complete);
    assert!(assignments.contains(&">>="));
    assert!(assignments.contains(&"<<="));
    assert!(binaries.contains(&">>"));
    assert!(binaries.contains(&"<<"));
}

#[test]
fn cfg_macro_candidates_keep_structured_predicates_and_absolute_ranges() {
    let text = "fn check() { let enabled = cfg!(all(unix, target_os = \"linux\")); }";
    let start = text.find("cfg!").unwrap();
    let end = text.rfind(';').unwrap();
    let source = SourceFile::new("src/cfg_macro.rs", text);
    let options = ParseOptions::default()
        .with_macro_input_bindings(vec![MacroInputBinding::new(start..end, MacroGrammar::Cfg)]);
    let parsed = RustParser::parse(source, options).unwrap();
    let invocation = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|segment| segment.name() == "cfg")
        })
        .expect("cfg! 调用");
    let MacroInputStatus::CfgCandidate(candidate) = invocation.input().status() else {
        panic!("预期 cfg candidate");
    };
    let predicate = candidate.predicate().expect("解析 predicate");
    let bounds = candidate.predicate_bounds();

    assert_eq!(&text[bounds.clone()], "all(unix, target_os = \"linux\")");
    assert_eq!(predicate.source_range(), bounds);
    assert_eq!(predicate.normalized(), "all(unix, target_os = \"linux\")");
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
}

#[test]
fn cfg_macro_candidate_retains_malformed_predicate_offset() {
    let text = "fn check() { let enabled = cfg!(not(unix, windows)); }";
    let start = text.find("cfg!").unwrap();
    let end = text.rfind(';').unwrap();
    let source = SourceFile::new("src/cfg_macro.rs", text);
    let options = ParseOptions::default()
        .with_macro_input_bindings(vec![MacroInputBinding::new(start..end, MacroGrammar::Cfg)]);
    let parsed = RustParser::parse(source, options).unwrap();
    let invocation = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|segment| segment.name() == "cfg")
        })
        .expect("cfg! 调用");
    let MacroInputStatus::CfgCandidate(candidate) = invocation.input().status() else {
        panic!("预期 cfg candidate");
    };

    assert!(candidate.predicate().is_none());
    let error_offset = candidate.error_offset().expect("配置表达式错误偏移");
    assert_eq!(&text[error_offset..error_offset + 1], "w");
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
}

#[test]
fn parses_known_macro_profiles_and_keeps_unknown_inputs_opaque() {
    let text = r#"
static_loader! {
    static LOCALES = {
        locales: "./locales",
        fallback_language: "en-US",
    }
}
fn inspect(value: Value) {
    assert!(matches!(value, Some(item) if item > 0));
    assert_eq!(value, 1, "value: {}", value);
    let message = format!("value {}", value);
    let repeated = vec![value; size()];
    let environment = env!("APP_NAME", "fallback");
    let document = json!({"key": value, "array": [1, value + 2]});
    let unknown = custom_dsl!({ opaque: value });
}
"#;
    let source = SourceFile::new("src/macro_profiles.rs", text);
    let structural = RustParser::parse_structure(source.clone(), ParseOptions::default())
        .expect("structural parse succeeds");
    let bindings = structural
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .filter_map(|invocation| {
            let name = invocation.path().segments().last()?.name();
            let profile = match name {
                "assert" => MacroGrammar::Assert,
                "assert_eq" => MacroGrammar::AssertEq,
                "matches" => MacroGrammar::Matches,
                "format" => MacroGrammar::Format,
                "vec" => MacroGrammar::Vec,
                "env" => MacroGrammar::Env,
                "json" => MacroGrammar::Json,
                "static_loader" => MacroGrammar::StaticLoader,
                _ => return None,
            };
            Some(MacroInputBinding::new(
                invocation.start()..invocation.end(),
                profile,
            ))
        })
        .collect::<Vec<_>>();
    let parsed = RustParser::parse(
        source,
        ParseOptions::default().with_macro_input_bindings(bindings),
    )
    .expect("profile parse succeeds");
    let macro_nodes = parsed
        .syntax_nodes()
        .iter()
        .filter(|node| node.kind() == SyntaxNodeKind::Macro)
        .collect::<Vec<_>>();
    let parsed_invocations = macro_nodes
        .iter()
        .filter_map(|node| node.macro_invocation())
        .filter(|invocation| matches!(invocation.input().status(), MacroInputStatus::Parsed(_)))
        .count();

    assert_eq!(
        parsed_invocations,
        8,
        "{:?}",
        macro_nodes
            .iter()
            .filter_map(|node| node.macro_invocation())
            .map(|invocation| (
                invocation
                    .path()
                    .segments()
                    .last()
                    .map(|segment| segment.name()),
                invocation.input().status()
            ))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        parsed
            .issues()
            .iter()
            .filter(|issue| issue.code() == ParseIssueCode::OpaqueMacroInput)
            .count(),
        1
    );
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.kind() == SyntaxNodeKind::MacroInput
            && node.children().iter().any(|id| {
                parsed
                    .node(*id)
                    .is_some_and(|child| child.kind() == SyntaxNodeKind::Expression)
            })
    }));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.expression_syntax().is_some_and(|syntax| {
            matches!(syntax.kind(), ExpressionSyntaxKind::Call { .. })
                && text
                    .get(syntax.bounds().start..syntax.bounds().end)
                    .is_some_and(|fragment| fragment == "size()")
        })
    }));
}

#[test]
fn covers_literal_debug_write_line_and_assertion_macro_forms() {
    let text = r#"
fn inspect(condition: bool, value: usize, output: &mut Vec<u8>) {
    concat!();
    concat!(true, 4, 'c', "value",);
    concat!(unknown_identifier);
    dbg!();
    dbg!(value);
    dbg!(value, condition,);
    writeln!(output);
    writeln!(output,);
    writeln!(output, "{}", value,);
    assert!(condition, "condition: {}", value,);
    assert_eq!(value, 4, "value: {}", value,);
}
"#;
    let parsed = parse_with_macro_grammars(
        text,
        "2021",
        &[
            ("assert", MacroGrammar::Assert),
            ("assert_eq", MacroGrammar::AssertEq),
            ("concat", MacroGrammar::Literals),
            ("dbg", MacroGrammar::Expressions),
            ("writeln", MacroGrammar::WriteLine),
        ],
    );
    let cases = [
        (
            "concat!()",
            MacroInputStatus::Parsed(MacroGrammar::Literals),
        ),
        (
            "concat!(true, 4, 'c', \"value\",)",
            MacroInputStatus::Parsed(MacroGrammar::Literals),
        ),
        (
            "concat!(unknown_identifier)",
            MacroInputStatus::InvalidGrammar,
        ),
        (
            "dbg!()",
            MacroInputStatus::Parsed(MacroGrammar::Expressions),
        ),
        (
            "dbg!(value)",
            MacroInputStatus::Parsed(MacroGrammar::Expressions),
        ),
        (
            "dbg!(value, condition,)",
            MacroInputStatus::Parsed(MacroGrammar::Expressions),
        ),
        (
            "writeln!(output)",
            MacroInputStatus::Parsed(MacroGrammar::WriteLine),
        ),
        (
            "writeln!(output,)",
            MacroInputStatus::Parsed(MacroGrammar::WriteLine),
        ),
        (
            "writeln!(output, \"{}\", value,)",
            MacroInputStatus::Parsed(MacroGrammar::WriteLine),
        ),
        (
            "assert!(condition, \"condition: {}\", value,)",
            MacroInputStatus::Parsed(MacroGrammar::Assert),
        ),
        (
            "assert_eq!(value, 4, \"value: {}\", value,)",
            MacroInputStatus::Parsed(MacroGrammar::AssertEq),
        ),
    ];
    for (call, expected) in cases {
        let invocation = parsed
            .syntax_nodes()
            .iter()
            .filter_map(|node| node.macro_invocation())
            .find(|invocation| {
                parsed.source().slice(invocation.start(), invocation.end()) == Some(call)
            })
            .unwrap_or_else(|| panic!("missing macro invocation: {call}"));
        assert_eq!(invocation.input().status(), &expected, "{call}");
    }
}

#[test]
fn parses_assertion_pattern_macros_and_rejects_invalid_argument_shapes() {
    let text = r#"
fn inspect(value: Result<u8, u8>, condition: bool) {
    let _ = matches!(value, Ok(1) | Err(2) if condition);
    assert_matches!(value, | Ok(1) | Err(2) if condition, "value: {}", value,);
    debug_assert_matches!(value, Ok(_),);
    let _ = matches!(value, Ok(_), "unsupported message");
    assert_matches!(value,);
}
"#;
    let parsed = parse_with_macro_grammars(
        text,
        "2021",
        &[
            ("matches", MacroGrammar::Matches),
            ("assert_matches", MacroGrammar::AssertMatches),
            ("debug_assert_matches", MacroGrammar::AssertMatches),
        ],
    );
    let cases = [
        (
            "matches!(value, Ok(1) | Err(2) if condition)",
            MacroInputStatus::Parsed(MacroGrammar::Matches),
        ),
        (
            "assert_matches!(value, | Ok(1) | Err(2) if condition, \"value: {}\", value,)",
            MacroInputStatus::Parsed(MacroGrammar::AssertMatches),
        ),
        (
            "debug_assert_matches!(value, Ok(_),)",
            MacroInputStatus::Parsed(MacroGrammar::AssertMatches),
        ),
        (
            "matches!(value, Ok(_), \"unsupported message\")",
            MacroInputStatus::InvalidGrammar,
        ),
        ("assert_matches!(value,)", MacroInputStatus::InvalidGrammar),
    ];
    for (call, expected) in cases {
        let invocation = parsed
            .syntax_nodes()
            .iter()
            .filter_map(|node| node.macro_invocation())
            .find(|invocation| {
                parsed.source().slice(invocation.start(), invocation.end()) == Some(call)
            })
            .unwrap_or_else(|| panic!("missing macro invocation: {call}"));
        assert_eq!(invocation.input().status(), &expected, "{call}");
    }
}

#[test]
fn parses_raw_try_macro_paths_in_2018_and_2021_editions() {
    let text = "fn inspect(value: Result<(), ()>) { r#try!(value); core::r#try!(value,); }";
    for edition in ["2018", "2021"] {
        let parsed =
            parse_with_macro_grammars(text, edition, &[("try", MacroGrammar::SingleTrailing)]);
        let statuses = parsed
            .syntax_nodes()
            .iter()
            .filter_map(|node| node.macro_invocation())
            .map(|invocation| invocation.input().status().clone())
            .collect::<Vec<_>>();
        assert_eq!(
            statuses,
            [
                MacroInputStatus::Parsed(MacroGrammar::SingleTrailing),
                MacroInputStatus::Parsed(MacroGrammar::SingleTrailing),
            ],
            "edition {edition}"
        );
    }
}

#[test]
fn parses_cfg_select_payloads_in_item_and_expression_contexts() {
    let text = r#"
cfg_select! {
    true => { fn selected() {} }
    _ => { fn fallback() {} }
}
thread_local! { static VALUE: usize = const { 1 }; }
thread_local! { static INVALID: usize = ; }
fn inspect() {
    let _ = cfg_select! { true => { 1 }, _ => { 2 } };
    let _ = cfg_select! { true { 1 } };
}
"#;
    let parsed = parse_with_macro_grammars(
        text,
        "2021",
        &[
            ("cfg_select", MacroGrammar::CfgSelect),
            ("thread_local", MacroGrammar::ThreadLocal),
        ],
    );
    let statuses = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status().clone())
        .collect::<Vec<_>>();
    assert_eq!(
        statuses,
        [
            MacroInputStatus::Parsed(MacroGrammar::CfgSelect),
            MacroInputStatus::Parsed(MacroGrammar::ThreadLocal),
            MacroInputStatus::InvalidGrammar,
            MacroInputStatus::Parsed(MacroGrammar::CfgSelect),
            MacroInputStatus::InvalidGrammar,
        ]
    );
    assert_eq!(
        parsed
            .syntax_nodes()
            .iter()
            .filter(|node| node.kind() == SyntaxNodeKind::CfgSelectBranch)
            .count(),
        4
    );
    assert!(!parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .any(|expression| parsed
            .source()
            .slice(expression.bounds().start, expression.bounds().end)
            == Some("{ 1 }")));
}

#[test]
fn rejects_cfg_attribute_wrappers_in_cfg_macro_predicates() {
    let parsed = parse_with_macro_grammars(
        "fn inspect() { let _ = cfg!(cfg(unix)); let _ = cfg_select! { cfg(unix) => { 1 } }; }",
        "2021",
        &[
            ("cfg", MacroGrammar::Cfg),
            ("cfg_select", MacroGrammar::CfgSelect),
        ],
    );
    let statuses = macro_profile_statuses(&parsed);
    assert_eq!(statuses.len(), 2);
    assert_eq!(statuses[0].0, "cfg");
    assert!(matches!(
        &statuses[0].1,
        MacroInputStatus::CfgCandidate(candidate)
            if candidate.predicate().is_none() && candidate.error_offset().is_some()
    ));
    assert_eq!(
        statuses[1],
        ("cfg_select".to_owned(), MacroInputStatus::InvalidGrammar)
    );
}

#[test]
fn parses_legacy_assertion_message_expressions_by_edition() {
    let text = "fn inspect(condition: bool, left: u8, right: u8, message: String) { assert!(condition, message); assert_eq!(left, right, message); assert_ne!(left, right, message); }";
    for edition in ["2015", "2018"] {
        let parsed = parse_with_macro_grammars(
            text,
            edition,
            &[
                ("assert", MacroGrammar::Assert),
                ("assert_eq", MacroGrammar::AssertEq),
                ("assert_ne", MacroGrammar::AssertNe),
            ],
        );
        assert_eq!(
            macro_profile_statuses(&parsed),
            [
                (
                    "assert".to_owned(),
                    MacroInputStatus::Parsed(MacroGrammar::Assert)
                ),
                (
                    "assert_eq".to_owned(),
                    MacroInputStatus::Parsed(MacroGrammar::AssertEq)
                ),
                (
                    "assert_ne".to_owned(),
                    MacroInputStatus::Parsed(MacroGrammar::AssertNe)
                ),
            ],
            "edition {edition}"
        );
        assert_eq!(
            parsed
                .syntax_nodes()
                .iter()
                .filter_map(|node| node.expression_syntax())
                .filter(|expression| {
                    parsed
                        .source()
                        .slice(expression.bounds().start, expression.bounds().end)
                        == Some("message")
                })
                .count(),
            3
        );
    }
    let modern = parse_with_macro_grammars(
        text,
        "2021",
        &[
            ("assert", MacroGrammar::Assert),
            ("assert_eq", MacroGrammar::AssertEq),
            ("assert_ne", MacroGrammar::AssertNe),
        ],
    );
    assert_eq!(
        macro_profile_statuses(&modern),
        [
            ("assert".to_owned(), MacroInputStatus::InvalidGrammar),
            ("assert_eq".to_owned(), MacroInputStatus::InvalidGrammar),
            ("assert_ne".to_owned(), MacroInputStatus::InvalidGrammar),
        ]
    );
}

#[test]
fn macro_profiles_require_resolved_standard_macro_identity() {
    let text = r#"
macro_rules! matches { ($($tokens:tt)*) => {}; }
fn inspect(value: Option<i32>) {
    matches!(value, Some(_));
    custom::matches!(value, Some(_));
}
"#;
    let parsed = parse(SourceFile::new("src/macro_name_resolution.rs", text));

    assert_eq!(
        macro_profile_statuses(&parsed),
        vec![
            ("matches".to_owned(), MacroInputStatus::Unbound),
            ("matches".to_owned(), MacroInputStatus::Unbound),
        ],
        "同名的本地宏和非标准路径不能仅凭末段名称套用标准宏 profile"
    );
}

#[test]
fn assembly_profiles_parse_rust_operands_but_leave_templates_and_options_as_tokens() {
    let text = r#"
fn inspect(value: usize, target: &mut usize, macro_template_operand: usize) {
    unsafe {
        core::arch::asm!(
            "mov {output}, {input} TEMPLATE_ONLY",
            "second template",
            input = in(reg) value + INPUT_CONSTANT,
            out(reg) _,
            output = lateout("rax") *target,
            inout(reg) value => _,
            inlateout(reg) value => target,
            immediate = const INPUT_CONSTANT + 1,
            qualified = const <Owner as Trait<Left, Right>>::VALUE,
            callback = sym callback_path::<usize>,
            label { let _ = callback(value); },
            options(nostack, preserves_flags, may_unwind),
            clobber_abi("C",),
        );
        std::arch::global_asm!(".globl GLOBAL_TEMPLATE_ONLY", "ret", options(att_syntax, raw),);
        ::core::arch::naked_asm!("ret", options(noreturn));
        core::arch::asm!(
            concat!("mov {reg}, {value}", " TEMPLATE_MACRO_ONLY"),
            in(reg) macro_template_operand,
        );
    }
}
"#;
    let source = SourceFile::new("src/assembly_profiles.rs", text);
    let structural = RustParser::parse_structure(source.clone(), ParseOptions::default())
        .expect("structural parse succeeds");
    let parsed = RustParser::parse(
        source,
        ParseOptions::default().with_macro_input_bindings(assembly_macro_bindings(&structural)),
    )
    .expect("assembly profile parse succeeds");
    let statuses = macro_profile_statuses(&parsed);
    assert_eq!(
        statuses,
        vec![
            (
                "asm".to_owned(),
                MacroInputStatus::Parsed(MacroGrammar::Assembly(AssemblyMacroKind::Inline)),
            ),
            (
                "global_asm".to_owned(),
                MacroInputStatus::Parsed(MacroGrammar::Assembly(AssemblyMacroKind::Global)),
            ),
            (
                "naked_asm".to_owned(),
                MacroInputStatus::Parsed(MacroGrammar::Assembly(AssemblyMacroKind::Naked)),
            ),
            (
                "asm".to_owned(),
                MacroInputStatus::Parsed(MacroGrammar::Assembly(AssemblyMacroKind::Inline)),
            ),
        ]
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    let expressions = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .filter_map(|expression| {
            let bounds = expression.bounds();
            parsed
                .source()
                .slice(bounds.start, bounds.end)
                .map(str::to_owned)
        })
        .collect::<Vec<_>>();
    for expected in [
        "value + INPUT_CONSTANT",
        "*target",
        "value",
        "target",
        "INPUT_CONSTANT + 1",
        "<Owner as Trait<Left, Right>>::VALUE",
        "callback_path::<usize>",
        "callback(value)",
        "macro_template_operand",
    ] {
        assert!(
            expressions.iter().any(|expression| expression == expected),
            "{expected}: {expressions:?}"
        );
    }
    for excluded in [
        "TEMPLATE_ONLY",
        "GLOBAL_TEMPLATE_ONLY",
        "TEMPLATE_MACRO_ONLY",
        "input",
        "output",
        "nostack",
        "preserves_flags",
        "may_unwind",
        "att_syntax",
        "raw",
        "rax",
    ] {
        assert!(
            !expressions.iter().any(|expression| expression == excluded),
            "{excluded}: {expressions:?}"
        );
    }
}

#[test]
fn unsupported_assembly_operands_remain_opaque_and_mark_coverage_partial() {
    let text = r#"
fn inspect(value: usize) {
    core::arch::asm!("", mystery(reg) value);
    core::arch::asm!("", in(reg));
    core::arch::asm!("", options(unknown_option));
}
"#;
    let source = SourceFile::new("src/assembly_opaque.rs", text);
    let structural = RustParser::parse_structure(source.clone(), ParseOptions::default())
        .expect("structural parse succeeds");
    let parsed = RustParser::parse(
        source,
        ParseOptions::default().with_macro_input_bindings(assembly_macro_bindings(&structural)),
    )
    .expect("opaque fallback parse succeeds");

    assert_eq!(parsed.coverage(), CoverageStatus::Partial);
    assert_eq!(
        macro_profile_statuses(&parsed),
        vec![
            (
                "asm".to_owned(),
                MacroInputStatus::Limited(MacroInputLimit::AssemblyOperand)
            ),
            (
                "asm".to_owned(),
                MacroInputStatus::Limited(MacroInputLimit::AssemblyOperand)
            ),
            (
                "asm".to_owned(),
                MacroInputStatus::Limited(MacroInputLimit::AssemblyOperand)
            ),
        ]
    );
}

#[test]
fn standalone_parser_requires_explicit_macro_profile_bindings() {
    let std_source = "fn inspect() { format!(\"{}\", 1); vec![1]; }";
    let std_parsed = parse(SourceFile::new("src/std_macro_prelude.rs", std_source));
    assert_eq!(
        macro_profile_statuses(&std_parsed),
        vec![
            ("format".to_owned(), MacroInputStatus::Unbound),
            ("vec".to_owned(), MacroInputStatus::Unbound),
        ]
    );

    let no_std_source = r#"
#![no_std]
fn inspect(value: Option<i32>) {
    matches!(value, Some(_));
    format!("{}", value);
    vec![value];
}
"#;
    let no_std_parsed = parse(SourceFile::new(
        "src/no_std_macro_prelude.rs",
        no_std_source,
    ));
    assert_eq!(
        macro_profile_statuses(&no_std_parsed),
        vec![
            ("matches".to_owned(), MacroInputStatus::Unbound),
            ("format".to_owned(), MacroInputStatus::Unbound),
            ("vec".to_owned(), MacroInputStatus::Unbound),
        ],
        "no_std 使用 core 宏 prelude，不会默认导入 format! 或 vec!"
    );
}

#[test]
fn parses_pointer_and_offset_of_macro_inputs_with_explicit_syntax_bindings() {
    let text = r#"
fn inspect<T>(object: T, index: usize) {
    let _ = std::ptr::addr_of!(object.field[index].nested);
    let _ = core::ptr::addr_of_mut!((*object).field);
    let _ = std::mem::offset_of!(Container<Left, Right>, outer.0.inner,);
}
"#;
    let source = SourceFile::new("src/standard_macro_inputs.rs", text);
    let structural = RustParser::parse_structure(source.clone(), ParseOptions::default())
        .expect("structural parse succeeds");
    let bindings = structural
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .filter_map(|invocation| {
            let profile = match invocation.path().segments().last()?.name() {
                "addr_of" | "addr_of_mut" => MacroGrammar::SingleExpression,
                "offset_of" => MacroGrammar::OffsetOf,
                _ => return None,
            };
            Some(MacroInputBinding::new(
                invocation.start()..invocation.end(),
                profile,
            ))
        })
        .collect::<Vec<_>>();
    let parsed = RustParser::parse(
        source,
        ParseOptions::default().with_macro_input_bindings(bindings),
    )
    .expect("profile parse succeeds");

    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert_eq!(parsed.coverage(), CoverageStatus::Complete);
    let invocations = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .collect::<Vec<_>>();
    assert_eq!(invocations.len(), 3);
    assert!(invocations
        .iter()
        .all(|invocation| matches!(invocation.input().status(), MacroInputStatus::Parsed(_))));
    let type_node = parsed
        .syntax_nodes()
        .iter()
        .find(|node| {
            node.kind() == SyntaxNodeKind::Type
                && parsed
                    .source()
                    .slice(node.start(), node.end())
                    .is_some_and(|text| text.starts_with("Container"))
        })
        .expect("offset_of type node");
    assert_eq!(
        parsed.source().slice(type_node.start(), type_node.end()),
        Some("Container<Left, Right>")
    );
    let field_path = parsed
        .syntax_nodes()
        .iter()
        .find(|node| node.kind() == SyntaxNodeKind::FieldPath)
        .expect("offset_of field path node");
    let segments = field_path
        .field_path_syntax()
        .expect("typed field path")
        .segments();
    assert!(matches!(
        segments.first().map(FieldPathSegmentSyntax::kind),
        Some(FieldPathSegmentKind::Named(name)) if name == "outer"
    ));
    assert!(matches!(
        segments.get(1).map(FieldPathSegmentSyntax::kind),
        Some(FieldPathSegmentKind::TupleIndex(0))
    ));
    assert!(matches!(
        segments.get(2).map(FieldPathSegmentSyntax::kind),
        Some(FieldPathSegmentKind::Named(name)) if name == "inner"
    ));
    assert_eq!(
        parsed.source().slice(field_path.start(), field_path.end()),
        Some("outer.0.inner")
    );
    assert!(!parsed.syntax_nodes().iter().any(|node| {
        node.kind() == SyntaxNodeKind::Expression
            && parsed.source().slice(node.start(), node.end()) == Some("outer.0.inner")
    }));
}

#[test]
fn rejects_invalid_pointer_and_offset_of_macro_profile_inputs_atomically() {
    let text = r#"
fn inspect() {
    let _ = std::ptr::addr_of!(value, other);
    let _ = std::ptr::addr_of!();
    let _ = std::ptr::addr_of!(value +);
    let _ = std::mem::offset_of!(Type);
    let _ = std::mem::offset_of!(Type, field[0]);
    let _ = std::mem::offset_of!(Type, field + other);
    let _ = std::mem::offset_of!(Type, field extra);
    let _ = std::format!();
}
"#;
    let source = SourceFile::new("src/invalid_standard_macro_inputs.rs", text);
    let structural = RustParser::parse_structure(source.clone(), ParseOptions::default())
        .expect("structural parse succeeds");
    let bindings = structural
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .filter_map(|invocation| {
            let profile = match invocation.path().segments().last()?.name() {
                "addr_of" => MacroGrammar::SingleExpression,
                "offset_of" => MacroGrammar::OffsetOf,
                "format" => MacroGrammar::Format,
                _ => return None,
            };
            Some(MacroInputBinding::new(
                invocation.start()..invocation.end(),
                profile,
            ))
        })
        .collect::<Vec<_>>();
    let parsed = RustParser::parse(
        source,
        ParseOptions::default().with_macro_input_bindings(bindings),
    )
    .expect("profile parse succeeds");

    assert_eq!(
        parsed
            .syntax_nodes()
            .iter()
            .filter_map(|node| node.macro_invocation())
            .filter(|invocation| invocation.input().status() == &MacroInputStatus::InvalidGrammar)
            .count(),
        8
    );
    assert!(!parsed
        .syntax_nodes()
        .iter()
        .any(|node| node.kind() == SyntaxNodeKind::FieldPath));
}

#[test]
fn parses_empty_line_output_and_edition_specific_panic_profiles() {
    let text = r#"
fn inspect(payload: i32) {
    println!();
    eprintln!();
    panic!();
    panic!(payload);
    panic!("message");
    format!();
    format_args!();
}
"#;
    let parse_for_edition = |edition: &str| {
        let source = SourceFile::new("src/panic_profiles.rs", text);
        let structural = RustParser::parse_structure(source.clone(), ParseOptions::new(edition))
            .expect("structural parse succeeds");
        let bindings = structural
            .syntax_nodes()
            .iter()
            .filter_map(|node| node.macro_invocation())
            .filter_map(|invocation| {
                let profile = match invocation.path().segments().last()?.name() {
                    "println" | "eprintln" => MacroGrammar::FormatLine,
                    "panic" => MacroGrammar::Panic,
                    "format" | "format_args" => MacroGrammar::Format,
                    _ => return None,
                };
                Some(MacroInputBinding::new(
                    invocation.start()..invocation.end(),
                    profile,
                ))
            })
            .collect::<Vec<_>>();
        RustParser::parse(
            source,
            ParseOptions::new(edition).with_macro_input_bindings(bindings),
        )
        .expect("profile parse succeeds")
    };

    let legacy = parse_for_edition("2018");
    let legacy_statuses = legacy
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| {
            (
                legacy
                    .source()
                    .slice(invocation.start(), invocation.end())
                    .expect("call source range"),
                invocation.input().status(),
            )
        })
        .collect::<Vec<_>>();
    for (call, profile) in [
        ("println!()", MacroGrammar::FormatLine),
        ("eprintln!()", MacroGrammar::FormatLine),
        ("panic!()", MacroGrammar::Panic),
        ("panic!(payload)", MacroGrammar::Panic),
        ("panic!(\"message\")", MacroGrammar::Panic),
    ] {
        assert!(legacy_statuses.iter().any(|(text, status)| {
            text.starts_with(call) && *status == &MacroInputStatus::Parsed(profile)
        }));
    }
    assert!(legacy_statuses.iter().any(|(text, status)| {
        text.starts_with("format!()") && *status == &MacroInputStatus::InvalidGrammar
    }));
    assert!(legacy_statuses.iter().any(|(text, status)| {
        text.starts_with("format_args!()") && *status == &MacroInputStatus::InvalidGrammar
    }));
    assert!(legacy.syntax_nodes().iter().any(|node| {
        node.expression_syntax().is_some_and(|expression| {
            legacy
                .source()
                .slice(expression.bounds().start, expression.bounds().end)
                == Some("payload")
        })
    }));

    let modern = parse_for_edition("2021");
    let modern_statuses = modern
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| {
            (
                modern
                    .source()
                    .slice(invocation.start(), invocation.end())
                    .expect("call source range"),
                invocation.input().status(),
            )
        })
        .collect::<Vec<_>>();
    assert!(modern_statuses.iter().any(|(text, status)| {
        text.starts_with("panic!()") && *status == &MacroInputStatus::Parsed(MacroGrammar::Panic)
    }));
    assert!(modern_statuses.iter().any(|(text, status)| {
        text.starts_with("panic!(payload)") && *status == &MacroInputStatus::InvalidGrammar
    }));
}

#[test]
fn separates_profile_arguments_around_turbofish_type_commas() {
    let text = r#"
fn inspect(value: bool) {
    assert!(check::<Pair<Left, Right>>(value) > 0);
    let _ = vec![build::<Pair<Left, Right>>()];
}
"#;
    let source = SourceFile::new("src/turbofish_macro_arguments.rs", text);
    let structural = RustParser::parse_structure(source.clone(), ParseOptions::default())
        .expect("structural parse succeeds");
    let bindings = structural
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .filter_map(|invocation| {
            let profile = match invocation.path().segments().last()?.name() {
                "assert" => MacroGrammar::Assert,
                "vec" => MacroGrammar::Vec,
                _ => return None,
            };
            Some(MacroInputBinding::new(
                invocation.start()..invocation.end(),
                profile,
            ))
        })
        .collect::<Vec<_>>();
    let parsed = RustParser::parse(
        source,
        ParseOptions::default().with_macro_input_bindings(bindings),
    )
    .expect("profile parse succeeds");

    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert_eq!(
        parsed
            .syntax_nodes()
            .iter()
            .filter_map(|node| node.macro_invocation())
            .filter(|invocation| matches!(invocation.input().status(), MacroInputStatus::Parsed(_)))
            .count(),
        2
    );
}

#[test]
fn preserves_empty_statements_as_typed_syntax_nodes() {
    let parsed = parse(SourceFile::new(
        "src/empty_statements.rs",
        "fn inspect() { ; ; let value = 1; value }",
    ));

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert_eq!(
        parsed
            .syntax_nodes()
            .iter()
            .filter(|node| node.statement_kind() == Some(StatementSyntaxKind::Empty))
            .count(),
        2
    );
}

#[test]
fn models_braced_expression_statements_as_statements_with_block_children() {
    let parsed = parse(SourceFile::new(
        "src/block_statements.rs",
        "fn inspect() { { let first = 1; }; { let last = 2; } }",
    ));
    let statements = parsed
        .syntax_nodes()
        .iter()
        .filter(|node| node.kind() == SyntaxNodeKind::Statement)
        .filter_map(|node| node.statement_kind().map(|kind| (node, kind)))
        .filter(|(_, kind)| matches!(kind, StatementSyntaxKind::Expression { .. }))
        .collect::<Vec<_>>();

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert_eq!(statements.len(), 2);
    assert!(matches!(
        statements[0].1,
        StatementSyntaxKind::Expression {
            has_semicolon: true,
            is_tail: false
        }
    ));
    assert!(matches!(
        statements[1].1,
        StatementSyntaxKind::Expression {
            has_semicolon: false,
            is_tail: true
        }
    ));
    assert!(statements.iter().all(|(statement, _)| statement
        .children()
        .iter()
        .filter_map(|id| parsed.node(*id))
        .any(|child| child.kind() == SyntaxNodeKind::Expression)));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.kind() == SyntaxNodeKind::Block
            && node.children().iter().any(|id| {
                parsed
                    .node(*id)
                    .is_some_and(|child| child.kind() == SyntaxNodeKind::Statement)
            })
    }));
}

#[test]
fn reports_a_standalone_comma_and_recovers_at_the_next_statement() {
    let text = "fn inspect() {, let value = 1; value }";
    let parsed = parse(SourceFile::new("src/comma.rs", text));

    assert_eq!(parsed.coverage(), CoverageStatus::Partial);
    assert!(parsed.issues().iter().any(|issue| {
        issue.kind() == ParseIssueKind::UnexpectedToken
            && parsed
                .source()
                .slice(issue.start(), issue.end())
                .is_some_and(|token| token == ",")
    }));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.kind() == SyntaxNodeKind::Statement
            && parsed
                .source()
                .slice(node.start(), node.end())
                .is_some_and(|statement| statement == "let value = 1;")
    }));
}

#[test]
fn recovers_after_a_let_statement_missing_its_semicolon() {
    let text = "fn inspect() { let broken = 1 let kept = 2; kept }";
    let parsed = parse(SourceFile::new("src/let_recovery.rs", text));

    assert_eq!(parsed.coverage(), CoverageStatus::Partial);
    assert!(parsed.issues().iter().any(|issue| {
        issue.code() == ParseIssueCode::UnexpectedToken
            && issue.start() == text.find("let kept").expect("后续 let")
    }));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.kind() == SyntaxNodeKind::Statement
            && parsed
                .source()
                .slice(node.start(), node.end())
                .is_some_and(|statement| statement == "let kept = 2;")
    }));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.expression_syntax().is_some_and(|expression| {
            matches!(expression.kind(), ExpressionSyntaxKind::Path(path)
                if path.segments().first().is_some_and(|segment| segment.name() == "kept"))
        })
    }));
}

#[test]
fn recognizes_local_macro_definitions_before_later_statements() {
    let parsed = parse(SourceFile::new(
        "src/local_macro.rs",
        "fn inspect() { macro_rules! local { () => { 0 }; } let kept = 1; }",
    ));

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Partial,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed
        .syntax_nodes()
        .iter()
        .any(|node| node.kind() == SyntaxNodeKind::MacroDefinition));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.kind() == SyntaxNodeKind::Statement
            && parsed
                .source()
                .slice(node.start(), node.end())
                .is_some_and(|statement| statement == "let kept = 1;")
    }));
}

#[test]
fn statement_recovery_keeps_following_expression_after_a_match() {
    let parsed = parse(SourceFile::new(
        "src/recovery.rs",
        "fn inspect(value: u8) { match value { 0 => (), _ => 1 + 2 }; let kept = value.field?; }",
    ));

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.syntax_nodes().iter().any(|node| {
        matches!(
            node.expression_syntax().map(|syntax| syntax.kind()),
            Some(ExpressionSyntaxKind::Try(_))
        )
    }));
    assert_eq!(
        parsed
            .syntax_nodes()
            .iter()
            .filter(|node| node.kind() == SyntaxNodeKind::MatchArm)
            .count(),
        2
    );
}

#[test]
fn retains_closure_parameter_and_return_types_with_parameter_attributes() {
    let text = "fn inspect() { let callback = |#[cfg(any())] value: &Input, fallback: Output| -> Result<Output, Error> { let local = value; fallback }; }";
    let parsed = parse(SourceFile::new("src/closures.rs", text));
    let closure = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .find_map(|expression| match expression.kind() {
            ExpressionSyntaxKind::Closure {
                parameters,
                return_type,
                ..
            } => Some((parameters, return_type)),
            _ => None,
        })
        .expect("闭包语法节点");

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert_eq!(closure.0.len(), 2);
    assert_eq!(closure.0[0].attributes().len(), 1);
    assert!(matches!(
        closure.0[0].ty().map(|ty| ty.kind()),
        Some(TypeSyntaxKind::Reference { .. })
    ));
    assert!(closure.0[1].ty().is_some());
    assert!(matches!(
        closure.1.as_ref().map(|ty| ty.kind()),
        Some(TypeSyntaxKind::Path(path)) if path.segments()[0].name() == "Result"
    ));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.kind() == SyntaxNodeKind::Parameter
            && node
                .attributes()
                .iter()
                .any(|attribute| attribute.meta().normalized() == "cfg(any())")
    }));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.kind() == SyntaxNodeKind::Block
            && node
                .children()
                .iter()
                .filter_map(|id| parsed.node(*id))
                .any(|child| child.kind() == SyntaxNodeKind::Statement)
    }));
}

#[test]
fn parses_async_closure_prefixes_without_misclassifying_async_blocks() {
    let text = r#"
fn inspect() {
    let async_closure = async |value: u8| value;
    let async_move_closure = async move |value: u8| value;
    let async_zero = async || {};
    let async_move_zero = async move || {};
    let async_block = async {};
    let async_move_block = async move {};
    let block_with_closure = async { |value| value };
    let move_block_with_closure = async move { || {} };
    let ordinary_move = move |value| value;
}
"#;
    let parsed = parse(SourceFile::new("src/async_closures.rs", text));

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());

    let assert_closure = |source: &str,
                          expected_async: bool,
                          expected_move: bool,
                          expected_parameter_count: usize| {
        let expression = expression_with_text(&parsed, source);
        let ExpressionSyntaxKind::Closure {
            is_async,
            is_move,
            parameters,
            ..
        } = expression.kind()
        else {
            panic!("应解析为闭包：{source}: {:?}", expression.kind());
        };
        assert_eq!(*is_async, expected_async, "{source}");
        assert_eq!(*is_move, expected_move, "{source}");
        assert_eq!(parameters.len(), expected_parameter_count, "{source}");
        if let Some(parameter) = parameters.first() {
            assert!(parameter.pattern().is_binding(), "{source}");
            let bounds = parameter.pattern().bounds();
            assert_eq!(
                parsed.source().slice(bounds.start, bounds.end),
                Some("value")
            );
        }
    };

    assert_closure("async |value: u8| value", true, false, 1);
    assert_closure("async move |value: u8| value", true, true, 1);
    assert_closure("async || {}", true, false, 0);
    assert_closure("async move || {}", true, true, 0);
    assert_closure("|value| value", false, false, 1);
    assert_closure("|| {}", false, false, 0);
    assert_closure("move |value| value", false, true, 1);

    for source in ["async |value: u8| value", "async move |value: u8| value"] {
        let ExpressionSyntaxKind::Closure { parameters, .. } =
            expression_with_text(&parsed, source).kind()
        else {
            unreachable!();
        };
        assert!(parameters[0].ty().is_some(), "{source}");
    }

    for source in [
        "async {}",
        "async move {}",
        "async { |value| value }",
        "async move { || {} }",
    ] {
        assert!(matches!(
            expression_with_text(&parsed, source).kind(),
            ExpressionSyntaxKind::Block {
                kind: ExpressionBlockKind::Async,
                ..
            }
        ));
    }
}

#[test]
fn preserves_expression_attributes_and_marks_unstable_try_blocks_unsupported() {
    let text = r#"
fn inspect(value: Input) {
    let matched = match value {
        #![allow(dead_code)]
        #[cfg(any())] Input::Hidden => { let disabled = hidden_path; disabled }
        _ => (),
    };
    let record = Record { #[cfg(any())] field: hidden_field, visible };
    let future = async move { let inside_async = source.await; inside_async };
    let constant = const { let inside_const = 1; inside_const };
    let attempted = try { let inside_try = source?; inside_try };
    let labelled = 'scope: { let inside_label = source.field; inside_label };
    _ = (matched, record, future, constant, attempted, labelled);
}
"#;
    let parsed = parse(SourceFile::new("src/blocks.rs", text));

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Partial,
        "{:?}",
        parsed.issues()
    );
    let arm = parsed
        .syntax_nodes()
        .iter()
        .find(|node| node.kind() == SyntaxNodeKind::MatchArm)
        .expect("match arm 节点");
    assert!(
        arm.attributes()
            .iter()
            .any(|attribute| attribute.meta().normalized() == "cfg(any())"),
        "{:#?}",
        parsed.syntax_nodes()
    );
    assert!(arm
        .children()
        .iter()
        .filter_map(|id| parsed.node(*id))
        .filter(|node| node.kind() == SyntaxNodeKind::Pattern)
        .all(|node| node.attributes().is_empty()));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.kind() == SyntaxNodeKind::Expression
            && node
                .attributes()
                .iter()
                .any(|attribute| attribute.meta().normalized() == "cfg(any())")
            && parsed
                .source()
                .slice(node.start(), node.end())
                .is_some_and(|source| source == "hidden_field")
    }));
    for name in ["inside_async", "inside_const", "inside_label"] {
        assert!(
            parsed.syntax_nodes().iter().any(|node| {
                node.kind() == SyntaxNodeKind::Statement
                    && parsed
                        .source()
                        .slice(node.start(), node.end())
                        .is_some_and(|source| source.contains(name))
            }),
            "缺少 block 内语句：{name}"
        );
    }
    assert!(parsed.syntax_nodes().iter().any(|node| {
        matches!(
            node.expression_syntax().map(|expression| expression.kind()),
            Some(ExpressionSyntaxKind::LabelBlock { label, .. }) if label == "'scope"
        )
    }));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        matches!(
            node.expression_syntax().map(|expression| expression.kind()),
            Some(ExpressionSyntaxKind::Underscore)
        )
    }));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        matches!(
            node.expression_syntax().map(|expression| expression.kind()),
            Some(ExpressionSyntaxKind::Unsupported(
                ExpressionUnsupportedKind::TryBlock
            ))
        )
    }));
    assert!(parsed
        .issues()
        .iter()
        .any(|issue| issue.kind() == ParseIssueKind::UnsupportedSyntax));
}

#[test]
fn unary_operators_bind_more_tightly_than_type_casts() {
    let parsed = parse(SourceFile::new(
        "src/precedence.rs",
        "fn inspect(value: i32) { let cast = -value as i64; }",
    ));
    let cast = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .find(|expression| {
            matches!(expression.kind(), ExpressionSyntaxKind::Cast { .. })
                && parsed
                    .source()
                    .slice(expression.bounds().start, expression.bounds().end)
                    .is_some_and(|source| source == "-value as i64")
        })
        .expect("cast expression");

    assert!(matches!(
        cast.kind(),
        ExpressionSyntaxKind::Cast { expression, .. }
            if matches!(expression.kind(), ExpressionSyntaxKind::Unary { operator, .. } if *operator == UnaryOperator::Negate)
    ));
}

#[test]
fn preserves_expression_attribute_ranges_and_recovers_match_arms_locally() {
    let text = "fn inspect(value: i32) { let block = #[cfg(any())] { value }; match value { 0 => 1 +, 1 => 2, _ => 3 }; let kept = 4; }";
    let parsed = parse(SourceFile::new("src/arm_recovery.rs", text));
    let attribute_start = text.find("#[cfg(any())]").expect("外层表达式属性");
    let attributed_expression = parsed.syntax_nodes().iter().find_map(|node| {
        let expression = node.expression_syntax()?;
        (expression.attributes().len() == 1).then_some(expression)
    });

    assert!(
        attributed_expression.is_some(),
        "issues: {:?}",
        parsed.issues()
    );
    let attributed_expression = attributed_expression.expect("属性表达式");
    assert_eq!(attributed_expression.bounds().start, attribute_start);
    assert!(text
        .get(attributed_expression.bounds())
        .is_some_and(|expression| expression.starts_with("#[cfg(any())]")));
    let parsed_match = parsed.syntax_nodes().iter().find_map(|node| {
        node.expression_syntax()
            .and_then(|expression| match expression.kind() {
                ExpressionSyntaxKind::Match { arms, .. } => Some(arms),
                _ => None,
            })
    });

    assert_eq!(parsed.coverage(), CoverageStatus::Partial);
    assert_eq!(parsed_match.map(Vec::len), Some(3));
    assert!(parsed
        .issues()
        .iter()
        .any(|issue| { issue.code() == ParseIssueCode::UnexpectedToken }));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.kind() == SyntaxNodeKind::Statement
            && parsed
                .source()
                .slice(node.start(), node.end())
                .is_some_and(|statement| statement == "let kept = 4;")
    }));
    for node in parsed.syntax_nodes() {
        if let Some(parent) = node.parent().and_then(|id| parsed.node(id)) {
            assert!(
                parent.start() <= node.start() && node.end() <= parent.end(),
                "父节点 {:?} {}..{} 未包含子节点 {:?} {}..{}",
                parent.kind(),
                parent.start(),
                parent.end(),
                node.kind(),
                node.start(),
                node.end()
            );
        }
    }
}

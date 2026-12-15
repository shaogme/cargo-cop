use cop_syntax::{
    ExpressionSyntax, ExpressionSyntaxKind, ParseIssueCode, ParseIssueKind, ParseOptions,
    ParseOutput, RustParser, SourceFile, SyntaxNode, SyntaxNodeKind,
};

fn parse(text: &str) -> ParseOutput {
    RustParser::parse(
        SourceFile::new("src/lib.rs", text),
        ParseOptions::new("2024"),
    )
    .expect("parser diagnostics render")
}

fn both_parses(text: &str) -> [ParseOutput; 2] {
    let structural = RustParser::parse_structure(
        SourceFile::new("src/lib.rs", text),
        ParseOptions::new("2024"),
    )
    .expect("structural parse");
    [structural, parse(text)]
}

fn expression<'a>(parsed: &'a ParseOutput, snippet: &str) -> &'a SyntaxNode {
    parsed
        .syntax_nodes()
        .iter()
        .find(|node| {
            node.expression_syntax().is_some()
                && parsed.source().slice(node.start(), node.end()) == Some(snippet)
        })
        .unwrap_or_else(|| panic!("missing expression: {snippet}"))
}

fn assert_open(text: &str, range: &ExpressionSyntax, expected: &str) {
    assert_eq!(&text[range.bounds()], expected);
    let ExpressionSyntaxKind::Range {
        start,
        end: None,
        inclusive: false,
    } = range.kind()
    else {
        panic!("unexpected range: {range:?}");
    };
    let start_text = start.as_ref().map(|expr| &text[expr.bounds()]);
    assert_eq!(start_text, (expected != "..").then_some("0"));
}

#[test]
fn open_ranges_stop_before_the_control_body() {
    for header in [
        "for _ in 0.. {}",
        "match 0.. { _ => () }",
        "match .. { _ => () }",
    ] {
        let text = format!("pub fn f() {{ {header} }}");
        for parsed in both_parses(&text) {
            assert!(parsed.issues().is_empty(), "{text}: {:?}", parsed.issues());
            match expression(&parsed, header)
                .expression_syntax()
                .unwrap()
                .kind()
            {
                ExpressionSyntaxKind::For { iterator, body, .. } => {
                    assert_open(&text, iterator, "0..");
                    assert_eq!(&text[body.clone()], "{}");
                }
                ExpressionSyntaxKind::Match { scrutinee, arms } => {
                    let expected = if header.starts_with("match 0") {
                        "0.."
                    } else {
                        ".."
                    };
                    assert_open(&text, scrutinee, expected);
                    assert_eq!(arms.len(), 1);
                    assert_eq!(&text[arms[0].body().bounds()], "()");
                }
                other => panic!("unexpected header: {other:?}"),
            }
        }
    }
}

#[test]
fn following_block_remains_a_sibling_of_the_loop() {
    let text = "pub fn f() { for _ in 0.. {break;} {} }";
    for parsed in both_parses(text) {
        assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
        let loop_node = expression(&parsed, "for _ in 0.. {break;}");
        let ExpressionSyntaxKind::For { iterator, body, .. } =
            loop_node.expression_syntax().unwrap().kind()
        else {
            panic!("for expression");
        };
        assert_open(text, iterator, "0..");
        assert_eq!(&text[body.clone()], "{break;}");
        let exit = expression(&parsed, "break");
        assert!(body.contains(&exit.start()));
        let following = expression(&parsed, "{}");
        assert!(loop_node.end() < following.start());
        let parent_block = |node: &SyntaxNode| {
            let mut parent = node.parent().and_then(|id| parsed.node(id)).unwrap();
            while parent.kind() != SyntaxNodeKind::Block {
                parent = parsed.node(parent.parent().unwrap()).unwrap();
            }
            parent.id()
        };
        assert_eq!(parent_block(loop_node), parent_block(following));
        assert_ne!(parent_block(loop_node), parent_block(exit));
    }
}

#[test]
fn explicit_range_end_blocks_remain_expressions() {
    for text in [
        "pub fn f() { let _ = 0..{3}; }",
        "pub fn f() { for _ in (0..{3}) {} }",
    ] {
        let parsed = parse(text);
        assert!(parsed.issues().is_empty(), "{text}: {:?}", parsed.issues());
        assert!(parsed.syntax_nodes().iter().any(|node| {
            matches!(node.expression_syntax().map(|expr| expr.kind()),
                Some(ExpressionSyntaxKind::Range { end: Some(end), .. }) if &text[end.bounds()] == "{3}")
        }), "{text}");
    }
}

#[test]
fn incomplete_inclusive_ranges_report_the_operator_once_and_preserve_the_next_statement() {
    for statement in [
        "let _ = 0..=;",
        "let _ = ..=;",
        "let _ = (0..=);",
        "let _ = (..=, 1);",
        "for _ in 0..= {1} {}",
        "match ..= { _ => () }",
    ] {
        let text = format!("pub fn f() {{ {statement} let _ = 42; }}");
        for parsed in both_parses(&text) {
            let [issue] = parsed.issues() else {
                panic!("{text}: {:?}", parsed.issues());
            };
            assert_eq!(issue.kind(), ParseIssueKind::UnexpectedToken);
            assert_eq!(issue.code(), ParseIssueCode::MissingInclusiveRangeEnd);
            assert_eq!(&text[issue.start()..issue.end()], "..=", "{text}");
            assert!(!parsed.syntax_nodes().iter().any(|node| {
                matches!(
                    node.expression_syntax().map(|expr| expr.kind()),
                    Some(ExpressionSyntaxKind::Range {
                        inclusive: true,
                        end: None,
                        ..
                    })
                )
            }));
            expression(&parsed, "42");
        }
    }
}

#[test]
fn comments_labels_and_nested_blocks_do_not_extend_the_range_span() {
    let text = "pub fn f() { 'outer: for step in 0.. /* body */\n { if step == 0 { break 'outer; } } let _ = 42; }";
    for parsed in both_parses(text) {
        assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
        let (iterator, body) = parsed
            .syntax_nodes()
            .iter()
            .find_map(|node| match node.expression_syntax()?.kind() {
                ExpressionSyntaxKind::For {
                    label: Some(_),
                    iterator,
                    body,
                    ..
                } => Some((iterator, body)),
                _ => None,
            })
            .expect("labelled loop");
        assert_open(text, iterator, "0..");
        assert_eq!(&text[body.clone()], "{ if step == 0 { break 'outer; } }");
        assert!(body.contains(&expression(&parsed, "break 'outer").start()));
        assert!(body.end < expression(&parsed, "42").start());
    }
}

#[test]
fn grouped_expressions_reset_the_header_restriction_and_keep_range_precedence() {
    for (header, endpoint) in [
        ("for _ in 0..3 {}", "3"),
        ("for _ in 0..1+2*3 {}", "1+2*3"),
        ("for _ in {0..3} {}", "3"),
        ("for _ in 0..({3}) {}", "({3})"),
        ("for _ in 0..=({3}) {}", "({3})"),
        ("for _ in 0..const {3} {}", "const {3}"),
        ("for _ in [0..{3}] {}", "{3}"),
        ("for _ in Some(0..{3}) {}", "{3}"),
        ("match [1,2,3][..{3}] { _ => () }", "{3}"),
        ("match (..={3}) { _ => () }", "{3}"),
        ("let _ = ..{3};", "{3}"),
        ("let _ = 0..={3};", "{3}"),
    ] {
        let text = format!("pub fn f() {{ {header} }}");
        for parsed in both_parses(&text) {
            assert!(parsed.issues().is_empty(), "{text}: {:?}", parsed.issues());
            let range = parsed
                .syntax_nodes()
                .iter()
                .filter_map(|node| node.expression_syntax())
                .find_map(|expr| match expr.kind() {
                    ExpressionSyntaxKind::Range {
                        end: Some(end),
                        inclusive,
                        ..
                    } => Some((end, *inclusive)),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing range endpoint: {text}"));
            assert_eq!(&text[range.0.bounds()], endpoint);
            assert_eq!(range.1, header.contains("..="));
        }
    }
}

#[test]
fn other_control_operands_can_still_start_with_blocks() {
    for statement in [
        "for _ in (0..) {break;}",
        "match {0..} { _ => () }",
        "if let _ = (0..) {}",
        "while let _ = (0..) {break;}",
        "let _ = loop { break { 1 }; };",
        "return { 1 };",
    ] {
        let text = format!("pub fn f() {{ {statement} }}");
        for parsed in both_parses(&text) {
            assert!(parsed.issues().is_empty(), "{text}: {:?}", parsed.issues());
            if statement.contains("{ 1 }") {
                assert!(parsed.syntax_nodes().iter().any(|node| {
                    matches!(node.expression_syntax().map(|expr| expr.kind()),
                        Some(ExpressionSyntaxKind::Break { value: Some(value), .. } | ExpressionSyntaxKind::Return(Some(value))) if &text[value.bounds()] == "{ 1 }")
                }));
            }
        }
    }
}

#[test]
fn incomplete_control_headers_and_invalid_let_conditions_still_fail() {
    for statement in [
        "for _ in 0..",
        "for _ in 0.. {]",
        "match 0..",
        "match .. ()",
        "let _ = 0 + ;",
        "if let _ = 0.. {}",
        "while let _ = 0.. {break;}",
    ] {
        let text = format!("pub fn f() {{ {statement} }}");
        assert!(!parse(&text).issues().is_empty(), "{text}");
    }
}

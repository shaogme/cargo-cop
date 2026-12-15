use cop_syntax::{
    ExpressionSyntaxKind, ParseIssueCode, ParseIssueKind, ParseOptions, ParseOutput, RustParser,
    SourceFile,
};

fn parse(text: &str) -> ParseOutput {
    RustParser::parse(
        SourceFile::new("src/lib.rs", text),
        ParseOptions::new("2024"),
    )
    .expect("parser diagnostics render")
}

// Characterize the bug until control headers stop reserving a second body.
#[test]
fn open_range_consumes_the_control_body() {
    for text in [
        "pub fn f() { for _ in 0.. {} }",
        "pub fn f() { match 0.. { _ => () } }",
        "pub fn f() { match .. { _ => () } }",
    ] {
        let parsed = parse(text);
        let [issue] = parsed.issues() else {
            panic!("{text}: {:?}", parsed.issues());
        };
        let after_body = text.strip_suffix(" }").unwrap().len();
        assert_eq!(issue.kind(), ParseIssueKind::UnexpectedToken);
        assert_eq!(issue.code(), ParseIssueCode::UnexpectedEof);
        assert_eq!(issue.start()..issue.end(), after_body..after_body, "{text}");
    }
}

#[test]
fn following_block_masks_the_wrong_iterator_end() {
    let text = "pub fn f() { for _ in 0.. {break;} {} }";
    let parsed = parse(text);
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    let (iterator, body) = parsed
        .syntax_nodes()
        .iter()
        .find_map(|node| match node.expression_syntax()?.kind() {
            ExpressionSyntaxKind::For { iterator, body, .. } => Some((iterator, body)),
            _ => None,
        })
        .expect("for expression");
    assert_eq!(&text[iterator.bounds()], "0.. {break;}");
    assert_eq!(&text[body.clone()], "{}");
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

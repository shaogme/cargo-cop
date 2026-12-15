//! Characterization, not the desired post-fix diagnostics. The small sources
//! below also compile together as src/lib.rs with tokio 1.54.1 (macros, rt).
use cop_syntax::{
    MacroAnalysisCoverage, MacroInputLimit, MacroInputParseResult, MacroParserProfile,
    MacroProfileBinding, ParseIssueCode, ParseOptions, ParseOutput, RustParser, SourceFile,
    TokioMacroProfile,
};

use MacroInputLimit::{ControlFlow, FeatureVariant, FileRead, LocalBinding};
use MacroParserProfile::{SingleTrailing, Tokio};
use TokioMacroProfile::{Join, Pin, Select};

const STR: &str = r#"pub const TEXT: &str = include_str!("lib.rs");"#;
const BYTES: &str = r#"pub fn data() -> &'static [u8] { include_bytes!("lib.rs") }"#;
const PIN: &str = "pub async fn pin_query() { let query = async {}; tokio::pin!(query); }";
const JOIN: &str = "pub async fn both() { let _ = tokio::join!(async {}, async {},); }";
const SELECT: &str = "pub async fn poll() { loop { tokio::select! { x = async {} => break x, _ = async {} => {} } } }";
const ADJACENT: &str =
    "pub async fn two() { tokio::select! { _ = async {} => {} _ = async {} => {} } }";
const SELECT_LIMITS: &[MacroInputLimit] = &[ControlFlow, LocalBinding, FeatureVariant];

// cop-syntax deliberately does not resolve identities. Mirror the audited
// catalog's grammar and effects explicitly, independently of the Cargo cache.
fn parse(text: &str, profile: MacroParserProfile, limits: &[MacroInputLimit]) -> ParseOutput {
    let source = SourceFile::new("src/lib.rs", text);
    let structure = RustParser::parse_structure(source.clone(), ParseOptions::new("2024")).unwrap();
    let mut calls = structure
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation());
    let call = calls.next().expect("one macro");
    assert!(calls.next().is_none());
    let binding = MacroProfileBinding::new(call.start()..call.end(), profile)
        .with_coverage_limits(limits.to_vec());
    RustParser::parse(
        source,
        ParseOptions::new("2024").with_macro_input_bindings(vec![binding]),
    )
    .unwrap()
}

fn assert_parsed_but_reported_opaque(
    text: &str,
    profile: MacroParserProfile,
    limits: &[MacroInputLimit],
) {
    let output = parse(text, profile, limits);
    let call = output
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .unwrap();
    assert_eq!(
        call.input().status(),
        &MacroInputParseResult::Parsed(profile)
    );
    assert_eq!(
        call.analysis_coverage(),
        &MacroAnalysisCoverage::Limited(limits.to_vec())
    );
    assert!(
        output.syntax_nodes().iter().any(|node| {
            node.expression_syntax().is_some()
                && node.start() > call.start()
                && node.end() < call.end()
        }),
        "input expression not retained: {text}"
    );
    let [issue] = output.issues() else {
        panic!("unexpected issues: {:?}", output.issues());
    };
    assert_eq!(issue.code(), ParseIssueCode::OpaqueMacroInput);
    assert_eq!(issue.start()..issue.end(), call.start()..call.end());
}

#[test]
fn include_str_tracks_file_read() {
    assert_parsed_but_reported_opaque(STR, SingleTrailing, &[FileRead]);
}

#[test]
fn include_bytes_tracks_file_read() {
    assert_parsed_but_reported_opaque(BYTES, SingleTrailing, &[FileRead]);
}

#[test]
fn pin_tracks_binding_and_feature() {
    assert_parsed_but_reported_opaque(PIN, Tokio(Pin), &[LocalBinding, FeatureVariant]);
}

#[test]
fn join_tracks_feature() {
    assert_parsed_but_reported_opaque(JOIN, Tokio(Join), &[FeatureVariant]);
}

#[test]
fn select_tracks_branch_effects() {
    assert_parsed_but_reported_opaque(SELECT, Tokio(Select), SELECT_LIMITS);
}

#[test]
fn select_rejects_adjacent_block_handlers_but_accepts_a_comma() {
    let output = parse(ADJACENT, Tokio(Select), SELECT_LIMITS);
    let call = output
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .unwrap();
    assert_eq!(
        call.input().status(),
        &MacroInputParseResult::InvalidGrammar
    );
    let [issue] = output.issues() else {
        panic!("unexpected issues: {:?}", output.issues());
    };
    assert_eq!(issue.code(), ParseIssueCode::InvalidMacroGrammar);
    assert_eq!(issue.start()..issue.end(), call.input().bounds());
    let separated = ADJACENT.replace("=> {} _", "=> {}, _");
    assert_parsed_but_reported_opaque(&separated, Tokio(Select), SELECT_LIMITS);
}

fn assert_invalid(text: &str, profile: TokioMacroProfile) {
    let output = parse(text, Tokio(profile), &[]);
    let call = output
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .unwrap();
    assert_eq!(
        call.input().status(),
        &MacroInputParseResult::InvalidGrammar,
        "{text}"
    );
    let [issue] = output.issues() else {
        panic!("unexpected issues: {:?}", output.issues());
    };
    assert_eq!(issue.code(), ParseIssueCode::InvalidMacroGrammar);
}

#[test]
fn select_rejects_adjacent_guarded_blocks_and_block_then_else() {
    assert_invalid(
        "async fn f() { tokio::select! { _ = async {}, if true => {} _ = async {} => {} } }",
        Select,
    );
    assert_invalid(
        "async fn f() { tokio::select! { _ = async {} => {} else => {} } }",
        Select,
    );
}

#[test]
fn select_misses_a_missing_comma_before_the_guard() {
    // Tokio rejects this input, but the current parser accepts it.
    assert_parsed_but_reported_opaque(
        "async fn f() { tokio::select! { _ = async {} if true => {} } }",
        Tokio(Select),
        SELECT_LIMITS,
    );
}

#[test]
fn biased_is_misread_as_a_mode_without_a_semicolon() {
    assert_invalid(
        "async fn f() { tokio::select! { biased = async {} => biased } }",
        Select,
    );
    assert_invalid(
        "async fn f() { let biased = async {}; let _ = tokio::join!(biased); }",
        Join,
    );
    assert_invalid("async fn f() { let biased = async { Ok::<(), ()>(()) }; let _ = tokio::try_join!(biased); }", TokioMacroProfile::TryJoin);
}

#[test]
fn malformed_arms_and_non_block_missing_separators_stay_invalid() {
    for body in [
        "_ = async {} => () _ = async {} => ()",
        "_ = async {} => {},, _ = async {} => {}",
        "_ = async {} => {}, else => {}, else => {}",
        "else => {}, _ = async {} => {}",
        "_ = async {} =>",
        "_ = => {}",
    ] {
        let text = format!("async fn f() {{ tokio::select! {{ {body} }} }}");
        assert_invalid(&text, Select);
    }
}

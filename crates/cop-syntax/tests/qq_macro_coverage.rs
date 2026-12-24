use cop_syntax::{
    CoverageStatus, MacroAnalysisCoverage, MacroInputLimit, MacroInputParseResult,
    MacroParserProfile, MacroProfileBinding, ParseIssueCode, ParseOptions, ParseOutput, RustParser,
    SourceFile, TokioMacroProfile,
};

use MacroInputLimit::{ControlFlow, FeatureVariant, FileRead, LocalBinding};
use MacroParserProfile::{SingleTrailing, Tokio};
use TokioMacroProfile::{Join, Pin, Select, SelectCfg};

const STR: &str = r#"pub const TEXT: &str = include_str!("lib.rs");"#;
const BYTES: &str = r#"pub fn data() -> &'static [u8] { include_bytes!("lib.rs") }"#;
const PIN: &str = "pub async fn pin_query() { let query = async {}; tokio::pin!(query); }";
const JOIN: &str = "pub async fn both() { let _ = tokio::join!(async {}, async {},); }";
const SELECT: &str = "pub async fn poll() { loop { tokio::select! { x = async {} => break x, _ = async {} => {} } } }";
const ADJACENT: &str =
    "pub async fn two() { tokio::select! { _ = async {} => {} _ = async {} => {} } }";
const SELECT_LIMITS: &[MacroInputLimit] = &[ControlFlow, FeatureVariant];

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

fn assert_parsed(text: &str, profile: MacroParserProfile, limits: &[MacroInputLimit]) {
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
    let fragment = output
        .syntax_nodes()
        .iter()
        .find(|node| {
            node.expression_syntax().is_some()
                && node.start() > call.start()
                && node.end() < call.end()
        })
        .unwrap();
    assert!(output.is_supported_range(fragment.start(), fragment.end()));
    if limits == [FileRead] {
        assert!(output.issues().is_empty());
        assert_eq!(output.coverage(), CoverageStatus::Complete);
    } else {
        let [issue] = output.issues() else {
            panic!("unexpected issues for {text}: {:?}", output.issues());
        };
        assert_eq!(issue.code(), ParseIssueCode::MacroExpansionLimited);
        assert_eq!(issue.start()..issue.end(), call.start()..call.end());
        assert_eq!(output.coverage(), CoverageStatus::Partial);
    }
}

#[test]
fn include_str_tracks_file_read() {
    assert_parsed(STR, SingleTrailing, &[FileRead]);
}

#[test]
fn include_bytes_tracks_file_read() {
    assert_parsed(BYTES, SingleTrailing, &[FileRead]);
}

#[test]
fn pin_tracks_binding_without_macros_feature() {
    assert_parsed(PIN, Tokio(Pin), &[LocalBinding]);
}

#[test]
fn join_tracks_feature() {
    assert_parsed(JOIN, Tokio(Join), &[FeatureVariant]);
}

#[test]
fn select_tracks_branch_effects() {
    assert_parsed(SELECT, Tokio(Select), SELECT_LIMITS);
}

#[test]
fn select_cfg_arms_are_only_accepted_by_the_newer_audited_profile() {
    let text =
        "async fn poll() { tokio::select! { #[cfg(any())] _ = async {} => {}, else => {} } }";
    assert_parsed(text, Tokio(SelectCfg), SELECT_LIMITS);
    assert_invalid(text, Select);
}

#[test]
fn select_accepts_adjacent_block_handlers_with_or_without_comma() {
    for text in [ADJACENT.to_owned(), ADJACENT.replace("=> {} _", "=> {}, _")] {
        assert_parsed(&text, Tokio(Select), SELECT_LIMITS);
        let output = parse(&text, Tokio(Select), SELECT_LIMITS);
        assert_eq!(
            output
                .syntax_nodes()
                .iter()
                .filter(|node| node.pattern_syntax().is_some())
                .count(),
            2
        );
    }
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
fn select_preserves_guards_else_blocks_and_fragment_boundaries() {
    for arms in [
        "_ = async {}, if true => {} _ = async {} => {}",
        "_ = async {} => {} else => {}",
        "else => {},",
        "biased; _ = async {}, if true => {} else => {}",
        "biased = async {} => biased",
        "r#biased = async {} => r#biased",
        "Some(value @ (1 | 2)) = make::<Vec<(i32, i32)>, Vec<Vec<i32>>>(), if check(0, 1) => { use_value(value); } else => {}",
        "_ = async {} => |a: i32, b: i32| a + b,",
        "_ = async {} => if true { () } else { () }, _ = async {} => ()",
    ] {
        let text = format!("async fn f() {{ let _ = tokio::select! {{ {arms} }}; }}");
        assert_parsed(&text, Tokio(Select), SELECT_LIMITS);
    }
}

#[test]
fn select_requires_a_comma_before_the_guard() {
    assert_invalid(
        "async fn f() { tokio::select! { _ = async {} if true => {} } }",
        Select,
    );
}

#[test]
fn join_only_treats_biased_followed_by_semicolon_as_a_mode() {
    for (name, profile) in [("join", Join), ("try_join", TokioMacroProfile::TryJoin)] {
        for input in ["biased", "r#biased", "biased; async {}", "", "biased;"] {
            let text = format!("async fn f() {{ let _ = tokio::{name}!({input}); }}");
            let output = parse(&text, Tokio(profile), &[]);
            assert!(output.issues().is_empty(), "{text}: {:?}", output.issues());
            assert_eq!(
                output
                    .syntax_nodes()
                    .iter()
                    .find_map(|node| node.macro_invocation())
                    .unwrap()
                    .input()
                    .status(),
                &MacroInputParseResult::Parsed(Tokio(profile))
            );
        }
    }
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
        "_ = async {}, true => {}",
        "_ = async {}, if => {}",
        "_ = async {} => async {} _ = async {} => {}",
        "_ = async {} => ({} ) _ = async {} => {}",
        "",
        "biased;",
    ] {
        let text = format!("async fn f() {{ tokio::select! {{ {body} }} }}");
        assert_invalid(&text, Select);
    }
}

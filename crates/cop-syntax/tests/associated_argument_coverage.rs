use cop_syntax::{
    CoverageStatus, ParseIssueCode, ParseOptions, ParseOutput, RustParser, SourceFile,
};

fn parse(source: &str) -> ParseOutput {
    RustParser::parse(
        SourceFile::new("src/lib.rs", source),
        ParseOptions::new("2024"),
    )
    .expect("catalog messages render")
}

// Characterize the current coverage gap. Replace these expectations with
// structural assertions for associated bounds when the grammar is fixed.
fn expect_unexpected_token(source: &str, marker: &str) {
    let offset = source.find(marker).expect("marker in fixture");
    let parsed = parse(source);
    assert_eq!(parsed.coverage(), CoverageStatus::Partial, "{source}");
    let [issue] = parsed.issues() else {
        panic!("expected one issue for {source}: {:?}", parsed.issues());
    };
    assert_eq!(issue.code(), ParseIssueCode::UnexpectedToken, "{source}");
    assert_eq!(issue.start()..issue.end(), offset..offset + 1, "{source}");
}

#[test]
fn reproduces_associated_bound_without_equality() {
    expect_unexpected_token("pub trait T: Iterator<Item: Copy> {}", ": Copy");
}

#[test]
fn reproduces_recover_build_with_two_equalities_and_one_bound() {
    let source = r#"pub trait RecoverBuild { type Partial; type Remaining; type Failed; }
pub trait TryFromIterIn: Sized {
    type Item;
    type Error<I: Iterator<Item = Self::Item>>: RecoverBuild<Partial = Self, Remaining = I, Failed: Into<Option<Self::Item>>>;
}"#;
    expect_unexpected_token(source, ": Into");
}

#[test]
fn accepts_nested_equality_with_the_same_closing_angles() {
    let source = r#"pub trait RecoverBuild { type Partial; type Remaining; type Failed; }
pub trait TryFromIterIn: Sized {
    type Item;
    type Error<I: Iterator<Item = Self::Item>>: RecoverBuild<Partial = Self, Remaining = I, Failed = Option<Option<Self::Item>>>;
}"#;
    let parsed = parse(source);
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert_eq!(parsed.coverage(), CoverageStatus::Complete);
}

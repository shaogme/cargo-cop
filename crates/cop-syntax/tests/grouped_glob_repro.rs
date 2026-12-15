use cop_syntax::{
    CoverageStatus, ParseIssueKind, ParseOptions, ParseOutput, RustParser, SourceFile,
};

fn parse(text: &str) -> ParseOutput {
    RustParser::parse(SourceFile::new("src/lib.rs", text), ParseOptions::default())
        .expect("catalog messages render")
}

const GROUPED: &[&str] = &[
    "use std::{*};",
    "use core::option::Option::{self, *};",
    "use core::{fmt, option::{Option::{self, *},}, result::Result};",
    "fn f() { use core::option::Option::{self, *}; }",
];

#[test]
fn isolates_the_grouped_glob_from_direct_globs_and_named_siblings() {
    for text in [
        "use core::option::Option::*;",
        "use core::option::Option::{self, Some};",
    ] {
        let parsed = parse(text);
        assert_eq!(parsed.coverage(), CoverageStatus::Complete, "{text}");
        assert_eq!(
            parsed
                .syntax_nodes()
                .iter()
                .filter_map(|node| node.use_tree())
                .filter(|tree| tree.is_glob())
                .count(),
            usize::from(text.contains('*')),
            "{text}"
        );
    }
}

// Characterizes the bug only. Remove this test and enable the contract below together.
#[test]
fn currently_rejects_a_glob_whose_path_is_inherited() {
    for &text in GROUPED {
        let parsed = parse(text);
        assert_eq!(parsed.coverage(), CoverageStatus::Partial, "{text}");
        let [issue] = parsed.issues() else {
            panic!("expected one local issue for {text}: {:?}", parsed.issues());
        };
        assert_eq!(issue.kind(), ParseIssueKind::UnexpectedToken, "{text}");
        assert_eq!(&text[issue.start()..issue.end()], "*", "{text}");
    }
}

#[test]
#[ignore = "red until item and block use trees accept inherited glob prefixes"]
fn grouped_globs_should_be_supported_and_keep_the_local_star_span() {
    for &text in GROUPED {
        let parsed = parse(text);
        assert_eq!(parsed.coverage(), CoverageStatus::Complete, "{text}");
        assert!(parsed.issues().is_empty(), "{text}");
        let spans: Vec<_> = parsed
            .syntax_nodes()
            .iter()
            .filter(|node| node.use_tree().is_some_and(|tree| tree.is_glob()))
            .map(|node| &text[node.start()..node.end()])
            .collect();
        assert_eq!(spans, ["*"], "{text}");
    }
}

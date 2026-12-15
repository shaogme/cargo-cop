use cop_syntax::{
    CoverageStatus, ItemSyntaxKind, ParseIssueKind, ParseOptions, ParseOutput, RustParser,
    SourceFile, UseTreeTail,
};

const GROUPED: &[&str] = &[
    "use std::{*};",
    "use core::option::Option::{self, *};",
    "use core::{fmt, option::{Option::{self, *},}, result::Result};",
    "fn f() { use core::option::Option::{self, *}; }",
];

fn parse(text: &str) -> ParseOutput {
    RustParser::parse(SourceFile::new("src/lib.rs", text), ParseOptions::default())
        .expect("catalog messages render")
}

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

#[test]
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

fn in_both_scopes(import: &str) -> [String; 2] {
    [
        format!("use {import};"),
        format!("fn f() {{ use {import}; }}"),
    ]
}

#[test]
fn groups_have_delimiters_not_bindings_and_star_paths_stay_local() {
    for import in [
        "std::{*}",
        "core::option::Option::{{*}}",
        "core::{fmt, option::{Option::{self as Alias, /* sibling */ *,},}, result::Result}",
        "crate::r#type::{*}",
        "::core::{option::Option::{*}}",
        "super::{#[cfg(unix)] *, Other as _}",
        "self::{*, Child as r#type}",
    ] {
        for text in in_both_scopes(import) {
            let parsed = parse(&text);
            assert_eq!(parsed.coverage(), CoverageStatus::Complete, "{text}");
            let mut glob_count = 0;
            for node in parsed.syntax_nodes() {
                let Some(tree) = node.use_tree() else {
                    continue;
                };
                match tree.tail() {
                    UseTreeTail::Group { braces } => {
                        assert!(tree.is_group());
                        assert!(!tree.is_import_leaf());
                        assert!(text[braces.clone()].starts_with('{'));
                        assert_eq!(braces.end, node.end());
                    }
                    UseTreeTail::Glob { star } => {
                        glob_count += 1;
                        assert!(tree.is_import_leaf());
                        assert!(tree.path().is_empty());
                        assert_eq!(&text[star.clone()], "*");
                        assert!(tree.alias().is_none());
                    }
                    UseTreeTail::Name { alias } => {
                        assert_eq!(tree.alias(), alias.as_deref());
                        assert!(tree.is_import_leaf());
                    }
                }
            }
            assert_eq!(glob_count, 1, "{text}");
        }
    }
}

#[test]
fn empty_groups_do_not_produce_leaves() {
    for import in ["{}", "core::option::Option::{}", "{core::{}, std::{{}},}"] {
        for text in in_both_scopes(import) {
            let parsed = parse(&text);
            assert_eq!(parsed.coverage(), CoverageStatus::Complete, "{text}");
            let trees = parsed
                .syntax_nodes()
                .iter()
                .filter_map(|node| node.use_tree());
            assert!(trees.clone().any(|tree| tree.is_group()));
            assert!(trees.clone().all(|tree| !tree.is_import_leaf()));
        }
    }
}

#[test]
fn visibility_and_attributes_do_not_change_prefix_inheritance() {
    for visibility in ["pub", "pub(crate)"] {
        let text = format!("#[cfg(any())] {visibility} use crate::a::{{self as Alias, *}};");
        let parsed = parse(&text);
        assert_eq!(parsed.coverage(), CoverageStatus::Complete, "{text}");
        let trees = parsed
            .syntax_nodes()
            .iter()
            .filter_map(|node| node.use_tree());
        assert_eq!(
            trees
                .clone()
                .filter_map(|tree| tree.alias())
                .collect::<Vec<_>>(),
            ["Alias"]
        );
        assert_eq!(trees.filter(|tree| tree.is_glob()).count(), 1);
    }
}

#[test]
fn malformed_trees_publish_no_siblings_and_recover_at_the_next_statement() {
    for (import, bad) in [
        ("*", "*"),
        ("{*}", "*"),
        ("{{*}}", "*"),
        ("::*", "*"),
        ("::{*}", "*"),
        ("a::{::*}", "*"),
        ("a*", "*"),
        ("a{b}", "{"),
        ("a::* as Alias", "as"),
        ("a::{b, * as Alias}", "as"),
        ("a::{b, *::c}", "::"),
        ("a::{b, *{c}}", "{"),
        ("a::{,}", ","),
        ("a::{b,,*}", ","),
        ("a::{b *}", "*"),
        ("a::{b, c::}", "::"),
        ("a::{b, c as self}", "self"),
        ("a::{b} as Alias", "as"),
    ] {
        let body = format!("use {import}; struct Kept;");
        for text in [body.clone(), format!("fn f() {{ {body} }}")] {
            let parsed = parse(&text);
            assert_eq!(parsed.coverage(), CoverageStatus::Partial, "{text}");
            let [issue] = parsed.issues() else {
                panic!("expected one local issue for {text}: {:?}", parsed.issues());
            };
            assert_eq!(issue.kind(), ParseIssueKind::UnexpectedToken, "{text}");
            assert_eq!(&text[issue.start()..issue.end()], bad, "{text}");
            assert!(
                !parsed
                    .syntax_nodes()
                    .iter()
                    .any(|node| node.use_tree().is_some()),
                "{text}"
            );
            assert_kept(&parsed, &text);
        }
    }
}

#[test]
fn missing_semicolon_does_not_swallow_a_following_declaration() {
    for text in [
        "use a::{*} struct Kept;",
        "fn f() { use a::{*} struct Kept; }",
    ] {
        let parsed = parse(text);
        assert_eq!(parsed.issues().len(), 1, "{text}");
        assert!(!parsed
            .syntax_nodes()
            .iter()
            .any(|node| node.use_tree().is_some()));
        assert_kept(&parsed, text);
    }
}

fn assert_kept(parsed: &ParseOutput, text: &str) {
    assert!(
        parsed.syntax_nodes().iter().any(|node| {
            node.item_syntax().is_some_and(
                |item| matches!(item.kind(), ItemSyntaxKind::Struct(Some(name)) if name == "Kept"),
            )
        }),
        "{text}"
    );
}

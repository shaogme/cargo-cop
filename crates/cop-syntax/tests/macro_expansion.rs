use cop_syntax::{
    ItemExpansionCoverage, ItemSyntaxKind, LocalMacroBinding, MacroCaptureCoverage,
    MacroDefinitionId, MacroExpander, MacroExpansion, MacroExpansionFailure, MacroInputParseResult,
    MacroMatcherOutcome, MacroProfileBinding, MacroTokenProvenance, ParseOptions, RustEdition,
    RustParser, SourceFile,
};

struct ExpansionResult {
    text: String,
    selected_arm: usize,
    provenance: Vec<String>,
    expansion: MacroExpansion,
}

fn expand(text: &str) -> Result<ExpansionResult, MacroExpansionFailure> {
    let source = SourceFile::new("src/lib.rs", text);
    let structure = RustParser::parse_structure(source.clone(), ParseOptions::new("2021"))
        .expect("parse macro structure");
    let definition = structure
        .syntax_nodes()
        .iter()
        .find_map(|node| match node.item_syntax().map(|item| item.kind()) {
            Some(ItemSyntaxKind::MacroDefinition(definition)) => Some(definition.clone()),
            _ => None,
        })
        .expect("macro definition");
    let call = structure
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .expect("macro call");
    let binding = LocalMacroBinding::new(
        MacroDefinitionId::new(0, definition.start()..definition.end()),
        definition.state(),
        RustEdition::E2021,
        definition.matcher_program().to_vec(),
    );
    let profile = MacroProfileBinding::local_matcher(call.start()..call.end(), binding.clone());
    let parsed = RustParser::parse(
        source.clone(),
        ParseOptions::new("2021").with_macro_input_bindings(vec![profile]),
    )
    .expect("parse bound macro input");
    let invocation = parsed
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .expect("bound macro call");
    let expansion = MacroExpander::expand(
        &binding.matcher_binding(),
        invocation.input(),
        &source,
        Some("fixture"),
    )?;
    let provenance = expansion
        .tokens()
        .iter()
        .map(|token| match token.provenance() {
            MacroTokenProvenance::Definition(_) => "definition".to_owned(),
            MacroTokenProvenance::DefinitionSource { .. } => "definition-source".to_owned(),
            MacroTokenProvenance::Invocation(_) => "invocation".to_owned(),
            MacroTokenProvenance::DefinitionCrate { crate_root, .. } => {
                format!("crate:{}", crate_root.as_deref().unwrap_or("unknown"))
            }
            MacroTokenProvenance::Composite { .. } => "composite".to_owned(),
        })
        .collect();
    Ok(ExpansionResult {
        text: expansion.text().to_owned(),
        selected_arm: expansion.selected_arm(),
        provenance,
        expansion,
    })
}

#[test]
fn literal_tokens_and_capture_keep_separate_provenance() {
    let expansion =
        expand("macro_rules! make { ($name:ident) => { fn $name() {} }; } make!(created);")
            .expect("expand matching arm");
    assert_eq!(expansion.selected_arm, 0);
    assert!(
        expansion.text.contains("fn created ( ) { }"),
        "{}",
        expansion.text
    );
    assert!(expansion.provenance.contains(&"definition".to_owned()));
    assert!(expansion.provenance.contains(&"invocation".to_owned()));
}

#[test]
fn first_matching_arm_is_selected_in_source_order() {
    let expansion = expand(
        "macro_rules! choose { ($value:ident) => { first!($value); }; ($other:ident) => { second!($other); }; } choose!(item);",
    )
    .expect("expand first arm");
    assert_eq!(expansion.selected_arm, 0);
    assert!(expansion.text.contains("first !"), "{}", expansion.text);
    assert!(!expansion.text.contains("second"), "{}", expansion.text);
}

#[test]
fn unsupported_later_arm_does_not_block_an_earlier_complete_match() {
    let expansion = expand(
        "macro_rules! choose { ($value:ident) => { struct First; }; () => { $$ }; } choose!(item);",
    )
    .expect("expand the first complete arm");

    assert_eq!(expansion.selected_arm, 0);
    assert!(
        expansion.text.contains("struct First"),
        "{}",
        expansion.text
    );
    assert!(!expansion.text.contains("$$"), "{}", expansion.text);
}

#[test]
fn selected_unsupported_arm_does_not_produce_a_partial_expansion() {
    let result = expand("macro_rules! choose { () => { $$ }; } choose!();");

    assert!(matches!(
        result,
        Err(MacroExpansionFailure::UnsupportedTranscriber)
    ));
}

#[test]
fn separated_repetition_expands_each_capture_once() {
    let expansion = expand(
        "macro_rules! make { ($($name:ident),*) => { $( fn $name() {} )* }; } make!(one, two, three);",
    )
    .expect("expand repeated arm");
    for name in ["one", "two", "three"] {
        assert!(expansion.text.contains(name), "{}", expansion.text);
    }
}

#[test]
fn empty_repetition_keeps_an_empty_capture_and_expands_the_remaining_items() {
    let expansion = expand(
        "macro_rules! make { ($($name:ident),*) => { $( struct $name; )* struct Always; }; } make!();",
    )
    .expect("expand empty repeated arm");
    assert!(
        expansion.text.contains("struct Always"),
        "{}",
        expansion.text
    );
    assert!(!expansion.text.contains("$name"), "{}", expansion.text);
}

#[test]
fn nested_repetition_preserves_capture_paths() {
    let expansion = expand(
        "macro_rules! make { ($($($name:ident),*);*) => { $( $( fn $name() {} )* )* }; } make!(one, two; three);",
    )
    .expect("expand nested repetition");
    for name in ["one", "two", "three"] {
        assert!(expansion.text.contains(name), "{}", expansion.text);
    }
}

#[test]
fn delimiter_groups_and_dollar_crate_keep_definition_provenance() {
    let expansion = expand(
        "macro_rules! make { ($name:ident) => { [$name, ($name), {$crate::helper()}] }; } make!(item);",
    )
    .expect("expand grouped transcriber");
    assert!(expansion.text.contains("["), "{}", expansion.text);
    assert!(expansion.text.contains("$crate"), "{}", expansion.text);
    assert!(expansion.provenance.contains(&"crate:fixture".to_owned()));
}

#[test]
fn invalid_capture_coverage_is_not_expanded() {
    let source = SourceFile::new(
        "src/lib.rs",
        "macro_rules! make { ($expr:expr) => { fn generated() {} }; } make!(_);",
    );
    let structure = RustParser::parse_structure(source.clone(), ParseOptions::new("2021"))
        .expect("parse structure");
    let definition = structure
        .syntax_nodes()
        .iter()
        .find_map(|node| match node.item_syntax().map(|item| item.kind()) {
            Some(ItemSyntaxKind::MacroDefinition(definition)) => Some(definition.clone()),
            _ => None,
        })
        .expect("macro definition");
    let call = structure
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .expect("macro call");
    let binding = LocalMacroBinding::new(
        MacroDefinitionId::new(0, definition.start()..definition.end()),
        definition.state(),
        RustEdition::E2021,
        definition.matcher_program().to_vec(),
    );
    let output = RustParser::parse(
        source.clone(),
        ParseOptions::new("2021").with_macro_input_bindings(vec![
            MacroProfileBinding::local_matcher(call.start()..call.end(), binding.clone()),
        ]),
    )
    .expect("parse bound macro");
    let invocation = output
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .expect("bound macro call");
    let MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
        capture_coverage: MacroCaptureCoverage::Invalid,
        ..
    }) = invocation.input().status()
    else {
        panic!(
            "capture coverage should be invalid: {:?}",
            invocation.input().status()
        );
    };
    assert_eq!(
        MacroExpander::expand(
            &binding.matcher_binding(),
            invocation.input(),
            &source,
            None,
        ),
        Err(MacroExpansionFailure::CaptureInvalid)
    );
}

#[test]
fn macro_expansion_uses_no_ast_offsets_as_source_locations() {
    let expansion =
        expand("macro_rules! make { ($name:ident) => { fn $name() {} }; } make!(created);")
            .expect("expand macro");
    assert!(expansion.text.contains("created"));
    assert!(expansion
        .provenance
        .iter()
        .any(|origin| origin == "invocation"));
}

#[test]
fn item_expansion_parser_accepts_the_supported_item_families() {
    let source = SourceFile::new(
        "<macro-expansion>",
        r#"
mod inline { pub struct Inner; }
mod external;
use core::fmt::Debug;
extern crate alloc;
extern "C" { fn foreign(); static FOREIGN: i32; }
pub struct Record { pub value: i32 }
enum Choice { First }
union Bits { integer: u32 }
type Alias = Record;
trait Contract { type Output; const VALUE: u8; fn method(&self); }
const VALUE: usize = 1;
static GLOBAL: usize = 2;
fn free_function() {}
impl Record { fn inherent(&self) {} }
impl Contract for Record { type Output = Self; const VALUE: u8 = 1; fn method(&self) {} }
macro_rules! nested { () => { struct Nested; }; }
nested!();
"#,
    );

    let expansion = RustParser::parse_item_expansion(source, ParseOptions::new("2021"))
        .expect("parse complete item expansion");

    assert_eq!(expansion.coverage(), ItemExpansionCoverage::Complete);
    assert_eq!(expansion.items().len(), 17);
    assert!(expansion.item_count() > expansion.items().len());
}

#[test]
fn item_expansion_parser_rejects_invalid_and_uncovered_items() {
    let invalid = RustParser::parse_item_expansion(
        SourceFile::new("<macro-expansion>", "struct Broken { value: u32;"),
        ParseOptions::new("2021"),
    )
    .expect("parse invalid expansion with coverage result");
    assert_eq!(invalid.coverage(), ItemExpansionCoverage::Invalid);

    let unsupported = RustParser::parse_item_expansion(
        SourceFile::new("<macro-expansion>", "pub unsupported_item!;"),
        ParseOptions::new("2021"),
    )
    .expect("parse unsupported expansion with coverage result");
    assert_eq!(unsupported.coverage(), ItemExpansionCoverage::Unsupported);
}

#[test]
fn generated_item_ranges_can_be_mapped_back_to_their_source_tokens() {
    let source_text = "macro_rules! make { ($name:ident) => { fn $name() {} }; } make!(created);";
    let expansion = expand(source_text).expect("expand item");
    let tokens = expansion
        .expansion
        .tokens_for_output_range(0..expansion.text.len())
        .into_iter()
        .collect::<Vec<_>>();

    assert!(!tokens.is_empty());
    assert!(tokens.iter().all(|token| {
        expansion
            .text
            .get(token.output_bounds())
            .is_some_and(|text| text == token.text())
    }));
    assert!(tokens
        .iter()
        .any(|token| matches!(token.provenance(), MacroTokenProvenance::Invocation(_))));
    assert!(tokens
        .iter()
        .any(|token| matches!(token.provenance(), MacroTokenProvenance::Definition(_))));
}

use cop_syntax::{
    ItemSyntaxKind, MacroCaptureCoverage, MacroDefinitionState, MacroInputParseResult,
    MacroMatcherBinding, MacroMatcherOutcome, MacroProfileBinding, ParseOptions, RustEdition,
    RustParser, SourceFile,
};

#[test]
fn matcher_tokens_use_definition_spelling_across_source_files() {
    let provider_source = SourceFile::new(
        "provider/src/lib.rs",
        format!(
            "//{}\n\
             #[macro_export]\n\
             macro_rules! route {{\n\
                 (alpha; 17; in $allocator:expr; $value:expr; $count:expr) => {{}};\n\
                 (beta; 29; in $allocator:expr; $($item:expr),+ $(,)?) => {{}};\n\
                 (gamma; 31; in $allocator:expr;) => {{}};\n\
                 (nested (alpha; 17); in $allocator:expr; $value:expr; $count:expr) => {{}};\
             }}\n",
            "p".repeat(2_048)
        ),
    );
    let provider = RustParser::parse_structure(provider_source, ParseOptions::new("2021"))
        .expect("parse provider macro");
    let definition = provider
        .syntax_nodes()
        .iter()
        .find_map(|node| match node.item_syntax().map(|item| item.kind()) {
            Some(ItemSyntaxKind::MacroDefinition(definition)) => Some(definition),
            _ => None,
        })
        .expect("provider matcher definition");
    assert_eq!(definition.state(), MacroDefinitionState::Usable);
    let matcher = MacroMatcherBinding::new(
        definition.state(),
        RustEdition::E2021,
        definition.arms().to_vec(),
    );

    let consumer_source = SourceFile::new(
        "consumer/tests/consumer.rs",
        format!(
            "//{}\n\
             fn calls() {{\n\
                 route![alpha; 17; in {{ let allocator = make_allocator(); allocator }}; if ready() {{ fetch_value()? }} else {{ 0 }}; count()?];\n\
                 route![beta; 29; in make_allocator(); item(1)?, item(1),];\n\
                 route![gamma; 31; in {{}};];\n\
                 route![nested (alpha; 17); in {{ make_allocator() }}; item(2); count()];\n\
                 route![delta; 17; in make_allocator(); item(1); count()];\n\
                 route![alpha; 19; in make_allocator(); item(1); count()];\n\
                 route![beta; 29; in make_allocator(); item(1); item(2)];\n\
             }}\n",
            "c".repeat(4_096)
        ),
    );
    let consumer_structure =
        RustParser::parse_structure(consumer_source.clone(), ParseOptions::new("2021"))
            .expect("parse consumer calls");
    let bindings = consumer_structure
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| {
            MacroProfileBinding::macro_matcher(
                invocation.start()..invocation.end(),
                matcher.clone(),
            )
        })
        .collect();
    let consumer = RustParser::parse(
        consumer_source,
        ParseOptions::new("2021").with_macro_input_bindings(bindings),
    )
    .expect("match consumer calls against provider matcher");
    let outcomes = consumer
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status())
        .collect::<Vec<_>>();

    assert_eq!(outcomes.len(), 7);
    for (outcome, expected_arm) in outcomes.iter().zip([0, 1, 2, 3]) {
        assert!(
            matches!(
                outcome,
                MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                    arm_index,
                    capture_coverage: MacroCaptureCoverage::Complete,
                    ..
                }) if *arm_index == expected_arm
            ),
            "expected arm {expected_arm}, got {outcome:?}"
        );
    }
    assert!(outcomes[4..].iter().all(|outcome| matches!(
        outcome,
        MacroInputParseResult::Matcher(MacroMatcherOutcome::NoArm)
    )));
}

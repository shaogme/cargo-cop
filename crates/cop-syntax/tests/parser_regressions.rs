use cop_syntax::{
    AttributeMetaArgument, AttributeMetaValueKind, CoverageStatus, ExpressionSyntax,
    ExpressionSyntaxKind, ForeignItemSyntaxKind, GenericArgumentSyntax, ItemSyntaxKind,
    LiteralKind, LocalMacroBinding, MacroCaptureCoverage, MacroDefinitionId, MacroDefinitionState,
    MacroInputParseResult, MacroMatcherOutcome, MacroProfileBinding, ParseIssueCode,
    ParseIssueKind, ParseOptions, ParseOutput, PatternSyntaxKind, RustEdition, RustParser,
    SourceFile, SyntaxNodeKind, TypeSyntaxKind, UnaryOperator, VisibilityKind,
};

struct UnaryExpressionInfo<'a> {
    text: &'a str,
    operator: &'a UnaryOperator,
    operand: &'a ExpressionSyntax,
}

fn parse(source: &str, edition: &str) -> ParseOutput {
    RustParser::parse(
        SourceFile::new("src/parser_regressions.rs", source),
        ParseOptions::new(edition),
    )
    .expect("catalog messages render")
}

fn parse_with_local_binding(
    source: &str,
    call_edition: &str,
    definition_edition: RustEdition,
    macro_name: &str,
) -> ParseOutput {
    let structural = RustParser::parse_structure(
        SourceFile::new("src/local_macro.rs", source),
        ParseOptions::new(call_edition),
    )
    .expect("catalog messages render");
    let definition = structural
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.item_syntax())
        .find_map(|item| match item.kind() {
            ItemSyntaxKind::MacroDefinition(definition) if definition.name() == macro_name => {
                Some(definition)
            }
            _ => None,
        })
        .expect("macro definition");
    let binding = LocalMacroBinding::new(
        MacroDefinitionId::new(0, definition.start()..definition.end()),
        definition.state(),
        definition_edition,
        definition.arms().to_vec(),
    );
    let bindings = structural
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .filter(|invocation| {
            invocation.path().segments().last().is_some_and(|segment| {
                segment.name().strip_prefix("r#").unwrap_or(segment.name()) == macro_name
            })
        })
        .map(|invocation| {
            MacroProfileBinding::local_matcher(
                invocation.start()..invocation.end(),
                binding.clone(),
            )
        })
        .collect();
    RustParser::parse(
        SourceFile::new("src/local_macro.rs", source),
        ParseOptions::new(call_edition).with_macro_input_bindings(bindings),
    )
    .expect("catalog messages render")
}

#[test]
fn local_macro_matcher_keeps_arms_captures_and_trailing_separator_semantics() {
    let source = "macro_rules! local { ($token:tt) => { $token }; ($($name:ident),*) => {} }\nlocal!(answer);\nlocal!(one, two);\nlocal!(one,);\n";
    let structural = RustParser::parse_structure(
        SourceFile::new("src/lib.rs", source),
        ParseOptions::new("2021"),
    )
    .expect("catalog messages render");
    let definition = structural
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.item_syntax())
        .find_map(|item| match item.kind() {
            ItemSyntaxKind::MacroDefinition(definition) => Some(definition),
            _ => None,
        })
        .expect("macro definition");

    assert_eq!(definition.state(), MacroDefinitionState::Usable);
    assert_eq!(definition.arms().len(), 2);
    assert_eq!(definition.arms()[0].matcher().len(), 1);
    assert_eq!(definition.arms()[1].matcher().len(), 1);
    assert!(
        definition.arms()[0].transcriber_bounds().start
            < definition.arms()[0].transcriber_bounds().end
    );

    let local_definition = LocalMacroBinding::new(
        MacroDefinitionId::new(0, definition.start()..definition.end()),
        definition.state(),
        RustEdition::E2021,
        definition.arms().to_vec(),
    );
    let bindings = structural
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| {
            MacroProfileBinding::local_matcher(
                invocation.start()..invocation.end(),
                local_definition.clone(),
            )
        })
        .collect();
    let parsed = RustParser::parse(
        SourceFile::new("src/lib.rs", source),
        ParseOptions::new("2021").with_macro_input_bindings(bindings),
    )
    .expect("catalog messages render");
    let statuses = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status().clone())
        .collect::<Vec<_>>();

    assert!(matches!(
        &statuses[0],
        MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
            arm_index: 0,
            captures,
            capture_coverage: MacroCaptureCoverage::Complete,
            ..
        }) if captures[0].name() == "token" && captures[0].occurrences().len() == 1
    ));
    assert!(matches!(
        &statuses[1],
        MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
            arm_index: 1,
            captures,
            capture_coverage: MacroCaptureCoverage::Complete,
            ..
        }) if captures[0].name() == "name"
            && captures[0].occurrences().len() == 2
            && captures[0].occurrences()[0].repetition_path() == [0]
            && captures[0].occurrences()[1].repetition_path() == [1]
    ));
    assert_eq!(
        statuses[2],
        MacroInputParseResult::Matcher(MacroMatcherOutcome::NoArm)
    );
}

#[test]
fn local_macro_matcher_accepts_expression_lists_with_optional_trailing_separators() {
    let parsed = parse_with_local_binding(
        "macro_rules! try_vec { (in $allocator:expr; $($item:expr),+ $(,)?) => {}; }\n\
         try_vec![in &a; item(2), item(3)];\n\
         try_vec![in &a; item(2), item(3),];\n",
        "2021",
        RustEdition::E2021,
        "try_vec",
    );
    let statuses = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status())
        .collect::<Vec<_>>();

    assert_eq!(statuses.len(), 2);
    assert!(
        statuses.iter().all(|status| matches!(
            status,
            MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                arm_index: 0,
                captures,
                ..
            }) if captures.iter().find(|capture| capture.name() == "item")
                .is_some_and(|capture| capture.occurrences().len() == 2)
        )),
        "{statuses:?}"
    );
    let MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched { captures, .. }) =
        &statuses[1]
    else {
        panic!(
            "trailing separator invocation should match: {:?}",
            statuses[1]
        );
    };
    let items = captures
        .iter()
        .find(|capture| capture.name() == "item")
        .expect("repeated item capture");
    assert_eq!(
        items
            .occurrences()
            .iter()
            .map(|occurrence| occurrence.repetition_path().to_vec())
            .collect::<Vec<_>>(),
        vec![vec![0], vec![1]]
    );
}

#[test]
fn local_macro_matcher_rejects_a_separator_without_an_optional_suffix() {
    let parsed = parse_with_local_binding(
        "macro_rules! no_trailing { ($($item:expr),+) => {}; }\n\
         no_trailing!(item(2), item(3),);\n",
        "2021",
        RustEdition::E2021,
        "no_trailing",
    );
    let status = parsed
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status());

    assert_eq!(
        status,
        Some(&MacroInputParseResult::Matcher(MacroMatcherOutcome::NoArm))
    );
}

#[test]
fn local_macro_matcher_keeps_real_separator_and_suffix_ambiguity() {
    let parsed = parse_with_local_binding(
        "macro_rules! ambiguous { ($($item:ident),+ , $tail:ident; done) => {}; }\n\
         ambiguous!(one, two, three);\n",
        "2021",
        RustEdition::E2021,
        "ambiguous",
    );
    let status = parsed
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status());

    assert_eq!(
        status,
        Some(&MacroInputParseResult::Matcher(
            MacroMatcherOutcome::Ambiguous
        ))
    );
}

#[test]
fn failed_tail_fragment_allows_later_matcher_arms() {
    let parsed = parse_with_local_binding(
        "macro_rules! fallback { ($value:expr) => {}; ($token:tt) => {}; }\nfallback!(=>);\n",
        "2021",
        RustEdition::E2021,
        "fallback",
    );
    let status = parsed
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status());

    assert!(matches!(
        status,
        Some(MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
            arm_index: 1,
            captures,
            ..
        })) if captures.first().is_some_and(|capture| capture.name() == "token")
    ));
}

#[test]
fn local_macro_matcher_stops_at_its_operation_budget() {
    let arguments = "value ".repeat(100_001);
    let source =
        format!("macro_rules! bounded {{ ($($token:tt)*) => {{}} }}\nbounded!({arguments});\n");
    let parsed = parse_with_local_binding(&source, "2021", RustEdition::E2021, "bounded");
    let status = parsed
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status());

    assert_eq!(
        status,
        Some(&MacroInputParseResult::Matcher(
            MacroMatcherOutcome::BudgetExceeded
        ))
    );
}

#[test]
fn local_macro_matcher_accepts_any_outer_delimiter_and_tracks_optional_repetitions() {
    let delimiters = parse_with_local_binding(
        "macro_rules! nested { (($value:tt)) => {}; }\n\
         nested!((one));\n\
         nested![(two)];\n\
         nested!{(three)};\n\
         nested!{[four]};\n",
        "2021",
        RustEdition::E2021,
        "nested",
    );
    let delimiter_statuses = delimiters
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status())
        .collect::<Vec<_>>();
    assert_eq!(delimiter_statuses.len(), 4);
    assert!(delimiter_statuses[..3].iter().all(|status| matches!(
        status,
        MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched { .. })
    )));
    assert_eq!(
        delimiter_statuses[3],
        &MacroInputParseResult::Matcher(MacroMatcherOutcome::NoArm)
    );

    let optional = parse_with_local_binding(
        "macro_rules! optional { ($(some $value:ident)? tail) => {}; }\n\
         optional!(tail);\n\
         optional!(some value tail);\n\
         optional!(some one some two tail);\n",
        "2021",
        RustEdition::E2021,
        "optional",
    );
    let optional_statuses = optional
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status())
        .collect::<Vec<_>>();
    assert_eq!(optional_statuses.len(), 3);
    assert!(matches!(
        optional_statuses[0],
        MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched { captures, .. })
            if captures.len() == 1 && captures[0].occurrences().is_empty()
    ));
    assert!(matches!(
        optional_statuses[1],
        MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched { captures, .. })
            if captures.len() == 1
                && captures[0].occurrences().len() == 1
                && captures[0].occurrences()[0].repetition_path() == [0]
    ));
    assert_eq!(
        optional_statuses[2],
        &MacroInputParseResult::Matcher(MacroMatcherOutcome::NoArm)
    );
}

#[test]
fn local_macro_expression_capture_stays_inside_its_nested_delimiter_scope() {
    let source =
        "macro_rules! nested_expr { (($value:expr)) => {}; }\nnested_expr!((left + right));\n";
    let parsed = parse_with_local_binding(source, "2021", RustEdition::E2021, "nested_expr");
    let status = parsed
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status())
        .expect("nested expression invocation");
    let MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched { captures, .. }) = status
    else {
        panic!("nested matcher should match: {status:?}");
    };
    let occurrence = captures[0].occurrences()[0].bounds();

    assert_eq!(source.get(occurrence.clone()), Some("left + right"));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.expression_syntax().is_some_and(|expression| {
            matches!(expression.kind(), ExpressionSyntaxKind::Binary { .. })
                && expression.bounds() == occurrence
        })
    }));
}

#[test]
fn local_macro_item_statement_meta_and_empty_visibility_captures_are_retained() {
    let item_source =
        "macro_rules! take_item { ($item:item) => {}; }\ntake_item!(struct Captured;);\n";
    let item_parsed =
        parse_with_local_binding(item_source, "2021", RustEdition::E2021, "take_item");
    let item_status = item_parsed
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status())
        .expect("item fragment invocation");
    assert!(matches!(
        item_status,
        MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
            capture_coverage: MacroCaptureCoverage::Complete,
            ..
        })
    ));
    assert!(item_parsed.syntax_nodes().iter().any(|node| {
        matches!(node.item_syntax().map(|item| item.kind()), Some(ItemSyntaxKind::Struct(Some(name))) if name == "Captured")
    }));

    let statement_source =
        "macro_rules! take_stmt { ($statement:stmt) => {}; }\ntake_stmt!(let value = 1;);\n";
    let statement_parsed =
        parse_with_local_binding(statement_source, "2021", RustEdition::E2021, "take_stmt");
    let statement_status = statement_parsed
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status())
        .expect("statement fragment invocation");
    assert!(matches!(
        statement_status,
        MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
            capture_coverage: MacroCaptureCoverage::Complete,
            ..
        })
    ));
    assert!(statement_parsed.syntax_nodes().iter().any(|node| {
        node.statement_kind().is_some()
            && statement_source
                .get(node.start()..node.end())
                .is_some_and(|text| text == "let value = 1;")
    }));

    let meta_source =
        "macro_rules! take_meta { ($metadata:meta) => {}; }\ntake_meta!(feature = \"demo\");\n";
    let meta_parsed =
        parse_with_local_binding(meta_source, "2021", RustEdition::E2021, "take_meta");
    assert!(meta_parsed
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .is_some_and(|invocation| matches!(
            invocation.input().status(),
            MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                capture_coverage: MacroCaptureCoverage::Complete,
                ..
            })
        )));

    let visibility_source =
        "macro_rules! take_visibility { ($visibility:vis $name:ident) => {}; }\ntake_visibility!(item);\n";
    let visibility_parsed = parse_with_local_binding(
        visibility_source,
        "2021",
        RustEdition::E2021,
        "take_visibility",
    );
    let visibility_status = visibility_parsed
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status())
        .expect("visibility fragment invocation");
    let MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched { captures, .. }) =
        visibility_status
    else {
        panic!("empty visibility should match: {visibility_status:?}");
    };
    assert!(captures
        .iter()
        .find(|capture| capture.name() == "visibility")
        .is_some_and(|capture| capture.occurrences()[0].bounds().is_empty()));
}

#[test]
fn bound_semicolon_macro_calls_in_blocks_are_local_items() {
    let source = "macro_rules! emit { () => { fn generated() {} }; }\nfn caller() { emit!(); }\n";
    let parsed = parse_with_local_binding(source, "2021", RustEdition::E2021, "emit");

    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.kind() == SyntaxNodeKind::Macro
            && matches!(
                node.item_syntax().map(|item| item.kind()),
                Some(ItemSyntaxKind::Macro(_))
            )
            && parsed
                .source()
                .slice(node.start(), node.end())
                .is_some_and(|text| text == "emit!();")
    }));
    assert!(parsed
        .syntax_nodes()
        .iter()
        .find_map(|node| {
            node.macro_invocation().filter(|invocation| {
                parsed
                    .source()
                    .slice(invocation.start(), invocation.end())
                    .is_some_and(|text| text.starts_with("emit!"))
            })
        })
        .is_some_and(|invocation| matches!(
            invocation.input().status(),
            MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched { .. })
        )));
}

#[test]
fn local_macro_nested_repetitions_keep_each_occurrence_path() {
    let parsed = parse_with_local_binding(
        "macro_rules! nested { ($( $($name:ident),* );*) => {}; }\n\
         nested!(first, second; third, fourth);\n",
        "2021",
        RustEdition::E2021,
        "nested",
    );
    let capture = parsed
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .and_then(|invocation| match invocation.input().status() {
            MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched { captures, .. }) => {
                captures.first()
            }
            _ => None,
        })
        .expect("nested repetition capture");

    assert_eq!(capture.occurrences().len(), 4);
    assert_eq!(
        capture
            .occurrences()
            .iter()
            .map(|occurrence| occurrence.repetition_path().to_vec())
            .collect::<Vec<_>>(),
        vec![vec![0, 0], vec![0, 1], vec![1, 0], vec![1, 1]]
    );
}

#[test]
fn local_literal_fragment_captures_an_optional_negative_sign() {
    let source = "macro_rules! literal_value { ($value:literal) => {} }\nliteral_value!(-1);\n";
    let structural = RustParser::parse_structure(
        SourceFile::new("src/lib.rs", source),
        ParseOptions::new("2021"),
    )
    .expect("catalog messages render");
    let definition = structural
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.item_syntax())
        .find_map(|item| match item.kind() {
            ItemSyntaxKind::MacroDefinition(definition) => Some(definition),
            _ => None,
        })
        .expect("macro definition");
    let binding = LocalMacroBinding::new(
        MacroDefinitionId::new(0, definition.start()..definition.end()),
        definition.state(),
        RustEdition::E2021,
        definition.arms().to_vec(),
    );
    let call = structural
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .expect("macro invocation");
    let parsed = RustParser::parse(
        SourceFile::new("src/lib.rs", source),
        ParseOptions::new("2021").with_macro_input_bindings(vec![
            MacroProfileBinding::local_matcher(call.start()..call.end(), binding),
        ]),
    )
    .expect("catalog messages render");
    let capture_bounds = parsed
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .and_then(|invocation| match invocation.input().status() {
            MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched { captures, .. }) => {
                captures
                    .first()
                    .map(|capture| capture.occurrences()[0].bounds())
            }
            _ => None,
        })
        .expect("literal capture");

    assert_eq!(
        parsed
            .source()
            .slice(capture_bounds.start, capture_bounds.end)
            .expect("capture source range"),
        "-1"
    );
}

#[test]
fn local_matcher_compares_exact_tokens_and_accepts_keyword_ident_fragments() {
    let source = "macro_rules! token_match { (1) => {} }\n\
                 macro_rules! keyword_ident { ($name:ident) => {} }\n\
                 token_match!(2);\n\
                 token_match!(1);\n\
                 keyword_ident!(async);\n\
                 keyword_ident!(_);\n";
    let structural = RustParser::parse_structure(
        SourceFile::new("src/lib.rs", source),
        ParseOptions::new("2021"),
    )
    .expect("catalog messages render");
    let definitions = structural
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.item_syntax())
        .filter_map(|item| match item.kind() {
            ItemSyntaxKind::MacroDefinition(definition) => Some((
                definition.name().to_owned(),
                LocalMacroBinding::new(
                    MacroDefinitionId::new(0, definition.start()..definition.end()),
                    definition.state(),
                    RustEdition::E2021,
                    definition.arms().to_vec(),
                ),
            )),
            _ => None,
        })
        .collect::<Vec<_>>();
    let bindings = structural
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| {
            let name = invocation
                .path()
                .segments()
                .last()
                .expect("macro name")
                .name();
            MacroProfileBinding::local_matcher(
                invocation.start()..invocation.end(),
                definitions
                    .iter()
                    .find(|(definition_name, _)| definition_name == name)
                    .map(|(_, binding)| binding.clone())
                    .expect("matching macro definition"),
            )
        })
        .collect();
    let parsed = RustParser::parse(
        SourceFile::new("src/lib.rs", source),
        ParseOptions::new("2021").with_macro_input_bindings(bindings),
    )
    .expect("catalog messages render");
    let statuses = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status().clone())
        .collect::<Vec<_>>();

    assert_eq!(
        statuses[0],
        MacroInputParseResult::Matcher(MacroMatcherOutcome::NoArm)
    );
    assert!(matches!(
        statuses[1],
        MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched { .. })
    ));
    assert!(matches!(
        statuses[2],
        MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched { .. })
    ));
    assert_eq!(
        statuses[3],
        MacroInputParseResult::Matcher(MacroMatcherOutcome::NoArm)
    );
}

#[test]
fn local_ident_and_literal_fragments_cover_special_and_boolean_tokens() {
    let identifier = parse_with_local_binding(
        "macro_rules! identifier { ($value:ident) => {} }\nidentifier!($crate);\n",
        "2021",
        RustEdition::E2021,
        "identifier",
    );
    let identifier_capture = identifier
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .and_then(|invocation| match invocation.input().status() {
            MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched { captures, .. }) => {
                captures
                    .first()?
                    .occurrences()
                    .first()
                    .map(|capture| capture.bounds())
            }
            _ => None,
        })
        .expect("$crate identifier capture");
    assert_eq!(
        identifier
            .source()
            .slice(identifier_capture.start, identifier_capture.end),
        Some("$crate")
    );

    let literal = parse_with_local_binding(
        "macro_rules! literal { ($value:literal) => {} }\nliteral!(true);\n",
        "2021",
        RustEdition::E2021,
        "literal",
    );
    assert!(matches!(
        literal
            .syntax_nodes()
            .iter()
            .find_map(|node| node.macro_invocation())
            .map(|invocation| invocation.input().status()),
        Some(MacroInputParseResult::Matcher(
            MacroMatcherOutcome::Matched { .. }
        ))
    ));
}

#[test]
fn local_expression_type_and_pattern_captures_build_scoped_syntax_nodes() {
    let source = "macro_rules! inspect { ($value:expr, $ty:ty, $pat:pat) => {} }\ninspect!(call!(), Option<u8>, Some(value));\n";
    let structural = RustParser::parse_structure(
        SourceFile::new("src/lib.rs", source),
        ParseOptions::new("2021"),
    )
    .expect("catalog messages render");
    let definition = structural
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.item_syntax())
        .find_map(|item| match item.kind() {
            ItemSyntaxKind::MacroDefinition(definition) => Some(definition),
            _ => None,
        })
        .expect("macro definition");
    let binding = LocalMacroBinding::new(
        MacroDefinitionId::new(0, definition.start()..definition.end()),
        definition.state(),
        RustEdition::E2021,
        definition.arms().to_vec(),
    );
    let invocation = structural
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .expect("macro invocation");
    let parsed = RustParser::parse(
        SourceFile::new("src/lib.rs", source),
        ParseOptions::new("2021").with_macro_input_bindings(vec![
            MacroProfileBinding::local_matcher(invocation.start()..invocation.end(), binding),
        ]),
    )
    .expect("catalog messages render");
    let matched_captures = parsed
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .and_then(|invocation| match invocation.input().status() {
            MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                captures,
                capture_coverage: MacroCaptureCoverage::Complete,
                ..
            }) => Some(captures),
            _ => None,
        })
        .expect("local matcher should parse its common fragments");

    assert_eq!(matched_captures.len(), 3);
    let mut captured_sources = matched_captures
        .iter()
        .map(|capture| {
            parsed
                .source()
                .slice(
                    capture.occurrences()[0].bounds().start,
                    capture.occurrences()[0].bounds().end,
                )
                .expect("capture source range")
        })
        .collect::<Vec<_>>();
    captured_sources.sort_unstable();
    assert_eq!(captured_sources, ["Option<u8>", "Some(value)", "call!()"]);
    assert_eq!(
        parsed
            .syntax_nodes()
            .iter()
            .filter(|node| node.macro_capture().is_some())
            .count(),
        3
    );
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.macro_invocation().is_some_and(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|segment| segment.name() == "call")
        })
    }));
    assert!(parsed
        .syntax_nodes()
        .iter()
        .any(|node| node.expression_syntax().is_some()));
    assert!(parsed
        .syntax_nodes()
        .iter()
        .any(|node| node.type_syntax().is_some()));
    assert!(
        parsed
            .syntax_nodes()
            .iter()
            .any(|node| node.pattern_syntax().is_some()),
        "{:?}",
        parsed.issues()
    );
}

#[test]
fn unseparated_repetition_reports_rust_style_local_ambiguity() {
    let source =
        "macro_rules! ambiguous { ($($item:ident)* $tail:ident) => {} }\nambiguous!(value);\n";
    let structural = RustParser::parse_structure(
        SourceFile::new("src/lib.rs", source),
        ParseOptions::new("2021"),
    )
    .expect("catalog messages render");
    let definition = structural
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.item_syntax())
        .find_map(|item| match item.kind() {
            ItemSyntaxKind::MacroDefinition(definition) => Some(definition),
            _ => None,
        })
        .expect("macro definition");
    assert_eq!(definition.state(), MacroDefinitionState::Usable);
    let binding = LocalMacroBinding::new(
        MacroDefinitionId::new(0, definition.start()..definition.end()),
        definition.state(),
        RustEdition::E2021,
        definition.arms().to_vec(),
    );
    let invocation = structural
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .expect("macro invocation");
    let parsed = RustParser::parse(
        SourceFile::new("src/lib.rs", source),
        ParseOptions::new("2021").with_macro_input_bindings(vec![
            MacroProfileBinding::local_matcher(invocation.start()..invocation.end(), binding),
        ]),
    )
    .expect("catalog messages render");

    assert_eq!(
        parsed
            .syntax_nodes()
            .iter()
            .find_map(|node| node.macro_invocation())
            .map(|invocation| invocation.input().status()),
        Some(&MacroInputParseResult::Matcher(
            MacroMatcherOutcome::Ambiguous
        ))
    );
}

#[test]
fn separated_repetition_checks_start_token_ambiguity() {
    let parsed = parse_with_local_binding(
        "macro_rules! ambiguous { ($( $value:ident ),* foo) => {}; }\nambiguous!(foo);\n",
        "2021",
        RustEdition::E2021,
        "ambiguous",
    );
    let status = parsed
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status());

    assert_eq!(
        status,
        Some(&MacroInputParseResult::Matcher(
            MacroMatcherOutcome::Ambiguous
        ))
    );
}

#[test]
fn expression_repetition_does_not_claim_a_semicolon_start() {
    let parsed = parse_with_local_binding(
        "macro_rules! expression_repeat { ($($expression:expr)* ;) => {} }\n\
         expression_repeat!(;);\n",
        "2021",
        RustEdition::E2021,
        "expression_repeat",
    );
    let status = parsed
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status());

    assert!(matches!(
        status,
        Some(MacroInputParseResult::Matcher(
            MacroMatcherOutcome::Matched { arm_index: 0, .. }
        ))
    ));
}

#[test]
fn macro_matcher_follow_sets_use_the_definition_edition() {
    let modern = parse(
        "macro_rules! bad_expr_follow { ($value:expr [token]) => {} }\n\
         macro_rules! bad_pat_follow { ($value:pat | $other:pat) => {} }\n",
        "2021",
    );
    let legacy = parse(
        "macro_rules! legacy_pat_follow { ($value:pat | $other:pat) => {} }\n",
        "2018",
    );
    let state = |output: &ParseOutput, name: &str| {
        output
            .syntax_nodes()
            .iter()
            .filter_map(|node| node.item_syntax())
            .find_map(|item| match item.kind() {
                ItemSyntaxKind::MacroDefinition(definition) if definition.name() == name => {
                    Some(definition.state())
                }
                _ => None,
            })
            .expect("macro definition")
    };

    assert_eq!(
        state(&modern, "bad_expr_follow"),
        MacroDefinitionState::Invalid
    );
    assert_eq!(
        state(&modern, "bad_pat_follow"),
        MacroDefinitionState::Invalid
    );
    assert_eq!(
        state(&legacy, "legacy_pat_follow"),
        MacroDefinitionState::Usable
    );
}

#[test]
fn matcher_follow_validation_separates_enforced_rules_from_reference_invariants() {
    let parsed = parse(
        "macro_rules! adjacent_expr { ($($value:expr)*) => {} }\n\
         macro_rules! expression_2021 { ($value:expr_2021 =>) => {} }\n\
         macro_rules! pat_param_pipe { ($value:pat_param | $next:pat_param) => {} }\n\
         macro_rules! type_bracket { ($value:ty [tail]) => {} }\n\
         macro_rules! path_colon { ($value:path : tail) => {} }\n\
         macro_rules! visibility_pointer_start { ($value:vis * $next:ty) => {} }\n\
         macro_rules! visibility_qualified_type_start { ($value:vis < $next:ty) => {} }\n\
         macro_rules! visibility_question { ($value:vis ? $next:ty) => {} }\n\
         macro_rules! visibility_lifetime { ($value:vis 'a $next:ty) => {} }\n\
         macro_rules! visibility_greater { ($value:vis > $next:ty) => {} }\n\
         macro_rules! visibility_shift_right { ($value:vis >> $next:ty) => {} }\n\
         macro_rules! bad_type_follow { ($value:ty < tail) => {} }\n\
         macro_rules! bad_visibility_follow { ($value:vis priv $next:ty) => {} }\n",
        "2021",
    );
    let state_for = |name: &str| {
        parsed
            .syntax_nodes()
            .iter()
            .filter_map(|node| node.item_syntax())
            .find_map(|item| match item.kind() {
                ItemSyntaxKind::MacroDefinition(definition) if definition.name() == name => {
                    Some(definition.state())
                }
                _ => None,
            })
            .expect("macro definition")
    };

    for name in [
        "adjacent_expr",
        "expression_2021",
        "pat_param_pipe",
        "type_bracket",
        "path_colon",
        "visibility_pointer_start",
        "visibility_qualified_type_start",
        "visibility_question",
        "visibility_lifetime",
        "visibility_greater",
        "visibility_shift_right",
    ] {
        assert_ne!(state_for(name), MacroDefinitionState::Invalid, "{name}");
    }
    assert_eq!(state_for("bad_type_follow"), MacroDefinitionState::Invalid);
    assert_eq!(
        state_for("bad_visibility_follow"),
        MacroDefinitionState::Invalid
    );

    for (name, input) in [
        ("visibility_question", "? u8"),
        ("visibility_lifetime", "'a u8"),
        ("visibility_greater", "> u8"),
        ("visibility_shift_right", ">> u8"),
    ] {
        let source = format!(
            "macro_rules! {name} {{ ($value:vis {} $next:ty) => {{}} }}\n{name}!({input});\n",
            match name {
                "visibility_question" => "?",
                "visibility_lifetime" => "'a",
                "visibility_greater" => ">",
                _ => ">>",
            }
        );
        let parsed = parse_with_local_binding(&source, "2021", RustEdition::E2021, name);
        let status = parsed
            .syntax_nodes()
            .iter()
            .find_map(|node| {
                node.macro_invocation()
                    .map(|invocation| invocation.input().status())
            })
            .expect("visibility macro invocation");
        assert!(
            matches!(
                status,
                MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched { .. })
            ),
            "{name}: {status:?}"
        );
    }
}

#[test]
fn local_macro_capture_coverage_tracks_invalid_syntax_and_definition_edition() {
    let invalid_expression = parse_with_local_binding(
        "macro_rules! expression { ($value:expr) => {} }\nexpression!(let value =);\n",
        "2021",
        RustEdition::E2021,
        "expression",
    );
    let invalid_capture = invalid_expression
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .expect("expression invocation")
        .input()
        .status();
    assert!(matches!(
        invalid_capture,
        MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
            capture_coverage: MacroCaptureCoverage::Invalid,
            ..
        })
    ));
    assert!(invalid_expression
        .issues()
        .iter()
        .any(|issue| issue.code() == ParseIssueCode::LocalMacroCaptureInvalid));

    let underscore_expression =
        "macro_rules! expression { ($value:expr) => {} }\nexpression!(_);\n";
    let legacy_expression = parse_with_local_binding(
        underscore_expression,
        "2024",
        RustEdition::E2021,
        "expression",
    );
    let modern_expression = parse_with_local_binding(
        underscore_expression,
        "2024",
        RustEdition::E2024,
        "expression",
    );
    let expr_2021 = parse_with_local_binding(
        "macro_rules! expression { ($value:expr_2021) => {} }\nexpression!(_);\n",
        "2024",
        RustEdition::E2024,
        "expression",
    );
    for (output, expected) in [
        (&legacy_expression, MacroCaptureCoverage::Invalid),
        (&modern_expression, MacroCaptureCoverage::Complete),
        (&expr_2021, MacroCaptureCoverage::Invalid),
    ] {
        let status = output
            .syntax_nodes()
            .iter()
            .find_map(|node| node.macro_invocation())
            .expect("expression invocation")
            .input()
            .status();
        assert!(matches!(
            status,
            MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                capture_coverage,
                ..
            }) if *capture_coverage == expected
        ));
    }

    let or_pattern = "macro_rules! pattern { ($value:pat) => {} }\npattern!(A | B);\n";
    for (definition_edition, expected) in [
        (RustEdition::E2018, MacroCaptureCoverage::Invalid),
        (RustEdition::E2021, MacroCaptureCoverage::Complete),
    ] {
        let output = parse_with_local_binding(or_pattern, "2021", definition_edition, "pattern");
        let status = output
            .syntax_nodes()
            .iter()
            .find_map(|node| node.macro_invocation())
            .expect("pattern invocation")
            .input()
            .status();
        assert!(matches!(
            status,
            MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                capture_coverage,
                ..
            }) if *capture_coverage == expected
        ));
    }
}

#[test]
fn block_fragment_rejects_block_inner_attributes() {
    let parsed = parse_with_local_binding(
        "macro_rules! block { ($value:block) => {} }\nblock!({ #![allow(dead_code)] });\n",
        "2021",
        RustEdition::E2021,
        "block",
    );
    let status = parsed
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .expect("block invocation")
        .input()
        .status();

    assert!(matches!(
        status,
        MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
            capture_coverage: MacroCaptureCoverage::Invalid,
            ..
        })
    ));
    assert!(parsed
        .issues()
        .iter()
        .any(|issue| issue.code() == ParseIssueCode::LocalMacroCaptureInvalid));
}

#[test]
fn malformed_macro_definition_keeps_its_name_and_recovers_known_siblings() {
    let parsed = parse("macro_rules! broken { () {} }\nfn later() {}\n", "2021");
    let definition = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.item_syntax())
        .find_map(|item| match item.kind() {
            ItemSyntaxKind::MacroDefinition(definition) => Some(definition),
            _ => None,
        })
        .expect("malformed macro definition remains indexed");

    assert_eq!(definition.name(), "broken");
    assert_eq!(definition.state(), MacroDefinitionState::Invalid);
    assert!(parsed.syntax_nodes().iter().any(|node| {
        matches!(
            node.item_syntax().map(|item| item.kind()),
            Some(ItemSyntaxKind::Function { name: Some(name), .. }) if name == "later"
        )
    }));
    assert!(parsed
        .issues()
        .iter()
        .any(|issue| issue.code() == ParseIssueCode::LocalMacroDefinitionMalformed));
}

#[test]
fn unclosed_macro_definition_does_not_guess_a_sibling_recovery_boundary() {
    let parsed = parse(
        "macro_rules! broken { ($value:tt => {}\nfn later() {}\n",
        "2021",
    );
    let definition = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.item_syntax())
        .find_map(|item| match item.kind() {
            ItemSyntaxKind::MacroDefinition(definition) => Some(definition),
            _ => None,
        })
        .expect("malformed macro definition remains indexed");

    assert_eq!(definition.name(), "broken");
    assert_eq!(definition.state(), MacroDefinitionState::Incomplete);
    assert!(!parsed.syntax_nodes().iter().any(|node| {
        matches!(
            node.item_syntax().map(|item| item.kind()),
            Some(ItemSyntaxKind::Function { name: Some(name), .. }) if name == "later"
        )
    }));
    assert!(parsed.issues().iter().any(|issue| {
        issue.code() == ParseIssueCode::LocalMacroDefinitionMalformed && issue.boundary_unknown()
    }));
}

#[test]
fn macro_definition_without_a_body_keeps_the_remaining_source_opaque() {
    let source = "macro_rules! broken fn later() {}\n";
    let parsed = parse(source, "2021");
    let definition = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.item_syntax())
        .find_map(|item| match item.kind() {
            ItemSyntaxKind::MacroDefinition(definition) => Some(definition),
            _ => None,
        })
        .expect("malformed macro definition remains indexed");

    assert_eq!(definition.name(), "broken");
    assert_eq!(definition.state(), MacroDefinitionState::Incomplete);
    assert!(source[definition.start()..definition.end()].contains("fn later() {}"));
    assert!(!parsed.syntax_nodes().iter().any(|node| {
        matches!(
            node.item_syntax().map(|item| item.kind()),
            Some(ItemSyntaxKind::Function { name: Some(name), .. }) if name == "later"
        )
    }));
    assert!(parsed.issues().iter().any(|issue| {
        issue.code() == ParseIssueCode::LocalMacroDefinitionMalformed && issue.boundary_unknown()
    }));
}

#[test]
fn macro_definition_parentheses_and_brackets_require_a_trailing_semicolon() {
    let parsed = parse(
        "macro_rules! parenthesized_missing ( () => {} )\n\
         macro_rules! bracketed_missing [ () => {} ]\n\
         macro_rules! parenthesized_terminated ( () => {} );\n\
         macro_rules! bracketed_terminated [ () => {} ];\n\
         macro_rules! braced_without_semicolon { () => {} }\n",
        "2021",
    );
    let state_for = |name: &str| {
        parsed
            .syntax_nodes()
            .iter()
            .filter_map(|node| node.item_syntax())
            .find_map(|item| match item.kind() {
                ItemSyntaxKind::MacroDefinition(definition) if definition.name() == name => {
                    Some(definition.state())
                }
                _ => None,
            })
            .expect("macro definition")
    };

    assert_eq!(
        state_for("parenthesized_missing"),
        MacroDefinitionState::Invalid
    );
    assert_eq!(
        state_for("bracketed_missing"),
        MacroDefinitionState::Invalid
    );
    assert_eq!(
        state_for("parenthesized_terminated"),
        MacroDefinitionState::Usable
    );
    assert_eq!(
        state_for("bracketed_terminated"),
        MacroDefinitionState::Usable
    );
    assert_eq!(
        state_for("braced_without_semicolon"),
        MacroDefinitionState::Usable
    );
}

#[test]
fn local_macro_definition_rejects_invalid_matcher_bindings_and_arm_boundaries() {
    let parsed = parse(
        "macro_rules! missing_separator { ($left:tt) => {} ($right:tt) => {} }\n\
         macro_rules! duplicate_binding { ($value:tt $value:tt) => {} }\n\
         macro_rules! crate_metavariable { ($crate:ident) => {} }\n\
         macro_rules! dollar_repetition_separator { ($($value:tt)$*) => {} }\n\
         macro_rules! empty_repetition { ($(,)* ) => {} }\n\
         macro_rules! valid_arms { ($left:tt) => {}; ($right:tt) => {} }\n\
         macro_rules! comma_arms { () => {}, (x) => {} }\n",
        "2021",
    );
    let state_for = |name: &str| {
        parsed
            .syntax_nodes()
            .iter()
            .filter_map(|node| node.item_syntax())
            .find_map(|item| match item.kind() {
                ItemSyntaxKind::MacroDefinition(definition) if definition.name() == name => {
                    Some(definition.state())
                }
                _ => None,
            })
            .expect("macro definition")
    };

    assert_eq!(
        state_for("missing_separator"),
        MacroDefinitionState::Invalid
    );
    assert_eq!(
        state_for("duplicate_binding"),
        MacroDefinitionState::Invalid
    );
    assert_eq!(
        state_for("crate_metavariable"),
        MacroDefinitionState::Invalid
    );
    assert_eq!(
        state_for("dollar_repetition_separator"),
        MacroDefinitionState::Invalid
    );
    assert_eq!(state_for("empty_repetition"), MacroDefinitionState::Usable);
    assert_eq!(state_for("valid_arms"), MacroDefinitionState::Usable);
    assert_eq!(state_for("comma_arms"), MacroDefinitionState::Invalid);
}

#[test]
fn classifies_super_and_self_visibility_from_tokens() {
    let source = "pub( super ) use a::A;\npub( /* comment */ super ) use b::B;\npub( self ) use c::C;\npub( /* comment */ self ) use d::D;\npub(in super) use e::E;\n";
    let parsed = parse(source, "2021");
    let kinds = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.item_syntax())
        .filter(|item| matches!(item.kind(), ItemSyntaxKind::Use))
        .map(|item| item.visibility().kind())
        .collect::<Vec<_>>();

    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert_eq!(
        kinds,
        vec![
            &VisibilityKind::RestrictedSuper,
            &VisibilityKind::RestrictedSuper,
            &VisibilityKind::RestrictedSelf,
            &VisibilityKind::RestrictedSelf,
            &VisibilityKind::RestrictedIn("(in super)".to_owned()),
        ]
    );
}

#[test]
fn parses_unsafe_extern_block_inside_function_body() {
    let source = r#"
fn environ() {
    unsafe extern "C" {
        static mut environ: *const *const u8;
    }
}
"#;
    let parsed = parse(source, "2024");

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.kind() == SyntaxNodeKind::LocalItem
            && matches!(
                node.item_syntax().map(|item| item.kind()),
                Some(ItemSyntaxKind::ExternBlock {
                    unsafe_: true,
                    abi: Some(abi),
                }) if abi == "C"
            )
    }));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        matches!(
            node.foreign_item_syntax().map(|item| item.kind()),
            Some(ForeignItemSyntaxKind::Static { mutable: true, .. })
        )
    }));
}

#[test]
fn classifies_safe_local_extern_blocks_and_keeps_edition_validation() {
    let source = "fn inspect() { extern { static VALUE: u8; } }";
    let parsed_2021 = parse(source, "2021");
    let parsed_2024 = parse(source, "2024");
    let extern_start = source.find("extern").expect("extern 块位置");

    assert_eq!(parsed_2021.coverage(), CoverageStatus::Complete);
    assert!(
        parsed_2021.issues().is_empty(),
        "{:?}",
        parsed_2021.issues()
    );
    assert!(parsed_2021.syntax_nodes().iter().any(|node| {
        node.kind() == SyntaxNodeKind::LocalItem
            && matches!(
                node.item_syntax().map(|item| item.kind()),
                Some(ItemSyntaxKind::ExternBlock {
                    unsafe_: false,
                    abi: None,
                })
            )
    }));

    assert!(parsed_2024.syntax_nodes().iter().any(|node| {
        node.kind() == SyntaxNodeKind::LocalItem
            && matches!(
                node.item_syntax().map(|item| item.kind()),
                Some(ItemSyntaxKind::ExternBlock {
                    unsafe_: false,
                    abi: None,
                })
            )
    }));
    assert!(unexpected_issues(&parsed_2024)
        .iter()
        .any(|(start, _)| *start == extern_start));
}

#[test]
fn classifies_local_extern_functions_as_functions() {
    let source = r#"
fn inspect() {
    extern "C" fn safe_foreign() {}
    unsafe extern "C" fn unsafe_foreign() {}
}
"#;
    let parsed = parse(source, "2024");
    let function_names = parsed
        .syntax_nodes()
        .iter()
        .filter(|node| node.kind() == SyntaxNodeKind::LocalItem)
        .filter_map(|node| node.item_syntax())
        .filter_map(|item| match item.kind() {
            ItemSyntaxKind::Function {
                name: Some(name),
                has_extern_modifier: true,
            } => Some(name.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();

    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert_eq!(function_names, vec!["safe_foreign", "unsafe_foreign"]);
    assert!(!parsed.syntax_nodes().iter().any(|node| {
        node.kind() == SyntaxNodeKind::LocalItem
            && matches!(
                node.item_syntax().map(|item| item.kind()),
                Some(ItemSyntaxKind::ExternBlock { .. })
            )
    }));
}

#[test]
fn parses_method_calls_after_tuple_field_access() {
    let source = "fn f() { tuple.0.extend_from_slice(bytes); }";
    let parsed = parse(source, "2021");

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
}

#[test]
fn parses_chained_tuple_field_accesses() {
    let source = "struct Inner(u8, u8); struct Outer(Inner); impl Outer { fn first(&self) -> u8 { self.0.0 } fn second(&self) -> u8 { self.0.1 } } fn main() {}";
    let parsed = parse(source, "2021");

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());

    for (expression_text, expected_index) in [("self.0.0", 0), ("self.0.1", 1)] {
        let expression = parsed
            .syntax_nodes()
            .iter()
            .filter_map(|node| node.expression_syntax())
            .find(|expression| source.get(expression.bounds()) == Some(expression_text))
            .expect("链式 tuple 字段访问表达式");

        assert!(matches!(
            expression.kind(),
            ExpressionSyntaxKind::TupleField { base, index }
                if *index == expected_index
                    && matches!(base.kind(), ExpressionSyntaxKind::TupleField { base, index: 0 }
                        if matches!(base.kind(), ExpressionSyntaxKind::Path(path)
                            if path.segments().first().is_some_and(|segment| segment.name() == "self")))
        ));
    }
}

#[test]
fn parses_three_level_tuple_field_access_with_trivia() {
    let expression_text = "tuple. /* first index */ 0. // second index\n 1.2";
    let source = format!("fn f() {{ {expression_text}; }}");
    let parsed = parse(&source, "2021");

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());

    let expression = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .find(|expression| source.get(expression.bounds()) == Some(expression_text))
        .expect("带 trivia 的三层 tuple 字段访问表达式");

    assert!(matches!(
        expression.kind(),
        ExpressionSyntaxKind::TupleField { base, index: 2 }
            if matches!(base.kind(), ExpressionSyntaxKind::TupleField { base, index: 1 }
                if matches!(base.kind(), ExpressionSyntaxKind::TupleField { base, index: 0 }
                    if matches!(base.kind(), ExpressionSyntaxKind::Path(path)
                        if path.segments().first().is_some_and(|segment| segment.name() == "tuple"))))
    ));
}

#[test]
fn parses_tuple_field_methods_starting_with_float_suffix_letters() {
    let source =
        "fn f() { tuple.0.extend(); tuple.0.example(); tuple.0.f64(); tuple.0.Example(); }";
    let parsed = parse(source, "2021");
    let methods = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .filter_map(|expression| match expression.kind() {
            ExpressionSyntaxKind::MethodCall { method, .. } => Some(method.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert_eq!(methods, vec!["extend", "example", "f64", "Example"]);
}

#[test]
fn parses_borrow_of_identifier_raw_in_generated_test_body() {
    let source = r#"
#[test]
fn generated_byte_strings_round_trip() {
    let rounds = if cfg!(miri) { 50 } else { 20_000 };
    let mut rng = XorShift {
        state: 0x9e37_79b9_7f4a_7c15,
    };
    for round in 0..rounds {
        let raw = rng.bytes();
        for codec in [PercentCodec::path(), PercentCodec::name()] {
            let encoded = codec.encode(&raw);
            assert_eq!(
                PercentCodec::decode(&encoded),
                Decoded {
                    bytes: raw.clone(),
                    malformed: 0
                },
                "round {round}"
            );
        }
    }
}
"#;
    let parsed = parse(source, "2021");
    let raw_end = source.find("&raw").expect("&raw 借用位置") + "&raw".len();

    assert!(
        !parsed.issues().iter().any(|issue| {
            issue.code() == ParseIssueCode::UnexpectedEof
                && issue.start() == raw_end
                && issue.end() == raw_end
        }),
        "{:?}",
        parsed.issues()
    );
    let argument = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .find_map(|expression| match expression.kind() {
            ExpressionSyntaxKind::MethodCall {
                method, arguments, ..
            } if method == "encode" => arguments.first(),
            _ => None,
        })
        .expect("encode 参数");

    assert!(matches!(
        argument.kind(),
        ExpressionSyntaxKind::Unary {
            operator: UnaryOperator::SharedBorrow,
            operand,
        } if matches!(operand.kind(), ExpressionSyntaxKind::Path(path)
            if path.segments().first().is_some_and(|segment| segment.name() == "raw"))
    ));
}

#[test]
fn distinguishes_raw_borrows_from_mutable_borrows_and_field_borrows() {
    let source = "fn inspect(ptr: *const u8) { let raw_const = &raw const ptr; let raw_mut = &raw mut ptr; let mutable = &mut raw; let field = &raw.field; }";
    let parsed = parse(source, "2021");
    let unary_expressions = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .filter_map(|expression| {
            let ExpressionSyntaxKind::Unary { operator, operand } = expression.kind() else {
                return None;
            };
            source
                .get(expression.bounds())
                .map(|text| UnaryExpressionInfo {
                    text,
                    operator,
                    operand: operand.as_ref(),
                })
        })
        .collect::<Vec<_>>();

    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert!(unary_expressions.iter().any(|unary| {
        unary.text == "&raw const ptr"
            && *unary.operator == UnaryOperator::RawConstBorrow
            && matches!(unary.operand.kind(), ExpressionSyntaxKind::Path(path)
                if path.segments().first().is_some_and(|segment| segment.name() == "ptr"))
    }));
    assert!(unary_expressions.iter().any(|unary| {
        unary.text == "&raw mut ptr"
            && *unary.operator == UnaryOperator::RawMutableBorrow
            && matches!(unary.operand.kind(), ExpressionSyntaxKind::Path(path)
                if path.segments().first().is_some_and(|segment| segment.name() == "ptr"))
    }));
    assert!(unary_expressions.iter().any(|unary| {
        unary.text == "&mut raw"
            && *unary.operator == UnaryOperator::MutableBorrow
            && matches!(unary.operand.kind(), ExpressionSyntaxKind::Path(path)
                if path.segments().first().is_some_and(|segment| segment.name() == "raw"))
    }));
    assert!(unary_expressions.iter().any(|unary| {
        unary.text == "&raw.field"
            && *unary.operator == UnaryOperator::SharedBorrow
            && matches!(unary.operand.kind(), ExpressionSyntaxKind::Field { field, .. } if field == "field")
    }));
}

fn unexpected_issues(parsed: &ParseOutput) -> Vec<(usize, usize)> {
    parsed
        .issues()
        .iter()
        .filter(|issue| issue.kind() == ParseIssueKind::UnexpectedToken)
        .map(|issue| (issue.start(), issue.end()))
        .collect()
}

#[test]
fn keeps_shift_discriminants_separate_from_enum_variants() {
    let parsed = parse("enum E { A = 1 << 0, B = 2 }", "2021");
    let variants = parsed
        .syntax_nodes()
        .iter()
        .filter(|node| node.kind() == SyntaxNodeKind::EnumVariant)
        .filter_map(|node| node.enum_variant_name())
        .collect::<Vec<_>>();

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert_eq!(variants, vec!["A", "B"]);
}

#[test]
fn parses_explicit_lifetime_receivers_and_preserves_parameter_ranges() {
    let source = "struct S; impl S { fn src<'src>(&'src mut self) {} fn env<'env>(&'env mut self) {} fn a<'a>(&'a mut self) {} fn storage<'storage>(&'storage self) {} fn child<'child>(&'child mut self) {} fn b<'b>(&'b mut self) {} fn index<'index>(&'index mut self) {} fn index_shared<'index>(&'index self) {} fn shared(&self) {} fn mutable(&mut self) {} fn value(mut self) {} fn plain(self) {} }";
    let parsed = parse(source, "2021");
    let parameters = parsed
        .syntax_nodes()
        .iter()
        .filter(|node| node.kind() == SyntaxNodeKind::Parameter)
        .collect::<Vec<_>>();

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert_eq!(parameters.len(), 12);
    assert!(parameters
        .iter()
        .all(|node| node.is_receiver_parameter() == Some(true)));
    assert!(parameters.iter().all(|node| {
        node.children()
            .iter()
            .filter_map(|id| parsed.node(*id))
            .find(|child| child.kind() == SyntaxNodeKind::Pattern)
            .and_then(|child| child.pattern_syntax())
            .is_some_and(|pattern| pattern.bounds() == (node.start()..node.end()))
    }));
    assert_eq!(
        parameters
            .iter()
            .filter_map(|node| {
                node.children()
                    .iter()
                    .filter_map(|id| parsed.node(*id))
                    .find(|child| child.kind() == SyntaxNodeKind::Pattern)
                    .and_then(|child| child.pattern_syntax())
            })
            .filter(|pattern| matches!(pattern.kind(), PatternSyntaxKind::Reference { .. }))
            .count(),
        10
    );
    assert!(parameters.iter().all(|node| {
        source
            .get(node.start()..node.end())
            .is_some_and(|text| text.contains("self"))
    }));
}

#[test]
fn parses_closure_parameters_with_nested_reference_patterns() {
    let source = "fn inspect(path: &[u8]) { let _ = path.iter().take_while(|&&byte| byte == b'/').count(); }";
    let parsed = parse(source, "2021");

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    let closure = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .find_map(|expression| match expression.kind() {
            ExpressionSyntaxKind::Closure { parameters, .. } => Some(parameters),
            _ => None,
        })
        .expect("闭包语法节点");
    let pattern = closure.first().expect("闭包参数").pattern();
    assert_eq!(source.get(pattern.bounds()), Some("&&byte"));

    let PatternSyntaxKind::Reference { pattern, .. } = pattern.kind() else {
        panic!("第一个 & 应解析为引用模式");
    };
    let PatternSyntaxKind::Reference { pattern, .. } = pattern.kind() else {
        panic!("第二个 & 应解析为嵌套引用模式");
    };
    assert!(matches!(
        pattern.kind(),
        PatternSyntaxKind::Binding { name, .. } if name == "byte"
    ));
}

#[test]
fn preserves_single_and_repeated_reference_patterns_and_logical_and() {
    let source = "fn inspect(left: bool, right: bool) { let _ = |&single| single; let _ = |&&&triple| triple; let _ = left && right; }";
    let parsed = parse(source, "2021");
    let patterns = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .filter_map(|expression| match expression.kind() {
            ExpressionSyntaxKind::Closure { parameters, .. } => Some(parameters),
            _ => None,
        })
        .flat_map(|parameters| parameters.iter().map(|parameter| parameter.pattern()))
        .collect::<Vec<_>>();

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert_eq!(patterns.len(), 2);
    assert_eq!(source.get(patterns[0].bounds()), Some("&single"));
    let PatternSyntaxKind::Reference {
        pattern: single_inner,
        ..
    } = patterns[0].kind()
    else {
        panic!("单层 & 应解析为引用模式");
    };
    assert!(matches!(
        single_inner.kind(),
        PatternSyntaxKind::Binding { name, .. } if name == "single"
    ));

    assert_eq!(source.get(patterns[1].bounds()), Some("&&&triple"));
    let mut triple_inner = patterns[1];
    for _ in 0..3 {
        let PatternSyntaxKind::Reference { pattern, .. } = triple_inner.kind() else {
            panic!("连续的 & 应分别解析为嵌套引用模式");
        };
        triple_inner = pattern;
    }
    assert!(matches!(
        triple_inner.kind(),
        PatternSyntaxKind::Binding { name, .. } if name == "triple"
    ));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.expression_syntax().is_some_and(|expression| {
            matches!(
                expression.kind(),
                ExpressionSyntaxKind::Binary { operator, .. } if operator == "&&"
            )
        })
    }));
}

#[test]
fn parses_2024_let_chains_and_keeps_the_2021_edition_diagnostic() {
    let source = "fn inspect(ready: bool, visit: Visit) { if ready && let Some(field) = visit.target.field { let _ = field; } }";
    let parsed_2024 = parse(source, "2024");
    let parsed_2021 = parse(source, "2021");
    let let_start = source.find("let Some(field)").expect("let 条件位置");
    let let_end = source[let_start..]
        .find(" {")
        .map(|offset| let_start + offset)
        .expect("条件结束位置");

    assert!(
        parsed_2024.issues().is_empty(),
        "{:?}",
        parsed_2024.issues()
    );
    assert!(parsed_2024.syntax_nodes().iter().any(|node| {
        node.expression_syntax()
            .is_some_and(|syntax| matches!(syntax.kind(), ExpressionSyntaxKind::Let { .. }))
    }));
    assert!(unexpected_issues(&parsed_2021)
        .iter()
        .any(|(start, end)| *start >= let_start && *end <= let_end));
}

#[test]
fn rejects_let_conditions_outside_and_chains_in_2024() {
    let source = "fn inspect(ready: bool, visit: Visit) { if ready || let Some(field) = visit.target.field {} }";
    let parsed = parse(source, "2024");
    let let_start = source.find("let Some(field)").expect("let 条件位置");

    assert!(unexpected_issues(&parsed)
        .iter()
        .any(|(start, _)| *start == let_start));
}

#[test]
fn parses_foreign_variadics_only_as_final_parameter_markers() {
    let source = "type Callback = unsafe extern \"C\" fn(i32, ...); extern \"C\" { fn printf(format: *const i8, ...); fn malformed(..., value: i32); fn after(value: i32); } fn ordinary(..., value: i32) {} fn kept() {}";
    let parsed = parse(source, "2021");
    let foreign_start = source.find("fn printf").expect("foreign 函数位置");
    let valid_ellipsis = source[foreign_start..]
        .find("...")
        .map(|offset| foreign_start + offset)
        .expect("variadic 标记");
    let malformed_ellipsis = source[valid_ellipsis + 3..]
        .find("...")
        .map(|offset| valid_ellipsis + 3 + offset)
        .expect("非末尾 variadic 标记");
    let ordinary_ellipsis = source[malformed_ellipsis + 3..]
        .find("...")
        .map(|offset| malformed_ellipsis + 3 + offset)
        .expect("普通函数中的非法标记");
    let foreign_functions = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.foreign_item_syntax())
        .filter(|item| matches!(item.kind(), ForeignItemSyntaxKind::Function { .. }))
        .count();
    let foreign_names = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.foreign_item_syntax())
        .filter_map(|item| match item.kind() {
            ForeignItemSyntaxKind::Function { name, .. } => name.as_deref(),
            ForeignItemSyntaxKind::Static { .. } => None,
        })
        .collect::<Vec<_>>();

    assert!(foreign_functions >= 3, "{:?}", parsed.syntax_nodes());
    assert!(foreign_names.contains(&"printf"));
    assert!(foreign_names.contains(&"malformed"));
    assert!(foreign_names.contains(&"after"));
    assert!(unexpected_issues(&parsed)
        .iter()
        .any(|(start, end)| { *start == malformed_ellipsis && *end == malformed_ellipsis + 3 }));
    assert!(unexpected_issues(&parsed)
        .iter()
        .any(|(start, end)| { *start == ordinary_ellipsis && *end == ordinary_ellipsis + 3 }));
    assert!(!unexpected_issues(&parsed)
        .iter()
        .any(|(start, _)| *start == valid_ellipsis));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        matches!(
            node.type_syntax().map(|syntax| syntax.kind()),
            Some(TypeSyntaxKind::FunctionPointer { variadic: true, .. })
        )
    }));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.item_syntax().is_some_and(|item| {
            matches!(item.kind(), ItemSyntaxKind::Function { name: Some(name), .. } if name == "kept")
        })
    }));
    assert!(!parsed.syntax_nodes().iter().any(|node| {
        node.kind() == SyntaxNodeKind::Parameter
            && source.get(node.start()..node.end()) == Some("...")
            && node
                .parent()
                .and_then(|id| parsed.node(id))
                .is_some_and(|parent| parent.kind() == SyntaxNodeKind::ForeignItem)
    }));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.kind() == SyntaxNodeKind::Parameter
            && source.get(node.start()..node.end()) == Some("...")
            && node
                .parent()
                .and_then(|id| parsed.node(id))
                .is_some_and(|parent| parent.kind() == SyntaxNodeKind::Item)
    }));
}

#[test]
fn parses_mutable_static_in_unsafe_foreign_block_with_nested_raw_pointers() {
    let source = "unsafe extern \"C\" { static mut environ: *const *const libc::c_char; }";
    let parsed = parse(source, "2021");

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert!(parsed.syntax_nodes().iter().any(|node| {
        matches!(
            node.foreign_item_syntax().map(|item| item.kind()),
            Some(ForeignItemSyntaxKind::Static {
                name: Some(name),
                mutable: true,
            }) if name == "environ"
        )
    }));
}

#[test]
fn reuses_let_type_annotation_ranges_for_ast_collection() {
    let source = "fn inspect(errors: Errors, meta: Meta) { let keys: Vec<_> = errors; let value: LitStr = meta.value()?.parse()?; }";
    let parsed = parse(source, "2021");
    let types = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.type_syntax())
        .collect::<Vec<_>>();

    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert!(types.iter().any(|syntax| {
        matches!(syntax.kind(), TypeSyntaxKind::Path(path) if path.segments().first().is_some_and(|segment| segment.name() == "Vec"))
            && parsed.source().slice(syntax.bounds().start, syntax.bounds().end) == Some("Vec<_>")
    }));
    assert!(types.iter().any(|syntax| {
        matches!(syntax.kind(), TypeSyntaxKind::Path(path) if path.segments().first().is_some_and(|segment| segment.name() == "LitStr"))
            && parsed.source().slice(syntax.bounds().start, syntax.bounds().end) == Some("LitStr")
    }));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        matches!(
            node.type_syntax().map(|syntax| syntax.kind()),
            Some(TypeSyntaxKind::Path(_))
        )
    }));
}

#[test]
fn retains_diagnostics_for_incomplete_let_annotations() {
    let source = "fn inspect() { let missing_type: = value; let missing_equals: u8 value; }";
    let parsed = parse(source, "2021");
    let missing_type = source.find(": =").expect("缺失类型") + 2;
    let missing_equals = source.rfind("value;").expect("缺少赋值符");

    assert!(!parsed.issues().is_empty());
    assert!(parsed
        .issues()
        .iter()
        .all(|issue| issue.kind() == ParseIssueKind::UnexpectedToken));
    assert!(parsed
        .issues()
        .iter()
        .any(|issue| issue.start() == missing_type && issue.end() == missing_type + 1));
    assert!(parsed
        .issues()
        .iter()
        .any(|issue| issue.start() == missing_equals));
}

#[test]
fn parses_nested_qualified_associated_types_without_spacing() {
    let source = r#"
trait Fs { type Dir; }
trait Platform { type Fs: Fs; }
struct TrashDirs<T>(T);
struct Error;

pub(crate) fn discover<P: Platform>(
    platform: &P,
    include_network: bool,
) -> Result<Vec<TrashDirs<<<P as Platform>::Fs as Fs>::Dir>>, Error> {}

pub(crate) fn project<P: Platform>() -> <<P as Platform>::Fs as Fs>::Dir {}
"#;
    let parsed = parse(source, "2021");
    let expected_type = "Result<Vec<TrashDirs<<<P as Platform>::Fs as Fs>::Dir>>, Error>";
    let direct_type = "<<P as Platform>::Fs as Fs>::Dir";

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "issues: {:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "issues: {:?}", parsed.issues());
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.type_syntax().is_some_and(|syntax| {
            parsed
                .source()
                .slice(syntax.bounds().start, syntax.bounds().end)
                == Some(expected_type)
        })
    }));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.type_syntax().is_some_and(|syntax| {
            parsed
                .source()
                .slice(syntax.bounds().start, syntax.bounds().end)
                == Some(direct_type)
        })
    }));
}

#[test]
fn parses_turbofish_arguments_on_qualified_associated_types() {
    let source = "fn f() { <AtomicStorage as Storage>::OptionPtr::<i32>::new(); }";
    let expected_path = "<AtomicStorage as Storage>::OptionPtr::<i32>::new";
    let parsed = parse(source, "2021");

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "issues: {:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "issues: {:?}", parsed.issues());

    let call = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .find(|expression| {
            matches!(
                expression.kind(),
                ExpressionSyntaxKind::Call { callee, .. }
                    if parsed.source().slice(callee.bounds().start, callee.bounds().end)
                        == Some(expected_path)
            )
        })
        .expect("限定 GAT 构造器调用");
    let ExpressionSyntaxKind::Call { callee, .. } = call.kind() else {
        unreachable!("匹配到的表达式应为调用")
    };
    let ExpressionSyntaxKind::Path(path) = callee.kind() else {
        panic!("构造器被解析为路径")
    };

    assert!(path.qualified_self().is_some());
    assert_eq!(
        path.segments()
            .iter()
            .map(|segment| segment.name())
            .collect::<Vec<_>>(),
        vec!["OptionPtr", "new"]
    );
    let arguments = path.segments()[0].arguments();
    assert_eq!(arguments.len(), 1);
    let GenericArgumentSyntax::Type(argument) = &arguments[0] else {
        panic!("GAT 参数应解析为类型")
    };
    assert_eq!(
        parsed
            .source()
            .slice(argument.bounds().start, argument.bounds().end),
        Some("i32")
    );
}

#[test]
fn preserves_qualified_path_turbofish_boundaries() {
    let source = "fn f() { <S as T>::Assoc::new(); <S as T>::Assoc::<i32>::new(); <S as T>::Assoc::<i32, u8>::new(); <S as T>::Assoc::<Vec<Vec<u8>>>::new(); <S as T>::Assoc::<i32>::nested::new(); Vec::<Vec<u8>>::new(); }";
    let parsed = parse(source, "2021");
    let call_paths = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .filter_map(|expression| {
            let ExpressionSyntaxKind::Call { callee, .. } = expression.kind() else {
                return None;
            };
            let ExpressionSyntaxKind::Path(path) = callee.kind() else {
                return None;
            };
            Some((
                parsed
                    .source()
                    .slice(callee.bounds().start, callee.bounds().end)?,
                path,
            ))
        })
        .collect::<Vec<_>>();

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "issues: {:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "issues: {:?}", parsed.issues());

    let without_turbofish = call_paths
        .iter()
        .find(|(text, _)| *text == "<S as T>::Assoc::new")
        .expect("无 turbofish 的限定关联路径")
        .1;
    assert_eq!(without_turbofish.segments()[0].arguments().len(), 0);

    let one_argument = call_paths
        .iter()
        .find(|(text, _)| *text == "<S as T>::Assoc::<i32>::new")
        .expect("单参数限定关联路径")
        .1;
    assert_eq!(one_argument.segments()[0].arguments().len(), 1);
    assert_eq!(
        parsed.source().slice(
            one_argument.segments()[0].bounds().start,
            one_argument.segments()[0].bounds().end
        ),
        Some("Assoc::<i32>")
    );

    let multiple_arguments = call_paths
        .iter()
        .find(|(text, _)| *text == "<S as T>::Assoc::<i32, u8>::new")
        .expect("多参数限定关联路径")
        .1;
    assert_eq!(multiple_arguments.segments()[0].arguments().len(), 2);

    let nested_argument = call_paths
        .iter()
        .find(|(text, _)| *text == "<S as T>::Assoc::<Vec<Vec<u8>>>::new")
        .expect("嵌套类型参数的限定关联路径")
        .1;
    let GenericArgumentSyntax::Type(argument) = &nested_argument.segments()[0].arguments()[0]
    else {
        panic!("嵌套参数应解析为类型")
    };
    assert_eq!(
        parsed
            .source()
            .slice(argument.bounds().start, argument.bounds().end),
        Some("Vec<Vec<u8>>")
    );

    let continued_path = call_paths
        .iter()
        .find(|(text, _)| *text == "<S as T>::Assoc::<i32>::nested::new")
        .expect("turbofish 后继续解析路径段")
        .1;
    assert_eq!(
        continued_path
            .segments()
            .iter()
            .map(|segment| segment.name())
            .collect::<Vec<_>>(),
        vec!["Assoc", "nested", "new"]
    );

    let unqualified_path = call_paths
        .iter()
        .find(|(text, _)| *text == "Vec::<Vec<u8>>::new")
        .expect("非限定路径 turbofish")
        .1;
    assert_eq!(
        unqualified_path
            .segments()
            .iter()
            .map(|segment| segment.name())
            .collect::<Vec<_>>(),
        vec!["Vec", "new"]
    );
}

#[test]
fn parses_real_world_2024_let_chain_condition() {
    let source = r#"
fn inspect(mut visit: Visit, context: &mut Context, mut out: Output) {
    if visit.value.source() == ValueSource::SchemaDefault
        && visit.target.span.is_none()
        && let Some(field) = visit.target.field
    {
        visit.target.span = Some(
            TreeSupport::schema_call(
                &mut context.resources.schema_access_errors,
                |schema_out| field.span(schema_out),
                out.reborrow(),
            )?
            .into(),
        );
    }
}
"#;
    let parsed = parse(source, "2024");

    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
}

#[test]
fn parses_real_world_let_binding_with_nested_generic_type() {
    let source = r#"
fn inspect(errors: Errors) -> TestResult<()> {
    let keys: Vec<_> = errors
        .diagnostics()
        .iter()
        .map(|d| -> TestResult<_> {
            d.path()
                .test_value()?
                .segments()
                .last()
                .test_value()?
                .as_map_key()
                .test_value()
        })
        .collect::<TestResult<Vec<_>>>()?;
    let _ = keys;
    Ok(())
}
"#;
    let parsed = parse(source, "2021");

    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
}

#[test]
fn parses_real_world_let_binding_with_explicit_path_type() {
    let source = r#"
fn inspect(meta: Meta) -> TestResult<()> {
    let value: LitStr = meta.value()?.parse()?;
    Self::validate_name(&value.value(), value.span())?;
    result.rename = Some(value);
    Ok(())
}
"#;
    let parsed = parse(source, "2021");

    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
}

#[test]
fn parses_explicit_let_type_inside_a_closure_if_branch() {
    let source = r#"
fn inspect(attribute: Attribute, result: &mut State) -> Result<()> {
    attribute.parse_nested_meta(|meta| {
        if meta.path.is_ident("rename") {
            if result.rename.is_some() {
                return Err(meta.error("rename cannot repeat"));
            }
            let value: LitStr = meta.value()?.parse()?;
            Self::validate_name(&value.value(), value.span())?;
            result.rename = Some(value);
        }
        Ok(())
    })?;
    Ok(())
}
"#;
    let parsed = parse(source, "2021");
    let colon = source.find("let value: LitStr").expect("显式类型绑定") + 9;
    let value_statement_count = parsed
        .syntax_nodes()
        .iter()
        .filter(|node| {
            node.kind() == SyntaxNodeKind::Statement
                && source.get(node.start()..node.end())
                    == Some("let value: LitStr = meta.value()?.parse()?;")
        })
        .count();

    assert!(
        !unexpected_issues(&parsed)
            .iter()
            .any(|(start, end)| *start == colon && *end == colon + 1),
        "{:?}",
        parsed.issues()
    );
    assert_eq!(value_statement_count, 1, "{:?}", parsed.syntax_nodes());
}

#[test]
fn parses_nested_generic_let_type_in_an_if_else_branch() {
    let source = r#"
fn map_failures_keep_source_order_and_diagnostic_budget_stops_later_reads() -> TestResult<()> {
    let schema = compile(&ALL_TYPES)?;
    let text = replace(&ALL_TYPES, "labels: {\"tier\": \"production\"}", "labels: {\"z\": \"\", \"a\": \"\"}")?;
    for budget in [0, 1, 2, 3] {
        let mut limits = ConfigLimits::default();
        limits = limits.with_max_diagnostics(budget);
        let mut provider = MemoryEnvironment::required(&ALL_TYPES);
        let errors = parse(&ALL_TYPES, &schema, &text, &mut provider, &limits).test_error()?;
        test_eq!(errors.diagnostics().len(), budget.clamp(1, 2))?;
        if budget <= 1 {
            assert_code(&errors, DiagnosticCode::CONFIG_VALIDATION_ERROR)?;
            test_assert!(errors.is_truncated())?;
            test_assert!(!provider.calls.contains_key("TYPOL_NOTIFY_TOKEN"))?;
        } else if budget == 2 {
            test_eq!(
                errors.diagnostics().last().test_value()?.code(),
                DiagnosticCode::DIAGNOSTIC_LIMIT_REACHED
            )?;
            test_assert!(errors.is_truncated())?;
            test_assert!(!provider.calls.contains_key("TYPOL_NOTIFY_TOKEN"))?;
        } else {
            assert_code(&errors, DiagnosticCode::CONFIG_VALIDATION_ERROR)?;
            test_assert!(!errors.is_truncated())?;
            let keys: Vec<_> = errors
                .diagnostics()
                .iter()
                .map(|d| -> TestResult<_> {
                    d.path()
                        .test_value()?
                        .segments()
                        .last()
                        .test_value()?
                        .as_map_key()
                        .test_value()
                })
                .collect::<TestResult<Vec<_>>>()?;
            test_eq!(keys, ["z", "a"])?;
            let positions: Vec<_> = errors
                .diagnostics()
                .iter()
                .map(|d| Ok(d.primary().test_value()?.span().start()))
                .collect::<TestResult<Vec<_>>>()?;
            test_assert!(TestCheck::item(&positions, 0)? < TestCheck::item(&positions, 1)?)?;
            test_eq!(
                provider
                    .calls
                    .get("TYPOL_NOTIFY_TOKEN")
                    .copied()
                    .test_value()?,
                1
            )?;
        }
    }
    Ok(())
}
"#;
    let parsed = parse(source, "2021");
    let colon = source.find("let keys: Vec<_>").expect("显式类型绑定") + 8;

    assert!(
        !unexpected_issues(&parsed)
            .iter()
            .any(|(start, end)| *start == colon && *end == colon + 1),
        "{:?}",
        parsed.issues()
    );
}

#[test]
fn parses_repr_align_attributes_on_global_and_local_types() {
    let source = r#"
#[repr(align(256))]
struct Aligned(u8);

fn local_type() {
    #[repr(align(64))]
    struct LocalAligned(u64);
}
"#;
    let parsed = parse(source, "2021");
    let repr_attributes = parsed
        .syntax_nodes()
        .iter()
        .flat_map(|node| node.attributes())
        .filter(|attribute| attribute.path() == ["repr"])
        .collect::<Vec<_>>();

    assert_eq!(repr_attributes.len(), 2, "{:?}", parsed.syntax_nodes());
    assert!(
        parsed
            .issues()
            .iter()
            .all(|issue| issue.kind() != ParseIssueKind::InvalidAttribute),
        "{:?}",
        parsed.issues()
    );
    assert_eq!(
        repr_attributes
            .iter()
            .map(|attribute| attribute.meta().normalized())
            .collect::<Vec<_>>(),
        ["repr(align(256))", "repr(align(64))"]
    );
    for (attribute, expected_value) in repr_attributes.iter().zip(["256", "64"]) {
        let [AttributeMetaArgument::Meta(align)] = attribute.meta().arguments() else {
            panic!("repr 列表应保留 align 元数据")
        };
        assert_eq!(align.path(), ["align"]);
        let [AttributeMetaArgument::Value(value)] = align.arguments() else {
            panic!("align 列表应保留直接值参数")
        };
        assert!(matches!(
            value.kind(),
            AttributeMetaValueKind::Literal {
                kind: LiteralKind::Number,
                ..
            }
        ));
        assert_eq!(source.get(value.bounds()), Some(expected_value));
    }
}

#[test]
fn keeps_attribute_diagnostics_for_missing_values_and_unclosed_groups() {
    let parsed = parse(
        "#[meta(,)] struct MissingListValue;\n#[meta(=1)] struct InvalidSeparator;\n#[meta =] struct MissingNamedValue;\n#[meta((1)] struct UnclosedGroup;",
        "2021",
    );
    let invalid_attributes = parsed
        .issues()
        .iter()
        .filter(|issue| issue.code() == ParseIssueCode::InvalidAttribute)
        .count();

    assert_eq!(invalid_attributes, 4, "{:?}", parsed.issues());
    assert!(parsed
        .issues()
        .iter()
        .any(|issue| issue.code() == ParseIssueCode::UnclosedDelimiter));
}

#[test]
fn scans_quote_interpolations_as_opaque_tokens_and_keeps_nested_macros() {
    let source =
        "fn inspect() { quote!(#name!(); #(#repeat_name!(); nested!())*; #[invalid(,)] #![=]); }";
    let parsed = RustParser::parse_structure(
        SourceFile::new("src/parser_regressions.rs", source),
        ParseOptions::default(),
    )
    .expect("structural parse succeeds");
    let macro_names = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .filter_map(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .map(|segment| segment.name())
        })
        .collect::<Vec<_>>();

    assert!(parsed
        .issues()
        .iter()
        .all(|issue| issue.code() != ParseIssueCode::InvalidAttribute));
    assert_eq!(macro_names, ["quote", "nested"]);
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.macro_invocation().is_some_and(|invocation| {
            invocation.path().segments().last().is_some_and(|segment| {
                segment.name() == "quote"
                    && invocation.input().status() == &MacroInputParseResult::Unbound
            })
        })
    }));
}

#[test]
fn retains_invalid_attribute_diagnostics_in_source_ranges() {
    let parsed = parse("fn malformed() #name {}", "2021");

    assert!(parsed
        .issues()
        .iter()
        .any(|issue| issue.code() == ParseIssueCode::InvalidAttribute));
}

#[test]
fn parses_closure_parameters_with_generic_type_arguments() {
    let source = r#"
fn sort_fields() {
    slots.sort_by(
        |left, right, mut sort_out: Out<'_, '_, BuildError>| {
            let left_id = ty
                .record()
                .fields
                .get(*left)
                .ok_or(BudgetError::invariant(&INDEX_SORT_INVARIANT))
                .store_err_into(sort_out.reborrow())?;
            let right_id = ty
                .record()
                .fields
                .get(*right)
                .ok_or(BudgetError::invariant(&INDEX_SORT_INVARIANT))
                .store_err_into(sort_out.reborrow())?;
            let left = fields
                .get(left_id.index())
                .ok_or(BudgetError::invariant(&INDEX_SORT_INVARIANT))
                .store_err_into(sort_out.reborrow())?;
            let right = fields
                .get(right_id.index())
                .ok_or(BudgetError::invariant(&INDEX_SORT_INVARIANT))
                .store_err_into(sort_out.reborrow())?;
            let order = execution.compare_text(
                &left.record().name,
                &right.record().name,
                sort_out.reborrow(),
            )?;
            Ok(order)
        },
        out.reborrow(),
    )?;
}

fn sort_variants() {
    ordered.sort_by(
        |left, right, mut sort_out: Out<'_, '_, BuildError>| {
            let left_id = ty
                .record()
                .variants
                .get(*left)
                .ok_or(BudgetError::invariant(&VARIANT_INDEX_INVARIANT))
                .store_err_into(sort_out.reborrow())?;
            let right_id = ty
                .record()
                .variants
                .get(*right)
                .ok_or(BudgetError::invariant(&VARIANT_INDEX_INVARIANT))
                .store_err_into(sort_out.reborrow())?;
            let left = variant_records
                .get(left_id.index())
                .ok_or(BudgetError::invariant(&VARIANT_INDEX_INVARIANT))
                .store_err_into(sort_out.reborrow())?;
            let right = variant_records
                .get(right_id.index())
                .ok_or(BudgetError::invariant(&VARIANT_INDEX_INVARIANT))
                .store_err_into(sort_out.reborrow())?;
            execution.compare_text(
                &left.record().name,
                &right.record().name,
                sort_out.reborrow(),
            )
        },
        out.reborrow(),
    )?;
}

fn read_schema(kind: Kind) {
    let _ = |out: Out<'_, '_, HostError>| {
        Err(out.fail(HostError::new(HostOperation::SchemaRead, kind)))
    };
}
"#;
    let parsed = parse(source, "2021");
    let closures = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .filter_map(|expression| match expression.kind() {
            ExpressionSyntaxKind::Closure { parameters, .. } => Some(parameters.as_slice()),
            _ => None,
        })
        .collect::<Vec<_>>();

    assert!(
        parsed
            .issues()
            .iter()
            .all(|issue| issue.code() != ParseIssueCode::UnexpectedEof),
        "{:?}",
        parsed.issues()
    );
    assert_eq!(
        closures
            .iter()
            .map(|parameters| parameters.len())
            .collect::<Vec<_>>(),
        [3, 3, 1]
    );
    assert_eq!(
        closures
            .iter()
            .map(|parameters| {
                parameters
                    .last()
                    .and_then(|parameter| parameter.ty())
                    .and_then(|ty| source.get(ty.bounds()))
                    .unwrap_or("")
            })
            .collect::<Vec<_>>(),
        [
            "Out<'_, '_, BuildError>",
            "Out<'_, '_, BuildError>",
            "Out<'_, '_, HostError>"
        ]
    );
}

#[test]
fn parses_repeated_reference_types_without_changing_logical_and_or_patterns() {
    let source = r#"
fn pass(value: &&str) -> &&str { let local: &&str = value; local }
fn f(left: bool, right: bool) {
    let _ = |value: &str| value;
    let _ = |value: &&str| value;
    let _ = |value: &&&str| value;
    let _ = |&single| single;
    let _ = |&&&triple| triple;
    let _ = left && right;
}
"#;
    let parsed = parse(source, "2021");
    let double_reference_start = source
        .find("value: &&str|")
        .map(|start| start + "value: ".len())
        .expect("闭包中的双重引用类型位置");
    let mut closures = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .filter_map(|expression| match expression.kind() {
            ExpressionSyntaxKind::Closure { parameters, .. } => Some(parameters),
            _ => None,
        })
        .collect::<Vec<_>>();
    closures.sort_by_key(|parameters| {
        parameters
            .first()
            .map(|parameter| parameter.bounds().start)
            .unwrap_or(usize::MAX)
    });
    let mut closure_types = closures
        .iter()
        .filter_map(|parameters| parameters.first()?.ty())
        .collect::<Vec<_>>();
    closure_types.sort_by_key(|ty| ty.bounds().start);

    assert_eq!(
        parsed.coverage(),
        CoverageStatus::Complete,
        "{:?}",
        parsed.issues()
    );
    assert!(parsed.issues().is_empty(), "{:?}", parsed.issues());
    assert!(!parsed.issues().iter().any(|issue| {
        issue.code() == ParseIssueCode::UnexpectedToken
            && issue.start() < double_reference_start + 2
            && double_reference_start < issue.end()
    }));
    assert_eq!(closure_types.len(), 3);

    for (ty, (expected, expected_depth)) in
        closure_types
            .iter()
            .zip([("&str", 1), ("&&str", 2), ("&&&str", 3)])
    {
        let bounds = ty.bounds();
        assert_eq!(source.get(bounds.clone()), Some(expected));
        let mut current = *ty;
        let mut depth = 0;
        while let TypeSyntaxKind::Reference { target, .. } = current.kind() {
            assert_eq!(source.get(current.bounds()), Some(&expected[depth..]));
            current = target;
            depth += 1;
        }
        assert_eq!(depth, expected_depth);
        assert_eq!(source.get(current.bounds()), Some("str"));
    }

    assert_eq!(closures.len(), 5);
    assert_eq!(
        source.get(closures[3][0].pattern().bounds()),
        Some("&single")
    );
    assert_eq!(
        source.get(closures[4][0].pattern().bounds()),
        Some("&&&triple")
    );
    let mut triple_pattern = closures[4][0].pattern();
    for _ in 0..3 {
        let PatternSyntaxKind::Reference { pattern, .. } = triple_pattern.kind() else {
            panic!("连续的 & 应分别解析为嵌套引用模式");
        };
        triple_pattern = pattern;
    }
    assert!(matches!(
        triple_pattern.kind(),
        PatternSyntaxKind::Binding { name, .. } if name == "triple"
    ));
    assert!(parsed.syntax_nodes().iter().any(|node| {
        node.expression_syntax().is_some_and(|expression| {
            matches!(
                expression.kind(),
                ExpressionSyntaxKind::Binary { operator, .. } if operator == "&&"
            )
        })
    }));
}

#[test]
fn splits_closure_parameters_after_nested_generic_closers() {
    let source = "fn inspect() { let _ = |value: Outer<Inner<Left, Right>>, tail: u8| (); }";
    let parsed = parse(source, "2021");
    let parameters = parsed
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.expression_syntax())
        .find_map(|expression| match expression.kind() {
            ExpressionSyntaxKind::Closure { parameters, .. } => Some(parameters),
            _ => None,
        })
        .expect("闭包参数");

    assert!(parsed
        .issues()
        .iter()
        .all(|issue| issue.code() != ParseIssueCode::UnexpectedEof));
    assert_eq!(parameters.len(), 2);
    assert_eq!(
        parameters
            .first()
            .and_then(|parameter| parameter.ty())
            .and_then(|ty| source.get(ty.bounds())),
        Some("Outer<Inner<Left, Right>>")
    );
}

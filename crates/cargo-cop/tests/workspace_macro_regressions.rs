use std::{
    env, fs,
    path::PathBuf,
    process::id,
    sync::atomic::{AtomicU64, Ordering},
};

use cop_analysis::{
    AnalysisRequest, AnalysisSnapshot, ExpansionLexicalScopeKind, ExpansionMacroSource,
    PathNamespace, ProjectAnalyzer, ResolutionTarget,
};
use cop_cargo::{
    CargoDiscoveryRequest, CargoProjectLoader, CargoSelection, DependencyKind, FeatureSelection,
    TargetSelector,
};
use cop_cfg::{CfgDecision, CfgValue, ScopedCfgValue};
use cop_config::{
    ConfigLoader, ConfigOverrides, ConfigRequest, ConfigResolutionInput, ConfigResolver,
};
use cop_model::{AnalysisIssueKind, DiagnosticKind, RuleId, ScanStatus};
use cop_rules::RuleEngine;
use cop_syntax::{CoverageStatus, ItemSyntaxKind, MacroInputParseResult, MacroMatcherOutcome};

static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let sequence = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
        let root = env::temp_dir().join(format!("cargo-cop-workspace-macro-{}-{sequence}", id()));
        fs::create_dir_all(&root).expect("create fixture directory");
        Self { root }
    }

    fn write(&self, relative_path: &str, contents: &str) {
        let path = self.root.join(relative_path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create fixture parent directory");
        }
        fs::write(path, contents).expect("write fixture file");
    }

    fn enable_declarative_macro_expansion_scan(&self) {
        self.write(
            "cargo-cop.toml",
            "version = 4\n\n[scan]\nscan_declarative_macro_expansions = true\n",
        );
    }

    fn analyze_single_package(&self) -> AnalysisSnapshot {
        let discovery =
            CargoProjectLoader::discover(CargoDiscoveryRequest::new(self.root.join("Cargo.toml")))
                .expect("Cargo metadata");
        let project = TargetSelector::select(
            discovery,
            CargoSelection::new(FeatureSelection::new(Vec::new(), false, false))
                .with_current_directory(self.root.clone()),
        )
        .expect("select package target");
        ProjectAnalyzer::analyze(AnalysisRequest::new(
            project.packages().first().expect("package target"),
        ))
        .expect("analyze package")
    }
}

#[test]
fn target_specific_dependency_features_are_resolved_per_declaration() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"base\"]\nresolver = \"2\"\n",
    );
    fixture.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[target.'cfg(unix)'.dependencies]\nbase = { path = \"../base\", features = [\"unix_export\"] }\n\n[target.'cfg(windows)'.dependencies]\nbase = { path = \"../base\", features = [\"windows_export\"] }\n",
    );
    fixture.write("app/src/lib.rs", "pub fn app() {}\n");
    fixture.write(
        "base/Cargo.toml",
        "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nunix_export = []\nwindows_export = []\n",
    );
    fixture.write("base/src/lib.rs", "pub fn base() {}\n");

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, false))
            .with_workspace(true)
            .with_all_targets(true)
            .with_target_triples(Some(vec![
                "x86_64-unknown-linux-gnu".to_owned(),
                "x86_64-pc-windows-msvc".to_owned(),
            ]))
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select workspace targets");
    let base = project
        .packages()
        .iter()
        .find(|package| package.name() == "base")
        .expect("base package");
    let linux_contexts = base
        .targets()
        .iter()
        .filter(|target| target.target_triple() == "x86_64-unknown-linux-gnu")
        .collect::<Vec<_>>();
    let windows_contexts = base
        .targets()
        .iter()
        .filter(|target| target.target_triple() == "x86_64-pc-windows-msvc")
        .collect::<Vec<_>>();

    assert!(!linux_contexts.is_empty());
    assert!(!windows_contexts.is_empty());
    assert!(linux_contexts.iter().all(|target| {
        target.features().contains("unix_export") && !target.features().contains("windows_export")
    }));
    assert!(windows_contexts.iter().all(|target| {
        target.features().contains("windows_export") && !target.features().contains("unix_export")
    }));
}

#[test]
fn binary_targets_resolve_macros_through_the_implicit_library_edge() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        "#[macro_export]\nmacro_rules! check { ($item:item) => { $item }; }\n",
    );
    fixture.write(
        "src/main.rs",
        "fn main() { app::check!(fn captured() {}); }\n",
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, true))
            .with_all_targets(true)
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select package targets");
    let plan = project.compilation_plan();
    let package = project.packages().first().expect("app package");
    let library = plan
        .units()
        .iter()
        .find(|unit| {
            unit.package_id() == package.id()
                && unit.target_kind().iter().any(|kind| kind == "lib")
                && !unit.cfg_test()
        })
        .expect("library unit");
    let binary = plan
        .units()
        .iter()
        .find(|unit| {
            unit.package_id() == package.id()
                && unit.target_kind().iter().any(|kind| kind == "bin")
                && !unit.cfg_test()
        })
        .expect("binary unit");
    assert!(plan.dependency_edges().iter().any(|edge| {
        edge.from() == binary.id()
            && edge.declaration_id().starts_with("implicit-library:")
            && edge.to() == Some(library.id())
    }));

    let provider = ProjectAnalyzer::analyze(
        AnalysisRequest::new(package)
            .with_compilation_plan(plan)
            .with_compilation_unit_id(library.id().as_str()),
    )
    .expect("analyze library provider");
    let consumer = ProjectAnalyzer::analyze(
        AnalysisRequest::new(package)
            .with_workspace_macro_catalog(provider.workspace_macro_catalog())
            .with_compilation_plan(plan)
            .with_compilation_unit_id(binary.id().as_str()),
    )
    .expect("analyze binary consumer");
    let invocation = consumer
        .modules()
        .iter()
        .filter(|module| module.is_crate_root())
        .flat_map(|module| module.parse_output().syntax_nodes())
        .find_map(|node| node.macro_invocation())
        .expect("binary macro invocation");

    assert!(
        matches!(
            invocation.input().status(),
            MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched { .. })
        ),
        "{:?}",
        invocation.input().status()
    );
}

#[test]
fn integration_target_matches_workspace_macro_tokens_from_provider_source() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"base\"]\nresolver = \"2\"\n",
    );
    fixture.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dev-dependencies]\nbase = { path = \"../base\" }\n\n[[test]]\nname = \"macro_consumer\"\npath = \"tests/macro_consumer.rs\"\n",
    );
    fixture.write("app/src/lib.rs", "pub fn app() {}\n");
    fixture.write(
        "app/tests/macro_consumer.rs",
        &format!(
            "//{}\n\
             fn calls() {{\n\
                 base::build_values![in {{ let allocator = make_allocator(); allocator }}; if ready() {{ return; }} else {{ fetch_value()? }}; count()?];\n\
                 base::build_values![in make_allocator(); item(1)?, item(2)];\n\
                 base::build_values![in make_allocator(); item(1), item(1)];\n\
                 base::build_values![in make_allocator(); item(1), item(2),];\n\
                 base::build_values![in {{}};];\n\
                 base::build_values![in make_allocator(); if ready() {{ return; }} else {{ item(3) }}];\n\
                 base::build_values![in make_allocator(); item(4); count()?];\n\
             }}\n",
            "c".repeat(4_096)
        ),
    );
    fixture.write(
        "base/Cargo.toml",
        "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "base/src/lib.rs",
        &format!(
            "//{}\n\
             #[macro_export]\n\
             macro_rules! build_values {{\n\
                 (in $allocator:expr; $value:expr; $count:expr) => {{}};\n\
                 (in $allocator:expr; $($item:expr),+ $(,)?) => {{}};\n\
                 (in $allocator:expr;) => {{}};\
             }}\n",
            "p".repeat(2_048)
        ),
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, false))
            .with_workspace(true)
            .with_all_targets(true)
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select provider and consumer targets");
    let plan = project.compilation_plan();
    let app = project
        .packages()
        .iter()
        .find(|package| package.name() == "app")
        .expect("consumer package");
    let base = project
        .packages()
        .iter()
        .find(|package| package.name() == "base")
        .expect("provider package");
    let provider_unit = plan
        .units()
        .iter()
        .find(|unit| {
            unit.package_id() == base.id()
                && unit.target_kind().iter().any(|kind| kind == "lib")
                && !unit.cfg_test()
        })
        .expect("provider library unit");
    let consumer_unit = plan
        .units()
        .iter()
        .find(|unit| {
            unit.package_id() == app.id()
                && unit.target_name() == "macro_consumer"
                && unit.target_kind().iter().any(|kind| kind == "test")
        })
        .expect("consumer integration test unit");
    assert!(plan.dependency_edges().iter().any(|edge| {
        edge.from() == consumer_unit.id()
            && edge.dependency_key() == "base"
            && edge.to() == Some(provider_unit.id())
    }));

    let provider = ProjectAnalyzer::analyze(
        AnalysisRequest::new(base)
            .with_compilation_plan(plan)
            .with_compilation_unit_id(provider_unit.id().as_str()),
    )
    .expect("analyze macro provider");
    let consumer = ProjectAnalyzer::analyze(
        AnalysisRequest::new(app)
            .with_workspace_macro_catalog(provider.workspace_macro_catalog())
            .with_compilation_plan(plan)
            .with_compilation_unit_id(consumer_unit.id().as_str()),
    )
    .expect("analyze macro consumer");
    let invocations = consumer
        .modules()
        .iter()
        .filter(|module| module.is_crate_root())
        .flat_map(|module| module.parse_output().syntax_nodes())
        .filter_map(|node| node.macro_invocation())
        .collect::<Vec<_>>();

    assert_eq!(invocations.len(), 7);
    for (invocation, expected_arm) in invocations.iter().zip([0, 1, 1, 1, 2, 1, 0]) {
        assert!(
            matches!(
                invocation.input().status(),
                MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                    arm_index,
                    ..
                }) if *arm_index == expected_arm
            ),
            "expected arm {expected_arm}, got {:?}",
            invocation.input().status()
        );
    }
    assert!(
        consumer.status().is_complete(),
        "{:?}",
        consumer.diagnostics()
    );
    assert!(!consumer.diagnostics().iter().any(|diagnostic| matches!(
        diagnostic.kind(),
        DiagnosticKind::Analysis(
            AnalysisIssueKind::MacroMatcherNoArm | AnalysisIssueKind::MacroMatcherLimited
        )
    )));
}

#[test]
fn inactive_provider_nodes_do_not_invalidate_workspace_macro_coverage() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        "#[macro_export]\nmacro_rules! check { ($item:item) => { $item }; }\n\
         #[cfg(test)]\nfn test_only() { opaque!({ #[cfg(hidden_macro_cfg)] let value = 0; }); }\n",
    );
    fixture.write(
        "tests/macro_consumer.rs",
        "app::check!(fn captured() {});\n",
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, false))
            .with_all_targets(true)
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select package targets");
    let plan = project.compilation_plan();
    let package = project.packages().first().expect("app package");
    let library = plan
        .units()
        .iter()
        .find(|unit| {
            unit.package_id() == package.id()
                && unit.target_kind().iter().any(|kind| kind == "lib")
                && !unit.cfg_test()
        })
        .expect("non-test library provider");
    let consumer_unit = plan
        .units()
        .iter()
        .find(|unit| {
            unit.package_id() == package.id()
                && unit.target_name() == "macro_consumer"
                && unit.target_kind().iter().any(|kind| kind == "test")
        })
        .expect("integration test consumer");
    assert!(library.is_provider_required());
    assert!(consumer_unit.cfg_test());
    assert!(plan.dependency_edges().iter().any(|edge| {
        edge.from() == consumer_unit.id()
            && edge.declaration_id().starts_with("implicit-library:")
            && edge.to() == Some(library.id())
    }));

    let provider = ProjectAnalyzer::analyze(
        AnalysisRequest::new(package)
            .with_compilation_plan(plan)
            .with_compilation_unit_id(library.id().as_str()),
    )
    .expect("analyze library provider");
    assert_eq!(provider.status(), ScanStatus::Complete);
    let has_inactive_incomplete_node = provider.modules().iter().any(|module| {
        module.parse_output().syntax_nodes().iter().any(|node| {
            node.coverage() != CoverageStatus::Complete
                && module
                    .configured_ast()
                    .node(node.id())
                    .is_some_and(|configured| {
                        configured.availability_decision() == CfgDecision::False
                    })
        })
    });
    assert!(
        has_inactive_incomplete_node,
        "fixture must contain incomplete raw coverage under a definitely inactive node"
    );

    let consumer = ProjectAnalyzer::analyze(
        AnalysisRequest::new(package)
            .with_workspace_macro_catalog(provider.workspace_macro_catalog())
            .with_compilation_plan(plan)
            .with_compilation_unit_id(consumer_unit.id().as_str()),
    )
    .expect("analyze integration test consumer");
    let invocation = consumer
        .modules()
        .iter()
        .filter(|module| module.is_crate_root())
        .flat_map(|module| module.parse_output().syntax_nodes())
        .find_map(|node| node.macro_invocation())
        .expect("integration test macro invocation");

    assert!(matches!(
        invocation.input().status(),
        MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched { .. })
    ));
}

#[test]
fn cfg_attr_macro_export_is_collected_when_its_feature_is_enabled() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"base\"]\nresolver = \"2\"\n",
    );
    fixture.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nbase = { path = \"../base\", features = [\"exports\"] }\n",
    );
    fixture.write(
        "app/src/lib.rs",
        "pub fn call() { base::check!(fn captured() {}); }\n",
    );
    fixture.write(
        "base/Cargo.toml",
        "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nexports = []\n",
    );
    fixture.write(
        "base/src/lib.rs",
        "#[cfg_attr(feature = \"exports\", macro_export)]\nmacro_rules! check { ($item:item) => { $item }; }\n",
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, false))
            .with_workspace(true)
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select workspace packages");
    let plan = project.compilation_plan();
    let base = project
        .packages()
        .iter()
        .find(|package| package.name() == "base")
        .expect("base package");
    let app = project
        .packages()
        .iter()
        .find(|package| package.name() == "app")
        .expect("app package");
    let base_unit = plan
        .units()
        .iter()
        .find(|unit| {
            unit.package_id() == base.id()
                && unit.target_kind().iter().any(|kind| kind == "lib")
                && !unit.cfg_test()
        })
        .expect("base library unit");
    let app_unit = plan
        .units()
        .iter()
        .find(|unit| {
            unit.package_id() == app.id()
                && unit.target_kind().iter().any(|kind| kind == "lib")
                && !unit.cfg_test()
        })
        .expect("app library unit");
    let provider = ProjectAnalyzer::analyze(
        AnalysisRequest::new(base)
            .with_compilation_plan(plan)
            .with_compilation_unit_id(base_unit.id().as_str()),
    )
    .expect("analyze base provider");
    let consumer = ProjectAnalyzer::analyze(
        AnalysisRequest::new(app)
            .with_workspace_macro_catalog(provider.workspace_macro_catalog())
            .with_compilation_plan(plan)
            .with_compilation_unit_id(app_unit.id().as_str()),
    )
    .expect("analyze app consumer");
    let invocation = consumer
        .modules()
        .iter()
        .filter(|module| module.is_crate_root())
        .flat_map(|module| module.parse_output().syntax_nodes())
        .find_map(|node| node.macro_invocation())
        .expect("external macro invocation");

    assert!(matches!(
        invocation.input().status(),
        MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched { .. })
    ));
}

#[test]
fn same_crate_macro_reexports_resolve_self_and_super_paths() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"base\"]\nresolver = \"2\"\n",
    );
    fixture.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nbase = { path = \"../base\" }\n",
    );
    fixture.write(
        "app/src/lib.rs",
        "pub fn call() { base::api::alias!(fn first() {}); base::api::consumer::parent_alias!(fn second() {}); }\n",
    );
    fixture.write(
        "base/Cargo.toml",
        "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "base/src/lib.rs",
        "#[macro_export]\nmacro_rules! check { ($item:item) => { $item }; }\n\
         pub mod api {\n\
             pub mod nested { pub use crate::check; }\n\
             pub use self::nested::check as alias;\n\
             pub mod sibling { pub use crate::check; }\n\
             pub mod consumer { pub use super::sibling::check as parent_alias; }\n\
         }\n",
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, true))
            .with_workspace(true)
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select workspace packages");
    let plan = project.compilation_plan();
    let base = project
        .packages()
        .iter()
        .find(|package| package.name() == "base")
        .expect("base package");
    let app = project
        .packages()
        .iter()
        .find(|package| package.name() == "app")
        .expect("app package");
    let base_unit = plan
        .units()
        .iter()
        .find(|unit| {
            unit.package_id() == base.id()
                && unit.target_kind().iter().any(|kind| kind == "lib")
                && !unit.cfg_test()
        })
        .expect("base library unit");
    let app_unit = plan
        .units()
        .iter()
        .find(|unit| {
            unit.package_id() == app.id()
                && unit.target_kind().iter().any(|kind| kind == "lib")
                && !unit.cfg_test()
        })
        .expect("app library unit");
    let provider = ProjectAnalyzer::analyze(
        AnalysisRequest::new(base)
            .with_compilation_plan(plan)
            .with_compilation_unit_id(base_unit.id().as_str()),
    )
    .expect("analyze base provider");
    let consumer = ProjectAnalyzer::analyze(
        AnalysisRequest::new(app)
            .with_workspace_macro_catalog(provider.workspace_macro_catalog())
            .with_compilation_plan(plan)
            .with_compilation_unit_id(app_unit.id().as_str()),
    )
    .expect("analyze app consumer");
    let invocations = consumer
        .modules()
        .iter()
        .filter(|module| module.is_crate_root())
        .flat_map(|module| module.parse_output().syntax_nodes())
        .filter_map(|node| node.macro_invocation())
        .collect::<Vec<_>>();

    assert_eq!(invocations.len(), 2);
    assert!(
        invocations.iter().all(|invocation| matches!(
            invocation.input().status(),
            MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched { .. })
        )),
        "{:?}",
        invocations
            .iter()
            .map(|invocation| invocation.input().status())
            .collect::<Vec<_>>()
    );
}

#[test]
fn unknown_cfg_on_external_use_keeps_the_call_identity_uncertain() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"base\"]\nresolver = \"2\"\n",
    );
    fixture.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nbase = { path = \"../base\" }\n",
    );
    fixture.write(
        "app/src/lib.rs",
        "#[cfg(custom_cfg)] use base::check as check;\npub fn call() { check!(fn captured() {}); }\n",
    );
    fixture.write(
        "base/Cargo.toml",
        "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "base/src/lib.rs",
        "#[macro_export]\nmacro_rules! check { ($item:item) => { $item }; }\n",
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, false))
            .with_workspace(true)
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select workspace packages");
    let plan = project.compilation_plan();
    let base = project
        .packages()
        .iter()
        .find(|package| package.name() == "base")
        .expect("base package");
    let app = project
        .packages()
        .iter()
        .find(|package| package.name() == "app")
        .expect("app package");
    let base_unit = plan
        .units()
        .iter()
        .find(|unit| {
            unit.package_id() == base.id()
                && unit.target_kind().iter().any(|kind| kind == "lib")
                && !unit.cfg_test()
        })
        .expect("base library unit");
    let app_unit = plan
        .units()
        .iter()
        .find(|unit| {
            unit.package_id() == app.id()
                && unit.target_kind().iter().any(|kind| kind == "lib")
                && !unit.cfg_test()
        })
        .expect("app library unit");
    let provider = ProjectAnalyzer::analyze(
        AnalysisRequest::new(base)
            .with_compilation_plan(plan)
            .with_compilation_unit_id(base_unit.id().as_str()),
    )
    .expect("analyze base provider");
    let consumer = ProjectAnalyzer::analyze(
        AnalysisRequest::new(app)
            .with_workspace_macro_catalog(provider.workspace_macro_catalog())
            .with_compilation_plan(plan)
            .with_compilation_unit_id(app_unit.id().as_str()),
    )
    .expect("analyze app consumer");
    let invocation = consumer
        .modules()
        .iter()
        .filter(|module| module.is_crate_root())
        .flat_map(|module| module.parse_output().syntax_nodes())
        .find_map(|node| node.macro_invocation())
        .expect("external macro invocation");

    assert!(matches!(
        invocation.input().status(),
        MacroInputParseResult::ExternalIdentityUncertain { dependency } if dependency == "base"
    ));
}

#[test]
fn integration_test_dev_dependency_features_select_the_provider_library_unit() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"base\"]\nresolver = \"2\"\n",
    );
    fixture.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dev-dependencies]\nbase = { path = \"../base\", features = [\"exports\"] }\n\n[[test]]\nname = \"integration\"\npath = \"tests/integration.rs\"\n",
    );
    fixture.write("app/src/lib.rs", "pub fn app() {}\n");
    fixture.write(
        "app/tests/integration.rs",
        "fn integration() { base::check!(fn captured() {}); }\n",
    );
    fixture.write(
        "base/Cargo.toml",
        "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nexports = []\n",
    );
    fixture.write(
        "base/src/lib.rs",
        "#[cfg(feature = \"exports\")]\n#[macro_export]\nmacro_rules! check { ($item:item) => { $item }; }\n",
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, false))
            .with_workspace(true)
            .with_all_targets(true)
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select workspace targets");
    let plan = project.compilation_plan();
    let app = project
        .packages()
        .iter()
        .find(|package| package.name() == "app")
        .expect("app package");
    let base = project
        .packages()
        .iter()
        .find(|package| package.name() == "base")
        .expect("base package");
    let integration_unit = plan
        .units()
        .iter()
        .find(|unit| {
            unit.package_id() == app.id()
                && unit.target_name() == "integration"
                && unit.target_kind().iter().any(|kind| kind == "test")
        })
        .expect("integration test unit");
    let provider_unit_id = plan
        .dependency_edges()
        .iter()
        .find(|edge| {
            edge.from() == integration_unit.id()
                && edge.dependency_key() == "base"
                && edge.dependency_kind() == &DependencyKind::Development
        })
        .and_then(|edge| edge.to())
        .expect("provider library edge");
    let provider_unit = plan
        .units()
        .iter()
        .find(|unit| unit.id() == provider_unit_id)
        .expect("provider library unit");
    assert!(!provider_unit.cfg_test());
    assert!(provider_unit.features().contains("exports"));

    let provider = ProjectAnalyzer::analyze(
        AnalysisRequest::new(base)
            .with_compilation_plan(plan)
            .with_compilation_unit_id(provider_unit.id().as_str()),
    )
    .expect("analyze feature-enabled provider");
    let consumer = ProjectAnalyzer::analyze(
        AnalysisRequest::new(app)
            .with_workspace_macro_catalog(provider.workspace_macro_catalog())
            .with_compilation_plan(plan)
            .with_compilation_unit_id(integration_unit.id().as_str()),
    )
    .expect("analyze integration test");
    let invocation = consumer
        .modules()
        .iter()
        .filter(|module| module.is_crate_root())
        .flat_map(|module| module.parse_output().syntax_nodes())
        .find_map(|node| node.macro_invocation())
        .expect("integration test macro invocation");

    assert!(
        matches!(
            invocation.input().status(),
            MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched { .. })
        ),
        "{:?}",
        invocation.input().status()
    );
}

#[test]
fn cfg_unknown_macro_use_import_keeps_provider_matcher_uncertain() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"base\"]\nresolver = \"2\"\n",
    );
    fixture.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nbase = { path = \"../base\" }\n",
    );
    fixture.write(
        "app/src/lib.rs",
        "#[cfg(custom_cfg)]\n#[macro_use]\nextern crate base;\npub fn call() { check!(fn captured() {}); }\n",
    );
    fixture.write(
        "base/Cargo.toml",
        "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "base/src/lib.rs",
        "#[macro_export]\nmacro_rules! check { ($item:item) => {}; }\n",
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), true, true))
            .with_workspace(true)
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select workspace packages");
    let plan = project.compilation_plan();
    let app = project
        .packages()
        .iter()
        .find(|package| package.name() == "app")
        .expect("app package");
    let base = project
        .packages()
        .iter()
        .find(|package| package.name() == "base")
        .expect("base package");
    let app_unit = plan
        .units()
        .iter()
        .find(|unit| {
            unit.package_id() == app.id()
                && unit.target_kind().iter().any(|kind| kind == "lib")
                && !unit.cfg_test()
        })
        .expect("app library unit");
    let base_unit = plan
        .units()
        .iter()
        .find(|unit| {
            unit.package_id() == base.id()
                && unit.target_kind().iter().any(|kind| kind == "lib")
                && !unit.cfg_test()
        })
        .expect("base library unit");
    let provider = ProjectAnalyzer::analyze(
        AnalysisRequest::new(base)
            .with_compilation_plan(plan)
            .with_compilation_unit_id(base_unit.id().as_str()),
    )
    .expect("analyze base provider");
    let consumer = ProjectAnalyzer::analyze(
        AnalysisRequest::new(app)
            .with_workspace_macro_catalog(provider.workspace_macro_catalog())
            .with_compilation_plan(plan)
            .with_compilation_unit_id(app_unit.id().as_str()),
    )
    .expect("analyze app consumer");
    let invocation = consumer
        .modules()
        .iter()
        .filter(|module| module.is_crate_root())
        .flat_map(|module| module.parse_output().syntax_nodes())
        .filter_map(|node| node.macro_invocation())
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|name| name.name() == "check")
        })
        .expect("macro_use invocation");

    assert!(matches!(
        invocation.input().status(),
        MacroInputParseResult::ExternalIdentityUncertain { dependency } if dependency == "base"
    ));
}

#[test]
fn target_scoped_cfg_override_changes_source_but_never_selects_a_cargo_dependency() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"base\"]\nresolver = \"2\"\n",
    );
    fixture.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[[bin]]\nname = \"with_override\"\npath = \"src/with_override.rs\"\n\n[[bin]]\nname = \"without_override\"\npath = \"src/without_override.rs\"\n\n[target.'cfg(cop_target_override)'.dependencies]\nbase = { path = \"../base\", features = [\"exports\"] }\n",
    );
    fixture.write("app/src/with_override.rs", "fn main() {}\n");
    fixture.write("app/src/without_override.rs", "fn main() {}\n");
    fixture.write(
        "base/Cargo.toml",
        "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nexports = []\n",
    );
    fixture.write("base/src/lib.rs", "pub fn base() {}\n");

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, false))
            .with_workspace(true)
            .with_all_targets(true)
            .with_cfg_overrides(vec![ScopedCfgValue::new(
                Some("app".to_owned()),
                Some("with_override".to_owned()),
                CfgValue::new("cop_target_override", None),
            )])
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select workspace targets");
    let plan = project.compilation_plan();
    let app = project
        .packages()
        .iter()
        .find(|package| package.name() == "app")
        .expect("app package");
    let base = project
        .packages()
        .iter()
        .find(|package| package.name() == "base")
        .expect("base package");
    let with_override = plan
        .units()
        .iter()
        .find(|unit| unit.package_id() == app.id() && unit.target_name() == "with_override")
        .expect("target with override");
    let without_override = plan
        .units()
        .iter()
        .find(|unit| unit.package_id() == app.id() && unit.target_name() == "without_override")
        .expect("target without override");
    let enabled_edge = plan
        .dependency_edges()
        .iter()
        .find(|edge| edge.from() == with_override.id() && edge.dependency_key() == "base")
        .expect("dependency edge for target with override");
    let uncertain_edge = plan
        .dependency_edges()
        .iter()
        .find(|edge| edge.from() == without_override.id() && edge.dependency_key() == "base")
        .expect("dependency edge for target without override");

    for edge in [enabled_edge, uncertain_edge] {
        assert_eq!(edge.target_condition(), CfgDecision::Unknown);
        assert_eq!(edge.condition_text(), Some("cop_target_override"));
        assert!(edge.to().is_none());
    }
    for target in app.targets() {
        assert_eq!(
            target
                .cfg_values()
                .iter()
                .any(|value| value.name() == "cop_target_override"),
            target.name() == "with_override"
        );
    }
    assert!(plan
        .units()
        .iter()
        .filter(|unit| unit.package_id() == base.id())
        .all(|unit| !unit.features().contains("exports")));
}

#[test]
fn incomplete_provider_coverage_does_not_resolve_a_discovered_export() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"base\"]\nresolver = \"2\"\n",
    );
    fixture.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nbase = { path = \"../base\" }\n",
    );
    fixture.write(
        "app/src/lib.rs",
        "pub fn call() { base::check!(fn captured() {}); }\n",
    );
    fixture.write(
        "base/Cargo.toml",
        "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "base/src/lib.rs",
        "#[macro_export]\nmacro_rules! check { ($item:item) => { $item }; }\n\
         pub fn incomplete() { opaque!({ #[cfg(hidden_macro_cfg)] let value = 0; }); }\n",
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, false))
            .with_workspace(true)
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select workspace packages");
    let plan = project.compilation_plan();
    let base = project
        .packages()
        .iter()
        .find(|package| package.name() == "base")
        .expect("base package");
    let app = project
        .packages()
        .iter()
        .find(|package| package.name() == "app")
        .expect("app package");
    let base_unit = plan
        .units()
        .iter()
        .find(|unit| {
            unit.package_id() == base.id()
                && unit.target_kind().iter().any(|kind| kind == "lib")
                && !unit.cfg_test()
        })
        .expect("base library unit");
    let app_unit = plan
        .units()
        .iter()
        .find(|unit| {
            unit.package_id() == app.id()
                && unit.target_kind().iter().any(|kind| kind == "lib")
                && !unit.cfg_test()
        })
        .expect("app library unit");
    let provider = ProjectAnalyzer::analyze(
        AnalysisRequest::new(base)
            .with_compilation_plan(plan)
            .with_compilation_unit_id(base_unit.id().as_str()),
    )
    .expect("analyze incomplete provider");
    let consumer = ProjectAnalyzer::analyze(
        AnalysisRequest::new(app)
            .with_workspace_macro_catalog(provider.workspace_macro_catalog())
            .with_compilation_plan(plan)
            .with_compilation_unit_id(app_unit.id().as_str()),
    )
    .expect("analyze app consumer");
    let invocation = consumer
        .modules()
        .iter()
        .filter(|module| module.is_crate_root())
        .flat_map(|module| module.parse_output().syntax_nodes())
        .find_map(|node| node.macro_invocation())
        .expect("external macro invocation");

    assert!(matches!(
        invocation.input().status(),
        MacroInputParseResult::ExternalIdentityUncertain { dependency } if dependency == "base"
    ));
}

#[test]
fn zero_repetition_expansion_is_committed_without_a_coverage_warning() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        "macro_rules! make { ($($name:ident),*) => { $(struct $name;)* struct Always; }; }\nmake!();\n",
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, false))
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select package target");
    let snapshot = ProjectAnalyzer::analyze(AnalysisRequest::new(
        project.packages().first().expect("app package"),
    ))
    .expect("analyze zero repetition expansion");
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let resolution = snapshot
        .symbols()
        .resolve_path(root, &["Always".to_owned()]);
    let ResolutionTarget::Definition(definition_id) = resolution.target() else {
        panic!("zero repetition expansion definition resolves: {resolution:?}");
    };
    let definition = snapshot
        .facts()
        .expansion_definition(*definition_id)
        .expect("generated definition is in the resolution overlay");

    assert_eq!(definition.name(), "Always");
    assert!(
        snapshot.status().is_complete(),
        "{:?}",
        snapshot.diagnostics()
    );
    assert!(!snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
    }));
}

#[test]
fn source_module_budget_limits_an_expansion_before_committing_its_modules() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    let mut generated_modules = String::new();
    for index in 0..1_001 {
        generated_modules.push_str(&format!(
            r##"#[path = "generated_child.rs"] mod generated_{index};"##
        ));
    }
    fixture.write(
        "src/lib.rs",
        &format!("macro_rules! generate {{ () => {{ {generated_modules} }}; }}\ngenerate!();\n"),
    );
    fixture.write("src/generated_child.rs", "pub struct GeneratedChild;\n");

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, false))
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select package target");
    let snapshot = ProjectAnalyzer::analyze(AnalysisRequest::new(
        project.packages().first().expect("app package"),
    ))
    .expect("analyze generated source module budget");

    assert!(
        snapshot.status().is_partial(),
        "{:?}",
        snapshot.diagnostics()
    );
    assert!(snapshot
        .modules()
        .iter()
        .all(|module| module.expansion_origin().is_none()));
    assert_eq!(
        snapshot
            .diagnostics()
            .iter()
            .filter(|diagnostic| {
                diagnostic.kind()
                    == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
            })
            .count(),
        1
    );
}

#[test]
fn complete_item_expansions_register_items_associated_items_and_modules() {
    let fixture = Fixture::new();
    fixture.enable_declarative_macro_expansion_scan();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        r#"
macro_rules! emit_items {
    () => {
        mod inline { pub struct InlineGenerated; }
        #[path = "generated_child.rs"] mod external;
        use core::fmt::Debug;
        use core::fmt::*;
        extern crate alloc;
        extern "C" { fn generated_foreign(); static GENERATED_FOREIGN: i32; }
        pub struct Generated { pub value: i32 }
        enum GeneratedChoice { First }
        union GeneratedBits { integer: u32 }
        type GeneratedAlias = Generated;
        trait GeneratedTrait { type Output; const VALUE: u8; fn generated_trait_method(&self); }
        const GENERATED_CONSTANT: usize = 1;
        static GENERATED_STATIC: usize = 2;
        fn generated_function() {}
        pub const GENERATED_PUBLIC_CONSTANT: usize = 3;
        fn generated_many_parameters(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8) {}
        type GeneratedWideTuple = (u8, u8, u8);
        fn generated_shapes() { let _closure = |a, b, c, d, e, f| a; let _tuple = (1, 2, 3); }
        impl Generated { fn generated_method(&self) {} }
        impl external::ExternalGenerated { fn generated_cross_file_method(&self) {} }
        impl GeneratedTrait for Generated {
            type Output = Self;
            const VALUE: u8 = 1;
            fn generated_trait_method(&self) {}
        }
        macro_rules! nested { () => { struct GeneratedNested; }; }
        nested!();
    };
}
emit_items!();
"#,
    );
    fixture.write("src/generated_child.rs", "pub struct ExternalGenerated;\n");

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, false))
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select package target");
    let snapshot = ProjectAnalyzer::analyze(AnalysisRequest::new(
        project.packages().first().expect("app package"),
    ))
    .expect("analyze all generated item forms");
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");

    assert!(
        snapshot.status().is_complete(),
        "{:?}",
        snapshot.diagnostics()
    );
    assert!(!snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
    }));
    for name in [
        "Generated",
        "GeneratedChoice",
        "GeneratedBits",
        "GeneratedAlias",
        "GeneratedTrait",
        "GENERATED_CONSTANT",
        "GENERATED_STATIC",
        "generated_function",
        "generated_foreign",
        "GENERATED_FOREIGN",
        "GeneratedNested",
    ] {
        let resolution = snapshot.symbols().resolve_path(root, &[name.to_owned()]);
        let ResolutionTarget::Definition(id) = resolution.target() else {
            panic!("generated item {name} should resolve: {resolution:?}");
        };
        assert!(snapshot.facts().expansion_definition(*id).is_some());
    }
    for path in [
        &["Generated", "generated_method"][..],
        &["GeneratedTrait", "generated_trait_method"][..],
        &[
            "external",
            "ExternalGenerated",
            "generated_cross_file_method",
        ][..],
    ] {
        let resolution = snapshot.symbols().resolve_path(
            root,
            &path
                .iter()
                .map(|segment| (*segment).to_owned())
                .collect::<Vec<_>>(),
        );
        assert!(
            matches!(resolution.target(), ResolutionTarget::Definition(_)),
            "{resolution:?}"
        );
    }
    let generated = snapshot
        .symbols()
        .resolve_path(root, &["Generated".to_owned()]);
    let ResolutionTarget::Definition(generated_id) = generated.target() else {
        panic!("generated type should resolve: {generated:?}");
    };
    assert!(snapshot
        .facts()
        .impls_for_definition(*generated_id)
        .any(|implementation| !implementation.is_trait_impl()));
    assert!(snapshot.facts().has_impl_for(*generated_id, None));
    assert!(snapshot.modules().iter().any(|module| module
        .namespace()
        .last()
        .is_some_and(|name| name == "external")));
    let loaded = ConfigLoader::load(ConfigRequest::new(
        None,
        fixture.root.clone(),
        fixture.root.clone(),
    ))
    .expect("load default rule configuration");
    let configuration = ConfigResolver::resolve(ConfigResolutionInput::new(
        loaded,
        ConfigOverrides::default(),
    ));
    let rule_diagnostics = RuleEngine::run(&snapshot, &configuration).expect("run rules");
    let behavior_field_diagnostic = rule_diagnostics
        .iter()
        .find(|diagnostic| {
            diagnostic.kind() == DiagnosticKind::Rule(RuleId::PrivateFieldsForBehaviorTypes)
        })
        .expect("generated behavior field must be checked");
    assert_eq!(
        behavior_field_diagnostic
            .span()
            .expect("generated diagnostic span")
            .path(),
        fixture.root.join("src/lib.rs")
    );
    assert!(!behavior_field_diagnostic
        .span()
        .expect("generated diagnostic span")
        .path()
        .to_string_lossy()
        .contains("macro-expansion"));
    for rule in [
        RuleId::NoGlobImports,
        RuleId::PrivateConstants,
        RuleId::ParameterLimit,
        RuleId::TupleArity,
        RuleId::ImplLocality,
    ] {
        assert!(
            rule_diagnostics
                .iter()
                .any(|diagnostic| diagnostic.kind() == DiagnosticKind::Rule(rule)),
            "generated items should be checked by {rule:?}: {rule_diagnostics:?}"
        );
    }
    let expansion_callsite_line = snapshot
        .expansions()
        .iter()
        .find(|expansion| {
            expansion
                .virtual_source()
                .syntax_nodes()
                .iter()
                .any(|node| node.impl_syntax().is_some())
        })
        .expect("item expansion with impls")
        .callsite()
        .start()
        .line();
    for diagnostic in rule_diagnostics.iter().filter(|diagnostic| {
        matches!(
            diagnostic.kind(),
            DiagnosticKind::Rule(
                RuleId::NoGlobImports
                    | RuleId::PrivateConstants
                    | RuleId::ParameterLimit
                    | RuleId::TupleArity
                    | RuleId::ImplLocality
            )
        )
    }) {
        assert_eq!(
            diagnostic.span().expect("rule diagnostic span").path(),
            fixture.root.join("src/lib.rs")
        );
        assert_ne!(
            diagnostic
                .span()
                .expect("rule diagnostic span")
                .start()
                .line(),
            expansion_callsite_line
        );
        assert!(diagnostic
            .detail()
            .is_some_and(|detail| detail.contains("generated item")));
    }
}

#[test]
fn nested_source_macro_calls_expand_and_associated_macro_items_resolve() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        r#"
macro_rules! inner { () => { struct NestedGenerated; }; }
macro_rules! outer { () => { inner!(); }; }
outer!();
struct Host;
macro_rules! make_method { () => { fn generated_method(&self) {} }; }
impl Host { make_method!(); }
"#,
    );
    let snapshot = fixture.analyze_single_package();
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");

    assert!(
        snapshot.status().is_complete(),
        "{:?}",
        snapshot.diagnostics()
    );
    assert!(!snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
    }));
    assert!(matches!(
        snapshot
            .symbols()
            .resolve_path(root, &["NestedGenerated".to_owned()])
            .target(),
        ResolutionTarget::Definition(_)
    ));
    assert!(matches!(
        snapshot
            .symbols()
            .resolve_path(root, &["Host".to_owned(), "generated_method".to_owned()])
            .target(),
        ResolutionTarget::Definition(_)
    ));
    assert!(snapshot.expansions().iter().any(|expansion| {
        expansion.lexical_scope_kind() == ExpansionLexicalScopeKind::Associated
    }));
}

#[test]
fn nested_item_calls_resolve_workspace_provider_macros() {
    let fixture = Fixture::new();
    fixture.enable_declarative_macro_expansion_scan();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"base\"]\nresolver = \"2\"\n",
    );
    fixture.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nbase = { path = \"../base\" }\n",
    );
    fixture.write(
        "app/src/lib.rs",
        "macro_rules! outer { () => { base::inner!(); }; }\nouter!();\n",
    );
    fixture.write(
        "base/Cargo.toml",
        "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "base/src/lib.rs",
        "#[macro_export]\nmacro_rules! inner { () => { pub(crate) struct ProviderNested; }; }\n",
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, false))
            .with_workspace(true)
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select workspace packages");
    let plan = project.compilation_plan();
    let app = project
        .packages()
        .iter()
        .find(|package| package.name() == "app")
        .expect("app package");
    let base = project
        .packages()
        .iter()
        .find(|package| package.name() == "base")
        .expect("base package");
    let provider = ProjectAnalyzer::analyze(AnalysisRequest::new(base).with_compilation_plan(plan))
        .expect("analyze provider");
    let consumer = ProjectAnalyzer::analyze(
        AnalysisRequest::new(app)
            .with_workspace_macro_catalog(provider.workspace_macro_catalog())
            .with_compilation_plan(plan),
    )
    .expect("analyze consumer");
    let root = consumer
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("consumer crate root");

    assert!(
        consumer.status().is_complete(),
        "{:?}",
        consumer.diagnostics()
    );
    assert!(matches!(
        consumer
            .symbols()
            .resolve_path(root, &["ProviderNested".to_owned()])
            .target(),
        ResolutionTarget::Definition(_)
    ));
    let configuration = ConfigResolver::resolve(ConfigResolutionInput::new(
        ConfigLoader::load(ConfigRequest::new(
            None,
            fixture.root.clone(),
            fixture.root.clone(),
        ))
        .expect("load config"),
        ConfigOverrides::default(),
    ));
    let diagnostics = RuleEngine::run(&consumer, &configuration).expect("run rules");
    let unnecessary_pub_crate = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.kind() == DiagnosticKind::Rule(RuleId::UnnecessaryPubCrate))
        .collect::<Vec<_>>();
    assert_eq!(unnecessary_pub_crate.len(), 1, "{diagnostics:?}");
    let span = unnecessary_pub_crate[0]
        .span()
        .expect("mapped diagnostic span");
    assert_eq!(span.path(), fixture.root.join("base/src/lib.rs"));
    assert_eq!(span.start().line(), 2);
}

#[test]
fn generated_use_imports_resolve_nested_workspace_macro_calls() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"base\"]\nresolver = \"2\"\n",
    );
    fixture.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nbase = { path = \"../base\" }\n",
    );
    fixture.write(
        "app/src/lib.rs",
        "macro_rules! outer { () => { use base::inner as local; local!(); }; }\nouter!();\n",
    );
    fixture.write(
        "base/Cargo.toml",
        "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "base/src/lib.rs",
        "#[macro_export]\nmacro_rules! inner { () => { pub(crate) struct ImportedNested; }; }\n",
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, false))
            .with_workspace(true)
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select workspace packages");
    let plan = project.compilation_plan();
    let app = project
        .packages()
        .iter()
        .find(|package| package.name() == "app")
        .expect("app package");
    let base = project
        .packages()
        .iter()
        .find(|package| package.name() == "base")
        .expect("base package");
    let provider = ProjectAnalyzer::analyze(AnalysisRequest::new(base).with_compilation_plan(plan))
        .expect("analyze provider");
    let consumer = ProjectAnalyzer::analyze(
        AnalysisRequest::new(app)
            .with_workspace_macro_catalog(provider.workspace_macro_catalog())
            .with_compilation_plan(plan),
    )
    .expect("analyze consumer");
    let root = consumer
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("consumer crate root");

    assert!(
        consumer.status().is_complete(),
        "{:?}",
        consumer.diagnostics()
    );
    assert!(matches!(
        consumer
            .symbols()
            .resolve_path(root, &["ImportedNested".to_owned()])
            .target(),
        ResolutionTarget::Definition(_)
    ));
    assert!(!consumer.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
    }));
}

#[test]
fn generated_diagnostics_use_virtual_cfg_instead_of_mapped_offsets() {
    let fixture = Fixture::new();
    fixture.enable_declarative_macro_expansion_scan();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"base\"]\nresolver = \"2\"\n",
    );
    fixture.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nbase = { path = \"../base\" }\n",
    );
    fixture.write(
        "app/src/lib.rs",
        "#[cfg(any())]\nfn disabled() { let _a = 0; let _b = 1; let _c = 2; let _d = 3; let _e = 4; let _f = 5; let _g = 6; let _h = 7; let _i = 8; let _j = 9; }\nbase::emit!();\n",
    );
    fixture.write(
        "base/Cargo.toml",
        "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "base/src/lib.rs",
        "#[macro_export]\nmacro_rules! emit { () => { pub(crate) struct Hidden; }; }\n",
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, false))
            .with_workspace(true)
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select workspace packages");
    let plan = project.compilation_plan();
    let app = project
        .packages()
        .iter()
        .find(|package| package.name() == "app")
        .expect("app package");
    let base = project
        .packages()
        .iter()
        .find(|package| package.name() == "base")
        .expect("base package");
    let provider = ProjectAnalyzer::analyze(AnalysisRequest::new(base).with_compilation_plan(plan))
        .expect("analyze provider");
    let consumer = ProjectAnalyzer::analyze(
        AnalysisRequest::new(app)
            .with_workspace_macro_catalog(provider.workspace_macro_catalog())
            .with_compilation_plan(plan),
    )
    .expect("analyze consumer");
    let configuration = ConfigResolver::resolve(ConfigResolutionInput::new(
        ConfigLoader::load(ConfigRequest::new(
            None,
            fixture.root.clone(),
            fixture.root.clone(),
        ))
        .expect("load config"),
        ConfigOverrides::default(),
    ));
    let diagnostics = RuleEngine::run(&consumer, &configuration).expect("run rules");
    let diagnostic = diagnostics
        .iter()
        .find(|diagnostic| diagnostic.kind() == DiagnosticKind::Rule(RuleId::UnnecessaryPubCrate))
        .expect("generated pub(crate) item remains diagnosable");

    assert_eq!(
        diagnostic.span().expect("mapped generated span").path(),
        fixture.root.join("base/src/lib.rs")
    );
    assert!(!diagnostics.iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Rule(RuleId::UnnecessaryPubCrate)
            && diagnostic
                .span()
                .is_some_and(|span| span.path() == fixture.root.join("app/src/lib.rs"))
    }));
}

#[test]
fn generated_impl_locality_uses_only_references_from_its_expansion() {
    let fixture = Fixture::new();
    fixture.enable_declarative_macro_expansion_scan();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        "impl OtherTrait for OtherType {}\n\
         use std::fmt::Display as OtherTrait;\n\
         use std::string::String as OtherType;\n\
         trait LocalTrait {}\n\
         struct LocalType;\n\
         macro_rules! emit { () => {impl LocalTrait for LocalType {}}; }\n\
         emit!();\n",
    );
    let snapshot = fixture.analyze_single_package();
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let implementation = snapshot
        .facts()
        .impls_for_module(module)
        .find(|implementation| implementation.expansion_id().is_some())
        .expect("generated implementation");
    let trait_bounds = implementation
        .trait_bounds()
        .expect("generated trait bounds");
    let source_reference = snapshot
        .facts()
        .reference_at(module, trait_bounds.clone())
        .expect("same-range source reference");
    let expansion_reference = snapshot
        .facts()
        .reference_at_in_expansion(
            module,
            trait_bounds.clone(),
            implementation.expansion_id().expect("expansion identity"),
        )
        .expect("generated trait reference");
    assert!(matches!(
        source_reference.resolution().target(),
        ResolutionTarget::External
    ));
    assert!(matches!(
        expansion_reference.resolution().target(),
        ResolutionTarget::Definition(_)
    ));

    let configuration = ConfigResolver::resolve(ConfigResolutionInput::new(
        ConfigLoader::load(ConfigRequest::new(
            None,
            fixture.root.clone(),
            fixture.root.clone(),
        ))
        .expect("load config"),
        ConfigOverrides::default(),
    ));
    let diagnostics = RuleEngine::run(&snapshot, &configuration).expect("run rules");
    assert!(!diagnostics.iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Rule(RuleId::TraitImplLocality)
            && diagnostic
                .detail()
                .is_some_and(|detail| detail.contains("generated item"))
    }));
}

#[test]
fn foreign_block_macro_calls_expand_into_module_symbols() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        "macro_rules! ffi_items { () => { fn generated_foreign(); }; }\n\
         extern \"C\" { ffi_items!(); }\n",
    );

    let snapshot = fixture.analyze_single_package();
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let generated = snapshot
        .symbols()
        .resolve_path(root, &["generated_foreign".to_owned()]);

    assert!(
        matches!(generated.target(), ResolutionTarget::Definition(_)),
        "{generated:?}; {:?}",
        snapshot.diagnostics()
    );
    assert!(snapshot
        .expansions()
        .iter()
        .any(|expansion| { expansion.lexical_scope_kind() == ExpansionLexicalScopeKind::Foreign }));
    assert!(!snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
    }));
}

#[test]
fn block_expansion_inline_modules_keep_declaration_order_checks() {
    let fixture = Fixture::new();
    fixture.enable_declarative_macro_expansion_scan();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        "macro_rules! emit { () => { mod generated { const EARLY: u8 = LATER; const LATER: u8 = 1; } }; }\n\
         fn build() { emit!{} }\n",
    );
    let snapshot = fixture.analyze_single_package();
    let configuration = ConfigResolver::resolve(ConfigResolutionInput::new(
        ConfigLoader::load(ConfigRequest::new(
            None,
            fixture.root.clone(),
            fixture.root.clone(),
        ))
        .expect("load config"),
        ConfigOverrides::default(),
    ));
    let diagnostics = RuleEngine::run(&snapshot, &configuration).expect("run rules");
    let order_diagnostics = diagnostics
        .iter()
        .filter(|diagnostic| {
            diagnostic.kind() == DiagnosticKind::Rule(RuleId::DeclarationBeforeUse)
        })
        .collect::<Vec<_>>();

    assert_eq!(order_diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(
        order_diagnostics[0]
            .span()
            .expect("generated declaration diagnostic span")
            .path(),
        fixture.root.join("src/lib.rs")
    );
}

#[test]
fn generated_item_references_and_order_rules_use_expansion_facts() {
    let fixture = Fixture::new();
    fixture.enable_declarative_macro_expansion_scan();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        r#"
mod parent {
    fn secret() {}
    pub mod child {
        macro_rules! emit {
            () => {
                struct First;
                use core::fmt::Debug;
                use core::cmp::Ordering;
                struct TightA;
                struct TightB;
                fn generated(value: Later) {
                    crate::parent::secret();
                    core::mem::drop(value);
                }
            };
        }
        emit!();
        struct Later;
    }
}
"#,
    );
    let snapshot = fixture.analyze_single_package();
    let configuration = ConfigResolver::resolve(ConfigResolutionInput::new(
        ConfigLoader::load(ConfigRequest::new(
            None,
            fixture.root.clone(),
            fixture.root.clone(),
        ))
        .expect("load config"),
        ConfigOverrides::default(),
    ));
    let diagnostics = RuleEngine::run(&snapshot, &configuration).expect("run rules");
    let emitted_rules = diagnostics
        .iter()
        .filter_map(|diagnostic| match diagnostic.kind() {
            DiagnosticKind::Rule(rule) => Some(rule),
            _ => None,
        })
        .collect::<Vec<_>>();

    for rule in [
        RuleId::NoInlineQualifiedPath,
        RuleId::NoParentPrivateDependency,
        RuleId::ImportsAtScopeStart,
        RuleId::MergeCommonPrefixImports,
        RuleId::ItemSpacing,
        RuleId::DeclarationBeforeUse,
    ] {
        assert!(
            emitted_rules.contains(&rule),
            "missing {rule:?}: {diagnostics:?}"
        );
    }
    let expansion = snapshot.expansions().first().expect("committed expansion");
    assert!(snapshot
        .facts()
        .references()
        .iter()
        .any(|reference| reference.expansion_id() == Some(expansion.id())
            && reference
                .segments()
                .first()
                .is_some_and(|segment| segment == "crate")));
    for diagnostic in diagnostics.iter().filter(|diagnostic| {
        matches!(
            diagnostic.kind(),
            DiagnosticKind::Rule(
                RuleId::NoInlineQualifiedPath
                    | RuleId::NoParentPrivateDependency
                    | RuleId::ImportsAtScopeStart
                    | RuleId::ItemSpacing
                    | RuleId::DeclarationBeforeUse
            )
        )
    }) {
        assert_eq!(
            diagnostic.span().expect("generated diagnostic span").path(),
            fixture.root.join("src/lib.rs")
        );
        assert_ne!(
            diagnostic
                .span()
                .expect("generated diagnostic span")
                .start()
                .line(),
            expansion.callsite().start().line()
        );
        assert!(diagnostic
            .detail()
            .is_some_and(|detail| detail.contains("generated item")));
    }
}

#[test]
fn unknown_cfg_in_generated_fields_and_associated_items_limits_expansion() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        "macro_rules! emit { () => { struct Conditional { #[cfg(custom_flag)] pub value: u8 } impl Conditional { #[cfg(custom_flag)] pub fn generated() {} } }; }\nemit!();\n",
    );
    let snapshot = fixture.analyze_single_package();

    assert!(snapshot.expansions().is_empty());
    assert_eq!(
        snapshot
            .diagnostics()
            .iter()
            .filter(|diagnostic| {
                diagnostic.kind()
                    == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
            })
            .count(),
        1,
        "{:?}",
        snapshot.diagnostics()
    );
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    assert!(matches!(
        snapshot
            .symbols()
            .resolve_path(root, &["Conditional".to_owned()])
            .target(),
        ResolutionTarget::Unresolved
    ));
}

#[test]
fn generated_impl_analysis_warnings_use_macro_token_provenance() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        "macro_rules! emit { () => { impl MissingGenerated {} }; }\nemit!();\n",
    );
    let snapshot = fixture.analyze_single_package();
    let configuration = ConfigResolver::resolve(ConfigResolutionInput::new(
        ConfigLoader::load(ConfigRequest::new(
            None,
            fixture.root.clone(),
            fixture.root.clone(),
        ))
        .expect("load config"),
        ConfigOverrides::default(),
    ));
    let diagnostics = RuleEngine::run(&snapshot, &configuration).expect("run rules");
    let warning = diagnostics
        .iter()
        .find(|diagnostic| {
            diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::ParserCoverage)
        })
        .unwrap_or_else(|| {
            panic!(
                "generated impl target warning missing: {diagnostics:?}; impls: {:?}",
                snapshot.facts().impl_owners()
            )
        });

    assert_eq!(
        warning.span().expect("warning span").path(),
        fixture.root.join("src/lib.rs")
    );
    assert_eq!(warning.span().expect("warning span").start().line(), 1);
    assert!(warning
        .detail()
        .is_some_and(|detail| detail.contains("generated item 1")));
}

#[test]
fn block_item_expansions_stay_in_their_lexical_scope() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        "macro_rules! emit_local { {} => { struct BlockGenerated; fn block_function() {} const BLOCK_VALUE: u8 = 1; impl BlockGenerated { fn block_method() {} } }; }\nfn caller() { emit_local!{} }\n",
    );
    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, false))
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select package target");
    let snapshot = ProjectAnalyzer::analyze(AnalysisRequest::new(
        project.packages().first().expect("app package"),
    ))
    .expect("analyze block expansion");
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let callsite = root
        .parse_output()
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .expect("block macro invocation");
    let range = callsite.start()..callsite.end();

    assert!(
        snapshot.status().is_complete(),
        "{:?}",
        snapshot.diagnostics()
    );
    assert!(!snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
    }));
    let expansion = snapshot
        .expansions()
        .first()
        .expect("one block item expansion");
    assert!(!expansion.lexical_scope_is_module());
    assert!(expansion.lexical_scope_bounds().contains(&callsite.start()));
    let local = snapshot.symbols().resolve_path_at(
        root,
        &["BlockGenerated".to_owned()],
        Some(range.clone()),
    );
    let ResolutionTarget::Definition(definition) = local.target() else {
        panic!("block type should resolve only at its lexical callsite: {local:?}");
    };
    assert!(snapshot.facts().expansion_definition(*definition).is_some());
    assert!(matches!(
        snapshot
            .symbols()
            .resolve_path(root, &["BlockGenerated".to_owned()])
            .target(),
        ResolutionTarget::Unresolved
    ));
    assert!(matches!(
        snapshot
            .symbols()
            .resolve_path_at(root, &["block_function".to_owned()], Some(range))
            .target(),
        ResolutionTarget::Definition(_)
    ));
}

#[test]
fn generated_inline_module_references_use_the_inline_namespace() {
    let fixture = Fixture::new();
    fixture.enable_declarative_macro_expansion_scan();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        r#"
mod parent {
    struct Thing;
    macro_rules! emit {
        () => {
            mod generated {
                use super::Thing as Alias;
                impl Alias {}
                pub struct Wrapped { pub value: u8 }
                impl Wrapped {}
            }
        };
    }
    emit!();
}
"#,
    );
    let snapshot = fixture.analyze_single_package();
    let parent = snapshot
        .modules()
        .iter()
        .find(|module| {
            module
                .namespace()
                .last()
                .is_some_and(|name| name == "parent")
        })
        .expect("parent module");
    let thing = snapshot
        .symbols()
        .resolve_path(parent, &["Thing".to_owned()]);
    let ResolutionTarget::Definition(thing_id) = thing.target() else {
        panic!("parent type should resolve: {thing:?}");
    };
    let expansion = snapshot.expansions().first().expect("expansion record");
    let parent_reference = snapshot
        .facts()
        .references()
        .iter()
        .find(|reference| {
            reference.expansion_id() == Some(expansion.id())
                && reference.segments() == ["super", "Thing"]
        })
        .expect("generated super path reference");
    assert!(matches!(
        parent_reference.resolution().target(),
        ResolutionTarget::Definition(definition) if definition == thing_id
    ));
    let alias_impl = snapshot
        .facts()
        .impl_owners()
        .iter()
        .find(|implementation| {
            implementation.expansion_id() == Some(expansion.id())
                && implementation.direct_target() == Some(*thing_id)
        })
        .expect("generated impl target");
    assert_eq!(alias_impl.direct_target(), Some(*thing_id));

    let configuration = ConfigResolver::resolve(ConfigResolutionInput::new(
        ConfigLoader::load(ConfigRequest::new(
            None,
            fixture.root.clone(),
            fixture.root.clone(),
        ))
        .expect("load config"),
        ConfigOverrides::default(),
    ));
    let diagnostics = RuleEngine::run(&snapshot, &configuration).expect("run rules");
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Rule(RuleId::PrivateFieldsForBehaviorTypes)
            && diagnostic
                .span()
                .is_some_and(|span| span.path() == fixture.root.join("src/lib.rs"))
    }));
}

#[test]
fn invalid_generated_items_in_associated_scopes_limit_the_expansion() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        "macro_rules! invalid { () => { use core::fmt::Debug; struct BadGenerated; }; }\ntrait Host { invalid!(); }\n",
    );
    let snapshot = fixture.analyze_single_package();

    assert!(snapshot.expansions().is_empty());
    assert_eq!(
        snapshot
            .diagnostics()
            .iter()
            .filter(|diagnostic| {
                diagnostic.kind()
                    == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
            })
            .count(),
        1,
        "{:?}",
        snapshot.diagnostics()
    );
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    assert!(matches!(
        snapshot
            .symbols()
            .resolve_path(root, &["BadGenerated".to_owned()])
            .target(),
        ResolutionTarget::Unresolved
    ));
}

#[test]
fn nested_macro_expansions_validate_items_inside_generated_associated_scopes() {
    for (associated_item, generated_names) in [
        (
            "trait GeneratedTrait { inner!(); }",
            ["GeneratedTrait", "Hidden"].as_slice(),
        ),
        ("impl Host { inner!(); }", ["Hidden"].as_slice()),
    ] {
        let fixture = Fixture::new();
        fixture.write(
            "Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        );
        fixture.write(
            "src/lib.rs",
            &format!(
                "struct Host;\n\
                 macro_rules! inner {{ () => {{ struct Hidden; }}; }}\n\
                 macro_rules! outer {{ () => {{ {associated_item} }}; }}\n\
                 outer!();\n"
            ),
        );
        let snapshot = fixture.analyze_single_package();

        assert!(snapshot.expansions().is_empty());
        assert_eq!(
            snapshot
                .diagnostics()
                .iter()
                .filter(|diagnostic| {
                    diagnostic.kind()
                        == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
                })
                .count(),
            1,
            "{:?}",
            snapshot.diagnostics()
        );
        let root = snapshot
            .modules()
            .iter()
            .find(|module| module.is_crate_root())
            .expect("crate root");
        for generated_name in generated_names {
            assert!(matches!(
                snapshot
                    .symbols()
                    .resolve_path(root, &[(*generated_name).to_owned()])
                    .target(),
                ResolutionTarget::Unresolved
            ));
        }
    }
}

#[test]
fn nested_macro_expansions_keep_valid_associated_items() {
    for (associated_item, owner_name) in [
        ("trait GeneratedTrait { inner!(); }", "GeneratedTrait"),
        ("impl Host { inner!(); }", "Host"),
    ] {
        let fixture = Fixture::new();
        fixture.write(
            "Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        );
        fixture.write(
            "src/lib.rs",
            &format!(
                "struct Host;\n\
                 macro_rules! inner {{ () => {{ fn generated(&self) {{}} }}; }}\n\
                 macro_rules! outer {{ () => {{ {associated_item} }}; }}\n\
                 outer!();\n"
            ),
        );
        let snapshot = fixture.analyze_single_package();
        let root = snapshot
            .modules()
            .iter()
            .find(|module| module.is_crate_root())
            .expect("crate root");

        assert!(
            snapshot.status().is_complete(),
            "{:?}",
            snapshot.diagnostics()
        );
        assert_eq!(snapshot.expansions().len(), 1);
        assert!(matches!(
            snapshot
                .symbols()
                .resolve_path(root, &[owner_name.to_owned(), "generated".to_owned()])
                .target(),
            ResolutionTarget::Definition(_)
        ));
    }
}

#[test]
fn generated_path_and_visibility_rules_report_on_source_tokens() {
    let fixture = Fixture::new();
    fixture.enable_declarative_macro_expansion_scan();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        "macro_rules! emit { () => { #[path = \"../outside.rs\"] mod child; pub(crate) struct Unused; pub(in crate) struct Restricted; use core::{#[cfg(unix)] fmt::Debug}; }; }\nemit!();\n",
    );
    let outside = (0..70)
        .map(|index| format!("const VALUE_{index}: usize = {index};\n"))
        .collect::<String>();
    fixture.write("outside.rs", &outside);
    let snapshot = fixture.analyze_single_package();
    let configuration = ConfigResolver::resolve(ConfigResolutionInput::new(
        ConfigLoader::load(ConfigRequest::new(
            None,
            fixture.root.clone(),
            fixture.root.clone(),
        ))
        .expect("load config"),
        ConfigOverrides::default(),
    ));
    let diagnostics = RuleEngine::run(&snapshot, &configuration).expect("run rules");
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let unused = snapshot
        .symbols()
        .resolve_path(root, &["Unused".to_owned()]);
    assert!(
        matches!(unused.target(), ResolutionTarget::Definition(_)),
        "{unused:?}"
    );
    let rules = diagnostics
        .iter()
        .filter_map(|diagnostic| match diagnostic.kind() {
            DiagnosticKind::Rule(rule) => Some(rule),
            _ => None,
        })
        .collect::<Vec<_>>();
    for rule in [
        RuleId::NoParentPathAttribute,
        RuleId::NoPathAttributeInSrc,
        RuleId::NoPubInVisibility,
        RuleId::UnnecessaryPubCrate,
        RuleId::CfgInsideUseTree,
    ] {
        assert!(rules.contains(&rule), "missing {rule:?}: {diagnostics:?}");
    }
    assert!(diagnostics
        .iter()
        .filter(|diagnostic| {
            matches!(
                diagnostic.kind(),
                DiagnosticKind::Rule(
                    RuleId::NoParentPathAttribute
                        | RuleId::NoPathAttributeInSrc
                        | RuleId::NoPubInVisibility
                        | RuleId::UnnecessaryPubCrate
                        | RuleId::CfgInsideUseTree
                )
            )
        })
        .all(|diagnostic| {
            diagnostic
                .span()
                .is_some_and(|span| span.path() == fixture.root.join("src/lib.rs"))
                && diagnostic
                    .detail()
                    .is_some_and(|detail| detail.contains("generated item"))
        }));
}

#[test]
fn generated_block_scope_rules_check_nested_imports() {
    let fixture = Fixture::new();
    fixture.enable_declarative_macro_expansion_scan();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        "macro_rules! emit { () => { fn generated() { let value = 1; use core::fmt::Debug; let _ = value; } }; }\nemit!();\n",
    );
    let snapshot = fixture.analyze_single_package();
    let configuration = ConfigResolver::resolve(ConfigResolutionInput::new(
        ConfigLoader::load(ConfigRequest::new(
            None,
            fixture.root.clone(),
            fixture.root.clone(),
        ))
        .expect("load config"),
        ConfigOverrides::default(),
    ));
    let diagnostics = RuleEngine::run(&snapshot, &configuration).expect("run rules");
    assert!(
        diagnostics.iter().any(|diagnostic| {
            diagnostic.kind() == DiagnosticKind::Rule(RuleId::ImportsAtScopeStart)
                && diagnostic
                    .detail()
                    .is_some_and(|detail| detail.contains("generated item"))
        }),
        "{diagnostics:?}"
    );
}

#[test]
fn block_generated_macro_definitions_bind_later_calls_in_the_same_block() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        "macro_rules! emit_local { {} => { macro_rules! later { {} => { struct BlockNested; }; } }; }\nfn caller() { emit_local!{} later!{} }\n",
    );
    let snapshot = fixture.analyze_single_package();
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let later_call = root
        .parse_output()
        .syntax_nodes()
        .iter()
        .find(|node| {
            node.macro_invocation()
                .is_some_and(|invocation| invocation.path().segments()[0].name() == "later")
        })
        .expect("later macro invocation");
    assert_eq!(
        snapshot.expansions().len(),
        2,
        "{:?}; bindings={:?}",
        snapshot.diagnostics(),
        root.configured_ast().resolved_macros()
    );
    assert!(snapshot
        .expansions()
        .iter()
        .all(|expansion| { expansion.lexical_scope_kind() == ExpansionLexicalScopeKind::Block }));
    let local = snapshot.symbols().resolve_path_at(
        root,
        &["BlockNested".to_owned()],
        Some(later_call.start()..later_call.end()),
    );
    assert!(
        matches!(local.target(), ResolutionTarget::Definition(_)),
        "{local:?}"
    );
    assert!(matches!(
        snapshot
            .symbols()
            .resolve_path(root, &["BlockNested".to_owned()])
            .target(),
        ResolutionTarget::Unresolved
    ));
    assert!(!snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
    }));
}

#[test]
fn nested_block_macro_definitions_bind_calls_inside_generated_functions() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        r#"
macro_rules! emit_function {
    () => {
        fn generated() {
            macro_rules! inner { () => { struct GeneratedInside; }; }
            inner!();
        }
    };
}
emit_function!();
"#,
    );

    let snapshot = fixture.analyze_single_package();
    let expansion = snapshot
        .expansions()
        .first()
        .unwrap_or_else(|| panic!("committed expansion: {:?}", snapshot.diagnostics()));
    assert!(!snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
    }));
    assert!(
        expansion.virtual_source().syntax_nodes().iter().any(|node| {
            node.item_syntax().is_some_and(|item| {
                matches!(item.kind(), ItemSyntaxKind::Struct(Some(name)) if name == "GeneratedInside")
            })
        }),
        "{}",
        expansion.virtual_source().source().text()
    );
}

#[test]
fn generated_function_body_local_types_resolve_for_impl_analysis() {
    let fixture = Fixture::new();
    fixture.enable_declarative_macro_expansion_scan();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        r#"
macro_rules! emit_local_type {
    ($ty:ident, $function:ident) => {
        fn $function() {
            struct $ty { pub field: u8 }
            impl $ty {}
        }
    };
}
emit_local_type!(ModuleLocal, module_generated);
fn caller() { emit_local_type!{BlockLocal, block_generated} }
"#,
    );

    let snapshot = fixture.analyze_single_package();
    assert!(
        snapshot.status().is_complete(),
        "{:?}",
        snapshot.diagnostics()
    );
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    for name in ["ModuleLocal", "BlockLocal"] {
        let callsite = root
            .parse_output()
            .syntax_nodes()
            .iter()
            .filter_map(|node| node.macro_invocation())
            .find(|invocation| {
                root.parse_output()
                    .source()
                    .slice(invocation.start(), invocation.end())
                    .is_some_and(|source| source.contains(name))
            })
            .expect("macro call for local type");
        let expansion = snapshot
            .expansions()
            .iter()
            .find(|expansion| expansion.callsite().start().byte_offset() == callsite.start())
            .expect("local type expansion");
        let reference = snapshot
            .facts()
            .references()
            .iter()
            .find(|reference| {
                reference.expansion_id() == Some(expansion.id())
                    && reference.namespace() == PathNamespace::Type
                    && reference.segments() == [name.to_owned()]
            })
            .expect("generated impl target reference");
        let resolution = reference.resolution();
        let ResolutionTarget::Definition(definition) = resolution.target() else {
            panic!("generated local type should resolve within its virtual block: {resolution:?}");
        };
        assert!(snapshot.facts().expansion_definition(*definition).is_some());
        let declaration = snapshot
            .facts()
            .expansion_definition(*definition)
            .and_then(|definition| definition.lexical_record())
            .expect("generated local definition")
            .declaration();
        assert!(callsite.start() <= declaration.start && declaration.end <= callsite.end());
        assert!(snapshot
            .facts()
            .impls_for_definition(*definition)
            .any(|implementation| !implementation.is_trait_impl()));
        assert!(matches!(
            snapshot
                .symbols()
                .resolve_path_at(
                    root,
                    &[name.to_owned()],
                    Some(callsite.start()..callsite.end())
                )
                .target(),
            ResolutionTarget::Unresolved
        ));
    }

    let configuration = ConfigResolver::resolve(ConfigResolutionInput::new(
        ConfigLoader::load(ConfigRequest::new(
            None,
            fixture.root.clone(),
            fixture.root.clone(),
        ))
        .expect("load config"),
        ConfigOverrides::default(),
    ));
    let diagnostics = RuleEngine::run(&snapshot, &configuration).expect("run rules");
    assert_eq!(
        diagnostics
            .iter()
            .filter(|diagnostic| {
                diagnostic.kind() == DiagnosticKind::Rule(RuleId::PrivateFieldsForBehaviorTypes)
            })
            .count(),
        2,
        "{diagnostics:?}"
    );
}

#[test]
fn generated_item_trivia_ignores_comments_before_block_statements() {
    let fixture = Fixture::new();
    fixture.enable_declarative_macro_expansion_scan();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        r#"
macro_rules! emit_function {
    () => {
        fn generated() {
            // This comment belongs to a statement boundary.

            let _value = 1;
        }
    };
}
emit_function!();
"#,
    );

    let snapshot = fixture.analyze_single_package();
    let configuration = ConfigResolver::resolve(ConfigResolutionInput::new(
        ConfigLoader::load(ConfigRequest::new(
            None,
            fixture.root.clone(),
            fixture.root.clone(),
        ))
        .expect("load config"),
        ConfigOverrides::default(),
    ));
    let diagnostics = RuleEngine::run(&snapshot, &configuration).expect("run rules");
    assert!(
        !diagnostics
            .iter()
            .any(|diagnostic| diagnostic.kind() == DiagnosticKind::Rule(RuleId::ItemTriviaOrder)),
        "{diagnostics:?}"
    );
}

#[test]
fn generated_diagnostics_distinguish_definition_and_invocation_tokens() {
    let fixture = Fixture::new();
    fixture.enable_declarative_macro_expansion_scan();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        "macro_rules! emit { ($item:item) => { pub const LITERAL: u8 = 0; $item }; }\nemit!(pub const CAPTURED: u8 = 1;);\n",
    );
    let snapshot = fixture.analyze_single_package();
    let configuration = ConfigResolver::resolve(ConfigResolutionInput::new(
        ConfigLoader::load(ConfigRequest::new(
            None,
            fixture.root.clone(),
            fixture.root.clone(),
        ))
        .expect("load config"),
        ConfigOverrides::default(),
    ));
    let diagnostics = RuleEngine::run(&snapshot, &configuration).expect("run rules");
    let constant_diagnostics = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.kind() == DiagnosticKind::Rule(RuleId::PrivateConstants))
        .collect::<Vec<_>>();
    assert_eq!(constant_diagnostics.len(), 2, "{diagnostics:?}");
    let definition_diagnostic = constant_diagnostics
        .iter()
        .find(|diagnostic| {
            diagnostic
                .detail()
                .is_some_and(|detail| detail.contains("item 1"))
        })
        .expect("literal item diagnostic");
    let capture_diagnostic = constant_diagnostics
        .iter()
        .find(|diagnostic| {
            diagnostic
                .detail()
                .is_some_and(|detail| detail.contains("item 2"))
        })
        .expect("captured item diagnostic");
    assert_eq!(
        definition_diagnostic
            .span()
            .expect("definition span")
            .start()
            .line(),
        1
    );
    assert_eq!(
        capture_diagnostic
            .span()
            .expect("capture span")
            .start()
            .line(),
        2
    );
}

#[test]
fn block_semicolon_macro_expansions_apply_shapes_and_cfg() {
    let fixture = Fixture::new();
    fixture.enable_declarative_macro_expansion_scan();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        r#"
macro_rules! emit {
    () => {
        fn generated(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8) {
            let _closure = |a, b, c, d, e, f| a;
            let _tuple = (1, 2, 3);
            #[cfg(any())] let _inactive_tuple = (1, 2, 3);
            #[cfg(any())] let _inactive_closure = |a, b, c, d, e, f| a;
        }
    };
}

fn caller() { emit!(); }
"#,
    );
    let snapshot = fixture.analyze_single_package();
    assert_eq!(
        snapshot.expansions().len(),
        1,
        "{:?}",
        snapshot.diagnostics()
    );
    assert_eq!(
        snapshot.expansions()[0].lexical_scope_kind(),
        ExpansionLexicalScopeKind::Block
    );
    assert!(
        snapshot.status().is_complete(),
        "{:?}",
        snapshot.diagnostics()
    );
    assert!(!snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
    }));

    let configuration = ConfigResolver::resolve(ConfigResolutionInput::new(
        ConfigLoader::load(ConfigRequest::new(
            None,
            fixture.root.clone(),
            fixture.root.clone(),
        ))
        .expect("load config"),
        ConfigOverrides::default(),
    ));
    let diagnostics = RuleEngine::run(&snapshot, &configuration).expect("run rules");
    assert_eq!(
        diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.kind() == DiagnosticKind::Rule(RuleId::ParameterLimit))
            .count(),
        2,
        "{diagnostics:?}"
    );
    assert_eq!(
        diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.kind() == DiagnosticKind::Rule(RuleId::TupleArity))
            .count(),
        1,
        "{diagnostics:?}"
    );
    assert!(diagnostics
        .iter()
        .filter(|diagnostic| matches!(
            diagnostic.kind(),
            DiagnosticKind::Rule(RuleId::ParameterLimit | RuleId::TupleArity)
        ))
        .all(|diagnostic| diagnostic
            .span()
            .is_some_and(|span| span.path() == fixture.root.join("src/lib.rs"))));
}

#[test]
fn block_expansion_local_types_resolve_inside_generated_inline_modules() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        "macro_rules! emit { () => { mod generated { fn check() { struct Local; impl Local {} } } }; }\nemit!();\n",
    );
    let snapshot = fixture.analyze_single_package();
    assert!(
        snapshot.status().is_complete(),
        "{:?}",
        snapshot.diagnostics()
    );
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    assert!(snapshot
        .facts()
        .impls_for_module(root)
        .any(|implementation| {
            implementation.expansion_id().is_some() && implementation.owner().is_some()
        }));
}

#[test]
fn block_expansion_external_modules_load_from_test_target_paths() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[[test]]\nname = \"macro_consumer\"\npath = \"tests/macro_consumer.rs\"\n",
    );
    fixture.write(
        "tests/macro_consumer.rs",
        "macro_rules! emit { () => { #[path = \"local.rs\"] mod local; }; }\nfn caller() { emit!(); }\n",
    );
    let module_source = (0..70)
        .map(|index| format!("const LOCAL_{index}: u8 = {index};\n"))
        .collect::<String>();
    fixture.write("tests/local.rs", &module_source);
    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, false))
            .with_all_targets(true)
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select package targets");
    let package = project.packages().first().expect("app package");
    let snapshot = ProjectAnalyzer::analyze(AnalysisRequest::new(package))
        .expect("analyze block-local generated module");

    assert!(
        snapshot.status().is_complete(),
        "{:?}",
        snapshot.diagnostics()
    );
    assert!(snapshot.modules().iter().any(|module| {
        module.file_path() == fixture.root.join("tests/local.rs")
            && module.expansion_origin().is_some()
            && module.target_name() == "macro_consumer"
            && module
                .namespace()
                .iter()
                .any(|segment| segment.starts_with("\0cop-local-module:"))
    }));
    assert!(!snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
    }));

    let configuration = ConfigResolver::resolve(ConfigResolutionInput::new(
        ConfigLoader::load(ConfigRequest::new(
            None,
            fixture.root.clone(),
            fixture.root.clone(),
        ))
        .expect("load config"),
        ConfigOverrides::default(),
    ));
    let diagnostics = RuleEngine::run(&snapshot, &configuration).expect("run rules");
    assert!(!diagnostics.iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Rule(RuleId::NoPathAttributeInSrc)
    }));
}

#[test]
fn generated_associated_pub_crate_items_are_checked() {
    let fixture = Fixture::new();
    fixture.enable_declarative_macro_expansion_scan();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        "struct Host;\nmacro_rules! emit { () => { impl Host { pub(crate) fn unused() {} } }; }\nemit!();\n",
    );
    let snapshot = fixture.analyze_single_package();
    let configuration = ConfigResolver::resolve(ConfigResolutionInput::new(
        ConfigLoader::load(ConfigRequest::new(
            None,
            fixture.root.clone(),
            fixture.root.clone(),
        ))
        .expect("load config"),
        ConfigOverrides::default(),
    ));
    let diagnostics = RuleEngine::run(&snapshot, &configuration).expect("run rules");
    let associated_diagnostic = diagnostics
        .iter()
        .find(|diagnostic| diagnostic.kind() == DiagnosticKind::Rule(RuleId::UnnecessaryPubCrate))
        .expect("generated associated method should be checked");
    assert_eq!(
        associated_diagnostic
            .span()
            .expect("mapped visibility span")
            .path(),
        fixture.root.join("src/lib.rs")
    );
    assert!(associated_diagnostic
        .detail()
        .is_some_and(|detail| detail.contains("generated item")));
}

#[test]
fn local_declarative_expansion_rule_scan_is_opt_in_and_keeps_analysis_facts() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        "pub struct SourceRecord { pub field: u8 }\n\
         macro_rules! emit { () => {\n\
             macro_rules! generated { () => {\n\
                 pub(crate) struct GeneratedRecord { pub field: (u8, u8, u8) }\n\
                 use core::fmt::Debug;\n\
                 const EARLY: u8 = LATER;\n\
                 const LATER: u8 = 1;\n\
                 fn generated(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8) {}\n\
                 impl GeneratedRecord {}\n\
                 impl SourceRecord {}\n\
                 impl u8 {}\n\
                 impl core::fmt::Debug for u8 {}\n\
                 mod real_child;\n\
             }; }\n\
             generated!();\n\
         }; }\n\
         emit!();\n",
    );
    fixture.write("src/real_child.rs", "pub fn visible_from_child() {}\n");
    let snapshot = fixture.analyze_single_package();
    let expansion = snapshot
        .expansions()
        .first()
        .expect("local expansion record");
    assert_eq!(
        expansion.macro_source(),
        ExpansionMacroSource::LocalDeclarative
    );
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let generated = snapshot
        .symbols()
        .resolve_path(root, &["GeneratedRecord".to_owned()]);
    let ResolutionTarget::Definition(generated_id) = generated.target() else {
        panic!("generated declaration remains in the symbol overlay: {generated:?}");
    };
    assert!(snapshot
        .facts()
        .impls_for_definition(*generated_id)
        .any(|implementation| implementation.expansion_id().is_some()));
    assert!(snapshot
        .modules()
        .iter()
        .any(|module| module.file_path() == fixture.root.join("src/real_child.rs")));

    let default_configuration = ConfigResolver::resolve(ConfigResolutionInput::new(
        ConfigLoader::load(ConfigRequest::new(
            None,
            fixture.root.clone(),
            fixture.root.clone(),
        ))
        .expect("load default config"),
        ConfigOverrides::default(),
    ));
    assert!(!default_configuration
        .scan()
        .scan_declarative_macro_expansions());
    let default_diagnostics =
        RuleEngine::run(&snapshot, &default_configuration).expect("run default rules");
    assert_eq!(
        default_diagnostics
            .iter()
            .filter(|diagnostic| {
                diagnostic.kind() == DiagnosticKind::Rule(RuleId::PrivateFieldsForBehaviorTypes)
            })
            .count(),
        1,
        "ordinary source fields remain checked: {default_diagnostics:?}"
    );
    for rule in [
        RuleId::UnnecessaryPubCrate,
        RuleId::ImportsAtScopeStart,
        RuleId::DeclarationBeforeUse,
        RuleId::ParameterLimit,
        RuleId::TupleArity,
        RuleId::ImplLocality,
        RuleId::TraitImplLocality,
    ] {
        assert!(
            !default_diagnostics
                .iter()
                .any(|diagnostic| { diagnostic.kind() == DiagnosticKind::Rule(rule) }),
            "disabled expansion produced {rule}: {default_diagnostics:?}"
        );
    }
    assert!(default_diagnostics.iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Rule(RuleId::ChildPublicFreeFunctions)
            && diagnostic
                .span()
                .is_some_and(|span| span.path() == fixture.root.join("src/real_child.rs"))
    }));

    fixture.enable_declarative_macro_expansion_scan();
    let enabled_configuration = ConfigResolver::resolve(ConfigResolutionInput::new(
        ConfigLoader::load(ConfigRequest::new(
            None,
            fixture.root.clone(),
            fixture.root.clone(),
        ))
        .expect("load enabled config"),
        ConfigOverrides::default(),
    ));
    assert!(enabled_configuration
        .scan()
        .scan_declarative_macro_expansions());
    let enabled_diagnostics =
        RuleEngine::run(&snapshot, &enabled_configuration).expect("run enabled rules");
    for rule in [
        RuleId::UnnecessaryPubCrate,
        RuleId::ImportsAtScopeStart,
        RuleId::DeclarationBeforeUse,
        RuleId::ParameterLimit,
        RuleId::TupleArity,
        RuleId::ImplLocality,
        RuleId::TraitImplLocality,
    ] {
        assert!(
            enabled_diagnostics
                .iter()
                .any(|diagnostic| diagnostic.kind() == DiagnosticKind::Rule(rule)),
            "enabled expansion did not produce {rule}: {enabled_diagnostics:?}"
        );
    }
    let field_diagnostics = enabled_diagnostics
        .iter()
        .filter(|diagnostic| {
            diagnostic.kind() == DiagnosticKind::Rule(RuleId::PrivateFieldsForBehaviorTypes)
        })
        .collect::<Vec<_>>();
    assert_eq!(field_diagnostics.len(), 2, "{enabled_diagnostics:?}");
    let generated_impl_locality = enabled_diagnostics
        .iter()
        .find(|diagnostic| diagnostic.kind() == DiagnosticKind::Rule(RuleId::ImplLocality))
        .expect("generated primitive impl locality");
    assert_eq!(
        generated_impl_locality
            .span()
            .expect("mapped impl span")
            .path(),
        fixture.root.join("src/lib.rs")
    );
}

#[test]
fn workspace_provider_declarative_expansion_rule_scan_is_opt_in() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"provider\"]\nresolver = \"2\"\n",
    );
    fixture.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nprovider = { path = \"../provider\" }\n",
    );
    fixture.write("app/src/lib.rs", "provider::emit!();\n");
    fixture.write(
        "provider/Cargo.toml",
        "[package]\nname = \"provider\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "provider/src/lib.rs",
        "#[macro_export]\nmacro_rules! emit { () => { impl u8 {} impl core::fmt::Debug for u8 {} }; }\n",
    );
    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("workspace metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, false))
            .with_workspace(true)
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select workspace packages");
    let plan = project.compilation_plan();
    let app = project
        .packages()
        .iter()
        .find(|package| package.name() == "app")
        .expect("consumer package");
    let provider = project
        .packages()
        .iter()
        .find(|package| package.name() == "provider")
        .expect("provider package");
    let unit_for = |package_id: &str| {
        plan.units()
            .iter()
            .find(|unit| {
                unit.package_id() == package_id
                    && unit.target_kind().iter().any(|kind| kind == "lib")
                    && !unit.cfg_test()
            })
            .expect("library compilation unit")
    };
    let provider_unit = unit_for(provider.id());
    let app_unit = unit_for(app.id());
    let provider_snapshot = ProjectAnalyzer::analyze(
        AnalysisRequest::new(provider)
            .with_compilation_plan(plan)
            .with_compilation_unit_id(provider_unit.id().as_str()),
    )
    .expect("analyze provider");
    let consumer_snapshot = ProjectAnalyzer::analyze(
        AnalysisRequest::new(app)
            .with_workspace_macro_catalog(provider_snapshot.workspace_macro_catalog())
            .with_compilation_plan(plan)
            .with_compilation_unit_id(app_unit.id().as_str()),
    )
    .expect("analyze consumer");
    let expansion = consumer_snapshot
        .expansions()
        .first()
        .expect("workspace macro expansion");
    assert_eq!(
        expansion.macro_source(),
        ExpansionMacroSource::WorkspaceDeclarative
    );
    assert!(consumer_snapshot
        .facts()
        .impl_owners()
        .iter()
        .any(|implementation| implementation.expansion_id() == Some(expansion.id())));

    let default_configuration = ConfigResolver::resolve(ConfigResolutionInput::new(
        ConfigLoader::load(ConfigRequest::new(
            None,
            fixture.root.clone(),
            fixture.root.clone(),
        ))
        .expect("load default config"),
        ConfigOverrides::default(),
    ));
    let default_diagnostics =
        RuleEngine::run(&consumer_snapshot, &default_configuration).expect("run default rules");
    assert!(!default_diagnostics
        .iter()
        .any(|diagnostic| { diagnostic.kind() == DiagnosticKind::Rule(RuleId::ImplLocality) }));
    assert!(!default_diagnostics.iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Rule(RuleId::TraitImplLocality)
    }));

    fixture.enable_declarative_macro_expansion_scan();
    let enabled_configuration = ConfigResolver::resolve(ConfigResolutionInput::new(
        ConfigLoader::load(ConfigRequest::new(
            None,
            fixture.root.clone(),
            fixture.root.clone(),
        ))
        .expect("load enabled config"),
        ConfigOverrides::default(),
    ));
    let enabled_diagnostics =
        RuleEngine::run(&consumer_snapshot, &enabled_configuration).expect("run enabled rules");
    assert!(enabled_diagnostics
        .iter()
        .any(|diagnostic| { diagnostic.kind() == DiagnosticKind::Rule(RuleId::ImplLocality) }));
    assert!(enabled_diagnostics.iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Rule(RuleId::TraitImplLocality)
    }));
}

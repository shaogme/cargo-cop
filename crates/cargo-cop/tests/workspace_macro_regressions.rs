use std::{
    env, fs,
    path::PathBuf,
    process::id,
    sync::atomic::{AtomicU64, Ordering},
};

use cop_analysis::{AnalysisRequest, ProjectAnalyzer, ResolutionTarget};
use cop_cargo::{
    CargoDiscoveryRequest, CargoProjectLoader, CargoSelection, DependencyKind, FeatureSelection,
    TargetSelector,
};
use cop_cfg::{CfgDecision, CfgValue, ScopedCfgValue};
use cop_model::{AnalysisIssueKind, DiagnosticKind, ScanStatus};
use cop_syntax::{CoverageStatus, MacroInputParseResult, MacroMatcherOutcome};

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

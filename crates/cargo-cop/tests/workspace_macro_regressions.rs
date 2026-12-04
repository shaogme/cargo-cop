use std::{
    env, fs,
    path::PathBuf,
    process::id,
    sync::atomic::{AtomicU64, Ordering},
};

use cop_analysis::{AnalysisRequest, ProjectAnalyzer};
use cop_cargo::{
    CargoDiscoveryRequest, CargoProjectLoader, CargoSelection, DependencyKind, FeatureSelection,
    TargetSelector,
};
use cop_cfg::{CfgDecision, CfgValue, ScopedCfgValue};
use cop_syntax::{MacroInputParseResult, MacroMatcherOutcome};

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
fn target_scoped_cfg_override_does_not_activate_another_target_dependency() {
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

    assert_eq!(enabled_edge.target_condition(), CfgDecision::True);
    assert_eq!(uncertain_edge.target_condition(), CfgDecision::Unknown);
    let enabled_provider_id = enabled_edge.to().expect("enabled provider unit");
    let enabled_provider = plan
        .units()
        .iter()
        .find(|unit| unit.id() == enabled_provider_id)
        .expect("provider unit");
    assert!(enabled_provider.features().contains("exports"));
    assert!(uncertain_edge.to().is_none());
    assert!(plan
        .units()
        .iter()
        .filter(|unit| unit.package_id() == base.id() && unit.id() != enabled_provider.id())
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

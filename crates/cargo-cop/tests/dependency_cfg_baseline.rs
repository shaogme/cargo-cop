use std::{
    env, fs,
    path::PathBuf,
    process::{id, Command},
    sync::atomic::{AtomicU64, Ordering},
};

use cop_analysis::{AnalysisRequest, ProjectAnalyzer};
use cop_cargo::{
    CargoDiscoveryRequest, CargoProject, CargoProjectLoader, CargoSelection,
    CompilationDependencyEdge, FeatureSelection, TargetContext, TargetSelector,
};
use cop_cfg::CfgDecision;
use cop_model::{AnalysisIssueKind, DiagnosticKind, ToolErrorKind};
use cop_syntax::MacroInputParseResult;
use serde_json::{from_slice, Value};

const ATOMIC: &str = r#"cfg(target_has_atomic = "ptr")"#;
const LINUX: &str = "x86_64-unknown-linux-gnu";
const THUMB: &str = "thumbv6m-none-eabi";
const ARC: &str = r#"
[target.'cfg(target_has_atomic = "ptr")'.dependencies]
allocx-core = { path = "../allocx-core" }
[target.'cfg(target_has_atomic = "ptr")'.dev-dependencies]
allocx-testkit = { path = "../allocx-testkit" }
loom = { path = "../loom" }
"#;

struct Fixture(PathBuf);

impl Fixture {
    fn new(deps: &[&str], declarations: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let serial = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = env::temp_dir().join(format!("cop-dependency-cfg-{}-{serial}", id()));
        fs::create_dir(&root).unwrap();
        let fixture = Self(root);
        fixture.write("Cargo.toml", "[workspace]\nmembers=['app']\nresolver='2'");
        for name in deps.iter().copied().chain(["app"]) {
            let extra = if name == "app" { declarations } else { "" };
            fixture.write(
                &format!("{name}/Cargo.toml"),
                &format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2021'\n{extra}"),
            );
            fixture.write(&format!("{name}/src/lib.rs"), "");
        }
        // No source cfgs, attributes, imports or macros can produce the warnings.
        fixture.write("app/tests/arc.rs", "");
        fixture
    }

    fn write(&self, name: &str, contents: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn metadata(&self, triple: &str) -> Vec<Value> {
        let output = Command::new(env!("CARGO"))
            .current_dir(&self.0)
            .args([
                "metadata",
                "--offline",
                "--all-features",
                "--format-version",
                "1",
                "--filter-platform",
                triple,
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        let json: Value = from_slice(&output.stdout).unwrap();
        let package = json["packages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "app")
            .unwrap();
        let node = json["resolve"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["id"] == package["id"])
            .unwrap();
        node["deps"].as_array().unwrap().clone()
    }

    fn project(&self) -> CargoProject {
        self.select(
            &[LINUX, THUMB],
            FeatureSelection::new(Vec::new(), true, true),
        )
    }

    fn select(&self, triples: &[&str], features: FeatureSelection) -> CargoProject {
        let discovery = CargoProjectLoader::discover(
            CargoDiscoveryRequest::new(self.0.join("Cargo.toml"))
                .with_offline(true)
                .with_feature_selection(features.clone()),
        )
        .unwrap();
        TargetSelector::select(
            discovery,
            CargoSelection::new(features)
                .with_all_targets(true)
                .with_workspace(true)
                .with_target_triples(Some(
                    triples.iter().map(|triple| (*triple).to_owned()).collect(),
                ))
                .with_current_directory(self.0.clone()),
        )
        .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn warnings(project: &CargoProject, triple: &str, planned: bool) -> Vec<(String, String)> {
    let app = project
        .packages()
        .iter()
        .find(|p| p.name() == "app")
        .unwrap();
    let unit = app
        .targets()
        .iter()
        .find(|t| t.name() == "arc" && t.target_triple() == triple)
        .unwrap();
    let mut request =
        AnalysisRequest::new(app).with_compilation_unit_id(unit.compilation_unit_id());
    if planned {
        request = request.with_compilation_plan(project.compilation_plan());
    }
    let snapshot = ProjectAnalyzer::analyze(request).unwrap();
    snapshot
        .diagnostics()
        .iter()
        .filter(|d| d.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::UnknownCfg))
        .map(|d| {
            (
                d.message().to_owned(),
                d.cfg_condition().unwrap().to_owned(),
            )
        })
        .collect()
}

#[test]
fn atomic_normal_and_dev_declarations_report_the_platform_predicate_not_the_alias() {
    let fixture = Fixture::new(&["allocx-core", "allocx-testkit", "loom"], ARC);
    let active = fixture.metadata(LINUX);
    assert_eq!(active.len(), 3);
    assert!(fixture.metadata(THUMB).is_empty());
    let project = fixture.project();
    let app = project
        .packages()
        .iter()
        .find(|p| p.name() == "app")
        .unwrap();
    for triple in [LINUX, THUMB] {
        let arc = app
            .targets()
            .iter()
            .find(|t| t.name() == "arc" && t.target_triple() == triple)
            .unwrap();
        let diagnostics = warnings(&project, triple, true);
        assert_eq!(diagnostics.len(), 3);
        assert_eq!(diagnostics, warnings(&project, triple, false));
        for (key, kind) in [
            ("allocx-core", "normal"),
            ("allocx-testkit", "dev"),
            ("loom", "dev"),
        ] {
            let name = key.replace('-', "_");
            let dep = active.iter().find(|dep| dep["name"] == name).unwrap();
            let record = &dep["dep_kinds"][0];
            assert_eq!(record["kind"].as_str().unwrap_or("normal"), kind);
            assert_eq!(record["target"], ATOMIC);
            let edge = project
                .compilation_plan()
                .dependency_edges()
                .iter()
                .find(|e| {
                    e.from().as_str() == arc.compilation_unit_id() && e.dependency_key() == key
                })
                .unwrap();
            assert_eq!(edge.rust_name(), name);
            assert_eq!(edge.dependency_kind().as_str(), kind);
            assert!(edge.is_dependency_kind_active() && edge.is_optional_activated());
            // An incomplete atomic fact must not be inferred from Cargo's unfiltered resolve graph.
            assert_eq!(edge.condition_text(), Some(r#"target_has_atomic = "ptr""#));
            assert_eq!(edge.target_condition(), CfgDecision::Unknown);
            assert!(edge.to().is_none());
            assert!(diagnostics
                .iter()
                .any(|(text, cfg)| text.contains(&name)
                    && Some(cfg.as_str()) == edge.condition_text()));
        }
    }
}

#[test]
fn alias_reports_the_predicate_with_or_without_the_plan() {
    let fixture = Fixture::new(
        &["base", "other"],
        r#"
[target.'cfg(unix)'.dependencies]
base = { path = "../base" }
[target.'cfg(windows)'.dependencies]
base = { path = "../base" }
[target.'cfg(cop_missing)'.dev-dependencies]
maybe-dep = { package = "other", path = "../other" }
"#,
    );
    let deps = fixture.metadata(LINUX);
    assert_eq!(deps.len(), 1);
    assert_eq!(deps[0]["name"], "base");
    let project = fixture.project();
    let app = project
        .packages()
        .iter()
        .find(|p| p.name() == "app")
        .unwrap();
    let arc = app
        .targets()
        .iter()
        .find(|t| t.name() == "arc" && t.target_triple() == LINUX)
        .unwrap();
    for (condition, decision) in [
        ("cfg(unix)", CfgDecision::True),
        ("cfg(windows)", CfgDecision::False),
    ] {
        let decl = app
            .dependencies()
            .dependencies()
            .iter()
            .find(|d| d.target_condition() == Some(condition))
            .unwrap();
        let edge = project
            .compilation_plan()
            .dependency_edges()
            .iter()
            .find(|e| {
                e.from().as_str() == arc.compilation_unit_id()
                    && e.declaration_id() == decl.declaration_id()
            })
            .unwrap();
        assert_eq!(edge.target_condition(), decision);
        assert_eq!(edge.to().is_some(), decision == CfgDecision::True);
    }
    let planned = warnings(&project, LINUX, true);
    let direct = warnings(&project, LINUX, false);
    assert_eq!(planned.len(), 1);
    assert_eq!(direct.len(), 1);
    assert!(planned[0].0.contains("maybe_dep"));
    assert_eq!(planned[0].0, direct[0].0);
    assert_eq!(planned, direct);
    assert_eq!(planned[0].1, "cop_missing");
}

fn edge<'a>(unit: &'a TargetContext, name: &str) -> &'a CompilationDependencyEdge {
    unit.dependency_edges()
        .iter()
        .find(|edge| edge.dependency_key() == name)
        .unwrap()
}

fn provider<'a>(project: &'a CargoProject, edge: &CompilationDependencyEdge) -> &'a TargetContext {
    let to = edge.to().expect("selected workspace provider").as_str();
    project
        .packages()
        .iter()
        .flat_map(|package| package.targets())
        .find(|unit| unit.compilation_unit_id() == to)
        .unwrap()
}

#[test]
fn cross_target_edges_use_the_consumer_platform_then_switch_proc_macro_providers_to_host() {
    let fixture = Fixture::new(
        &[
            "cross",
            "dev-only",
            "wrong-build",
            "host-build",
            "proc",
            "host-only",
            "wrong-proc",
        ],
        r#"
[target.thumbv6m-none-eabi.dependencies]
cross = { path = "../cross" }
my-macro = { package = "proc", path = "../proc", features = ["forward"] }
[target.'cfg(target_os = "none")'.dev-dependencies]
dev-only = { path = "../dev-only" }
[target.'cfg(target_os = "none")'.build-dependencies]
wrong-build = { path = "../wrong-build" }
[target.'cfg(not(target_os = "none"))'.build-dependencies]
host-build = { path = "../host-build" }
"#,
    );
    fixture.write("app/build.rs", "fn main() {}");
    fixture.write(
        "proc/Cargo.toml",
        r#"
[package]
name="proc"
version="0.1.0"
edition="2021"
[lib]
proc-macro=true
[features]
forward=["host-only/chosen"]
[target.'cfg(not(target_os = "none"))'.dependencies]
host-only={path="../host-only"}
[target.'cfg(target_os = "none")'.dependencies]
wrong-proc={path="../wrong-proc"}
"#,
    );
    fixture.write(
        "host-only/Cargo.toml",
        "[package]\nname='host-only'\nversion='0.1.0'\nedition='2021'\n[features]\nchosen=[]",
    );
    let oracle = Command::new(env!("CARGO"))
        .current_dir(&fixture.0)
        .args([
            "tree",
            "--offline",
            "--target",
            THUMB,
            "-p",
            "app",
            "-e",
            "normal,dev,build",
            "--prefix",
            "none",
        ])
        .output()
        .unwrap();
    assert!(
        oracle.status.success(),
        "{}",
        String::from_utf8_lossy(&oracle.stderr)
    );
    let tree = String::from_utf8(oracle.stdout).unwrap();
    for name in ["cross", "dev-only", "host-build", "proc", "host-only"] {
        assert!(
            tree.lines()
                .any(|line| line.starts_with(&format!("{name} v"))),
            "{tree}"
        );
    }
    assert!(
        !tree.contains("wrong-build") && !tree.contains("wrong-proc"),
        "{tree}"
    );
    for triples in [vec![THUMB], vec![THUMB, LINUX], vec![LINUX, THUMB]] {
        let project = fixture.select(&triples, FeatureSelection::new(Vec::new(), false, true));
        let app = project
            .packages()
            .iter()
            .find(|p| p.name() == "app")
            .unwrap();
        let mut modes = Vec::new();
        for unit in app.targets().iter().filter(|unit| unit.is_scan_required()) {
            assert_eq!(
                project.compilation_plan().edges_for(unit),
                Some(unit.dependency_edges())
            );
            if unit.uses_host_target() {
                assert!(unit.kind().iter().any(|kind| kind == "custom-build"));
                assert_eq!(edge(unit, "host-build").availability(), CfgDecision::True);
                assert!(provider(&project, edge(unit, "host-build")).uses_host_target());
                assert_eq!(edge(unit, "wrong-build").availability(), CfgDecision::False);
                assert!(!edge(unit, "cross").is_dependency_kind_active());
                assert!(!edge(unit, "dev-only").is_dependency_kind_active());
                continue;
            }
            assert!(!edge(unit, "host-build").is_dependency_kind_active());
            let cross = edge(unit, "cross");
            let dev = edge(unit, "dev-only");
            let proc_macro = edge(unit, "my-macro");
            assert_eq!(proc_macro.rust_name(), "my_macro");
            assert_eq!(cross.condition_text(), Some(THUMB));
            assert_eq!(
                dev.is_dependency_kind_active(),
                unit.is_development_target()
            );
            if unit.target_triple() == THUMB {
                if unit.kind().iter().any(|kind| kind == "lib") {
                    modes.push(unit.cfg_test());
                }
                assert_eq!(cross.target_condition(), CfgDecision::True);
                assert_eq!(dev.target_condition(), CfgDecision::True);
                assert_eq!(dev.to().is_some(), unit.is_development_target());
                assert_eq!(provider(&project, cross).target_triple(), THUMB);
                let macro_unit = provider(&project, proc_macro);
                assert!(macro_unit.uses_host_target());
                assert!(macro_unit.features().contains("forward"));
                assert_eq!(
                    edge(macro_unit, "wrong-proc").availability(),
                    CfgDecision::False
                );
                let host = provider(&project, edge(macro_unit, "host-only"));
                assert!(host.uses_host_target() && host.features().contains("chosen"));
            } else {
                for absent in [cross, dev, proc_macro] {
                    assert_eq!(absent.target_condition(), CfgDecision::False);
                    assert!(absent.to().is_none());
                }
            }
        }
        modes.sort();
        assert_eq!(modes, [false, true]);
        let host_only = project
            .packages()
            .iter()
            .find(|p| p.name() == "host-only")
            .unwrap();
        assert!(host_only
            .targets()
            .iter()
            .filter(|unit| !unit.uses_host_target())
            .all(|unit| !unit.features().contains("chosen")));
    }
}

#[test]
fn aliases_custom_library_names_and_missing_locked_resolution_keep_the_right_provider() {
    let fixture = Fixture::new(
        &["actual", "original"],
        "[dependencies]\nactual={path='../actual'}\npublic-name={package='original',path='../original'}",
    );
    for (package, library) in [("actual", "lib_name"), ("original", "hidden_name")] {
        fixture.write(&format!("{package}/Cargo.toml"), &format!(
            "[package]\nname='{package}'\nversion='0.1.0'\nedition='2021'\n[lib]\nname='{library}'"));
    }
    for locked in [false, true] {
        if locked {
            let active = fixture.metadata(LINUX);
            assert!(active.iter().any(|d| d["name"] == "lib_name"));
            assert!(active.iter().any(|d| d["name"] == "public_name"));
        }
        let project = fixture.project();
        let app = project
            .packages()
            .iter()
            .find(|p| p.name() == "app")
            .unwrap();
        let test = app
            .targets()
            .iter()
            .find(|unit| unit.name() == "arc")
            .unwrap();
        for (key, name) in [("actual", "lib_name"), ("public-name", "public_name")] {
            let active = edge(test, key);
            assert_eq!(active.rust_name(), name);
            assert_eq!(
                app.dependencies().find_rust_name(name),
                [active.dependency().clone()]
            );
            assert_eq!(active.condition_text(), None);
            assert_eq!(active.availability(), CfgDecision::True);
            assert!(active.to().is_some());
            assert_eq!(active.dependency().resolved_package().is_some(), locked);
        }
        for planned in [true, false] {
            let mut request =
                AnalysisRequest::new(app).with_compilation_unit_id(test.compilation_unit_id());
            if planned {
                request = request.with_compilation_plan(project.compilation_plan());
            }
            let snapshot = ProjectAnalyzer::analyze(request).unwrap();
            let root = snapshot
                .modules()
                .iter()
                .find(|module| module.is_crate_root())
                .unwrap();
            for name in [
                "actual",
                "original",
                "hidden_name",
                "lib_name",
                "public_name",
                "app",
            ] {
                let resolved = snapshot
                    .symbols()
                    .resolve_path(root, &[name.to_owned(), "Item".to_owned()]);
                assert_eq!(
                    resolved.external_crate(),
                    matches!(name, "lib_name" | "public_name" | "app").then_some(name),
                    "{name}"
                );
            }
        }
    }
}

#[test]
fn cfg_test_features_and_disabled_optional_declarations_cannot_create_true_edges() {
    let fixture = Fixture::new(
        &["feature", "test", "maybe", "other", "short"],
        r#"
[features]
sample=[]
enable=["dep:maybe"]
[target.'cfg(feature = "sample")'.dependencies]
feature={path="../feature"}
[target.'cfg(test)'.dev-dependencies]
test={path="../test"}
[target.'cfg(cop_unproven)'.dependencies]
maybe={path="../maybe",optional=true}
other={path="../other"}
[target.'cfg(any(unix, cop_unproven))'.dependencies]
short={path="../short"}
"#,
    );
    for enabled in [false, true] {
        let features = FeatureSelection::new(vec!["app/sample".to_owned()], enabled, true);
        let project = fixture.select(&[LINUX], features);
        let app = project
            .packages()
            .iter()
            .find(|p| p.name() == "app")
            .unwrap();
        let test = app
            .targets()
            .iter()
            .find(|unit| unit.name() == "arc")
            .unwrap();
        assert!(test.cfg_test() && test.features().contains("sample"));
        for name in ["feature", "test"] {
            assert_eq!(edge(test, name).availability(), CfgDecision::Unknown);
            assert!(edge(test, name).to().is_none());
        }
        assert_eq!(edge(test, "maybe").target_condition(), CfgDecision::Unknown);
        assert_eq!(edge(test, "maybe").is_optional_activated(), enabled);
        assert_eq!(edge(test, "short").availability(), CfgDecision::True);
        let planned = warnings(&project, LINUX, true);
        assert_eq!(planned, warnings(&project, LINUX, false));
        assert_eq!(
            planned
                .iter()
                .filter(|(_, cfg)| cfg == "cop_unproven")
                .count(),
            if enabled { 2 } else { 1 }
        );
    }
}

#[test]
fn unknown_alternative_prevents_both_symbol_and_macro_identity_from_becoming_certain() {
    let fixture = Fixture::new(
        &["base"],
        r#"
[dependencies]
alias = {package="base", path="../base"}
[target.'cfg(cop_unproven)'.dependencies]
alias = {package="base", path="../base"}
"#,
    );
    fixture.write("app/tests/arc.rs", "fn call() { alias::check!(); }");
    let project = fixture.project();
    let app = project
        .packages()
        .iter()
        .find(|p| p.name() == "app")
        .unwrap();
    let test = app
        .targets()
        .iter()
        .find(|unit| unit.name() == "arc" && unit.target_triple() == LINUX)
        .unwrap();
    for planned in [true, false] {
        let mut request =
            AnalysisRequest::new(app).with_compilation_unit_id(test.compilation_unit_id());
        if planned {
            request = request.with_compilation_plan(project.compilation_plan());
        }
        let snapshot = ProjectAnalyzer::analyze(request).unwrap();
        let root = snapshot
            .modules()
            .iter()
            .find(|module| module.is_crate_root())
            .unwrap();
        let resolved = snapshot
            .symbols()
            .resolve_path(root, &["alias".to_owned(), "Item".to_owned()]);
        assert!(resolved.external_crate().is_none());
        let invocation = root
            .parse_output()
            .syntax_nodes()
            .iter()
            .find_map(|node| node.macro_invocation())
            .unwrap();
        assert!(matches!(
            invocation.input().status(),
            MacroInputParseResult::ExternalIdentityUncertain { .. }
        ));
    }
}

#[test]
fn an_unrelated_plan_is_rejected_instead_of_falling_back_to_source_conditions() {
    let fixture = Fixture::new(&["base"], "[dependencies]\nbase={path='../base'}");
    let project = fixture.project();
    let other = Fixture::new(&[], "").project();
    let app = project
        .packages()
        .iter()
        .find(|p| p.name() == "app")
        .unwrap();
    let snapshot = ProjectAnalyzer::analyze(
        AnalysisRequest::new(app).with_compilation_plan(other.compilation_plan()),
    )
    .unwrap();
    assert!(snapshot.modules().is_empty());
    assert!(!snapshot.diagnostics().is_empty());
    assert!(snapshot
        .diagnostics()
        .iter()
        .all(|d| d.kind() == DiagnosticKind::Tool(ToolErrorKind::CargoMetadata)));
}

#[test]
fn both_locales_and_formats_separate_rust_names_from_the_same_unknown_predicate() {
    let fixture = Fixture::new(
        &["base", "other"],
        r#"
[target.'cfg(all(unix, missing_flag))'.dev-dependencies]
some-renamed={package="base",path="../base"}
other={path="../other"}
"#,
    );
    for (locale, label) in [("en-US", "cfg"), ("zh-CN", "配置条件")] {
        let render = |format: &str| {
            let output = Command::new(env!("CARGO_BIN_EXE_cargo-cop"))
                .current_dir(&fixture.0)
                .args([
                    "--all-targets",
                    "--offline",
                    "--target",
                    LINUX,
                    "--package",
                    "app",
                    "--cfg",
                    "missing_flag",
                    "--format",
                    format,
                    "--locale",
                    locale,
                ])
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            output.stdout
        };
        let json: Value = from_slice(&render("json")).unwrap();
        assert_eq!(json["schema_version"], 5);
        let diagnostics = json["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["target"] == "arc" && d["analysis_issue"] == "unknown_cfg")
            .collect::<Vec<_>>();
        assert_eq!(diagnostics.len(), 2, "{json}");
        let human = String::from_utf8(render("human")).unwrap();
        for name in ["some_renamed", "other"] {
            assert!(diagnostics
                .iter()
                .any(|d| d["message"].as_str().unwrap().contains(name)
                    && d["cfg_condition"] == "all(unix, missing_flag)"
                    && d["package_manifest_path"] == "app/Cargo.toml"
                    && d["path"].is_null()));
            assert!(
                human.lines().any(|line| line.contains(name)
                    && line.ends_with(&format!("[{label}: all(unix, missing_flag)]"))),
                "{human}"
            );
        }
    }
}

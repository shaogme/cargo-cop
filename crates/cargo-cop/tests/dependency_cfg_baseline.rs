use std::{
    env, fs,
    path::PathBuf,
    process::{id, Command},
    sync::atomic::{AtomicU64, Ordering},
};

use cop_analysis::{AnalysisRequest, ProjectAnalyzer};
use cop_cargo::{
    CargoDiscoveryRequest, CargoProject, CargoProjectLoader, CargoSelection, FeatureSelection,
    TargetSelector,
};
use cop_cfg::CfgDecision;
use cop_model::{AnalysisIssueKind, DiagnosticKind};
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
        let features = FeatureSelection::new(Vec::new(), true, true);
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
                .with_target_triples(Some(vec![LINUX.to_owned(), THUMB.to_owned()]))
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
fn atomic_normal_and_dev_declarations_are_known_to_cargo_but_unknown_to_cop() {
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
            // Characterization only: replace with True on Linux and False on Thumb.
            assert_eq!(edge.target_condition(), CfgDecision::Unknown);
            assert!(edge.to().is_none());
            assert!(diagnostics
                .iter()
                .any(|(text, cfg)| text.contains(&name) && cfg == key));
        }
    }
}

#[test]
fn unknown_alias_reports_key_instead_of_predicate_only_on_the_planned_path() {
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
    // After the provenance fix both paths must report cop_missing, never the alias.
    assert_eq!(planned[0].1, "maybe-dep");
    assert_eq!(direct[0].1, "cop_missing");
}

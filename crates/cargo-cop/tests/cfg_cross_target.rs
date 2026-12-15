use std::{
    env, fs,
    path::PathBuf,
    process::{id, Command},
};

use cop_cargo::{
    CargoDiscoveryRequest, CargoProjectLoader, CargoSelection, CompilationDependencyEdge,
    FeatureSelection, TargetSelector,
};
use cop_cfg::CfgDecision;
use serde_json::{from_slice, Value};

const LINUX: &str = "x86_64-unknown-linux-gnu";
const THUMB: &str = "thumbv6m-none-eabi";
const DEPS: [&str; 8] = [
    "target-atomic",
    "target-fallback",
    "host-atomic",
    "host-fallback",
    "test-atomic",
    "test-fallback",
    "unknown-provider",
    "test-decoy",
];

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let path = env::temp_dir().join(format!("cop-cfg-cross-{}", id()));
        fs::create_dir(&path).expect("new fixture");
        let fixture = Self(path);
        fixture.write(
            "Cargo.toml",
            "[workspace]\nmembers = ['app']\nresolver = '2'\n",
        );
        for dep in DEPS {
            fixture.write(
                &format!("{dep}/Cargo.toml"),
                &format!("[package]\nname = '{dep}'\nversion = '0.1.0'\nedition = '2021'\n"),
            );
            fixture.write(&format!("{dep}/src/lib.rs"), "#![no_std]\n");
        }
        fixture.write(
            "macro-provider/Cargo.toml",
            r#"[package]
name = "macro-provider"
version = "0.1.0"
edition = "2021"

[lib]
proc-macro = true

[target.'cfg(target_has_atomic = "ptr")'.dependencies]
host-atomic = { path = "../host-atomic" }

[target.'cfg(not(target_has_atomic = "ptr"))'.dependencies]
host-fallback = { path = "../host-fallback" }
"#,
        );
        fixture.write("macro-provider/src/lib.rs", "");
        fixture.write(
            "app/Cargo.toml",
            r#"[package]
name = "app"
version = "0.1.0"
edition = "2021"

[features]
arc = []

[target.'cfg(target_has_atomic = "ptr")'.dependencies]
target-atomic = { path = "../target-atomic" }

[target.'cfg(not(target_has_atomic = "ptr"))'.dependencies]
target-fallback = { path = "../target-fallback" }

[target.'cfg(target_has_atomic = "ptr")'.build-dependencies]
host-atomic = { path = "../host-atomic" }

[target.'cfg(not(target_has_atomic = "ptr"))'.build-dependencies]
host-fallback = { path = "../host-fallback" }

[target.'cfg(target_has_atomic = "ptr")'.dev-dependencies]
test-atomic = { path = "../test-atomic" }

[target.'cfg(not(target_has_atomic = "ptr"))'.dev-dependencies]
test-fallback = { path = "../test-fallback" }

[target.'cfg(target_pointer_width = "32")'.dependencies]
narrow-macro = { package = "macro-provider", path = "../macro-provider" }

[target.'cfg(test)'.dev-dependencies]
test-decoy = { path = "../test-decoy" }

[target.'cfg(cop_cross_unknown)'.dev-dependencies]
some-dep = { package = "unknown-provider", path = "../unknown-provider" }
"#,
        );
        fixture.write(
            "app/src/lib.rs",
            r#"#![no_std]

#[cfg(all(feature = "arc", target_has_atomic = "ptr"))]
pub fn selected_atomic(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8) -> u8 { a + b + c + d + e + f }

#[cfg(not(all(feature = "arc", target_has_atomic = "ptr")))]
pub fn selected_fallback(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8) -> u8 { a + b + c + d + e + f }
"#,
        );
        fixture.write("app/build.rs", "fn main() {}\n");
        fixture.write("app/tests/cross.rs", "");
        fixture.write("cargo-cop.toml", "version = 4\nallow_warnings = false\n");
        fixture
    }

    fn write(&self, relative: &str, text: &str) {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn scan(&self, targets: [&str; 2], feature: &str) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_cargo-cop"))
            .current_dir(&self.0)
            .args([
                "--offline",
                "--workspace",
                "--all-targets",
                feature,
                "--format",
                "json",
            ])
            .args([
                "--target", targets[0], "--target", targets[1], "--locale", "en-US",
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        from_slice(&output.stdout).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn host_atomic() -> bool {
    let output = Command::new(env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .args(["--print", "cfg"])
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .any(|line| line == r#"target_has_atomic="ptr""#)
}

fn check_plan(fixture: &Fixture) {
    let features = FeatureSelection::new(Vec::new(), true, true);
    let discovery = CargoProjectLoader::discover(
        CargoDiscoveryRequest::new(fixture.0.join("Cargo.toml"))
            .with_offline(true)
            .with_feature_selection(features.clone()),
    )
    .unwrap();
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(features)
            .with_workspace(true)
            .with_all_targets(true)
            .with_target_triples(Some(vec![LINUX.to_owned(), THUMB.to_owned()]))
            .with_current_directory(fixture.0.clone()),
    )
    .unwrap();
    let app = project
        .packages()
        .iter()
        .find(|p| p.name() == "app")
        .unwrap();
    let plan = project.compilation_plan();
    let edges = plan.dependency_edges();
    let flag = host_atomic();
    for unit in app.targets() {
        let from = unit.compilation_unit_id();
        let build = unit.kind().iter().any(|kind| kind == "custom-build");
        let target_flag = unit.target_triple() == LINUX;
        if build {
            check_edge(edges, from, "host-atomic", flag);
            check_edge(edges, from, "host-fallback", !flag);
            continue;
        }
        check_edge(edges, from, "target-atomic", target_flag);
        check_edge(edges, from, "target-fallback", !target_flag);
        check_edge(edges, from, "narrow-macro", !target_flag);
        if !target_flag {
            let id = find_edge(edges, from, "narrow-macro").to().unwrap();
            let provider = plan.units().iter().find(|u| u.id() == id).unwrap();
            assert_ne!(provider.target_triple(), THUMB);
            assert!(provider.uses_host_target());
            assert!(provider
                .target_kind()
                .iter()
                .any(|kind| kind == "proc-macro"));
            check_edge(edges, id.as_str(), "host-atomic", flag);
            check_edge(edges, id.as_str(), "host-fallback", !flag);
        }
        if unit.kind().iter().any(|kind| kind == "test") {
            check_edge(edges, from, "test-atomic", target_flag);
            check_edge(edges, from, "test-fallback", !target_flag);
            let decoy = find_edge(edges, from, "test-decoy");
            assert_ne!(decoy.target_condition(), CfgDecision::True);
            assert!(
                decoy.to().is_none(),
                "manifest cfg(test) inherited source context"
            );
        }
    }
}

fn find_edge<'a>(
    edges: &'a [CompilationDependencyEdge],
    from: &str,
    key: &str,
) -> &'a CompilationDependencyEdge {
    edges
        .iter()
        .find(|e| e.from().as_str() == from && e.dependency_key() == key)
        .unwrap_or_else(|| panic!("missing {key} for {from}"))
}

fn check_edge(edges: &[CompilationDependencyEdge], from: &str, key: &str, active: bool) {
    let edge = find_edge(edges, from, key);
    assert!(edge.is_dependency_kind_active());
    let decision = if active {
        CfgDecision::True
    } else {
        CfgDecision::False
    };
    assert_eq!(edge.target_condition(), decision, "{key} {from}");
    assert_eq!(edge.to().is_some(), active, "{key} {from}");
}

fn check_scan(json: &Value, feature_enabled: bool) {
    let diagnostics = json["diagnostics"].as_array().unwrap();
    for target in [LINUX, THUMB] {
        let active_line = if feature_enabled && target == LINUX {
            3
        } else {
            6
        };
        let lints: Vec<_> = diagnostics
            .iter()
            .filter(|d| d["rule_id"] == "parameter_limit" && d["target_triple"] == target)
            .collect();
        assert!(!lints.is_empty(), "{target}: {json}");
        assert!(
            lints.iter().all(|d| d["start"]["line"] == active_line),
            "{target}: {json}"
        );

        let unknown: Vec<_> = diagnostics
            .iter()
            .filter(|d| d["analysis_issue"] == "unknown_cfg" && d["target_triple"] == target)
            .collect();
        assert!(
            unknown.iter().any(|d| {
                d["cfg_condition"]
                    .as_str()
                    .is_some_and(|s| s.contains("cop_cross_unknown"))
                    && d["message"]
                        .as_str()
                        .is_some_and(|s| s.contains("some_dep"))
            }),
            "real unknown dependency was hidden: {target}: {json}"
        );
        assert!(
            unknown.iter().all(|d| {
                d["cfg_condition"]
                    .as_str()
                    .is_some_and(|s| s.contains("cop_cross_unknown") || s.contains("test"))
            }),
            "known target facts yielded Unknown: {target}: {json}"
        );
    }
}

#[test]
fn shared_target_facts_keep_source_edges_and_host_builds_consistent() {
    let fixture = Fixture::new();
    check_plan(&fixture);
    check_scan(&fixture.scan([LINUX, THUMB], "--all-features"), true);
    check_scan(&fixture.scan([THUMB, LINUX], "--all-features"), true);
    check_scan(
        &fixture.scan([LINUX, THUMB], "--no-default-features"),
        false,
    );
}

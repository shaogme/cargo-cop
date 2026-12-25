use std::{
    env, fs,
    path::PathBuf,
    process::{id, Command},
    sync::atomic::{AtomicU64, Ordering},
};

use serde_json::{from_str, json, Value};

static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    root: PathBuf,
}

struct RunOutput {
    status: i32,
    stdout: String,
    stderr: String,
}

impl Fixture {
    fn new() -> Self {
        let sequence = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
        let root =
            env::temp_dir().join(format!("cargo-cop-workspace-manifest-{}-{sequence}", id()));
        fs::create_dir_all(&root).expect("create fixture root");
        Self { root }
    }

    fn write(&self, relative_path: &str, contents: &str) {
        let path = self.root.join(relative_path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create fixture parent");
        }
        fs::write(path, contents).expect("write fixture file");
    }

    fn run(&self, arguments: &[&str]) -> RunOutput {
        let output = Command::new(env!("CARGO_BIN_EXE_cargo-cop"))
            .args(arguments)
            .current_dir(&self.root)
            .output()
            .expect("run cargo-cop");
        RunOutput {
            status: output.status.code().unwrap_or(255),
            stdout: String::from_utf8(output.stdout).expect("stdout UTF-8"),
            stderr: String::from_utf8(output.stderr).expect("stderr UTF-8"),
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn package_manifest(name: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n")
}

fn diagnostics(output: &RunOutput, rule_id: &str) -> Vec<Value> {
    let report = from_str::<Value>(&output.stdout).expect("JSON report");
    report["diagnostics"]
        .as_array()
        .expect("diagnostics array")
        .iter()
        .filter(|diagnostic| diagnostic["rule_id"] == rule_id)
        .cloned()
        .collect()
}

fn add_library(fixture: &Fixture, directory: &str, name: &str, manifest: &str) {
    fixture.write(&format!("{directory}/Cargo.toml"), manifest);
    fixture.write(&format!("{directory}/src/lib.rs"), "pub fn ready() {}\n");
    assert!(manifest.contains(&format!("name = \"{name}\"")));
}

#[test]
fn reports_every_direct_member_path_with_manifest_field_spans() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"shared\"]\nexclude = [\"outside\"]\nresolver = \"2\"\n",
    );
    add_library(&fixture, "shared", "shared", &package_manifest("shared"));
    add_library(&fixture, "outside", "outside", &package_manifest("outside"));
    let app_manifest = format!(
        "{}\n[dependencies]\nmember_alias = {{ package = \"shared\", path = \"../shared\" }}\noutside = {{ path = \"../outside\" }}\n\n[dependencies.table_shared]\npackage = \"shared\"\npath = \"../shared\"\n\n[dev-dependencies]\ndev_shared = {{ path = \"../shared\" }}\n\n[build-dependencies]\nbuild_shared = {{ path = \"../shared\" }}\n\n[target.'cfg(unix)'.dependencies]\nunix_shared = {{ path = \"../shared\" }}\n\n[target.'cfg(windows)'.dev-dependencies]\nwindows_dev = {{ path = \"../shared\" }}\n\n[target.'cfg(windows)'.build-dependencies]\nwindows_build = {{ path = \"../shared\" }}\n",
        package_manifest("app")
    );
    add_library(&fixture, "app", "app", &app_manifest);

    let output = fixture.run(&["--format", "json", "--workspace", "--all-targets"]);
    let rule_diagnostics = diagnostics(&output, "no_member_path_dependencies");

    assert_eq!(output.status, 1, "{}\n{}", output.stderr, output.stdout);
    assert_eq!(rule_diagnostics.len(), 8);
    for diagnostic in rule_diagnostics {
        assert_eq!(diagnostic["package"], "app");
        assert_eq!(diagnostic["package_manifest_path"], "app/Cargo.toml");
        assert_eq!(diagnostic["path"], "app/Cargo.toml");
        assert!(diagnostic["target"].is_null());
        assert_eq!(diagnostic["target_kind"], json!([]));
        assert!(diagnostic["target_triple"].is_null());
        let line = usize::try_from(diagnostic["start"]["line"].as_u64().expect("line"))
            .expect("line range")
            - 1;
        let column = usize::try_from(
            diagnostic["start"]["column"]
                .as_u64()
                .expect("start column"),
        )
        .expect("column range")
            - 1;
        let end_column = usize::try_from(diagnostic["end"]["column"].as_u64().expect("end column"))
            .expect("end column range")
            - 1;
        let source_line = app_manifest
            .lines()
            .nth(line)
            .expect("manifest source line");
        let highlighted = source_line
            .chars()
            .skip(column)
            .take(end_column - column)
            .collect::<String>();
        assert_eq!(highlighted, "path");
        assert!(diagnostic["message"]
            .as_str()
            .expect("diagnostic message")
            .contains("workspace = true"));
    }
    let human = fixture.run(&["--locale", "zh-CN"]);
    assert_eq!(human.status, 1, "{}", human.stderr);
    assert!(human.stdout.contains("app/Cargo.toml:"));
    assert!(human.stdout.contains("workspace = true"));
}

#[test]
fn allows_root_paths_workspace_inheritance_and_target_source_paths() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"root-package\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\nmembers = [\"member\", \"shared\"]\nresolver = \"2\"\n\n[workspace.dependencies]\nshared = { path = \"shared\" }\n\n[dependencies]\nshared = { path = \"shared\" }\n\n[lib]\npath = \"src/root_lib.rs\"\n\n[[bin]]\nname = \"root-tool\"\npath = \"src/main.rs\"\n",
    );
    fixture.write("src/root_lib.rs", "pub fn root() {}\n");
    fixture.write("src/main.rs", "fn main() {}\n");
    add_library(&fixture, "shared", "shared", &package_manifest("shared"));
    let mut member_manifest = package_manifest("member");
    member_manifest.push_str(
        "\n[dependencies]\nshared = { workspace = true }\n\n[lib]\npath = \"src/custom.rs\"\n\n[[bin]]\nname = \"member-tool\"\npath = \"src/main.rs\"\n",
    );
    fixture.write("member/Cargo.toml", &member_manifest);
    fixture.write("member/src/custom.rs", "pub fn member() {}\n");
    fixture.write("member/src/main.rs", "fn main() {}\n");

    let output = fixture.run(&["--format", "json", "--workspace", "--all-targets"]);

    assert_eq!(output.status, 0, "{}", output.stderr);
    assert!(diagnostics(&output, "no_member_path_dependencies").is_empty());
}

#[test]
fn selection_limits_manifest_checks_and_target_count_does_not_duplicate_them() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"clean\", \"shared\"]\nresolver = \"2\"\n",
    );
    add_library(&fixture, "shared", "shared", &package_manifest("shared"));
    let mut app_manifest = package_manifest("app");
    app_manifest.push_str("\n[dependencies]\nshared = { path = \"../shared\" }\n");
    add_library(&fixture, "app", "app", &app_manifest);
    fixture.write("app/src/main.rs", "fn main() {}\n");
    add_library(&fixture, "clean", "clean", &package_manifest("clean"));

    let clean = fixture.run(&["--format", "json", "--package", "clean"]);
    let selected_member = fixture.run(&["--format", "json", "--manifest-path", "app/Cargo.toml"]);
    let workspace = fixture.run(&["--format", "json", "--workspace", "--all-targets"]);

    assert_eq!(clean.status, 0, "{}", clean.stderr);
    assert!(diagnostics(&clean, "no_member_path_dependencies").is_empty());
    assert_eq!(
        selected_member.status, 1,
        "{}\n{}",
        selected_member.stderr, selected_member.stdout
    );
    assert_eq!(
        diagnostics(&selected_member, "no_member_path_dependencies").len(),
        1
    );
    assert_eq!(
        workspace.status, 1,
        "{}\n{}",
        workspace.stderr, workspace.stdout
    );
    assert_eq!(
        diagnostics(&workspace, "no_member_path_dependencies").len(),
        1
    );
}

#[test]
fn honors_rule_configuration_and_catalog_queries() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"shared\"]\nresolver = \"2\"\n",
    );
    add_library(&fixture, "shared", "shared", &package_manifest("shared"));
    let mut app_manifest = package_manifest("app");
    app_manifest.push_str("\n[dependencies]\nshared = { path = \"../shared\" }\n");
    add_library(&fixture, "app", "app", &app_manifest);
    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[rules.no_member_path_dependencies]\nseverity = \"warning\"\n",
    );

    let disabled = fixture.run(&[
        "--format",
        "json",
        "--disable-rule",
        "no_member_path_dependencies",
    ]);
    let configured = fixture.run(&["--format", "json"]);
    let overridden = fixture.run(&[
        "--format",
        "json",
        "--severity",
        "no_member_path_dependencies=error",
    ]);
    let localized = fixture.run(&["--format", "json", "--locale", "zh-CN"]);
    let listed = fixture.run(&["--list-rules", "--format", "json"]);
    let explained = fixture.run(&["--explain-rule", "no_member_path_dependencies"]);

    assert_eq!(
        disabled.status, 0,
        "{}\n{}",
        disabled.stderr, disabled.stdout
    );
    assert!(diagnostics(&disabled, "no_member_path_dependencies").is_empty());
    assert_eq!(configured.status, 0, "{}", configured.stderr);
    assert_eq!(
        diagnostics(&configured, "no_member_path_dependencies")[0]["severity"],
        "warning"
    );
    assert_eq!(overridden.status, 1, "{}", overridden.stderr);
    assert_eq!(
        diagnostics(&overridden, "no_member_path_dependencies")[0]["severity"],
        "error"
    );
    assert_eq!(localized.status, 0, "{}", localized.stderr);
    assert!(
        diagnostics(&localized, "no_member_path_dependencies")[0]["message"]
            .as_str()
            .expect("localized message")
            .contains("workspace = true")
    );
    assert_eq!(listed.status, 0, "{}", listed.stderr);
    let listed_report = from_str::<Value>(&listed.stdout).expect("rule catalog JSON");
    assert_eq!(listed_report["rules"].as_array().map(Vec::len), Some(26));
    assert!(listed.stdout.contains("no_member_path_dependencies"));
    assert_eq!(explained.status, 0, "{}", explained.stderr);
    assert!(explained.stdout.contains("no_member_path_dependencies"));
}

#[test]
fn standalone_packages_do_not_receive_workspace_member_diagnostics() {
    let fixture = Fixture::new();
    let mut manifest = package_manifest("standalone");
    manifest.push_str("\n[dependencies]\nlocal = { path = \"local\" }\n");
    add_library(&fixture, ".", "standalone", &manifest);
    add_library(&fixture, "local", "local", &package_manifest("local"));

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 0, "{}", output.stderr);
    assert!(diagnostics(&output, "no_member_path_dependencies").is_empty());
}

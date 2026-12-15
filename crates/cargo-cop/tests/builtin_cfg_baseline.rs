use std::{
    env, fs,
    path::PathBuf,
    process::{id, Command},
};

use serde_json::{from_slice, Value};

const CONDITION: &str = r#"all(feature = "arc", target_has_atomic = "ptr")"#;
const LINUX: &str = "x86_64-unknown-linux-gnu";
const THUMB: &str = "thumbv6m-none-eabi";

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn scan(fixture: &Fixture, features: &str) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-cop"))
        .current_dir(&fixture.0)
        .args(["--workspace", "--all-targets", features, "--offline"])
        .args(["--target", LINUX, "--target", THUMB, "--format", "json"])
        .output()
        .expect("run cargo-cop");

    assert!(output.status.success(), "{output:?}");
    from_slice(&output.stdout).expect("JSON report")
}

#[test]
fn source_loses_both_presence_and_absence_of_pointer_atomics() {
    for (target, expected) in [(LINUX, true), (THUMB, false)] {
        let output = Command::new(env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
            .args(["--print", "cfg", "--target", target])
            .output()
            .expect("run rustc");

        assert!(output.status.success(), "{output:?}");
        let cfg = String::from_utf8(output.stdout).expect("rustc cfg");
        assert_eq!(
            cfg.lines().any(|line| line == r#"target_has_atomic="ptr""#),
            expected
        );
    }

    let root = env::temp_dir().join(format!("cargo-cop-atomic-cfg-{}", id()));
    fs::create_dir(&root).expect("new fixture");
    let fixture = Fixture(root);
    fs::create_dir(fixture.0.join("tests")).expect("tests");
    fs::write(
        fixture.0.join("Cargo.toml"),
        "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\narc = []\n\n[workspace]\n",
    )
    .expect("manifest");
    fs::write(
        fixture.0.join("cargo-cop.toml"),
        "version = 4\nallow_warnings = false\n",
    )
    .expect("configuration");
    fs::write(
        fixture.0.join("tests/auto_traits.rs"),
        format!("#[cfg({CONDITION})]\n#[test]\nfn arc_traits() {{}}\n"),
    )
    .expect("source");

    let disabled = scan(&fixture, "--no-default-features");
    assert_eq!(disabled["diagnostics"].as_array().unwrap().len(), 0);
    let enabled = scan(&fixture, "--all-features");
    let diagnostics = enabled["diagnostics"].as_array().expect("diagnostics");

    // Characterize the bug before the fix: both targets produce Unknown.
    assert_eq!(enabled["status"], "partial");
    assert_eq!(diagnostics.len(), 2, "{enabled}");
    for target in [LINUX, THUMB] {
        let issue = diagnostics
            .iter()
            .find(|item| item["target_triple"] == target)
            .expect(target);
        assert_eq!(issue["analysis_issue"], "unknown_cfg");
        assert_eq!(issue["severity"], "warning");
        assert_eq!(issue["target"], "auto_traits");
        assert_eq!(issue["path"], "tests/auto_traits.rs");
        assert_eq!(issue["start"]["line"], 1);
        assert_eq!(issue["start"]["column"], 3);
        assert_eq!(issue["cfg_condition"], CONDITION);
    }
}

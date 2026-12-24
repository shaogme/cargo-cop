use std::{
    collections::BTreeSet,
    env, fs,
    path::PathBuf,
    process::{id, Command},
};

use serde_json::{from_slice, Value};

const LINUX: &str = "x86_64-unknown-linux-gnu";
const THUMB: &str = "thumbv6m-none-eabi";
const SOURCE: &str = "tests/auto_traits.rs";

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str, source: &str) -> Self {
        let root = env::temp_dir().join(format!("cargo-cop-{name}-{}", id()));
        fs::create_dir(&root).expect("new fixture");
        let fixture = Self(root);
        fs::create_dir_all(fixture.0.join("tests/payload")).unwrap();
        fixture.write(
            "Cargo.toml",
            "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\narc = []\n\n[workspace]\n",
        );
        fixture.write(
            "cargo-cop.toml",
            "version = 4\nallow_warnings = false\n[rules.child_module_line_count]\nenabled = false\n",
        );
        fixture.write(SOURCE, source);
        fixture
    }

    fn write(&self, path: &str, contents: &str) {
        fs::write(self.0.join(path), contents).expect("write fixture");
    }

    fn scan(&self, args: &[&str], flags: &str, status: i32) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_cargo-cop"))
            .current_dir(&self.0)
            .args([
                "--workspace",
                "--all-targets",
                "--offline",
                "--format",
                "json",
            ])
            .args(args)
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("RUST_TARGET_PATH")
            .env("RUSTFLAGS", flags)
            .output()
            .expect("run cargo-cop");

        assert_eq!(output.status.code(), Some(status), "{output:?}");
        from_slice(&output.stdout).expect("JSON report")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn compiler(args: &[&str]) -> String {
    let output = Command::new(env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .args(args)
        .env_remove("RUST_TARGET_PATH")
        .output()
        .expect("run rustc");

    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).expect("rustc output")
}

fn parameters<'a>(report: &'a Value, target: &str) -> BTreeSet<(&'a str, u64)> {
    report["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter(|item| item["target_triple"] == target && item["rule_id"] == "parameter_limit")
        .map(|item| {
            (
                item["path"].as_str().unwrap(),
                item["start"]["line"].as_u64().unwrap(),
            )
        })
        .collect()
}

fn unknown<'a>(report: &'a Value, target: &str) -> BTreeSet<&'a str> {
    report["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter(|item| item["target_triple"] == target && item["analysis_issue"] == "unknown_cfg")
        .filter_map(|item| item["cfg_condition"].as_str())
        .collect()
}

#[test]
fn source_selects_the_correct_arm_on_cas_and_non_cas_targets() {
    for (target, expected) in [(LINUX, true), (THUMB, false)] {
        let cfg = compiler(&["--print", "cfg", "--target", target]);
        assert_eq!(
            cfg.lines().any(|line| line == r#"target_has_atomic="ptr""#),
            expected
        );
    }

    let version = compiler(&["-vV"]);
    let release = version
        .lines()
        .find_map(|line| line.strip_prefix("release: "))
        .unwrap();
    let stable_minor = release
        .strip_prefix("1.")
        .and_then(|value| value.split_once('.'))
        .filter(|(_, patch)| patch.parse::<u32>().is_ok())
        .and_then(|(minor, _)| minor.parse::<u32>().ok());
    if !matches!(stable_minor, Some(91..=101)) {
        let fixture = Fixture::new(
            "unverified-atomic-cfg",
            r#"#[cfg(target_has_atomic="ptr")]
fn present(a:u8,b:u8,c:u8,d:u8,e:u8,f:u8) {}

#[cfg(not(target_has_atomic="ptr"))]
fn absent(a:u8,b:u8,c:u8,d:u8,e:u8,f:u8) {}
"#,
        );
        let report = fixture.scan(&["--target", LINUX, "--target", THUMB], "", 1);
        for target in [LINUX, THUMB] {
            assert_eq!(unknown(&report, target).len(), 2, "{report}");
            assert_eq!(
                parameters(&report, target),
                BTreeSet::from([(SOURCE, 1), (SOURCE, 4)])
            );
        }
        return;
    }
    let fixture = Fixture::new(
        "atomic-cfg",
        r#"#[cfg_attr(target_has_atomic = "ptr", path = "payload/with.rs")]
#[cfg_attr(not(target_has_atomic = "ptr"), path = "payload/without.rs")]
mod chosen;

use core::cfg_select as choose;

#[cfg(all(feature = "arc", target_has_atomic = "ptr"))]
fn arc_traits(a:u8,b:u8,c:u8,d:u8,e:u8,f:u8) {}

#[cfg(not(all(feature = "arc", target_has_atomic = "ptr")))]
fn no_arc(a:u8,b:u8,c:u8,d:u8,e:u8,f:u8) {}

fn check() {
    if cfg!(target_has_atomic="ptr") {
        let _ = |a,b,c,d,e,f| 1;
    } else {
        let _ = |a,b,c,d,e,f| 0;
    }
}

choose! {
    target_has_atomic = "ptr" => { fn with_cas(a:u8,b:u8,c:u8,d:u8,e:u8,f:u8) {} },
    true => { fn no_cas(a:u8,b:u8,c:u8,d:u8,e:u8,f:u8) {} },
    _ => { fn unreachable(a:u8,b:u8,c:u8,d:u8,e:u8,f:u8) {} }
}

macro_rules! cfg_select { ($($tokens:tt)*) => { 7 }; }

fn local() { let _ = cfg_select! { unknown_guard => { 1 }, _ => { 0 } }; }
"#,
    );
    for name in ["with", "without"] {
        fixture.write(
            &format!("tests/payload/{name}.rs"),
            "fn marker(a:u8,b:u8,c:u8,d:u8,e:u8,f:u8) {}\n",
        );
    }
    for (first, second) in [(LINUX, THUMB), (THUMB, LINUX)] {
        for (features, linux_line) in [("--no-default-features", 10), ("--all-features", 7)] {
            let report = fixture.scan(&[features, "--target", first, "--target", second], "", 1);
            assert_eq!(report["status"], "complete", "{report}");
            assert_eq!(report["summary"]["diagnostics"], 10, "{report}");
            // Both cfg! arms, exactly one cfg_select! arm, exactly one feature
            // branch, and the module chosen by cfg_attr for each target.
            assert_eq!(
                parameters(&report, LINUX),
                BTreeSet::from([
                    (SOURCE, linux_line),
                    (SOURCE, 15),
                    (SOURCE, 17),
                    (SOURCE, 22),
                    ("tests/payload/with.rs", 1),
                ]),
                "{report}"
            );
            assert_eq!(
                parameters(&report, THUMB),
                BTreeSet::from([
                    (SOURCE, 10),
                    (SOURCE, 15),
                    (SOURCE, 17),
                    (SOURCE, 23),
                    ("tests/payload/without.rs", 1),
                ]),
                "{report}"
            );
        }
    }
}

#[test]
fn keeps_unproven_forms_and_unit_flags_unknown_and_respects_short_circuiting() {
    let fixture = Fixture::new(
        "cfg-evidence",
        r#"#[cfg(all(target_arch = "x86_64", custom_mode))]
fn one() {}

#[cfg(any(target_arch = "x86_64", other_mode))]
fn two() {}

fn check() {
    let _ = cfg!(target_has_atomic);
    let _ = cfg!(target_thread_local);
    let _ = cfg!(target_has_atomic_load_store = "ptr");
    let _ = cfg!(debug_assertions);
    let _ = cfg!(panic = "abort");
    let _ = cfg!(target_feature = "sse4.2");
}
"#,
    );
    for flags in [
        "",
        "-Ctarget-feature=+sse4.2 -Cdebug-assertions=no -Cpanic=abort",
    ] {
        let report = fixture.scan(&["--target", LINUX, "--target", THUMB], flags, 0);
        assert_eq!(report["status"], "partial", "{report}");
        assert_eq!(report["summary"]["warnings"], 14, "{report}");
        for (target, guard) in [
            (LINUX, r#"all(custom_mode, target_arch = "x86_64")"#),
            (THUMB, r#"any(other_mode, target_arch = "x86_64")"#),
        ] {
            assert_eq!(
                unknown(&report, target),
                BTreeSet::from([guard]),
                "{report}"
            );
            // A cfg! predicate is not an availability gate. Its diagnostic
            // points at the predicate itself rather than adding a parent guard.
            let spans = report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|item| {
                    item["target_triple"] == target
                        && item["path"] == SOURCE
                        && item["analysis_issue"] == "unknown_cfg"
                        && item["cfg_condition"].is_null()
                        && item["start"]["column"] == 18
                })
                .map(|item| item["start"]["line"].as_u64().unwrap())
                .collect::<BTreeSet<_>>();
            assert_eq!(spans, (8..=13).collect(), "{report}");
        }
    }
}

#[test]
fn custom_flags_remain_scoped_and_cannot_override_target_facts() {
    let fixture = Fixture::new(
        "cfg-scope",
        r#"#[cfg(all(test, not(proc_macro), miri, backend = "fast", scoped))]
fn enabled(a:u8,b:u8,c:u8,d:u8,e:u8,f:u8) {}
"#,
    );
    fixture.write(
        "cargo-cop.toml",
        &format!(
            "version = 4\n[[cfg]]\nname = \"scoped\"\npackage = \"probe\"\ntarget = \"{LINUX}\"\n"
        ),
    );
    let report = fixture.scan(
        &[
            "--target",
            LINUX,
            "--target",
            THUMB,
            "--cfg",
            "miri",
            "--cfg",
            "backend=\"fast\"",
        ],
        "",
        1,
    );
    assert_eq!(unknown(&report, LINUX).len(), 0, "{report}");
    assert_eq!(parameters(&report, LINUX), BTreeSet::from([(SOURCE, 1)]));
    assert_eq!(unknown(&report, THUMB).len(), 1, "{report}");
    for forbidden in [
        "target_has_atomic=\"ptr\"",
        "target_thread_local",
        "target_arch=\"arm\"",
        "test",
        "true",
    ] {
        fixture.scan(&["--target", THUMB, "--cfg", forbidden], "", 2);
    }
    fixture.scan(&["--target", "not-a-real-rust-target"], "", 2);
    fixture.write(
        "cargo-cop.toml",
        "version = 4\n[[cfg]]\nname = \"target_has_atomic\"\nvalue = \"ptr\"\n",
    );
    fixture.scan(&["--target", THUMB], "", 2);
}

#[test]
fn host_proc_macro_and_target_test_do_not_share_unit_facts() {
    let fixture = Fixture::new(
        "cfg-host",
        r#"#[cfg(all(test, not(proc_macro), target_arch = "arm"))]
fn target(a:u8,b:u8,c:u8,d:u8,e:u8,f:u8) {}
"#,
    );
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[lib]\nproc-macro = true\npath = \"macro.rs\"\n[workspace]\n",
    );
    fixture.write(
        "macro.rs",
        r#"#[cfg(all(proc_macro, not(test), not(target_os = "none")))]
fn host(a:u8,b:u8,c:u8,d:u8,e:u8,f:u8) {}

#[cfg(all(proc_macro, test, not(target_os = "none")))]
fn host_test(a:u8,b:u8,c:u8,d:u8,e:u8,f:u8) {}
"#,
    );
    let version = compiler(&["-vV"]);
    let host = version
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .unwrap();
    let report = fixture.scan(&["--target", THUMB], "", 1);
    assert_eq!(report["status"], "complete", "{report}");
    assert_eq!(parameters(&report, THUMB), BTreeSet::from([(SOURCE, 1)]));
    assert_eq!(
        parameters(&report, host),
        BTreeSet::from([("macro.rs", 1), ("macro.rs", 4)]),
        "{report}"
    );
}

#[cfg(unix)]
#[test]
fn rejects_failed_or_damaged_cfg_probes_instead_of_falling_back_to_host() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new("cfg-probe-failure", "#[cfg(unix)]\nfn unix_only() {}\n");
    let wrapper = fixture.0.join("probe-rustc");
    fixture.write(
        "probe-rustc",
        r#"#!/bin/sh
if [ "$1" = "--print" ] && [ "$2" = "cfg" ] && [ "$3" = "--target" ]; then
    case "$PROBE_MODE" in
        error) exit 42 ;;
        empty) exit 0 ;;
        truncated) printf 'target_os="linux"\n'; exit 0 ;;
        corrupt) printf '\377\n'; exit 0 ;;
    esac
fi
exec "$REAL_RUSTC" "$@"
"#,
    );
    fs::set_permissions(&wrapper, PermissionsExt::from_mode(0o700)).unwrap();
    for mode in ["error", "empty", "truncated", "corrupt"] {
        let output = Command::new(env!("CARGO_BIN_EXE_cargo-cop"))
            .current_dir(&fixture.0)
            .args([
                "--workspace",
                "--all-targets",
                "--offline",
                "--format",
                "json",
                "--target",
                THUMB,
            ])
            .env(
                "REAL_RUSTC",
                env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()),
            )
            .env("RUSTC", &wrapper)
            .env("PROBE_MODE", mode)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{mode}: {output:?}");
        let report: Value = from_slice(&output.stdout).unwrap();
        assert_eq!(report["summary"]["errors"], 1, "{report}");
        assert!(
            report["diagnostics"][0]["message"]
                .as_str()
                .unwrap()
                .contains(THUMB),
            "{report}"
        );
    }
}

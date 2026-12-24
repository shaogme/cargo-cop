use std::{collections::BTreeSet, env, str};

use cop_cfg::{
    CfgCoverage, CfgCoverageSet, CfgExpression, CfgUnavailable, CfgValue, TargetCfgFacts,
};

use super::target_config::RustcInfo;

const TARGET_SINGLETONS: [&str; 7] = [
    "target_abi",
    "target_arch",
    "target_endian",
    "target_env",
    "target_os",
    "target_pointer_width",
    "target_vendor",
];

const ATOMICS: &str = "target_has_atomic";
const ALIGNMENT: &str = "target_has_atomic_primitive_alignment";

pub(super) struct CfgProbe;

impl CfgProbe {
    pub(super) fn interpret(
        rustc: &RustcInfo,
        target: &str,
        output: &[u8],
    ) -> Result<TargetCfgFacts, &'static str> {
        let output = str::from_utf8(output).map_err(|_| "non-UTF-8 rustc cfg output")?;
        if output.contains('\u{fffd}') || !output.ends_with('\n') {
            return Err("damaged or truncated rustc cfg output");
        }
        let observations = output
            .lines()
            .map(CfgExpression::parse_rustc_atom)
            .collect::<Result<BTreeSet<_>, _>>()
            .map_err(|_| "invalid rustc cfg atom")?;
        Self::validate(&observations)?;
        let evidence = format!(
            "rustc={:?}-{}:{:?}|target={target}|flags=baseline",
            rustc.version, rustc.channel, rustc.commit_hash
        );
        let standard_target = !target.ends_with(".json")
            && !target.contains(['/', '\\'])
            && env::var_os("RUST_TARGET_PATH").is_none();
        Ok(TargetCfgFacts::new(
            evidence,
            observations,
            Self::coverage(rustc, standard_target),
        ))
    }

    fn validate(observations: &BTreeSet<CfgValue>) -> Result<(), &'static str> {
        for name in TARGET_SINGLETONS {
            let mut entries = observations.iter().filter(|entry| entry.name() == name);
            let Some(value) = entries.next().and_then(CfgValue::value) else {
                return Err("missing required target cfg key");
            };
            if entries.next().is_some() {
                return Err("conflicting target cfg values");
            }
            if value.is_empty() && !matches!(name, "target_abi" | "target_env") {
                return Err("empty target cfg value");
            }
            if name == "target_endian" && !matches!(value, "little" | "big") {
                return Err("invalid target byte order");
            }
            if name == "target_pointer_width"
                && !value.parse::<u32>().is_ok_and(u32::is_power_of_two)
            {
                return Err("invalid target pointer width");
            }
        }
        for entry in observations {
            match (entry.name(), entry.value()) {
                ("unix" | "windows", Some(_)) | ("target_family", None | Some("")) => {
                    return Err("invalid target family cfg")
                }
                (ATOMICS | ALIGNMENT, Some(width)) if !CfgValue::is_atomic_width(width) => {
                    return Err("invalid atomic width")
                }
                _ => {}
            }
        }
        for family in ["unix", "windows"] {
            let flag = CfgValue::new(family, None);
            let key = CfgValue::new("target_family", Some(family.to_owned()));
            if observations.contains(&flag) != observations.contains(&key) {
                return Err("target family disagrees with flag");
            }
        }
        Ok(())
    }

    fn coverage(rustc: &RustcInfo, standard_target: bool) -> CfgCoverageSet {
        let mut coverage = CfgCoverageSet::default();
        for name in TARGET_SINGLETONS.into_iter().chain(["target_family"]) {
            coverage.keys.insert(name.to_owned(), CfgCoverage::Complete);
        }
        for name in ["unix", "windows"] {
            coverage
                .flags
                .insert(name.to_owned(), CfgCoverage::Complete);
        }
        // Only intrinsic target facts are shared between roles. In particular,
        // --print cfg without the unit's options is not evidence about profile
        // flags, a CPU choice, or the eventual Cargo feature set.
        let unit = CfgCoverage::Unknown(CfgUnavailable::RequiresUnit);
        coverage.flags.insert("debug_assertions".into(), unit);
        coverage.keys.insert("panic".into(), unit);
        coverage.keys.insert("target_feature".into(), unit);

        // Later rustc versions can select atomic widths by CPU. The baseline
        // probe is exhaustive only for audited stable target specifications.
        for (name, since) in [(ATOMICS, [1, 91, 0]), (ALIGNMENT, [1, 100, 0])] {
            let status = if !standard_target {
                CfgCoverage::Unknown(CfgUnavailable::UnverifiedTarget)
            } else if rustc.channel == "stable" && (since..[1, 102, 0]).contains(&rustc.version) {
                CfgCoverage::Complete
            } else {
                CfgCoverage::Unknown(CfgUnavailable::UnverifiedCompiler)
            };
            coverage.keys.insert(name.to_owned(), status);
        }
        coverage
    }
}

#[cfg(test)]
mod tests {
    use cop_cfg::{CfgCoverage, CfgDecision, CfgExpression, CfgValue};

    use super::CfgProbe;
    use crate::selection::target_config::RustcInfo;

    const BASE: &str = "target_arch=\"arm\"\ntarget_abi=\"eabi\"\ntarget_endian=\"little\"\ntarget_env=\"\"\ntarget_os=\"none\"\ntarget_pointer_width=\"32\"\ntarget_vendor=\"unknown\"\n";

    fn rustc() -> RustcInfo {
        RustcInfo {
            version: [1, 100, 1],
            channel: "stable".into(),
            host: "x86_64-unknown-linux-gnu".into(),
            commit_hash: None,
        }
    }

    #[test]
    fn validates_structure_before_projecting_a_closed_target() {
        let rustc = rustc();
        let parse = |bytes: &[u8]| CfgProbe::interpret(&rustc, "thumbv6m-none-eabi", bytes);
        assert!(parse(b"").is_err());
        assert!(parse(&[BASE.as_bytes(), &[0xff, b'\n']].concat()).is_err());
        assert!(parse(BASE.trim_end().as_bytes()).is_err());
        let (_, missing_arch) = BASE.split_once('\n').unwrap();
        assert!(parse(missing_arch.as_bytes()).is_err());
        for damaged in [
            "\n",
            "target_arch=\"wasm\"\n",
            "target_arch\n",
            "target_family=\"unix\"\n",
            "windows\n",
            "unix=\"\"\n",
            "cfg(unix)\n",
            "target_has_atomic=\"x\"\n",
            "feature=\"\\q\"\n",
            "feature=\"\u{fffd}\"\n",
            "unknown=",
            "x=abc\n",
            "x=\"abc\n",
            "x=\"ok\" // trailing\n",
            "x= \n",
            "x=\n",
            " trailing\n",
        ] {
            assert!(
                parse(format!("{BASE}{damaged}").as_bytes()).is_err(),
                "{damaged:?}"
            );
        }
        assert_eq!(
            CfgExpression::parse_rustc_atom(r#"key="\\\"ab\x63""#).unwrap(),
            CfgValue::new("key", Some("\\\"abc".into()))
        );
    }

    #[test]
    fn probe_keeps_multivalued_empty_and_untrusted_observations_separate() {
        let rustc = rustc();
        let first = "target_family=\"wasm\"\ntarget_family=\"unix\"\nunix\n";
        let second = "target_env=\"\"\ntarget_feature=\"sse2\"\ntarget_thread_local\n";
        let one = CfgProbe::interpret(&rustc, "test", format!("{first}{BASE}{second}").as_bytes())
            .unwrap();
        let two = CfgProbe::interpret(
            &rustc,
            "test",
            format!("{BASE}{second}{first}{first}").as_bytes(),
        )
        .unwrap();
        assert_eq!(one.identity(), two.identity());
        assert_eq!(one.evaluate("target_env", Some("")), CfgDecision::True);
        assert_eq!(one.evaluate("target_env", None), CfgDecision::Unknown);
        assert_eq!(
            one.evaluate("target_family", Some("wasm")),
            CfgDecision::True
        );
        assert_eq!(
            one.evaluate("target_family", Some("unix")),
            CfgDecision::True
        );
        assert_eq!(one.evaluate("windows", None), CfgDecision::False);
        assert_eq!(
            one.evaluate("target_feature", Some("sse2")),
            CfgDecision::Unknown
        );
        assert_eq!(
            one.evaluate("target_thread_local", None),
            CfgDecision::Unknown
        );
    }

    #[test]
    fn does_not_infer_atomic_forms_across_versions_targets_or_cpus() {
        let mut rustc = rustc();
        let positive = format!(
            "{BASE}target_has_atomic=\"ptr\"\ntarget_has_atomic_primitive_alignment=\"ptr\"\n"
        );
        let custom = CfgProbe::interpret(&rustc, "custom.json", positive.as_bytes()).unwrap();
        assert_eq!(
            custom.evaluate("target_has_atomic", Some("ptr")),
            CfgDecision::Unknown
        );
        let coverage = CfgProbe::coverage(&rustc, true);
        assert_eq!(
            coverage.keys["target_has_atomic"].decide(false),
            CfgDecision::False
        );
        assert_eq!(
            coverage.keys["target_has_atomic_primitive_alignment"].decide(true),
            CfgDecision::True
        );
        rustc.version = [1, 91, 0];
        assert_eq!(
            CfgProbe::coverage(&rustc, true).keys["target_has_atomic_primitive_alignment"]
                .decide(false),
            CfgDecision::Unknown
        );
        rustc.channel = "stable".into();
        rustc.version = [1, 101, 0];
        let stable_101 = CfgProbe::coverage(&rustc, true);
        for key in ["target_has_atomic", "target_has_atomic_primitive_alignment"] {
            assert_eq!(stable_101.keys[key], CfgCoverage::Complete, "{key}");
        }
        for channel in ["stable", "nightly"] {
            rustc.channel = channel.into();
            rustc.version = [1, 102, 0];
            for raw in [BASE, &positive] {
                let facts =
                    CfgProbe::interpret(&rustc, "bpfel-unknown-none", raw.as_bytes()).unwrap();
                for key in [
                    "target_has_atomic",
                    "target_has_atomic_primitive_alignment",
                    "target_has_atomic_load_store",
                ] {
                    assert_eq!(facts.evaluate(key, None), CfgDecision::Unknown);
                    assert_eq!(facts.evaluate(key, Some("ptr")), CfgDecision::Unknown);
                }
                assert_eq!(facts.evaluate("target_os", Some("none")), CfgDecision::True);
            }
        }
    }
}

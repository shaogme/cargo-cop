use cop_i18n::t;
use std::{
    collections::BTreeSet,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use cop_cfg::{CfgContext, CfgDecision, CfgEvaluator, CfgExpression, CfgValue, ScopedCfgValue};
use cop_model::ToolErrorKind;
use toml::{from_str, Value};

use crate::metadata::{CargoError, CargoFailure};

const UNMODELED_CFG_NAMES: [&str; 7] = [
    "debug_assertions",
    "panic",
    "target_feature",
    "target_has_atomic",
    "target_has_atomic_equal_alignment",
    "target_has_atomic_load_store",
    "target_has_atomic_primitive_alignment",
];

pub(super) struct RustcInfo {
    pub(super) host: String,
    pub(super) version: [u32; 3],
    pub(super) channel: String,
}

pub(super) struct TargetConfiguration;

impl TargetConfiguration {
    pub(super) fn cfg_values_for_package(
        rustc_values: &[CfgValue],
        overrides: &[ScopedCfgValue],
        package_name: &str,
        target_name: &str,
        target_triple: &str,
    ) -> Vec<CfgValue> {
        rustc_values
            .iter()
            .cloned()
            .chain(
                overrides
                    .iter()
                    .filter(|override_| {
                        override_.applies_to(package_name, target_name, target_triple)
                    })
                    .map(|override_| override_.value().clone()),
            )
            .collect()
    }

    pub(super) fn target_condition_decision(
        condition: &str,
        target_triple: &str,
        values: &[CfgValue],
    ) -> Result<CfgDecision, CargoFailure> {
        let condition = condition.trim();
        if !condition.starts_with("cfg(") {
            return Ok(if condition == target_triple {
                CfgDecision::True
            } else {
                CfgDecision::False
            });
        }
        let expression = CfgExpression::parse(condition).map_err(|_| {
            match t!(
                name: "cargo.target_cfg_invalid",
                args: { condition: condition }
            ) {
                Ok(message) => CargoError::from_localized(ToolErrorKind::CargoMetadata, message),
                Err(error) => CargoFailure::Render(error),
            }
        })?;
        let context = CfgContext::new(values, None);
        Ok(CfgEvaluator::new(&context).evaluate(&expression))
    }

    pub(super) fn resolve_target_triples(
        configured_targets: Option<&[String]>,
        current_directory: &Path,
        host: &str,
    ) -> Result<Vec<String>, CargoFailure> {
        let (targets, error_kind) = if let Some(configured_targets) = configured_targets {
            if configured_targets.is_empty() {
                return Err(CargoError::from_localized(
                    ToolErrorKind::Arguments,
                    t!(name: "cargo.target_triple_empty", args: { target: "<empty list>" })?,
                ));
            }
            (configured_targets.to_vec(), ToolErrorKind::Arguments)
        } else if let Ok(target) = env::var("CARGO_BUILD_TARGET") {
            (vec![target], ToolErrorKind::Configuration)
        } else if let Some(target) = Self::cargo_config_target(current_directory)? {
            (vec![target], ToolErrorKind::Configuration)
        } else {
            (vec![host.to_owned()], ToolErrorKind::CargoMetadata)
        };

        let mut resolved = Vec::with_capacity(targets.len());
        let mut seen = BTreeSet::new();
        for target in targets {
            let target = target.trim();
            if target.is_empty() {
                return Err(CargoError::from_localized(
                    error_kind,
                    t!(name: "cargo.target_triple_empty", args: { target: target })?,
                ));
            }
            let target = if target == "host" {
                host.to_owned()
            } else {
                target.to_owned()
            };
            if seen.insert(target.clone()) {
                resolved.push(target);
            }
        }
        Ok(resolved)
    }

    pub(super) fn rustc_info() -> Result<RustcInfo, CargoFailure> {
        let output =
            Self::rustc_command()
                .arg("-vV")
                .output()
                .map_err(|error| match t!("cargo.error") {
                    Ok(message) => {
                        CargoError::from_localized(ToolErrorKind::CargoMetadata, message)
                            .with_detail(error.to_string())
                    }
                    Err(render_error) => CargoFailure::Render(render_error),
                })?;
        if !output.status.success() {
            return Err(CargoError::from_localized(
                ToolErrorKind::CargoMetadata,
                t!("cargo.error")?,
            )
            .with_detail(String::from_utf8_lossy(&output.stderr).trim().to_owned()));
        }
        let version = String::from_utf8_lossy(&output.stdout);
        Self::parse_rustc_info(&version).ok_or_else(|| match t!("cargo.error") {
            Ok(message) => CargoError::from_localized(ToolErrorKind::CargoMetadata, message)
                .with_detail("rustc -vV did not return a valid host and release".to_owned()),
            Err(error) => CargoFailure::Render(error),
        })
    }

    pub(super) fn parse_rustc_info(output: &str) -> Option<RustcInfo> {
        let host = output
            .lines()
            .find_map(|line| line.strip_prefix("host: "))?;
        let release = output
            .lines()
            .find_map(|line| line.strip_prefix("release: "))?;
        let (version, channel) = release.split_once('-').unwrap_or((release, "stable"));
        let mut components = version.split('.');
        let version = [
            components.next()?.parse().ok()?,
            components.next()?.parse().ok()?,
            components.next()?.parse().ok()?,
        ];
        if components.next().is_some() || host.is_empty() || channel.is_empty() {
            return None;
        }
        Some(RustcInfo {
            host: host.to_owned(),
            version,
            channel: channel.to_owned(),
        })
    }

    pub(super) fn query_cfg(
        target: &str,
        error_kind: ToolErrorKind,
    ) -> Result<Vec<CfgValue>, CargoFailure> {
        let output = Self::rustc_command()
            .arg("--print")
            .arg("cfg")
            .arg("--target")
            .arg(target)
            .output()
            .map_err(
                |error| match t!(name: "cargo.target_cfg_query_error", args: { target: target }) {
                    Ok(message) => CargoError::from_localized(error_kind, message)
                        .with_detail(error.to_string()),
                    Err(render_error) => CargoFailure::Render(render_error),
                },
            )?;
        if !output.status.success() {
            return Err(CargoError::from_localized(
                error_kind,
                t!(name: "cargo.target_cfg_query_error", args: { target: target })?,
            )
            .with_detail(String::from_utf8_lossy(&output.stderr).trim().to_owned()));
        }
        let mut cfg_values = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(Self::parse_cfg_value)
            .collect::<Vec<_>>();
        cfg_values.retain(|value| !UNMODELED_CFG_NAMES.contains(&value.name()));
        cfg_values.extend(
            UNMODELED_CFG_NAMES
                .iter()
                .map(|name| CfgValue::unknown(*name)),
        );
        cfg_values.sort();
        Ok(cfg_values)
    }

    fn cargo_config_target(current_directory: &Path) -> Result<Option<String>, CargoFailure> {
        let cargo_home = env::var_os("CARGO_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".cargo")));
        let mut target = match cargo_home {
            Some(cargo_home) => Self::read_target_setting(&cargo_home, false)?,
            None => None,
        };
        let mut directories = current_directory
            .ancestors()
            .map(Path::to_path_buf)
            .collect::<Vec<_>>();
        directories.reverse();
        for directory in directories {
            if let Some(configured) = Self::read_target_setting(&directory, true)? {
                target = Some(configured);
            }
        }
        Ok(target)
    }

    fn read_target_setting(
        directory: &Path,
        nested_cargo_directory: bool,
    ) -> Result<Option<String>, CargoFailure> {
        let config_directory = if nested_cargo_directory {
            directory.join(".cargo")
        } else {
            directory.to_path_buf()
        };
        let toml_path = config_directory.join("config.toml");
        let legacy_path = config_directory.join("config");
        let path = if toml_path.is_file() {
            toml_path
        } else if legacy_path.is_file() {
            legacy_path
        } else {
            return Ok(None);
        };
        let path_display = path.display().to_string();
        let contents = fs::read_to_string(&path).map_err(|error| {
            match t!(name: "cargo.operation_error", args: { path: path_display.as_str() }) {
                Ok(message) => CargoError::from_localized(ToolErrorKind::Io, message)
                    .with_detail(error.to_string()),
                Err(render_error) => CargoFailure::Render(render_error),
            }
        })?;
        let value = from_str::<Value>(&contents).map_err(|error| {
            match t!(name: "cargo.operation_error", args: { path: path_display.as_str() }) {
                Ok(message) => CargoError::from_localized(ToolErrorKind::CargoMetadata, message)
                    .with_detail(error.to_string()),
                Err(render_error) => CargoFailure::Render(render_error),
            }
        })?;
        let configured = value
            .get("build")
            .and_then(Value::as_table)
            .and_then(|build| build.get("target"));
        configured
            .map(|configured| {
                configured.as_str().map(str::to_owned).ok_or_else(|| {
                    match t!(name: "cargo.config_target_type", args: { path: path_display.as_str() }) {
                        Ok(message) => {
                            CargoError::from_localized(ToolErrorKind::Configuration, message)
                        }
                        Err(error) => CargoFailure::Render(error),
                    }
                })
            })
            .transpose()
    }

    fn parse_cfg_value(line: &str) -> Option<CfgValue> {
        if let Some((name, value)) = line.split_once('=') {
            let value = value
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                .unwrap_or(value);
            Some(CfgValue::new(name, Some(value.to_owned())))
        } else if !line.is_empty() {
            Some(CfgValue::new(line, None))
        } else {
            None
        }
    }

    fn rustc_command() -> Command {
        match env::var_os("RUSTC") {
            Some(rustc) => Command::new(rustc),
            None => Command::new("rustc"),
        }
    }
}

#[cfg(test)]
mod tests {
    use cop_cfg::{CfgContext, CfgDecision, CfgEvaluator, CfgExpression};
    use cop_model::ToolErrorKind;

    use super::TargetConfiguration;

    #[test]
    fn parses_host_release_and_channel_from_one_rustc_query() {
        let info = TargetConfiguration::parse_rustc_info(
            "rustc 1.100.1\nhost: x86_64-unknown-linux-gnu\nrelease: 1.100.1\n",
        )
        .unwrap();
        assert_eq!(info.host, "x86_64-unknown-linux-gnu");
        assert_eq!(info.version, [1, 100, 1]);
        assert_eq!(info.channel, "stable");
        let nightly = TargetConfiguration::parse_rustc_info(
            "host: aarch64-unknown-linux-gnu\nrelease: 1.101.0-nightly\n",
        )
        .unwrap();
        assert_eq!(nightly.version, [1, 101, 0]);
        assert_eq!(nightly.channel, "nightly");
        assert!(
            TargetConfiguration::parse_rustc_info("host: x86_64-unknown-linux-gnu\n").is_none()
        );
    }

    #[test]
    fn keeps_profile_and_target_flag_cfgs_unknown_without_a_cargo_unit() {
        let rustc = TargetConfiguration::rustc_info().expect("rustc info");
        let values = TargetConfiguration::query_cfg(&rustc.host, ToolErrorKind::CargoMetadata)
            .expect("target cfg");
        let context = CfgContext::new(&values, None);
        let evaluator = CfgEvaluator::new(&context);

        for predicate in [
            "debug_assertions",
            "panic = \"unwind\"",
            "target_feature = \"sse2\"",
            "target_has_atomic = \"64\"",
        ] {
            let expression = CfgExpression::parse(predicate).expect("cfg predicate");
            assert_eq!(
                evaluator.evaluate(&expression),
                CfgDecision::Unknown,
                "{predicate}"
            );
        }
    }
}

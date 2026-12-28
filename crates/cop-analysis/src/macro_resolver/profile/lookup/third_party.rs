use cop_syntax::{
    AnyhowMacroProfile, LogMacroProfile, MacroParserProfile, TokioMacroProfile, TracingMacroProfile,
};
use semver::Version;

use super::catalog::MacroExpansionEffects;

#[derive(Clone, Copy)]
struct AuditedVersionRange {
    minimum: &'static str,
    maximum: &'static str,
}

#[derive(Clone, Copy)]
struct AuditedMacroSettings {
    required_feature: Option<&'static str>,
    versions: &'static [AuditedVersionRange],
}

pub(super) struct ThirdPartyMacroRecord {
    package: &'static str,
    path: &'static str,
    parser: MacroParserProfile,
    effects: MacroExpansionEffects,
    required_feature: Option<&'static str>,
    versions: &'static [AuditedVersionRange],
}

pub(super) struct ThirdPartyMacroCatalog;

const SERDE_JSON_VERSIONS: [AuditedVersionRange; 1] = [AuditedVersionRange {
    minimum: "1.0.154",
    maximum: "1.0.157",
}];
const LOG_VERSIONS: [AuditedVersionRange; 1] = [AuditedVersionRange {
    minimum: "0.4.34",
    maximum: "0.4.35",
}];
const TRACING_VERSIONS: [AuditedVersionRange; 1] = [AuditedVersionRange {
    minimum: "0.1.44",
    maximum: "0.1.45",
}];
const ANYHOW_VERSIONS: [AuditedVersionRange; 1] = [AuditedVersionRange {
    minimum: "1.0.105",
    maximum: "1.0.105",
}];
const TOKIO_VERSIONS: [AuditedVersionRange; 1] = [AuditedVersionRange {
    minimum: "1.54.1",
    maximum: "1.55.0",
}];
const TOKIO_SELECT_LEGACY_VERSIONS: [AuditedVersionRange; 1] = [AuditedVersionRange {
    minimum: "1.54.1",
    maximum: "1.54.2",
}];
const TOKIO_SELECT_CFG_VERSIONS: [AuditedVersionRange; 1] = [AuditedVersionRange {
    minimum: "1.55.0",
    maximum: "1.55.0",
}];

// Macro input sources were compared at both endpoints of each interval on 2026-12-24.
// serde_json: https://github.com/serde-rs/json/blob/v1.0.157/src/macros.rs
// log: https://github.com/rust-lang/log/blob/0.4.35/src/macros.rs
// tracing: https://github.com/tokio-rs/tracing/blob/tracing-0.1.45/tracing/src/macros.rs
// anyhow: https://github.com/dtolnay/anyhow/blob/1.0.105/src/macros.rs
// Tokio select input changed in 1.55.0: https://github.com/tokio-rs/tokio/blob/tokio-1.55.0/tokio/src/macros/select.rs
const THIRD_PARTY_MACROS: &[ThirdPartyMacroRecord] = &[
    record(
        "serde_json",
        "json",
        MacroParserProfile::Json,
        MacroExpansionEffects::none(),
        audited_macro_settings(None, &SERDE_JSON_VERSIONS),
    ),
    record(
        "log",
        "trace",
        MacroParserProfile::Log(LogMacroProfile::Trace),
        MacroExpansionEffects::none(),
        audited_macro_settings(None, &LOG_VERSIONS),
    ),
    record(
        "log",
        "debug",
        MacroParserProfile::Log(LogMacroProfile::Debug),
        MacroExpansionEffects::none(),
        audited_macro_settings(None, &LOG_VERSIONS),
    ),
    record(
        "log",
        "info",
        MacroParserProfile::Log(LogMacroProfile::Info),
        MacroExpansionEffects::none(),
        audited_macro_settings(None, &LOG_VERSIONS),
    ),
    record(
        "log",
        "warn",
        MacroParserProfile::Log(LogMacroProfile::Warn),
        MacroExpansionEffects::none(),
        audited_macro_settings(None, &LOG_VERSIONS),
    ),
    record(
        "log",
        "error",
        MacroParserProfile::Log(LogMacroProfile::Error),
        MacroExpansionEffects::none(),
        audited_macro_settings(None, &LOG_VERSIONS),
    ),
    record(
        "log",
        "log",
        MacroParserProfile::Log(LogMacroProfile::Log),
        MacroExpansionEffects::none(),
        audited_macro_settings(None, &LOG_VERSIONS),
    ),
    record(
        "log",
        "log_enabled",
        MacroParserProfile::Log(LogMacroProfile::LogEnabled),
        MacroExpansionEffects::none(),
        audited_macro_settings(None, &LOG_VERSIONS),
    ),
    record(
        "tracing",
        "trace",
        MacroParserProfile::Tracing(TracingMacroProfile::Trace),
        MacroExpansionEffects::none(),
        audited_macro_settings(None, &TRACING_VERSIONS),
    ),
    record(
        "tracing",
        "debug",
        MacroParserProfile::Tracing(TracingMacroProfile::Debug),
        MacroExpansionEffects::none(),
        audited_macro_settings(None, &TRACING_VERSIONS),
    ),
    record(
        "tracing",
        "info",
        MacroParserProfile::Tracing(TracingMacroProfile::Info),
        MacroExpansionEffects::none(),
        audited_macro_settings(None, &TRACING_VERSIONS),
    ),
    record(
        "tracing",
        "warn",
        MacroParserProfile::Tracing(TracingMacroProfile::Warn),
        MacroExpansionEffects::none(),
        audited_macro_settings(None, &TRACING_VERSIONS),
    ),
    record(
        "tracing",
        "error",
        MacroParserProfile::Tracing(TracingMacroProfile::Error),
        MacroExpansionEffects::none(),
        audited_macro_settings(None, &TRACING_VERSIONS),
    ),
    record(
        "tracing",
        "event",
        MacroParserProfile::Tracing(TracingMacroProfile::Event),
        MacroExpansionEffects::none(),
        audited_macro_settings(None, &TRACING_VERSIONS),
    ),
    record(
        "tracing",
        "span",
        MacroParserProfile::Tracing(TracingMacroProfile::Span),
        MacroExpansionEffects::none(),
        audited_macro_settings(None, &TRACING_VERSIONS),
    ),
    record(
        "tracing",
        "trace_span",
        MacroParserProfile::Tracing(TracingMacroProfile::TraceSpan),
        MacroExpansionEffects::none(),
        audited_macro_settings(None, &TRACING_VERSIONS),
    ),
    record(
        "tracing",
        "debug_span",
        MacroParserProfile::Tracing(TracingMacroProfile::DebugSpan),
        MacroExpansionEffects::none(),
        audited_macro_settings(None, &TRACING_VERSIONS),
    ),
    record(
        "tracing",
        "info_span",
        MacroParserProfile::Tracing(TracingMacroProfile::InfoSpan),
        MacroExpansionEffects::none(),
        audited_macro_settings(None, &TRACING_VERSIONS),
    ),
    record(
        "tracing",
        "warn_span",
        MacroParserProfile::Tracing(TracingMacroProfile::WarnSpan),
        MacroExpansionEffects::none(),
        audited_macro_settings(None, &TRACING_VERSIONS),
    ),
    record(
        "tracing",
        "error_span",
        MacroParserProfile::Tracing(TracingMacroProfile::ErrorSpan),
        MacroExpansionEffects::none(),
        audited_macro_settings(None, &TRACING_VERSIONS),
    ),
    record(
        "anyhow",
        "anyhow",
        MacroParserProfile::Anyhow(AnyhowMacroProfile::Anyhow),
        MacroExpansionEffects::none(),
        audited_macro_settings(None, &ANYHOW_VERSIONS),
    ),
    record(
        "anyhow",
        "bail",
        MacroParserProfile::Anyhow(AnyhowMacroProfile::Bail),
        MacroExpansionEffects::control_flow(),
        audited_macro_settings(None, &ANYHOW_VERSIONS),
    ),
    record(
        "anyhow",
        "ensure",
        MacroParserProfile::Anyhow(AnyhowMacroProfile::Ensure),
        MacroExpansionEffects::control_flow(),
        audited_macro_settings(None, &ANYHOW_VERSIONS),
    ),
    record(
        "anyhow",
        "format_err",
        MacroParserProfile::Anyhow(AnyhowMacroProfile::FormatErr),
        MacroExpansionEffects::none(),
        audited_macro_settings(None, &ANYHOW_VERSIONS),
    ),
    record(
        "tokio",
        "join",
        MacroParserProfile::Tokio(TokioMacroProfile::Join),
        MacroExpansionEffects::feature_variant(),
        audited_macro_settings(Some("macros"), &TOKIO_VERSIONS),
    ),
    record(
        "tokio",
        "try_join",
        MacroParserProfile::Tokio(TokioMacroProfile::TryJoin),
        MacroExpansionEffects::feature_variant().union(MacroExpansionEffects::control_flow()),
        audited_macro_settings(Some("macros"), &TOKIO_VERSIONS),
    ),
    record(
        "tokio",
        "select",
        MacroParserProfile::Tokio(TokioMacroProfile::Select),
        MacroExpansionEffects::feature_variant().union(MacroExpansionEffects::control_flow()),
        audited_macro_settings(Some("macros"), &TOKIO_SELECT_LEGACY_VERSIONS),
    ),
    record(
        "tokio",
        "select",
        MacroParserProfile::Tokio(TokioMacroProfile::SelectCfg),
        MacroExpansionEffects::feature_variant().union(MacroExpansionEffects::control_flow()),
        audited_macro_settings(Some("macros"), &TOKIO_SELECT_CFG_VERSIONS),
    ),
    record(
        "tokio",
        "pin",
        MacroParserProfile::Tokio(TokioMacroProfile::Pin),
        MacroExpansionEffects::local_binding(),
        audited_macro_settings(None, &TOKIO_VERSIONS),
    ),
    record(
        "tokio",
        "task_local",
        MacroParserProfile::Tokio(TokioMacroProfile::TaskLocal),
        MacroExpansionEffects::feature_variant()
            .union(MacroExpansionEffects::generated_declaration()),
        audited_macro_settings(None, &TOKIO_VERSIONS),
    ),
];

const fn record(
    package: &'static str,
    path: &'static str,
    parser: MacroParserProfile,
    effects: MacroExpansionEffects,
    settings: AuditedMacroSettings,
) -> ThirdPartyMacroRecord {
    ThirdPartyMacroRecord {
        package,
        path,
        parser,
        effects,
        required_feature: settings.required_feature,
        versions: settings.versions,
    }
}

const fn audited_macro_settings(
    required_feature: Option<&'static str>,
    versions: &'static [AuditedVersionRange],
) -> AuditedMacroSettings {
    AuditedMacroSettings {
        required_feature,
        versions,
    }
}

impl AuditedVersionRange {
    fn contains(self, value: &str) -> bool {
        let Ok(version) = Version::parse(value) else {
            return false;
        };
        if !version.pre.is_empty() || !version.build.is_empty() {
            return false;
        }
        let minimum = Version::parse(self.minimum).expect("audited minimum is valid semver");
        let maximum = Version::parse(self.maximum).expect("audited maximum is valid semver");
        minimum <= version && version <= maximum
    }
}

impl ThirdPartyMacroRecord {
    fn supports_version(&self, version: &str) -> bool {
        self.versions.iter().any(|range| range.contains(version))
    }

    pub(super) fn parser(&self) -> MacroParserProfile {
        self.parser
    }

    pub(super) fn effects(&self) -> MacroExpansionEffects {
        self.effects
    }

    pub(super) fn required_feature(&self) -> Option<&'static str> {
        self.required_feature
    }

    pub(super) fn supports_audited_version(&self, version: &str) -> bool {
        self.supports_version(version)
    }
}

impl ThirdPartyMacroCatalog {
    pub(super) fn has_path(package: &str, path: &str) -> bool {
        THIRD_PARTY_MACROS
            .iter()
            .any(|record| record.package == package && record.path == path)
    }

    pub(super) fn record_for_version(
        package: &str,
        path: &str,
        version: &str,
    ) -> Option<(&'static ThirdPartyMacroRecord, bool)> {
        let mut fallback: Option<&'static ThirdPartyMacroRecord> = None;
        for record in THIRD_PARTY_MACROS
            .iter()
            .filter(|record| record.package == package && record.path == path)
        {
            fallback.get_or_insert(record);
            if record.supports_audited_version(version) {
                return Some((record, true));
            }
        }
        fallback.map(|record| (record, false))
    }
}

#[cfg(test)]
#[test]
fn audited_ranges_include_endpoints_and_reject_adjacent_versions() {
    for record in THIRD_PARTY_MACROS {
        for range in record.versions {
            assert!(range.contains(range.minimum));
            assert!(range.contains(range.maximum));
            assert!(!range.contains("not-a-version"));
            assert!(!range.contains(&format!("{}-rc.1", range.minimum)));
            assert!(!range.contains(&format!("{}+build.1", range.minimum)));

            let minimum = Version::parse(range.minimum).expect("minimum version");
            let mut below = minimum.clone();
            if below.patch > 0 {
                below.patch -= 1;
            } else if below.minor > 0 {
                below.minor -= 1;
                below.patch = u64::MAX;
            } else {
                below.major -= 1;
                below.minor = u64::MAX;
                below.patch = u64::MAX;
            }
            assert!(!range.contains(&below.to_string()));

            let maximum = Version::parse(range.maximum).expect("maximum version");
            let mut above = maximum.clone();
            above.patch += 1;
            assert!(!range.contains(&above.to_string()));

            if minimum < maximum {
                let mut inside = minimum;
                inside.patch += 1;
                assert!(range.contains(&inside.to_string()));
            }
        }
    }
}

#[cfg(test)]
#[test]
fn catalog_profiles_split_tokio_select_at_the_cfg_syntax_release() {
    let older = ThirdPartyMacroCatalog::record_for_version("tokio", "select", "1.54.2")
        .expect("audited Tokio select record");
    assert!(older.1);
    assert!(older.0.supports_audited_version("1.54.2"));
    assert_eq!(
        older.0.parser(),
        MacroParserProfile::Tokio(TokioMacroProfile::Select)
    );

    let newer = ThirdPartyMacroCatalog::record_for_version("tokio", "select", "1.55.0")
        .expect("audited Tokio select record");
    assert!(newer.1);
    assert_eq!(
        newer.0.parser(),
        MacroParserProfile::Tokio(TokioMacroProfile::SelectCfg)
    );

    let unsupported = ThirdPartyMacroCatalog::record_for_version("tokio", "select", "1.54.3")
        .expect("known macro path has an unavailable profile");
    assert!(!unsupported.1);
}

#[cfg(test)]
#[test]
fn catalog_path_lookup_uses_the_same_macro_records_as_profile_selection() {
    assert!(ThirdPartyMacroCatalog::has_path("serde_json", "json"));
    assert!(ThirdPartyMacroCatalog::has_path("log", "log_enabled"));
    assert!(ThirdPartyMacroCatalog::has_path("tracing", "error_span"));
    assert!(ThirdPartyMacroCatalog::has_path("anyhow", "ensure"));
    assert!(ThirdPartyMacroCatalog::has_path("tokio", "task_local"));
    assert!(!ThirdPartyMacroCatalog::has_path("serde_json", "unknown"));
}

#[cfg(test)]
#[test]
fn catalog_records_keep_the_audited_feature_gates_and_expansion_effects() {
    for record in THIRD_PARTY_MACROS {
        let (effects, required_feature) = match (record.package, record.path) {
            ("tokio", "join") => (MacroExpansionEffects::feature_variant(), Some("macros")),
            ("tokio", "try_join") | ("tokio", "select") => (
                MacroExpansionEffects::feature_variant()
                    .union(MacroExpansionEffects::control_flow()),
                Some("macros"),
            ),
            ("tokio", "pin") => (MacroExpansionEffects::local_binding(), None),
            ("tokio", "task_local") => (
                MacroExpansionEffects::feature_variant()
                    .union(MacroExpansionEffects::generated_declaration()),
                None,
            ),
            ("anyhow", "bail") | ("anyhow", "ensure") => {
                (MacroExpansionEffects::control_flow(), None)
            }
            ("serde_json", "json")
            | ("log", _)
            | ("tracing", _)
            | ("anyhow", "anyhow")
            | ("anyhow", "format_err") => (MacroExpansionEffects::none(), None),
            _ => panic!(
                "missing audited effects for {}::{}",
                record.package, record.path
            ),
        };
        assert!(
            record.effects == effects,
            "{}::{}",
            record.package,
            record.path
        );
        assert_eq!(
            record.required_feature, required_feature,
            "{}::{}",
            record.package, record.path
        );
    }
}

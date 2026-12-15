use cop_cargo::{ResolvedPackageIdentity, TargetContext};
use cop_syntax::{
    AnyhowMacroProfile, LogMacroProfile, MacroInputLimit, MacroParserProfile, TokioMacroProfile,
    TracingMacroProfile,
};

use super::{
    catalog::{
        MacroExpansionEffects, MacroPrelude, StandardMacroCatalog, StandardMacroPath,
        STANDARD_MACRO_PATHS,
    },
    context::{MacroLookupContext, ResolvedMacroProfile, ResolvedPublicPath},
};

use crate::cfg_eval::CfgDecision;

pub(super) struct StandardPathResolver;

struct ThirdPartyCatalogEntry {
    parser: MacroParserProfile,
    effects: MacroExpansionEffects,
    supported_version: bool,
}

const CRATES_IO_SOURCE: &str = "registry+https://github.com/rust-lang/crates.io-index";

impl ThirdPartyCatalogEntry {
    fn new(
        parser: MacroParserProfile,
        effects: MacroExpansionEffects,
        supported_version: bool,
    ) -> Self {
        Self {
            parser,
            effects,
            supported_version,
        }
    }
}

impl StandardPathResolver {
    fn available_on_target(path: &StandardMacroPath, target: &TargetContext) -> bool {
        let architecture = target.cfg_values().iter().find_map(|value| {
            (value.name() == "target_arch")
                .then(|| value.value())
                .flatten()
        });
        StandardMacroCatalog::available(path, target.rustc_version(), architecture)
    }

    pub(super) fn has_third_party_catalog_path(
        source: Option<&str>,
        package: &str,
        path: &[String],
    ) -> bool {
        if source != Some(CRATES_IO_SOURCE) {
            return false;
        }
        let [name] = path else {
            return false;
        };
        matches!(
            (package, name.as_str()),
            ("serde_json", "json")
                | (
                    "log",
                    "trace" | "debug" | "info" | "warn" | "error" | "log" | "log_enabled"
                )
                | (
                    "tracing",
                    "trace"
                        | "debug"
                        | "info"
                        | "warn"
                        | "error"
                        | "event"
                        | "span"
                        | "trace_span"
                        | "debug_span"
                        | "info_span"
                        | "warn_span"
                        | "error_span"
                )
                | ("anyhow", "anyhow" | "bail" | "ensure" | "format_err")
                | (
                    "tokio",
                    "join" | "try_join" | "select" | "pin" | "task_local"
                )
        )
    }
}

impl StandardPathResolver {
    fn standard_profile<'a>(
        target: &TargetContext,
        segments: impl Iterator<Item = &'a str>,
        std_available: bool,
        alloc_available: bool,
    ) -> Option<ResolvedMacroProfile> {
        let segments = segments.collect::<Vec<_>>();
        let segments = segments.strip_prefix(&["::"]).unwrap_or(&segments);
        let root = segments.first().copied()?;
        if !matches!(root, "std" | "core" | "alloc") {
            return None;
        }
        if (root == "std" && !std_available) || (root == "alloc" && !alloc_available) {
            return None;
        }
        let requested = segments.join("::");
        let (root_path, prelude_since) = if let [root, "prelude", module, name] = segments {
            let since = match *module {
                "v1" => [1, 38, 0],
                "rust_2015" | "rust_2018" | "rust_2021" => [1, 55, 0],
                "rust_2024" => [1, 85, 0],
                _ => return None,
            };
            (format!("{root}::{name}"), Some(since))
        } else {
            (requested.clone(), None)
        };
        let record = STANDARD_MACRO_PATHS
            .iter()
            .find(|record| record.path == root_path)?;
        if prelude_since.is_some() && record.identity.prelude == MacroPrelude::None {
            return None;
        }
        let stable_since =
            prelude_since.map_or(record.stable_since, |since| since.max(record.stable_since));
        let architecture = target.cfg_values().iter().find_map(|value| {
            (value.name() == "target_arch")
                .then(|| value.value())
                .flatten()
        });
        let unavailability = if stable_since > target.rustc_version() {
            Some(MacroInputLimit::CompilerVersion)
        } else {
            StandardMacroCatalog::unavailability(record, target.rustc_version(), architecture)
        };
        Some(ResolvedMacroProfile::standard(
            record.identity,
            Some(ResolvedPublicPath::new(requested, stable_since)),
            unavailability,
        ))
    }

    pub(super) fn profile_for_known_path(
        context: MacroLookupContext<'_>,
        segments: &[&str],
        std_available: bool,
        alloc_available: bool,
    ) -> Option<ResolvedMacroProfile> {
        if let Some(profile) = Self::standard_profile(
            context.target,
            segments.iter().copied(),
            std_available,
            alloc_available,
        ) {
            return Some(profile);
        }
        let [root, name] = segments else {
            return None;
        };
        let identity = context.module.macro_dependency_identity(root)?;
        let mut profile = Self::third_party_profile(identity, name)?;
        if identity.name() == "tokio" && matches!(*name, "join" | "try_join" | "select") {
            profile = profile.require_feature(Self::dependency_feature(context, root, "macros"));
        }
        Some(profile)
    }

    fn dependency_feature(
        context: MacroLookupContext<'_>,
        alias: &str,
        feature: &str,
    ) -> CfgDecision {
        let dependencies = context.module.workspace_macro_dependencies_for_alias(alias);
        // The configured unit selected these dependency declarations and established
        // a unique resolved identity. An explicit request on an active edge is
        // sufficient. A workspace-wide feature union is only negative evidence.
        if dependencies.is_empty()
            || dependencies
                .iter()
                .any(|edge| edge.availability() != CfgDecision::True)
        {
            return CfgDecision::Unknown;
        }
        if dependencies.iter().any(|edge| {
            edge.dependency()
                .features()
                .iter()
                .any(|value| value == feature)
        }) {
            return CfgDecision::True;
        }
        if dependencies.iter().all(|edge| {
            edge.dependency()
                .resolved_package_features()
                .is_some_and(|features| features.iter().all(|value| value != feature))
        }) {
            return CfgDecision::False;
        }
        CfgDecision::Unknown
    }

    fn third_party_profile(
        package: &ResolvedPackageIdentity,
        name: &str,
    ) -> Option<ResolvedMacroProfile> {
        if package.source() != Some(CRATES_IO_SOURCE) {
            return None;
        }
        let entry = match (package.name(), name) {
            ("serde_json", "json") => ThirdPartyCatalogEntry::new(
                MacroParserProfile::Json,
                MacroExpansionEffects::NONE,
                package.version() == "1.0.154",
            ),
            ("log", "trace") => Self::log_profile(package, LogMacroProfile::Trace, "0.4.35"),
            ("log", "debug") => Self::log_profile(package, LogMacroProfile::Debug, "0.4.35"),
            ("log", "info") => Self::log_profile(package, LogMacroProfile::Info, "0.4.35"),
            ("log", "warn") => Self::log_profile(package, LogMacroProfile::Warn, "0.4.35"),
            ("log", "error") => Self::log_profile(package, LogMacroProfile::Error, "0.4.35"),
            ("log", "log") => Self::log_profile(package, LogMacroProfile::Log, "0.4.35"),
            ("log", "log_enabled") => {
                Self::log_profile(package, LogMacroProfile::LogEnabled, "0.4.35")
            }
            ("tracing", "trace") => {
                Self::tracing_profile(package, TracingMacroProfile::Trace, "0.1.44")
            }
            ("tracing", "debug") => {
                Self::tracing_profile(package, TracingMacroProfile::Debug, "0.1.44")
            }
            ("tracing", "info") => {
                Self::tracing_profile(package, TracingMacroProfile::Info, "0.1.44")
            }
            ("tracing", "warn") => {
                Self::tracing_profile(package, TracingMacroProfile::Warn, "0.1.44")
            }
            ("tracing", "error") => {
                Self::tracing_profile(package, TracingMacroProfile::Error, "0.1.44")
            }
            ("tracing", "event") => {
                Self::tracing_profile(package, TracingMacroProfile::Event, "0.1.44")
            }
            ("tracing", "span") => {
                Self::tracing_profile(package, TracingMacroProfile::Span, "0.1.44")
            }
            ("tracing", "trace_span") => {
                Self::tracing_profile(package, TracingMacroProfile::TraceSpan, "0.1.44")
            }
            ("tracing", "debug_span") => {
                Self::tracing_profile(package, TracingMacroProfile::DebugSpan, "0.1.44")
            }
            ("tracing", "info_span") => {
                Self::tracing_profile(package, TracingMacroProfile::InfoSpan, "0.1.44")
            }
            ("tracing", "warn_span") => {
                Self::tracing_profile(package, TracingMacroProfile::WarnSpan, "0.1.44")
            }
            ("tracing", "error_span") => {
                Self::tracing_profile(package, TracingMacroProfile::ErrorSpan, "0.1.44")
            }
            ("anyhow", "anyhow") => Self::anyhow_profile(
                package,
                AnyhowMacroProfile::Anyhow,
                "1.0.105",
                MacroExpansionEffects::NONE,
            ),
            ("anyhow", "bail") => Self::anyhow_profile(
                package,
                AnyhowMacroProfile::Bail,
                "1.0.105",
                MacroExpansionEffects::CONTROL_FLOW,
            ),
            ("anyhow", "ensure") => Self::anyhow_profile(
                package,
                AnyhowMacroProfile::Ensure,
                "1.0.105",
                MacroExpansionEffects::CONTROL_FLOW,
            ),
            ("anyhow", "format_err") => Self::anyhow_profile(
                package,
                AnyhowMacroProfile::FormatErr,
                "1.0.105",
                MacroExpansionEffects::NONE,
            ),
            ("tokio", "join") => Self::tokio_profile(
                package,
                TokioMacroProfile::Join,
                "1.54.1",
                MacroExpansionEffects::FEATURE_VARIANT,
            ),
            ("tokio", "try_join") => Self::tokio_profile(
                package,
                TokioMacroProfile::TryJoin,
                "1.54.1",
                MacroExpansionEffects::FEATURE_VARIANT.union(MacroExpansionEffects::CONTROL_FLOW),
            ),
            ("tokio", "select") => Self::tokio_profile(
                package,
                TokioMacroProfile::Select,
                "1.54.1",
                MacroExpansionEffects::FEATURE_VARIANT.union(MacroExpansionEffects::CONTROL_FLOW),
            ),
            ("tokio", "pin") => Self::tokio_profile(
                package,
                TokioMacroProfile::Pin,
                "1.54.1",
                MacroExpansionEffects::LOCAL_BINDING,
            ),
            ("tokio", "task_local") => Self::tokio_profile(
                package,
                TokioMacroProfile::TaskLocal,
                "1.54.1",
                MacroExpansionEffects::FEATURE_VARIANT
                    .union(MacroExpansionEffects::GENERATED_DECLARATION),
            ),
            _ => return None,
        };
        Some(ResolvedMacroProfile::third_party(
            package,
            &[name],
            entry.parser,
            entry.supported_version,
            entry.effects,
        ))
    }

    fn log_profile(
        package: &ResolvedPackageIdentity,
        profile: LogMacroProfile,
        version: &str,
    ) -> ThirdPartyCatalogEntry {
        ThirdPartyCatalogEntry::new(
            MacroParserProfile::Log(profile),
            MacroExpansionEffects::NONE,
            package.version() == version,
        )
    }

    fn tracing_profile(
        package: &ResolvedPackageIdentity,
        profile: TracingMacroProfile,
        version: &str,
    ) -> ThirdPartyCatalogEntry {
        ThirdPartyCatalogEntry::new(
            MacroParserProfile::Tracing(profile),
            MacroExpansionEffects::NONE,
            package.version() == version,
        )
    }

    fn anyhow_profile(
        package: &ResolvedPackageIdentity,
        profile: AnyhowMacroProfile,
        version: &str,
        effects: MacroExpansionEffects,
    ) -> ThirdPartyCatalogEntry {
        ThirdPartyCatalogEntry::new(
            MacroParserProfile::Anyhow(profile),
            effects,
            package.version() == version,
        )
    }

    fn tokio_profile(
        package: &ResolvedPackageIdentity,
        profile: TokioMacroProfile,
        version: &str,
        effects: MacroExpansionEffects,
    ) -> ThirdPartyCatalogEntry {
        ThirdPartyCatalogEntry::new(
            MacroParserProfile::Tokio(profile),
            effects,
            package.version() == version,
        )
    }

    pub(super) fn profile_for_prelude(
        context: MacroLookupContext<'_>,
        name: &str,
        no_implicit_prelude: bool,
    ) -> Option<ResolvedMacroProfile> {
        STANDARD_MACRO_PATHS.iter().find_map(|record| {
            let identity = record.identity;
            if identity.canonical_path.rsplit("::").next()? != name
                || !Self::available_on_target(record, context.target)
                || (name == "panic" && record.path.starts_with("core::") != context.no_std)
            {
                return None;
            }
            let profile = || ResolvedMacroProfile::standard(identity, None, None);
            match identity.prelude {
                MacroPrelude::None => None,
                MacroPrelude::Builtin => Some(profile()),
                MacroPrelude::Core | MacroPrelude::Standard
                    if !no_implicit_prelude || matches!(name, "cfg_select" | "unreachable") =>
                {
                    (identity.prelude == MacroPrelude::Core || !context.no_std).then(profile)
                }
                _ => None,
            }
        })
    }
}

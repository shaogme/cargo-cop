use cop_cargo::TargetContext;
use cop_syntax::{MacroGrammar, MacroInputLimit};

use super::{
    catalog::{MacroPrelude, StandardMacroCatalog, StandardMacroPath, STANDARD_MACRO_PATHS},
    context::{MacroLookupContext, ResolvedMacroProfile, ResolvedPublicPath},
};

pub(super) struct StandardPathResolver;

impl StandardPathResolver {
    fn available_on_target(path: &StandardMacroPath, target: &TargetContext) -> bool {
        let architecture = target.cfg_values().iter().find_map(|value| {
            (value.name() == "target_arch")
                .then(|| value.value())
                .flatten()
        });
        StandardMacroCatalog::available(path, target.rustc_version(), architecture)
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
        let (package, profile) = match (context.module.macro_dependency_package(root)?, *name) {
            ("serde_json", "json") => ("serde_json", MacroGrammar::Json),
            ("log", "error") => ("log", MacroGrammar::Error),
            _ => return None,
        };
        Some(ResolvedMacroProfile::new(package, &[name], profile))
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

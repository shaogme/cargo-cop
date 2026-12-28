use cop_syntax::{AssemblyMacroKind, MacroInputLimit, MacroParserProfile};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct MacroExpansionEffects(u16);

impl MacroExpansionEffects {
    pub(super) const fn none() -> Self {
        Self(0)
    }

    pub(super) const fn environment_read() -> Self {
        Self(1 << 0)
    }

    pub(super) const fn file_read() -> Self {
        Self(1 << 1)
    }

    pub(super) const fn source_expansion() -> Self {
        Self(1 << 2)
    }

    pub(super) const fn generated_declaration() -> Self {
        Self(1 << 3)
    }

    pub(super) const fn item_selection() -> Self {
        Self(1 << 4)
    }

    pub(super) const fn token_stringification() -> Self {
        Self(1 << 5)
    }

    pub(super) const fn compiler_diagnostic() -> Self {
        Self(1 << 6)
    }

    pub(super) const fn assembly() -> Self {
        Self(1 << 7)
    }

    pub(super) const fn control_flow() -> Self {
        Self(1 << 8)
    }

    pub(super) const fn local_binding() -> Self {
        Self(1 << 9)
    }

    pub(super) const fn feature_variant() -> Self {
        Self(1 << 10)
    }

    pub(super) const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub(super) fn coverage_limits(self) -> Vec<MacroInputLimit> {
        let mut limits = Vec::new();
        if self.0 & Self::environment_read().0 != 0 {
            limits.push(MacroInputLimit::EnvironmentRead);
        }
        if self.0 & Self::file_read().0 != 0 {
            limits.push(MacroInputLimit::FileRead);
        }
        if self.0 & Self::source_expansion().0 != 0 {
            limits.push(MacroInputLimit::SourceExpansion);
        }
        if self.0 & Self::generated_declaration().0 != 0 {
            limits.push(MacroInputLimit::GeneratedDeclaration);
        }
        if self.0 & Self::control_flow().0 != 0 {
            limits.push(MacroInputLimit::ControlFlow);
        }
        if self.0 & Self::local_binding().0 != 0 {
            limits.push(MacroInputLimit::LocalBinding);
        }
        if self.0 & Self::feature_variant().0 != 0 {
            limits.push(MacroInputLimit::FeatureVariant);
        }
        limits
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum MacroPrelude {
    None,
    Builtin,
    Core,
    Standard,
}

#[derive(Clone, Eq, PartialEq)]
pub(super) struct MacroIdentityRecord {
    pub(super) canonical_path: &'static str,
    pub(super) grammar: MacroParserProfile,
    pub(super) expansion: MacroExpansionEffects,
    pub(super) deprecated_since: Option<[u32; 3]>,
    pub(super) prelude: MacroPrelude,
}

pub(super) struct StandardMacroPath {
    pub(super) path: &'static str,
    pub(super) stable_since: [u32; 3],
    pub(super) identity: &'static MacroIdentityRecord,
    pub(super) architectures: &'static [&'static str],
}

const fn identity(
    canonical_path: &'static str,
    grammar: MacroParserProfile,
    expansion: MacroExpansionEffects,
    deprecated_since: Option<[u32; 3]>,
    prelude: MacroPrelude,
) -> MacroIdentityRecord {
    MacroIdentityRecord {
        canonical_path,
        grammar,
        expansion,
        deprecated_since,
        prelude,
    }
}

const fn path(
    path: &'static str,
    stable_since: [u32; 3],
    identity: &'static MacroIdentityRecord,
    architectures: &'static [&'static str],
) -> StandardMacroPath {
    StandardMacroPath {
        path,
        stable_since,
        identity,
        architectures,
    }
}

pub(super) struct StandardMacroCatalog;

impl StandardMacroCatalog {
    pub(super) fn available(
        path: &StandardMacroPath,
        rustc_version: [u32; 3],
        architecture: Option<&str>,
    ) -> bool {
        Self::unavailability(path, rustc_version, architecture).is_none()
    }

    pub(super) fn unavailability(
        path: &StandardMacroPath,
        rustc_version: [u32; 3],
        architecture: Option<&str>,
    ) -> Option<MacroInputLimit> {
        if path.stable_since > rustc_version {
            return Some(MacroInputLimit::CompilerVersion);
        }
        if !path.architectures.is_empty()
            && !architecture.is_some_and(|architecture| path.architectures.contains(&architecture))
        {
            return Some(MacroInputLimit::Target);
        }
        None
    }
}

// Public paths and stability attributes audited against Rust 1.100.1.
const ADDR_OF: MacroIdentityRecord = identity(
    "core::ptr::addr_of",
    MacroParserProfile::SingleExpression,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::None,
);
const ADDR_OF_MUT: MacroIdentityRecord = identity(
    "core::ptr::addr_of_mut",
    MacroParserProfile::SingleExpression,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::None,
);
const ASM: MacroIdentityRecord = identity(
    "core::arch::asm",
    MacroParserProfile::Assembly(AssemblyMacroKind::Inline),
    MacroExpansionEffects::assembly(),
    None,
    MacroPrelude::None,
);
const ASSERT: MacroIdentityRecord = identity(
    "core::assert",
    MacroParserProfile::Assert,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Builtin,
);
const ASSERT_EQ: MacroIdentityRecord = identity(
    "core::assert_eq",
    MacroParserProfile::AssertEq,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Core,
);
const ASSERT_MATCHES: MacroIdentityRecord = identity(
    "core::assert_matches",
    MacroParserProfile::AssertMatches,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::None,
);
const ASSERT_NE: MacroIdentityRecord = identity(
    "core::assert_ne",
    MacroParserProfile::AssertNe,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Core,
);
const CFG: MacroIdentityRecord = identity(
    "core::cfg",
    MacroParserProfile::Cfg,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Builtin,
);
const CFG_SELECT: MacroIdentityRecord = identity(
    "core::cfg_select",
    MacroParserProfile::CfgSelect,
    MacroExpansionEffects::item_selection(),
    None,
    MacroPrelude::Core,
);
const COLUMN: MacroIdentityRecord = identity(
    "core::column",
    MacroParserProfile::Empty,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Builtin,
);
const COMPILE_ERROR: MacroIdentityRecord = identity(
    "core::compile_error",
    MacroParserProfile::SingleTrailing,
    MacroExpansionEffects::compiler_diagnostic(),
    None,
    MacroPrelude::Builtin,
);
const CONCAT: MacroIdentityRecord = identity(
    "core::concat",
    MacroParserProfile::Literals,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Builtin,
);
const DBG: MacroIdentityRecord = identity(
    "std::dbg",
    MacroParserProfile::Expressions,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Standard,
);
const DEBUG_ASSERT: MacroIdentityRecord = identity(
    "core::debug_assert",
    MacroParserProfile::Assert,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Core,
);
const DEBUG_ASSERT_EQ: MacroIdentityRecord = identity(
    "core::debug_assert_eq",
    MacroParserProfile::AssertEq,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Core,
);
const DEBUG_ASSERT_MATCHES: MacroIdentityRecord = identity(
    "core::debug_assert_matches",
    MacroParserProfile::AssertMatches,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::None,
);
const DEBUG_ASSERT_NE: MacroIdentityRecord = identity(
    "core::debug_assert_ne",
    MacroParserProfile::AssertNe,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Core,
);
const ENV: MacroIdentityRecord = identity(
    "core::env",
    MacroParserProfile::Env,
    MacroExpansionEffects::environment_read(),
    None,
    MacroPrelude::Builtin,
);
const EPRINT: MacroIdentityRecord = identity(
    "std::eprint",
    MacroParserProfile::Format,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Standard,
);
const EPRINTLN: MacroIdentityRecord = identity(
    "std::eprintln",
    MacroParserProfile::FormatLine,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Standard,
);
const FILE: MacroIdentityRecord = identity(
    "core::file",
    MacroParserProfile::Empty,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Builtin,
);
const FORMAT: MacroIdentityRecord = identity(
    "alloc::format",
    MacroParserProfile::Format,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Standard,
);
const FORMAT_ARGS: MacroIdentityRecord = identity(
    "core::format_args",
    MacroParserProfile::Format,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Builtin,
);
const GLOBAL_ASM: MacroIdentityRecord = identity(
    "core::arch::global_asm",
    MacroParserProfile::Assembly(AssemblyMacroKind::Global),
    MacroExpansionEffects::assembly(),
    None,
    MacroPrelude::None,
);
const INCLUDE: MacroIdentityRecord = identity(
    "core::include",
    MacroParserProfile::Include,
    MacroExpansionEffects::source_expansion(),
    None,
    MacroPrelude::Builtin,
);
const INCLUDE_BYTES: MacroIdentityRecord = identity(
    "core::include_bytes",
    MacroParserProfile::SingleTrailing,
    MacroExpansionEffects::file_read(),
    None,
    MacroPrelude::Builtin,
);
const INCLUDE_STR: MacroIdentityRecord = identity(
    "core::include_str",
    MacroParserProfile::SingleTrailing,
    MacroExpansionEffects::file_read(),
    None,
    MacroPrelude::Builtin,
);
const IS_AARCH64_FEATURE_DETECTED: MacroIdentityRecord = identity(
    "std::arch::is_aarch64_feature_detected",
    MacroParserProfile::StringLiteral,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::None,
);
const IS_LOONGARCH_FEATURE_DETECTED: MacroIdentityRecord = identity(
    "std::arch::is_loongarch_feature_detected",
    MacroParserProfile::StringLiteral,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::None,
);
const IS_RISCV_FEATURE_DETECTED: MacroIdentityRecord = identity(
    "std::arch::is_riscv_feature_detected",
    MacroParserProfile::StringLiteral,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::None,
);
const IS_S390X_FEATURE_DETECTED: MacroIdentityRecord = identity(
    "std::arch::is_s390x_feature_detected",
    MacroParserProfile::StringLiteral,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::None,
);
const IS_X86_FEATURE_DETECTED: MacroIdentityRecord = identity(
    "std::arch::is_x86_feature_detected",
    MacroParserProfile::StringLiteral,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Standard,
);
const LINE: MacroIdentityRecord = identity(
    "core::line",
    MacroParserProfile::Empty,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Builtin,
);
const MATCHES: MacroIdentityRecord = identity(
    "core::matches",
    MacroParserProfile::Matches,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Core,
);
const MODULE_PATH: MacroIdentityRecord = identity(
    "core::module_path",
    MacroParserProfile::Empty,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Builtin,
);
const NAKED_ASM: MacroIdentityRecord = identity(
    "core::arch::naked_asm",
    MacroParserProfile::Assembly(AssemblyMacroKind::Naked),
    MacroExpansionEffects::assembly(),
    None,
    MacroPrelude::None,
);
const OFFSET_OF: MacroIdentityRecord = identity(
    "core::mem::offset_of",
    MacroParserProfile::OffsetOf,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::None,
);
const OPTION_ENV: MacroIdentityRecord = identity(
    "core::option_env",
    MacroParserProfile::StringLiteral,
    MacroExpansionEffects::environment_read(),
    None,
    MacroPrelude::Builtin,
);
const CORE_PANIC: MacroIdentityRecord = identity(
    "core::panic",
    MacroParserProfile::Panic,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Builtin,
);
const PIN: MacroIdentityRecord = identity(
    "core::pin::pin",
    MacroParserProfile::SingleTrailing,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::None,
);
const PRINT: MacroIdentityRecord = identity(
    "std::print",
    MacroParserProfile::Format,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Standard,
);
const PRINTLN: MacroIdentityRecord = identity(
    "std::println",
    MacroParserProfile::FormatLine,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Standard,
);
const READY: MacroIdentityRecord = identity(
    "core::task::ready",
    MacroParserProfile::SingleExpression,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::None,
);
const STRINGIFY: MacroIdentityRecord = identity(
    "core::stringify",
    MacroParserProfile::Tokens,
    MacroExpansionEffects::token_stringification(),
    None,
    MacroPrelude::Builtin,
);
const THREAD_LOCAL: MacroIdentityRecord = identity(
    "std::thread_local",
    MacroParserProfile::ThreadLocal,
    MacroExpansionEffects::generated_declaration(),
    None,
    MacroPrelude::Standard,
);
const TODO: MacroIdentityRecord = identity(
    "core::todo",
    MacroParserProfile::FormatLine,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Core,
);
const TRY: MacroIdentityRecord = identity(
    "core::try",
    MacroParserProfile::SingleTrailing,
    MacroExpansionEffects::none(),
    Some([1, 39, 0]),
    MacroPrelude::Core,
);
const UNIMPLEMENTED: MacroIdentityRecord = identity(
    "core::unimplemented",
    MacroParserProfile::FormatLine,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Core,
);
const UNREACHABLE: MacroIdentityRecord = identity(
    "core::unreachable",
    MacroParserProfile::Unreachable,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Core,
);
const VEC: MacroIdentityRecord = identity(
    "alloc::vec",
    MacroParserProfile::Vec,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Standard,
);
const WRITE: MacroIdentityRecord = identity(
    "core::write",
    MacroParserProfile::Write,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Core,
);
const WRITELN: MacroIdentityRecord = identity(
    "core::writeln",
    MacroParserProfile::WriteLine,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Core,
);

const STD_PANIC: MacroIdentityRecord = identity(
    "std::panic",
    MacroParserProfile::Panic,
    MacroExpansionEffects::none(),
    None,
    MacroPrelude::Builtin,
);

const STANDARD_MACRO_PATHS: &[StandardMacroPath] = &[
    path("alloc::format", [1, 36, 0], &FORMAT, &[]),
    path("alloc::vec", [1, 36, 0], &VEC, &[]),
    path("core::assert", [1, 6, 0], &ASSERT, &[]),
    path("core::assert_eq", [1, 6, 0], &ASSERT_EQ, &[]),
    path("core::assert_matches", [1, 96, 0], &ASSERT_MATCHES, &[]),
    path("core::assert_ne", [1, 13, 0], &ASSERT_NE, &[]),
    path("core::cfg", [1, 6, 0], &CFG, &[]),
    path("core::cfg_select", [1, 95, 0], &CFG_SELECT, &[]),
    path("core::column", [1, 6, 0], &COLUMN, &[]),
    path("core::compile_error", [1, 20, 0], &COMPILE_ERROR, &[]),
    path("core::concat", [1, 6, 0], &CONCAT, &[]),
    path("core::debug_assert", [1, 6, 0], &DEBUG_ASSERT, &[]),
    path("core::debug_assert_eq", [1, 6, 0], &DEBUG_ASSERT_EQ, &[]),
    path(
        "core::debug_assert_matches",
        [1, 96, 0],
        &DEBUG_ASSERT_MATCHES,
        &[],
    ),
    path("core::debug_assert_ne", [1, 13, 0], &DEBUG_ASSERT_NE, &[]),
    path("core::env", [1, 6, 0], &ENV, &[]),
    path("core::file", [1, 6, 0], &FILE, &[]),
    path("core::format_args", [1, 6, 0], &FORMAT_ARGS, &[]),
    path("core::include", [1, 6, 0], &INCLUDE, &[]),
    path("core::include_bytes", [1, 6, 0], &INCLUDE_BYTES, &[]),
    path("core::include_str", [1, 6, 0], &INCLUDE_STR, &[]),
    path("core::line", [1, 6, 0], &LINE, &[]),
    path("core::matches", [1, 42, 0], &MATCHES, &[]),
    path("core::module_path", [1, 6, 0], &MODULE_PATH, &[]),
    path("core::option_env", [1, 6, 0], &OPTION_ENV, &[]),
    path("core::panic", [1, 6, 0], &CORE_PANIC, &[]),
    path("core::stringify", [1, 6, 0], &STRINGIFY, &[]),
    path("core::todo", [1, 40, 0], &TODO, &[]),
    path("core::try", [1, 6, 0], &TRY, &[]),
    path("core::unimplemented", [1, 6, 0], &UNIMPLEMENTED, &[]),
    path("core::unreachable", [1, 6, 0], &UNREACHABLE, &[]),
    path("core::write", [1, 6, 0], &WRITE, &[]),
    path("core::writeln", [1, 6, 0], &WRITELN, &[]),
    path("core::arch::asm", [1, 59, 0], &ASM, &[]),
    path("core::arch::global_asm", [1, 59, 0], &GLOBAL_ASM, &[]),
    path("core::arch::naked_asm", [1, 88, 0], &NAKED_ASM, &[]),
    path("core::mem::offset_of", [1, 77, 0], &OFFSET_OF, &[]),
    path("core::pin::pin", [1, 68, 0], &PIN, &[]),
    path("core::ptr::addr_of", [1, 51, 0], &ADDR_OF, &[]),
    path("core::ptr::addr_of_mut", [1, 51, 0], &ADDR_OF_MUT, &[]),
    path("core::task::ready", [1, 64, 0], &READY, &[]),
    path("std::assert", [1, 38, 0], &ASSERT, &[]),
    path("std::assert_eq", [1, 0, 0], &ASSERT_EQ, &[]),
    path("std::assert_matches", [1, 96, 0], &ASSERT_MATCHES, &[]),
    path("std::assert_ne", [1, 0, 0], &ASSERT_NE, &[]),
    path("std::cfg", [1, 38, 0], &CFG, &[]),
    path("std::cfg_select", [1, 95, 0], &CFG_SELECT, &[]),
    path("std::column", [1, 38, 0], &COLUMN, &[]),
    path("std::compile_error", [1, 38, 0], &COMPILE_ERROR, &[]),
    path("std::concat", [1, 38, 0], &CONCAT, &[]),
    path("std::dbg", [1, 32, 0], &DBG, &[]),
    path("std::debug_assert", [1, 0, 0], &DEBUG_ASSERT, &[]),
    path("std::debug_assert_eq", [1, 0, 0], &DEBUG_ASSERT_EQ, &[]),
    path(
        "std::debug_assert_matches",
        [1, 96, 0],
        &DEBUG_ASSERT_MATCHES,
        &[],
    ),
    path("std::debug_assert_ne", [1, 0, 0], &DEBUG_ASSERT_NE, &[]),
    path("std::env", [1, 38, 0], &ENV, &[]),
    path("std::eprint", [1, 19, 0], &EPRINT, &[]),
    path("std::eprintln", [1, 19, 0], &EPRINTLN, &[]),
    path("std::file", [1, 38, 0], &FILE, &[]),
    path("std::format", [1, 0, 0], &FORMAT, &[]),
    path("std::format_args", [1, 38, 0], &FORMAT_ARGS, &[]),
    path("std::include", [1, 38, 0], &INCLUDE, &[]),
    path("std::include_bytes", [1, 38, 0], &INCLUDE_BYTES, &[]),
    path("std::include_str", [1, 38, 0], &INCLUDE_STR, &[]),
    path(
        "std::is_x86_feature_detected",
        [1, 27, 0],
        &IS_X86_FEATURE_DETECTED,
        &["x86", "x86_64"],
    ),
    path("std::line", [1, 38, 0], &LINE, &[]),
    path("std::matches", [1, 42, 0], &MATCHES, &[]),
    path("std::module_path", [1, 38, 0], &MODULE_PATH, &[]),
    path("std::option_env", [1, 38, 0], &OPTION_ENV, &[]),
    path("std::panic", [1, 0, 0], &STD_PANIC, &[]),
    path("std::print", [1, 0, 0], &PRINT, &[]),
    path("std::println", [1, 0, 0], &PRINTLN, &[]),
    path("std::stringify", [1, 38, 0], &STRINGIFY, &[]),
    path("std::thread_local", [1, 0, 0], &THREAD_LOCAL, &[]),
    path("std::todo", [1, 40, 0], &TODO, &[]),
    path("std::try", [1, 0, 0], &TRY, &[]),
    path("std::unimplemented", [1, 0, 0], &UNIMPLEMENTED, &[]),
    path("std::unreachable", [1, 0, 0], &UNREACHABLE, &[]),
    path("std::vec", [1, 0, 0], &VEC, &[]),
    path("std::write", [1, 0, 0], &WRITE, &[]),
    path("std::writeln", [1, 0, 0], &WRITELN, &[]),
    path("std::arch::asm", [1, 59, 0], &ASM, &[]),
    path("std::arch::global_asm", [1, 59, 0], &GLOBAL_ASM, &[]),
    path(
        "std::arch::is_aarch64_feature_detected",
        [1, 60, 0],
        &IS_AARCH64_FEATURE_DETECTED,
        &["aarch64", "arm64ec"],
    ),
    path(
        "std::arch::is_loongarch_feature_detected",
        [1, 89, 0],
        &IS_LOONGARCH_FEATURE_DETECTED,
        &["loongarch64"],
    ),
    path(
        "std::arch::is_riscv_feature_detected",
        [1, 78, 0],
        &IS_RISCV_FEATURE_DETECTED,
        &["riscv32", "riscv64"],
    ),
    path(
        "std::arch::is_s390x_feature_detected",
        [1, 93, 0],
        &IS_S390X_FEATURE_DETECTED,
        &["s390x"],
    ),
    path(
        "std::arch::is_x86_feature_detected",
        [1, 27, 0],
        &IS_X86_FEATURE_DETECTED,
        &["x86", "x86_64"],
    ),
    path("std::arch::naked_asm", [1, 88, 0], &NAKED_ASM, &[]),
    path("std::mem::offset_of", [1, 77, 0], &OFFSET_OF, &[]),
    path("std::pin::pin", [1, 68, 0], &PIN, &[]),
    path("std::ptr::addr_of", [1, 51, 0], &ADDR_OF, &[]),
    path("std::ptr::addr_of_mut", [1, 51, 0], &ADDR_OF_MUT, &[]),
    path("std::task::ready", [1, 64, 0], &READY, &[]),
];

impl StandardMacroCatalog {
    pub(super) fn paths() -> &'static [StandardMacroPath] {
        STANDARD_MACRO_PATHS
    }
}

// Experimental paths are excluded until their public APIs stabilize.
#[cfg(test)]
const EXCLUDED_UNSTABLE_PATHS: &[&str] = &[
    "core::assert_unsafe_precondition",
    "core::concat_bytes",
    "core::const_format_args",
    "core::gca",
    "core::log_syntax",
    "core::offload",
    "core::pattern_type",
    "core::test_binder_constraints",
    "core::trace_macros",
    "core::view_type",
    "core::arch::return_address",
    "std::concat_bytes",
    "std::const_format_args",
    "std::gca",
    "std::hash_map",
    "std::log_syntax",
    "std::trace_macros",
    "std::arch::is_arm_feature_detected",
    "std::arch::is_mips64_feature_detected",
    "std::arch::is_mips_feature_detected",
    "std::arch::is_powerpc64_feature_detected",
    "std::arch::is_powerpc_feature_detected",
];

#[cfg(test)]
impl StandardMacroCatalog {
    pub(super) fn excluded_unstable_paths() -> &'static [&'static str] {
        EXCLUDED_UNSTABLE_PATHS
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use cop_syntax::MacroInputLimit;

    use super::StandardMacroCatalog;

    const RUST_1_100_1_PATHS: &str = include_str!("rust-1.100.1-macro-paths.txt");

    #[test]
    fn matches_the_audited_release_and_its_exclusions() {
        let expected: BTreeMap<_, _> = RUST_1_100_1_PATHS
            .lines()
            .map(|line| line.split_once(' ').expect("path and stability"))
            .collect();
        let mut actual = BTreeMap::new();
        for record in StandardMacroCatalog::paths() {
            let [major, minor, patch] = record.stable_since;
            assert!(actual
                .insert(record.path, format!("{major}.{minor}.{patch}"))
                .is_none());
        }
        for path in StandardMacroCatalog::excluded_unstable_paths() {
            assert!(actual.insert(path, "unstable".to_owned()).is_none());
        }
        assert_eq!(
            actual
                .iter()
                .map(|(&path, version)| (path, version.as_str()))
                .collect::<BTreeMap<_, _>>(),
            expected
        );
    }

    #[test]
    fn gates_paths_on_release_and_architecture() {
        let lookup = |path| {
            StandardMacroCatalog::paths()
                .iter()
                .find(|entry| entry.path == path)
                .unwrap()
        };
        assert!(StandardMacroCatalog::available(
            lookup("core::assert"),
            [1, 37, 0],
            None
        ));
        assert!(!StandardMacroCatalog::available(
            lookup("std::assert"),
            [1, 37, 0],
            None
        ));
        assert!(!StandardMacroCatalog::available(
            lookup("core::cfg_select"),
            [1, 94, 0],
            None
        ));
        assert!(StandardMacroCatalog::available(
            lookup("core::cfg_select"),
            [1, 95, 0],
            None
        ));
        let riscv = lookup("std::arch::is_riscv_feature_detected");
        assert!(StandardMacroCatalog::available(
            riscv,
            [1, 100, 1],
            Some("riscv64")
        ));
        assert!(!StandardMacroCatalog::available(
            riscv,
            [1, 100, 1],
            Some("x86_64")
        ));
        assert!(!StandardMacroCatalog::available(
            riscv,
            [1, 77, 0],
            Some("riscv64")
        ));
        assert_eq!(
            StandardMacroCatalog::unavailability(riscv, [1, 77, 0], Some("riscv64")),
            Some(MacroInputLimit::CompilerVersion)
        );
        assert_eq!(
            StandardMacroCatalog::unavailability(riscv, [1, 100, 1], Some("x86_64")),
            Some(MacroInputLimit::Target)
        );
    }

    #[test]
    fn records_shared_identities_and_different_path_stability() {
        let lookup = |path| {
            StandardMacroCatalog::paths()
                .iter()
                .find(|entry| entry.path == path)
                .unwrap()
        };
        let core = lookup("core::assert");
        let standard = lookup("std::assert");
        assert!(core.identity == standard.identity);
        assert_ne!(core.stable_since, standard.stable_since);
        assert_eq!(
            lookup("core::try").identity.deprecated_since,
            Some([1, 39, 0])
        );
        assert_eq!(
            lookup("std::arch::is_riscv_feature_detected").architectures,
            ["riscv32", "riscv64"]
        );
        assert_eq!(
            lookup("std::arch::is_aarch64_feature_detected")
                .identity
                .canonical_path,
            "std::arch::is_aarch64_feature_detected"
        );
        assert_eq!(
            lookup("std::is_x86_feature_detected")
                .identity
                .canonical_path,
            "std::arch::is_x86_feature_detected"
        );
    }
}

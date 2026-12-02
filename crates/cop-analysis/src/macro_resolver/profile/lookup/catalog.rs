use cop_syntax::{AssemblyMacroKind, MacroSyntaxProfile};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum MacroSyntaxSupport {
    Parsed(MacroSyntaxProfile),
    Opaque(&'static str),
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum PreludeAvailability {
    None,
    Core,
    CoreWithNoImplicitPrelude,
    Standard,
    CoreAndStandard,
    CoreAndStandardWithNoImplicitPrelude,
}

impl PreludeAvailability {
    pub(super) const fn includes_core(self) -> bool {
        matches!(
            self,
            Self::Core
                | Self::CoreWithNoImplicitPrelude
                | Self::CoreAndStandard
                | Self::CoreAndStandardWithNoImplicitPrelude
        )
    }

    pub(super) const fn includes_standard(self) -> bool {
        matches!(
            self,
            Self::Standard | Self::CoreAndStandard | Self::CoreAndStandardWithNoImplicitPrelude
        )
    }

    pub(super) const fn available_with_no_implicit_prelude(self) -> bool {
        matches!(
            self,
            Self::CoreWithNoImplicitPrelude | Self::CoreAndStandardWithNoImplicitPrelude
        )
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum MacroExpansionImpact {
    Expression,
    EnvironmentRead,
    FileRead,
    SourceExpansion,
    ItemDeclaration,
    ExpressionInspection,
    LiteralExpansion,
    TokenStringification,
    Assembly,
}

pub(super) struct StandardMacroRecord {
    pub(super) path: &'static str,
    pub(super) stable_since: &'static str,
    pub(super) syntax: MacroSyntaxSupport,
    pub(super) prelude: PreludeAvailability,
    pub(super) expansion: MacroExpansionImpact,
}

const fn parsed(
    path: &'static str,
    profile: MacroSyntaxProfile,
    stable_since: &'static str,
    prelude: PreludeAvailability,
    expansion: MacroExpansionImpact,
) -> StandardMacroRecord {
    StandardMacroRecord {
        path,
        stable_since,
        syntax: MacroSyntaxSupport::Parsed(profile),
        prelude,
        expansion,
    }
}

const fn opaque(
    path: &'static str,
    stable_since: &'static str,
    reason: &'static str,
    expansion: MacroExpansionImpact,
) -> StandardMacroRecord {
    StandardMacroRecord {
        path,
        stable_since,
        syntax: MacroSyntaxSupport::Opaque(reason),
        prelude: PreludeAvailability::None,
        expansion,
    }
}

pub(super) const STANDARD_MACRO_RECORDS: &[StandardMacroRecord] = &[
    parsed(
        "std::assert",
        MacroSyntaxProfile::Assert,
        "1.0.0",
        PreludeAvailability::CoreAndStandardWithNoImplicitPrelude,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "std::assert_eq",
        MacroSyntaxProfile::AssertEq,
        "1.0.0",
        PreludeAvailability::CoreAndStandard,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "std::assert_ne",
        MacroSyntaxProfile::AssertNe,
        "1.13.0",
        PreludeAvailability::CoreAndStandard,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "std::matches",
        MacroSyntaxProfile::Matches,
        "1.42.0",
        PreludeAvailability::CoreAndStandard,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "std::env",
        MacroSyntaxProfile::Env,
        "1.0.0",
        PreludeAvailability::CoreAndStandardWithNoImplicitPrelude,
        MacroExpansionImpact::EnvironmentRead,
    ),
    parsed(
        "std::format",
        MacroSyntaxProfile::Format,
        "1.0.0",
        PreludeAvailability::Standard,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "std::panic",
        MacroSyntaxProfile::Panic,
        "1.0.0",
        PreludeAvailability::CoreAndStandardWithNoImplicitPrelude,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "std::println",
        MacroSyntaxProfile::FormatLine,
        "1.0.0",
        PreludeAvailability::Standard,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "std::eprintln",
        MacroSyntaxProfile::FormatLine,
        "1.19.0",
        PreludeAvailability::Standard,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "std::debug_assert",
        MacroSyntaxProfile::Assert,
        "1.0.0",
        PreludeAvailability::CoreAndStandard,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "std::debug_assert_eq",
        MacroSyntaxProfile::AssertEq,
        "1.0.0",
        PreludeAvailability::CoreAndStandard,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "std::debug_assert_ne",
        MacroSyntaxProfile::AssertNe,
        "1.13.0",
        PreludeAvailability::CoreAndStandard,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "std::format_args",
        MacroSyntaxProfile::Format,
        "1.0.0",
        PreludeAvailability::CoreAndStandardWithNoImplicitPrelude,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "std::print",
        MacroSyntaxProfile::Format,
        "1.0.0",
        PreludeAvailability::Standard,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "std::eprint",
        MacroSyntaxProfile::Format,
        "1.19.0",
        PreludeAvailability::Standard,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "std::write",
        MacroSyntaxProfile::Write,
        "1.0.0",
        PreludeAvailability::CoreAndStandard,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "std::writeln",
        MacroSyntaxProfile::Write,
        "1.0.0",
        PreludeAvailability::CoreAndStandard,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "std::vec",
        MacroSyntaxProfile::Vec,
        "1.0.0",
        PreludeAvailability::Standard,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "std::ptr::addr_of",
        MacroSyntaxProfile::SingleExpression,
        "1.51.0",
        PreludeAvailability::None,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "std::ptr::addr_of_mut",
        MacroSyntaxProfile::SingleExpression,
        "1.51.0",
        PreludeAvailability::None,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "std::mem::offset_of",
        MacroSyntaxProfile::OffsetOf,
        "1.77.0",
        PreludeAvailability::None,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "std::option_env",
        MacroSyntaxProfile::StringLiteral,
        "1.30.0",
        PreludeAvailability::CoreAndStandardWithNoImplicitPrelude,
        MacroExpansionImpact::EnvironmentRead,
    ),
    parsed(
        "std::include_str",
        MacroSyntaxProfile::StringLiteral,
        "1.0.0",
        PreludeAvailability::CoreAndStandardWithNoImplicitPrelude,
        MacroExpansionImpact::FileRead,
    ),
    parsed(
        "std::include_bytes",
        MacroSyntaxProfile::StringLiteral,
        "1.0.0",
        PreludeAvailability::CoreAndStandardWithNoImplicitPrelude,
        MacroExpansionImpact::FileRead,
    ),
    parsed(
        "core::assert",
        MacroSyntaxProfile::Assert,
        "1.6.0",
        PreludeAvailability::CoreWithNoImplicitPrelude,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "core::assert_eq",
        MacroSyntaxProfile::AssertEq,
        "1.6.0",
        PreludeAvailability::Core,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "core::assert_ne",
        MacroSyntaxProfile::AssertNe,
        "1.13.0",
        PreludeAvailability::Core,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "core::debug_assert",
        MacroSyntaxProfile::Assert,
        "1.6.0",
        PreludeAvailability::Core,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "core::debug_assert_eq",
        MacroSyntaxProfile::AssertEq,
        "1.6.0",
        PreludeAvailability::Core,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "core::debug_assert_ne",
        MacroSyntaxProfile::AssertNe,
        "1.13.0",
        PreludeAvailability::Core,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "core::matches",
        MacroSyntaxProfile::Matches,
        "1.42.0",
        PreludeAvailability::Core,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "core::panic",
        MacroSyntaxProfile::Panic,
        "1.0.0",
        PreludeAvailability::CoreWithNoImplicitPrelude,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "core::write",
        MacroSyntaxProfile::Write,
        "1.0.0",
        PreludeAvailability::Core,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "core::writeln",
        MacroSyntaxProfile::Write,
        "1.0.0",
        PreludeAvailability::Core,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "core::ptr::addr_of",
        MacroSyntaxProfile::SingleExpression,
        "1.51.0",
        PreludeAvailability::None,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "core::ptr::addr_of_mut",
        MacroSyntaxProfile::SingleExpression,
        "1.51.0",
        PreludeAvailability::None,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "core::mem::offset_of",
        MacroSyntaxProfile::OffsetOf,
        "1.77.0",
        PreludeAvailability::None,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "core::format_args",
        MacroSyntaxProfile::Format,
        "1.0.0",
        PreludeAvailability::CoreWithNoImplicitPrelude,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "core::option_env",
        MacroSyntaxProfile::StringLiteral,
        "1.30.0",
        PreludeAvailability::CoreWithNoImplicitPrelude,
        MacroExpansionImpact::EnvironmentRead,
    ),
    parsed(
        "core::include_str",
        MacroSyntaxProfile::StringLiteral,
        "1.0.0",
        PreludeAvailability::CoreWithNoImplicitPrelude,
        MacroExpansionImpact::FileRead,
    ),
    parsed(
        "core::include_bytes",
        MacroSyntaxProfile::StringLiteral,
        "1.0.0",
        PreludeAvailability::CoreWithNoImplicitPrelude,
        MacroExpansionImpact::FileRead,
    ),
    parsed(
        "core::arch::asm",
        MacroSyntaxProfile::Assembly(AssemblyMacroKind::Inline),
        "1.59.0",
        PreludeAvailability::None,
        MacroExpansionImpact::Assembly,
    ),
    parsed(
        "core::arch::global_asm",
        MacroSyntaxProfile::Assembly(AssemblyMacroKind::Global),
        "1.59.0",
        PreludeAvailability::None,
        MacroExpansionImpact::Assembly,
    ),
    parsed(
        "core::arch::naked_asm",
        MacroSyntaxProfile::Assembly(AssemblyMacroKind::Naked),
        "1.88.0",
        PreludeAvailability::None,
        MacroExpansionImpact::Assembly,
    ),
    parsed(
        "std::arch::asm",
        MacroSyntaxProfile::Assembly(AssemblyMacroKind::Inline),
        "1.59.0",
        PreludeAvailability::None,
        MacroExpansionImpact::Assembly,
    ),
    parsed(
        "std::arch::global_asm",
        MacroSyntaxProfile::Assembly(AssemblyMacroKind::Global),
        "1.59.0",
        PreludeAvailability::None,
        MacroExpansionImpact::Assembly,
    ),
    parsed(
        "std::arch::naked_asm",
        MacroSyntaxProfile::Assembly(AssemblyMacroKind::Naked),
        "1.88.0",
        PreludeAvailability::None,
        MacroExpansionImpact::Assembly,
    ),
    parsed(
        "alloc::format",
        MacroSyntaxProfile::Format,
        "1.0.0",
        PreludeAvailability::None,
        MacroExpansionImpact::Expression,
    ),
    parsed(
        "alloc::vec",
        MacroSyntaxProfile::Vec,
        "1.0.0",
        PreludeAvailability::None,
        MacroExpansionImpact::Expression,
    ),
    opaque(
        "std::include",
        "1.0.0",
        "source expansion can add arbitrary items or modules",
        MacroExpansionImpact::SourceExpansion,
    ),
    opaque(
        "core::include",
        "1.0.0",
        "source expansion can add arbitrary items or modules",
        MacroExpansionImpact::SourceExpansion,
    ),
    opaque(
        "std::thread_local",
        "1.0.0",
        "macro expansion declares a static item",
        MacroExpansionImpact::ItemDeclaration,
    ),
    opaque(
        "std::dbg",
        "1.32.0",
        "the zero or one expression forms are not yet covered",
        MacroExpansionImpact::ExpressionInspection,
    ),
    opaque(
        "std::concat",
        "1.0.0",
        "literal interpolation tokens are not covered by a dedicated profile",
        MacroExpansionImpact::LiteralExpansion,
    ),
    opaque(
        "std::stringify",
        "1.0.0",
        "stringified tokens can contain references that are not represented in the AST",
        MacroExpansionImpact::TokenStringification,
    ),
];

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{
        AssemblyMacroKind, MacroExpansionImpact, MacroSyntaxProfile, MacroSyntaxSupport,
        PreludeAvailability, STANDARD_MACRO_RECORDS,
    };

    struct ExpectedAssemblyRecord {
        path: &'static str,
        profile: MacroSyntaxProfile,
        stable_since: &'static str,
    }

    #[test]
    fn catalog_records_are_unique_and_have_complete_audit_metadata() {
        let mut paths = BTreeSet::new();
        for record in STANDARD_MACRO_RECORDS {
            assert!(
                paths.insert(record.path),
                "duplicate macro path: {}",
                record.path
            );
            assert!(!record.stable_since.is_empty(), "{}", record.path);
            match record.syntax {
                MacroSyntaxSupport::Parsed(_) => {
                    assert!(record.expansion != MacroExpansionImpact::SourceExpansion)
                }
                MacroSyntaxSupport::Opaque(reason) => {
                    assert!(!reason.is_empty(), "{}", record.path)
                }
            }
        }
    }

    #[test]
    fn assembly_macro_records_have_expected_profiles_and_stability() {
        let expected = [
            ExpectedAssemblyRecord {
                path: "core::arch::asm",
                profile: MacroSyntaxProfile::Assembly(AssemblyMacroKind::Inline),
                stable_since: "1.59.0",
            },
            ExpectedAssemblyRecord {
                path: "core::arch::global_asm",
                profile: MacroSyntaxProfile::Assembly(AssemblyMacroKind::Global),
                stable_since: "1.59.0",
            },
            ExpectedAssemblyRecord {
                path: "core::arch::naked_asm",
                profile: MacroSyntaxProfile::Assembly(AssemblyMacroKind::Naked),
                stable_since: "1.88.0",
            },
            ExpectedAssemblyRecord {
                path: "std::arch::asm",
                profile: MacroSyntaxProfile::Assembly(AssemblyMacroKind::Inline),
                stable_since: "1.59.0",
            },
            ExpectedAssemblyRecord {
                path: "std::arch::global_asm",
                profile: MacroSyntaxProfile::Assembly(AssemblyMacroKind::Global),
                stable_since: "1.59.0",
            },
            ExpectedAssemblyRecord {
                path: "std::arch::naked_asm",
                profile: MacroSyntaxProfile::Assembly(AssemblyMacroKind::Naked),
                stable_since: "1.88.0",
            },
        ];
        for expected in expected {
            let record = STANDARD_MACRO_RECORDS
                .iter()
                .find(|record| record.path == expected.path)
                .expect("assembly macro catalog record");
            assert!(record.syntax == MacroSyntaxSupport::Parsed(expected.profile));
            assert_eq!(record.stable_since, expected.stable_since);
            assert!(record.prelude == PreludeAvailability::None);
            assert!(record.expansion == MacroExpansionImpact::Assembly);
        }
    }
}

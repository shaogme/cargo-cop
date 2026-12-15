# cargo-cop

[![CI](https://github.com/shaogme/cargo-cop/actions/workflows/ci.yml/badge.svg)](https://github.com/shaogme/cargo-cop/actions/workflows/ci.yml)

[简体中文](README_CN.md)

`cargo-cop` is a static checker for Rust source code. It checks selected Cargo packages and targets against repository conventions, including module layout, visibility, declaration order, imports, and source structure.

The project provides 24 configurable rules, human-readable and JSON reports, and English and Simplified Chinese rule descriptions and diagnostic messages. It can run as the `cargo-cop` executable or as the `cargo cop` Cargo subcommand.

## What it checks

- Cargo packages, targets, features, and target-specific `cfg` conditions.
- Rust module files discovered from crate roots, including inline modules, out-of-line modules, and `#[path]` attributes.
- Source conventions represented by the rule catalog below.
- Human-readable or JSON diagnostics, with stable rule IDs and source locations.

`cargo-cop` uses its own lexer, parser, module analysis, and symbol index. It first parses structure and configures modules and `cfg` for each target, then resolves macro identities before reparsing input with explicit bindings. Call-visible textual definitions in the same crate take precedence over same-named standard macros; local definitions made visible through `macro_export`, `use` aliases/re-exports, and `macro_use` are also bound by source-definition identity. For selected workspace packages, exported declarative macros and resolvable public re-exports can provide matcher definitions to dependent packages. Unselected workspace packages and registry or git dependencies do not provide source definitions. The scanner matches the declared input but does not expand the transcriber or add generated items to analysis. The matcher recognizes the Rust Reference fragment specifiers and supports exact tokens, delimiter groups, and repetitions; captures retain their occurrence structure and original source ranges. When the parser cannot determine a fragment boundary safely, it reports limited coverage instead of falling back to a same-named standard macro. The standard-library catalog gates paths by the active `rustc` release and target architecture, and keeps known but unavailable paths distinct from unknown macros. Standard macros can resolve through explicit paths, crate or module aliases, renamed imports, and visible in-crate re-exports. Standalone `cop-syntax` callers provide identity-resolved `MacroProfileBinding` values, including a `MacroMatcherBinding` and definition edition for a matcher; the syntax crate does not resolve names, scopes, or imports. Status distinguishes known-but-limited definitions, no matching arm, local ambiguity, budget exhaustion, invalid or limited captures, and successful matches.

Parsing macro input grammar does not mean macro expansion, compilation, or type checking succeeds. A local matcher match records source captures only; the transcriber stays opaque, and captured items do not contribute modules, macro definitions, or crate-level symbols. Supported captures are parsed at their original source ranges. Invalid capture grammar and unsupported capture syntax are reported separately and do not erase a successful arm match. No-arm, unsupported definition, locally ambiguous call, and budget-exhausted outcomes are also distinct. `env!` and `option_env!` validate string-literal inputs without reading environment variables. `include_str!` and `include_bytes!` parse their documented path expressions without reading files. `include!` reports its source-expansion limitation. `thread_local!` analyzes the written declarations without synthesizing generated wrappers or methods. `cfg!` records a bare predicate result without removing code; `cfg_select!` analyzes reachable expression or item payloads in target-specific branch order after removing an outer payload brace group as rustc does. Assembly parsing covers supported Rust input fragments but does not validate instructions, registers, target architectures, safety, or rustc-specific restrictions. The tool does not expand or execute macros and does not replace `rustc` or Clippy.

### Migrating associated arguments in `cop-syntax`

Match `GenericArgumentSyntax::Associated { head, operator, relation, bounds }` instead of `AssociatedType` or `AssociatedConst`. For example, `Iterator<Item: Copy>` uses `AssociatedRelationSyntax::Bounds`, while `Iterator<Item = u8>` uses `TypeEq`. `ConstEq` stores a byte range for a syntactic constant, not a guess based on a name. Visit optional GAT arguments in `head.arguments()` before the right-hand side. Use `PathSegmentSyntax::positional_arguments()` when binding positional parameters. Ranges are half-open UTF-8 byte offsets. This is a breaking change to the AST, not to CLI JSON.

## Development tests

The external macro acceptance tests use a separate locked fixture so workspace dependency updates do not change which macro versions are tested. On a fresh Cargo cache, fetch the fixture once before running the workspace tests:

```sh
cargo fetch --locked --manifest-path crates/cargo-cop/tests/fixtures/external-macros/Cargo.toml
cargo test --workspace --locked
```

## Requirements

- Rust and Cargo 1.91 or later (the workspace MSRV is Rust 1.91).
- `cargo` and `rustc` available on `PATH`.

At runtime the tool queries Cargo metadata and Rust target `cfg` information. It does not build the inspected package or its dependencies.

`#[cfg(...)]` controls source availability. Confirmed built-in, `core::cfg!`, and `std::cfg!` calls are boolean expressions: their values are recorded without removing code, so both branches of `if cfg!(...)` remain in normal analysis. `cfg_select!` analyzes payloads in first-matching-branch order. The tool does not execute build scripts, so custom cfg values injected by a build script must be supplied with repeated `--cfg name` or `--cfg 'name="value"'` options, or with `[[cfg]]` entries in the config file. An unprovided custom value remains Unknown.

Source evaluation distinguishes absence from lack of evidence. For example, on Rust 1.100 built-in targets, `target_has_atomic = "ptr"` is true on x86-64 Linux but false on `thumbv6m-none-eabi`, even though the latter reports the corresponding atomic alignment. Absence implies false only for exhaustively reported forms. The baseline probe does not establish the actual build’s `target_feature`, `debug_assertions`, or `panic` settings. See [configuration](docs/config.md#evidence-for-built-in-cfg).

## Install

```sh
cargo install cargo-cop
```

To install a prebuilt release with [cargo-binstall](https://github.com/cargo-bins/cargo-binstall):

```sh
cargo binstall cargo-cop
```

### Install in GitHub Actions

Use this action in a workflow to download and install the latest prebuilt release by default:

```yaml
steps:
  - uses: actions/checkout@main
  - uses: shaogme/cargo-cop@main
  - run: cargo cop
```

`version` defaults to `latest`; set it to a cargo-cop release to install a specific version. The version may include or omit the `v` prefix. `from-source` defaults to `false`; set it to `true` to build the selected release tag from source. The action installs the stable Rust toolchain for source builds. To install a pinned prebuilt release:

```yaml
steps:
  - uses: actions/checkout@main
  - uses: shaogme/cargo-cop@main
    with:
      version: 0.3.27
  - run: cargo cop --workspace
```

To build that version from source:

```yaml
steps:
  - uses: actions/checkout@main
  - uses: shaogme/cargo-cop@main
    with:
      version: 0.3.27
      from-source: true
  - run: cargo cop --workspace
```

The action adds its installation directory to `PATH` for subsequent steps and exposes the installed version through its `version` output.

After installation, use either `cargo-cop` directly or `cargo cop`:

```sh
cargo-cop --workspace
cargo cop --workspace
```

Both entry points accept the same options and return the same scan exit codes.

## Quick start

Run from the repository or project you want to inspect:

```sh
cargo cop
```

To inspect this repository from its checkout without installing the binary:

```sh
cargo run -p cargo-cop -- --manifest-path Cargo.toml --workspace
```

Select packages, targets, or an output format as needed:

```sh
cargo cop --manifest-path path/to/Cargo.toml --workspace
cargo cop --manifest-path path/to/Cargo.toml --package my-crate
cargo cop --all-targets --target x86_64-unknown-linux-gnu
cargo cop --target x86_64-pc-windows-msvc --target x86_64-unknown-linux-gnu
cargo cop --features serde,logging --no-default-features
cargo cop --format json > cargo-cop-report.json
```

Browse the rule catalog without selecting or scanning a Cargo package:

```sh
cargo cop --list-rules
cargo cop --explain-rule parameter_limit
cargo cop --list-rules --locale zh-CN --format json
```

When the selected manifest is the workspace root, all workspace member packages are selected by default. A package manifest selects that package by default. Use `--workspace` to scan all workspace members from a package manifest, or repeat `--package` to select specific packages. `--workspace` and `--package` cannot be used together.

By default the tool scans `lib`, `bin`, and `proc-macro` targets. `--all-targets` includes all targets declared in the selected packages, such as examples, tests, benches, and build scripts. Targets with unsatisfied `required-features` are skipped.

## Command-line options

| Option | Description |
| --- | --- |
| `--manifest-path <PATH>` | Cargo manifest to inspect. Defaults to `Cargo.toml` in the current directory. |
| `--workspace` | Select all workspace member packages. Conflicts with `--package`. |
| `-p, --package <NAME>` | Select a workspace package; repeat to select multiple packages. |
| `--target <TRIPLE>` | Target triple for target-dependent analysis; repeat to scan multiple platforms. `host` selects the host triple. |
| `--features <LIST>` | Enable comma-separated package features; the option may be repeated. `PACKAGE/FEATURE` may qualify a feature. |
| `--cfg <CFG>` | Provide a custom cfg flag (for example `custom_mode`) or key/value (for example `custom_mode="fast"`); repeat the option as needed. |
| `--all-features` | Enable all features for selected root packages. |
| `--offline` | Resolve third-party macro identities without network access. Missing cached metadata leaves those identities unresolved. |
| `--no-default-features` | Disable default features for selected root packages. |
| `--all-targets` | Include every Cargo target declared by selected packages. |
| `--config <PATH>` | Read this TOML configuration instead of automatically discovered configuration. Relative paths are based on the current directory. |
| `--locale <TAG>` | Select diagnostic language. Valid English and Chinese language tags, including regional variants, resolve to the compiled `en-US` or `zh-CN` catalog. |
| `--format human\|json` | Choose human-readable or JSON output. Defaults to `human`. |
| `--list-rules` | List all rule IDs, summaries, and built-in defaults without scanning a project. |
| `--explain-rule <ID>` | Show the full description and configuration options for one rule without scanning a project. |
| `--disable-rule <ID>` | Disable a rule; may be repeated. |
| `--severity <ID=warning\|error>` | Override a rule's severity; may be repeated. |
| `-h, --help` | Print command help. |

| `-V, --version` | Print the tool version. |

Third-party macro profiles use an additional full Cargo metadata resolution query. It can access the registry index; the query uses `--locked` so it cannot update `Cargo.lock`, but `--locked` does not prevent network access. Use `--offline` to keep this query offline. If resolution fails, source analysis continues without applying third-party profiles that need the missing identity.

`--list-rules` and `--explain-rule` are mutually exclusive and cannot be combined with scan-selection or configuration-override options. They can be combined with `--format` and `--locale`. Rule queries use the CLI or environment locale and do not read project configuration, discover a workspace, or query Cargo metadata. Their default values describe the built-in defaults. Rule-catalog JSON uses schema version `1`, separate from diagnostic JSON schema version `5`.

JSON schema 5 accepts additional analysis issue codes. In particular, `analysis:macro_expansion_limited` means the input was parsed, but expansion effects or feature availability could not be fully modeled. It does not mean the input is opaque. File values read by `include_str!` or `include_bytes!` do not by themselves make the scan partial.

Target triple selection precedence is one or more CLI `--target` values (which replace the configured list), `scan.target_triples`, `CARGO_BUILD_TARGET`, Cargo's `build.target` setting, then the Rust host triple. Proc-macro and build-script targets use only the host triple and share one host analysis context. Cross-platform selection queries Cargo metadata and `rustc --print cfg`; it does not compile the project or require the target standard library to be installed. Build scripts are not executed, so their custom cfg values must be declared explicitly with `--cfg` or `[[cfg]]`.

Feature selection follows Cargo feature definitions for selected packages, including default features, optional dependencies, and workspace package feature propagation. The `--features` option replaces the configured feature list when supplied.

Cargo dependency conditions are evaluated on the requesting unit's platform. A normal or development dependency of a cross-compiled target uses the requested target, even if it provides a proc macro. The proc macro's own dependencies and build-script dependencies use the host. A dependency still has to pass its kind and optional-feature checks. The unfiltered Cargo graph is used for package identity, not to decide which declarations are active.

**Compatibility change:** `--cfg` and `[[cfg]]` configure Rust source only. They no longer activate `[target.'cfg(...)'.dependencies]`. Source `cfg(test)`, `cfg(proc_macro)` and package features are not inputs to that table either. When a predicate depends on unverified facts (for example a custom flag or an unmodeled compiler option), `analysis:unknown_cfg` names the dependency as Rust sees it and reports the normalized predicate in `cfg_condition`, not the dependency key.

## Rules

All rules are enabled by default and use `error` severity unless configured otherwise. Use [`--list-rules`](#command-line-options) and [`--explain-rule <ID>`](#command-line-options) to browse rule descriptions. See [Configuration](docs/config.md) for settings and overrides.

| Rule ID | Check |
| --- | --- |
| `module_file_layout` | An out-of-line child module file must not use the `mod.rs` layout. Crate roots are exempt. |
| `no_lint_relaxation` | Reject `allow` lint attributes, including `cfg_attr` attributes that inject `allow`. |
| `item_spacing` | Enforce blank-line spacing between adjacent structs, enums, unions, type aliases, traits, constants, statics, functions, and impl blocks in an item scope. All other checked pairs require one blank line, including impl blocks next to any listed kind; consecutive constants, statics, or type aliases of the same kind allow zero or one blank line. `const fn` items follow the function rule. |
| `child_module_visibility` | Child modules are private by default. `pub` and `pub(crate)` are allowed only for modules containing nested modules, `use` items with private, `pub`, or `pub(crate)` visibility, `macro_rules!` definitions, type aliases, structs, enums, traits, unions, constants, or statics. |
| `no_parent_path_attribute` | An external module's `#[path]` attribute must not contain a `..` path component, including paths nested in `cfg_attr`. |
| `no_parent_private_dependency` | A child module must not resolve an explicit `super::`/`crate::` path to a private ancestor item. |
| `child_module_line_count` | Each out-of-line child-module file may contain at most 800 effective code lines. Files without direct out-of-line child modules must also contain at least 70. Blank lines, comments, and `#[cfg(test)]` code are excluded. |
| `impl_locality` | An inherent impl may target only a repository type defined in the same source file. This includes local structs, enums, and unions declared inside functions, closures, or nested blocks, plus aliases that resolve to those types. Targets defined in another file, external types, and primitive types are reported. |
| `trait_impl_locality` | A trait impl must share the analysis context and module namespace of its repository-defined ownership type. Local block items can provide the ownership anchor. For external traits, the first local nominal type in `Self` and then the trait's type arguments is the ownership anchor when it satisfies orphan-rule ordering; aliases are expanded with generic arguments and defaults. Fundamental wrappers such as references, `Box`, and resolved `Pin` expose their type arguments, while ordinary external wrappers such as `Vec` do not. A local trait still falls back to its own definition module when `Self` is external or primitive, except that a `pub trait Sealed` in a direct private inline child module of the current impl module does not trigger a trait definition scope diagnostic for an external target. This exception does not apply to modules with other visibilities, out-of-line child modules, or deeper nested modules. The ownership check for repository-defined targets still applies. Structural `Self` targets are skipped. Known standard library traits are resolved using the target edition, std/core prelude, and module-scoped `no_implicit_prelude`; known standard library non-traits in the impl trait position produce an analysis warning. Uncatalogued external paths remain opaque. Unresolved type or alias information that affects the anchor produces an analysis warning. |
| `private_fields_for_behavior_types` | Fields of a module-level or block-level struct, enum, or union with an impl block must be private. Alias-targeted impls count for their nominal type. |
| `unnecessary_pub_crate` | A `pub(crate)` item or associated item is retained when an outside reference or a retained crate-visible API's visible type interface requires it. Dependencies propagate through signatures, constraints, aliases, visible fields, enum payloads, and supported foreign items; function bodies and private fields do not count. Unresolved syntax and macro invocations are handled conservatively. |
| `child_public_free_functions` | Free functions in child modules must be private. |
| `declaration_before_use` | A named declaration must precede references to it within the applicable source scope. |
| `parameter_limit` | Functions, methods, and closures may have at most five parameters; function items with an `extern` modifier are exempt. Closures inside extern functions remain subject to the limit. |
| `tuple_arity` | Tuple types and expressions may have at most two elements. |
| `no_inline_qualified_path` | Report code paths rooted at a crate name available to the current target, including dependencies and the package library linked into targets such as integration tests; also report explicit `crate::`, `self::`, or `super::` roots. Import the required names before use. |
| `no_glob_imports` | Reject every supported glob leaf in a parsed `use` tree, including nested, block-level, and visibility-qualified imports. In `Option::{self, *}`, the glob inherits the `Option` path and only the star is highlighted; `Option::{}` imports nothing. `*` hides imported names and may broaden macro candidates, making macro identity resolution and static analysis uncertain; prefer explicit imports. |
| `merge_common_prefix_imports` | Merge imports that share a path prefix and have matching visibility and effective `cfg` conditions; module-scope imports need not be adjacent. |
| `extern_crate_at_scope_start` | Keep module-scope `extern crate` declarations at the start of each module scope. |
| `imports_at_scope_start` | Place module-scope `use` declarations after out-of-line modules and before other items; keep block imports before other statements. |
| `out_of_line_modules_at_scope_start` | Keep out-of-line modules together after `extern crate` declarations and before `use` declarations and other items. |
| `use_group_spacing` | Order module-scope use groups by visibility (`pub`, restricted, `pub(super)`, private), keep each effective `cfg` condition contiguous within its visibility group, and use exactly one blank line at visibility or `cfg` boundaries. Non-use nodes break a group; blocks are checked independently. |
| `cfg_inside_use_tree` | Put `cfg` attributes on a complete `use` item, not inside a braced use tree. |
| `no_pub_in_visibility` | Do not use explicit `pub(in path)` visibility; use private, `pub(crate)`, or `pub(super)` visibility where appropriate. |

Rule IDs are stable configuration keys. Tool errors and analysis issues are not rules and cannot be disabled with `--disable-rule`.

Module-scope order example:

```rust
extern crate legacy_dep as legacy;

mod alpha;

use crate::alpha::Alpha;
use legacy::Thing;

fn run() {}
```

## Reports and exit codes

Human output contains one diagnostic per line followed by a summary. JSON output has schema version `5` and includes the locale, scan status, summary counts, and diagnostics. Each diagnostic includes its kind, severity, rule or issue code, package, Cargo target name, target kind, target triple, source path and span where available, a pre-rendered localized message, optional detail, and optional namespace or `cfg` condition.

| Exit code | Meaning |
| --- | --- |
| `0` | No error diagnostics and no incomplete scan. Warnings may be present or suppressed. |
| `1` | At least one error-severity diagnostic was found in a complete or partial scan. |
| `2` | The scan is incomplete, or an input, configuration, Cargo, I/O, or output error occurred. |

An analysis warning can mark the scan `partial`; this alone does not make the exit code nonzero. An analysis error or tool error marks the scan incomplete. A rule's severity can be lowered to `warning`, but warnings are only hidden when `allow_warnings = true` is set in the configuration; hidden warnings are counted in `summary.suppressed_warnings`.

The default diagnostic language is selected from `LC_ALL`, `LC_MESSAGES`, and `LANG` in that order. Chinese is selected only when the selected locale identifies the `zh` language; other locales, including `C` and `POSIX`, use English. If no environment locale can be identified, English is used. `--locale` overrides the environment and configured locale; `[i18n].locale` overrides the environment. Runtime locale-tag fallback accepts supported English and Chinese regional tags and resolves them to the catalogs compiled into this workspace: `en-US` and Simplified Chinese `zh-CN`. Explicit tags for other languages remain unsupported.

## Configuration

The automatically discovered file is `cargo-cop.toml` at the workspace root. An explicit `--config` file replaces automatic discovery; files are not merged. With no configuration file, built-in defaults apply.

See the full [English configuration guide](docs/config.md) or [中文配置说明](docs/config_CN.md). The repository's own `cargo-cop.toml` is a minimal example.

## Workspace architecture

The workspace separates the command-line application from the analysis pipeline:

| Crate | Responsibility |
| --- | --- |
| `cargo-cop` | CLI, configuration and scan orchestration, exit codes. |
| `cop-config` | TOML schema validation, config discovery, and CLI-over-config resolution. |
| `cop-cargo` | Cargo metadata, package and target selection, features, dependencies, and target `cfg`. |
| `cop-cfg` | Shared `cfg` expression parsing, normalization, and three-valued evaluation. |
| `cop-syntax` | Project-owned Rust lexer, syntax tree, parser, and parser coverage status. |
| `cop-analysis` | `cfg` evaluation, module graph discovery, immutable definition/reference facts, path resolution, API dependency and impl-owner indexes, analysis status. |
| `cop-rules` | The 24 source convention rules. |
| `cop-model` | Shared rule IDs, diagnostics, source locations, and scan-status types. |
| `cop-report` | Stable diagnostic ordering and human/JSON rendering. |
| `cop-i18n` | English and Simplified Chinese messages. |

The scan flow is: resolve CLI and configuration → query Cargo metadata → select packages and targets → parse reachable module files → collect definitions and syntax references → resolve references and build immutable indexes → run enabled rules against facts and source locations → sort and render diagnostics. Syntax and layout rules still read the parsed tree for structural checks.

## Development

```sh
cargo fmt --check
cargo clippy -- -D warnings
cargo test
```

The cargo-cop workspace uses Rust 2021 edition and has an MSRV of 1.91. Diagnostic messages are compiled from English and Simplified Chinese catalogs with u18n. Run the full acceptance suite with current stable Rust: tests that inspect the standard `cfg_select!` macro require Rust 1.95 or later. See [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE) for license terms.

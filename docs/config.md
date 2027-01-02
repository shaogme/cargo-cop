# cargo-cop configuration

[简体中文](config_CN.md) · [Project README](../README.md)

`cargo-cop` reads an optional TOML configuration file named `cargo-cop.toml`. Configuration has schema version `4`. Unknown fields, rule IDs, values, and duplicate entries are errors; they are not silently ignored.

## Example

```toml
version = 4
allow_warnings = false

[i18n]
locale = "en-US"

[scan]
targets = "default"
target_triples = ["host"]
features = ["serde", "logging"]
default_features = true
scan_declarative_macro_expansions = false

[[cfg]]
package = "my-crate"
target = "x86_64-unknown-linux-gnu"
name = "custom_mode"
value = "fast"

[rules.no_parent_private_dependency]
enabled = false

[rules.no_glob_imports]
severity = "warning"

[rules.merge_common_prefix_imports]
enabled = true
severity = "warning"

[rules.parameter_limit]
severity = "error"
```

An omitted `[rules.<ID>]` entry keeps that rule enabled at `error` severity. Within a rule table, `enabled` defaults to `true` and `severity` defaults to `error`.

## File discovery and precedence

- Without `--config`, the tool looks for `cargo-cop.toml` at the selected manifest's workspace root. For a standalone package, this is the package directory.
- If no automatically discovered file exists, built-in defaults are used.
- With `--config <PATH>`, only that file is loaded; it does not merge with an automatically discovered file. An explicit path that does not name a regular file is an error.
- A relative `--config` path is resolved from the process's current working directory.
- Command-line settings override matching TOML settings. TOML settings override built-in defaults.
- Configuration settings do not change manifest and package selection. Use CLI options such as `--manifest-path`, `--workspace`, and `--package` for that.

The config file must contain the integer `version = 4`. The top-level fields are `version`, `allow_warnings`, `i18n`, `scan`, `rules`, and `cfg` only. Tables and fields not documented here are rejected. Version 3 files must update the version number to 4 and replace `[scan].target` with a string array named `[scan].target_triples`; the old field is not migrated automatically.

Use [`cargo cop --list-rules`](../README.md#command-line-options) or `cargo cop --explain-rule <ID>` to inspect the built-in rule catalog. These static queries do not read this configuration file or other project configuration; `--locale` or the environment selects their language, and the reported defaults are the built-in defaults.

## Top-level fields

| Field | Type | Default | Meaning |
| --- | --- | --- | --- |
| `version` | integer | Required | Must be `4`. |
| `allow_warnings` | boolean | `false` | When `true`, warning diagnostics are omitted from the diagnostic list and counted in `summary.suppressed_warnings`. Errors remain visible. This applies to rule and analysis warnings. |
| `[i18n].locale` | non-empty string | Environment locale; English unless it identifies the `zh` language | Diagnostic and report language. Use `en-US` or `zh-CN`. CLI `--locale` takes precedence. |
| `[scan].targets` | `"default"` or `"all"` | `"default"` | Select default `lib`/`bin`/`proc-macro` targets, or all declared Cargo targets. CLI `--all-targets` selects `all`. |
| `[scan].target_triples` | array of unique non-empty strings | Unset | One or more target triples; `"host"` selects the host triple. Empty arrays and strings are invalid. Repeated CLI `--target` values replace this list. |
| `[scan].features` | array of unique non-empty strings | `[]` | Features requested for selected root packages. CLI `--features` replaces this list when supplied. |
| `[scan].default_features` | boolean | `true` | Whether selected root packages enable their `default` feature. CLI `--no-default-features` can turn this off. |
| `[scan].scan_declarative_macro_expansions` | boolean | `false` | Whether rules inspect virtual output from local and workspace-provider `macro_rules!` calls. With this off, expansions still contribute symbols and analysis facts, expansion issues remain visible, and separate external module files are scanned normally. |
| `[[cfg]]` | array of tables | `[]` | Source-only cfg values for `cfg!`, `#[cfg]` and `cfg_attr`. Each entry accepts `package`, `target`, `name`, and optional `value`. |
| `[rules.<ID>].enabled` | boolean | `true` | Whether the named rule runs. CLI `--disable-rule <ID>` can turn it off. |
| `[rules.<ID>].severity` | `"warning"` or `"error"` | `"error"` | Severity assigned to diagnostics from the named rule. CLI `--severity ID=LEVEL` takes precedence. |

`[rules]` may contain any of the 30 IDs in the rule catalog below. Each rule table accepts only `enabled` and `severity`. A setting for one rule has no effect on other rules. For example, `[rules.no_glob_imports]` can disable glob import checks or lower their severity.

## Rule IDs

```toml
[rules.module_file_layout]
enabled = true
severity = "error"

[rules.parameter_limit]
enabled = true
severity = "warning"
```

Available IDs:

`module_file_layout`, `no_lint_relaxation`, `item_spacing`, `item_trivia_order`, `child_module_visibility`, `no_parent_path_attribute`, `no_path_attribute_in_src`, `no_parent_private_dependency`, `child_module_line_count`, `crate_root_line_count`, `impl_locality`, `trait_impl_locality`, `private_fields_for_behavior_types`, `private_constants`, `private_statics`, `unnecessary_pub_crate`, `child_public_free_functions`, `declaration_before_use`, `parameter_limit`, `tuple_arity`, `no_inline_qualified_path`, `no_glob_imports`, `merge_common_prefix_imports`, `extern_crate_at_scope_start`, `imports_at_scope_start`, `out_of_line_modules_at_scope_start`, `use_group_spacing`, `cfg_inside_use_tree`, `no_pub_in_visibility`, and `no_member_path_dependencies`.

`crate_root_line_count` limits Cargo `bin`, `lib`, and `proc-macro` crate roots to 600 effective code lines. Custom root paths from `Cargo.toml` are checked too. Blank lines, comments, code disabled for the current configuration, and code inside `#[cfg(test)]` scopes do not count. Other target kinds, including tests, benches, examples, and build scripts, are outside this rule; out-of-line child modules remain checked by `child_module_line_count`.

Rule diagnostics can be disabled or changed to `warning`. Tool errors and analysis issues are not rules, so rule settings cannot hide them. An analysis warning can still make the overall scan status `partial` even when `allow_warnings = true` suppresses it from the printed diagnostic list.

## Scan target and feature behavior

When `[scan].targets` is `"default"`, `cargo-cop` selects `lib`, `bin`, and `proc-macro` targets. `"all"` also selects other targets declared in Cargo metadata, such as examples, tests, benches, and build scripts. Targets whose `required-features` are not enabled are skipped.

Target triple resolution order is:

1. CLI `--target`.
2. `[scan].target_triples`.
3. `CARGO_BUILD_TARGET`.
4. Cargo `build.target` configuration.
5. The host triple reported by `rustc -vV`.

Repeat `--target <TRIPLE>` to scan multiple platforms; one or more CLI values replace the configured list. When no triple is specified, the tool checks `CARGO_BUILD_TARGET`, Cargo's `build.target`, then the host triple. `"host"` can explicitly select the host triple in the list. Proc-macro and build-script targets use only the host triple and share one host analysis context.

Feature requests are resolved using feature definitions and dependency declarations from Cargo metadata. The resolver handles default and all features, optional dependencies, dependency feature requests, target-specific dependencies, and feature propagation among selected workspace packages. Unqualified feature names apply to selected packages that declare them; `PACKAGE/FEATURE` can target a particular selected package. A package-qualified feature must name a selected package.

The CLI `--all-features` option is not a TOML field. Use it when all features should be enabled for a particular run.

Unlike earlier versions, `[[cfg]]` and `--cfg` never choose Cargo dependencies. For example, setting `custom_link` enables `#[cfg(custom_link)]` in source, but does not prove that Cargo selected `[target.'cfg(custom_link)'.dependencies]`. The scanner does not forward these overrides to rustc. Only verified platform facts can prove a manifest predicate; use an optional dependency and Cargo features for feature selection.

In `[[cfg]]`, `name` is the cfg flag or key and `value` is its optional string value. `package` and `target` can be set independently or together; `target` matches either the Cargo target name or target triple. An entry with no scope applies to every selected package/target. Repeated entries can provide multiple values for the same key. Repeat `--cfg name` or `--cfg 'name="value"'` on the CLI; each key provided on the command line replaces all configured values for that key and applies globally. An unprovided custom cfg remains Unknown, emits an `unknown_cfg` warning, and makes the scan status `partial`. The tool does not execute build scripts to discover custom cfg values.

### Evidence for built-in cfg

Each scan queries `rustc --print cfg --target …` by target. A failed probe, malformed output or a missing required field is a tool error, not a reason to fall back to the host. Flags and key/value predicates are distinct. An empty `target_env = ""` is a value; `target_family` may have multiple values or none.

- For built-in targets the scanner treats the value sets of `target_has_atomic = "…"` (stable Rust 1.91 through 1.101) and `target_has_atomic_primitive_alignment = "…"` (stable 1.100 through 1.101) as independently complete. A missing value is false even when the set is empty. Pointer width and alignment are not evidence for compare-and-swap support.
- For custom targets, environments with `RUST_TARGET_PATH`, unaudited compiler versions and nightly, the default CPU does not establish those capabilities. Bare `target_has_atomic`, `target_has_atomic_load_store` and `target_thread_local` stay Unknown.
- Source `feature`, `test` and `proc_macro` come from the compilation unit. If feature propagation is incomplete, enabled features remain known but missing ones are uncertain. The probe does not forward project rustflags or use baseline defaults to decide `debug_assertions`, `panic` or `target_feature`.
- Neither `--cfg` nor `[[cfg]]` can override reserved compiler or unit predicates. Tool and project names such as `miri` and `loom` can still be supplied explicitly.

## Built-in defaults

If no config file is found, the effective defaults are:

```toml
version = 4
allow_warnings = false

[scan]
targets = "default"
features = []
default_features = true
scan_declarative_macro_expansions = false
```

`scan.target_triples` is unset by default, so Cargo environment/configuration or the host triple determines the target. Declarative macro expansion rule scanning is off by default; set `scan_declarative_macro_expansions = true` to inspect virtual output from local or workspace-provider macros. The repository's checked-in `cargo-cop.toml` sets `allow_warnings = true`; this is a repository choice, not the built-in default.

## Invalid configuration

The tool exits with an incomplete/error result if the TOML is malformed, `version` is missing or unsupported, a field has the wrong type, a field is unknown, a feature is duplicated, or a rule ID or severity is invalid. It does not fall back to built-in defaults after a configuration error.

# Coding Guidelines and Instructions for Agents

When making modifications to this repository, please adhere strictly to the following requirements. Failure to run and pass these checks will result in a Continuous Integration (CI) failure.

---

## 1. Core Principles

### 1.1 Facts Before Edits (Read-Before-Modify Principle)

Inferring code logic, dependency chains, or file contents without verification is strictly prohibited. Before performing any code changes, architectural design, or issue troubleshooting, **you must thoroughly inspect all relevant source code and context files first**.

### 1.2 Duty to Proactively Report Defects

If you encounter latent logical flaws, security vulnerabilities, performance bottlenecks, or unhandled edge cases while reviewing or analyzing code, you must report them explicitly. Never conceal or ignore them.

### 1.3 Comment Standards

* **Content Principles**:
* Prohibit redundant or trivial comments (i.e., do not state what the code already clearly expresses).
* Use comments exclusively to explain complex business intent, edge-case handling, or critical algorithmic decisions.
* **Never use comments as work logs, technical draft spaces, refactoring memos, or PR change records**.

---

## 2. Code Style

### 2.1 Module File Organization (Strict Rust 2018+)

**Legacy `mod.rs` conventions are strictly forbidden.** All module layouts must adhere to the Rust 2018 Edition hierarchy:

* The entry definition for module `foo` must reside at `foo.rs`.
* If `foo` defines child modules, create a matching directory named `foo/`, and place submodule files inside `foo/`.
* The parent module's implementation logic remains in `foo.rs`; never use `foo/mod.rs`.

### 2.2 No Lint Bypassing (Zero-Tolerance Policy on Permissive Attributes)

Never introduce global or scoped bypass attributes (such as `#[allow(...)]` or `#![allow(...)]`) to silence Clippy or rustc compiler warnings. **Fix the root cause through proper code design.**

### 2.3 Blank Line Isolation for Top-Level and Sibling Definitions

Within the same immediate scope, the blank-line spacing check compares adjacent definitions of these kinds: `struct`, `enum`, `union`, type alias, trait, constant, `static`, function, and `impl` block. Every checked pair must have exactly one blank line, including an `impl` block next to any other checked kind and two adjacent `impl` blocks, except for the repeated same-kind definitions described below.

**Exceptions:** Two consecutive constants, two consecutive `static` items, or two consecutive type aliases of the same AST kind may have zero or one blank line between them. `const fn` declarations are functions, not constants, so they require exactly one blank line next to every checked kind, including another function. All other checked pairs require exactly one blank line. These rules apply in both directions; for example, both `struct` followed by `impl` and `impl` followed by `struct` require one blank line. Items outside the listed kinds remain structural boundaries: comparisons do not skip over them to reach a later checked item. Pairs whose `cfg` conditions are provably mutually exclusive are not compared.

### 2.4 Item Trivia Order

At the start of a source scope through the first direct item's header, and between adjacent direct items, separator content must follow this order: blank lines, comments, then the current item's outer attributes immediately before its header. The scope-start region is checked even when the scope contains only one item. For brace-delimited scopes, this region starts just after the opening brace. Any category may be omitted or repeated. This applies to module scopes, trait and impl associated items, foreign items, and source block scopes. A non-item node or parse boundary stops the region; checks must not cross it. Scope inner attributes, inner doc comments, and attributes nested inside another attribute are not separator events. Outer doc comments remain ordinary comment events.

---

## 3. Module & Architecture Constraints

### 3.1 Submodule Visibility and Dependency Direction

* **Submodules Are Private by Default**: When a parent module registers a submodule, it must default to private visibility (`mod child;`). `pub` or `pub(crate)` is permitted only if the submodule consists exclusively of module declarations, private/`pub`/`pub(crate)` `use` imports, `macro_rules!` definitions, type aliases, structs, enums, traits, unions, constants, or static variables. Submodules containing functions, `impl` blocks, `extern crate`, scoped imports like `pub(super)` / `pub(in path)`, macro invocations, or unrecognized items do not qualify for this exception.
* **Unidirectional Dependency Control**:
* Sibling submodules may import one another (`use crate::parent::sibling;`).
* **Submodules must never depend backward on private implementations of parent modules**: Do not use `super::*` or absolute crate paths inside a submodule to read unexposed internal details from the parent module. Supply all required context and state explicitly downward via function arguments. Glob imports are diagnosed separately; explicit `super::` and `crate::` paths that resolve to private ancestor items are also reported.
* The static rule reports supported non-glob references rooted at `super::` or `crate::` when they resolve to a private item declared in an ancestor module and the reference and declaration `cfg` conditions may coexist.

### 3.2 Submodule Line Count Bounds

After applying `cargo fmt`, each external child-module source file must contain at most **800 effective lines of code (ELOC)**. A file without any direct out-of-line child module must also contain at least **70 ELOC**. Crate root files and inline modules are not counted as separate files.

Cargo `bin`, `lib`, and `proc-macro` crate roots must contain at most **600 ELOC**. This requirement is enabled by default and uses `error` severity by default. A custom crate root path from `Cargo.toml` is included. Test, bench, example, and build-script roots are excluded. For both crate roots and child-module files, blank lines, comments, inactive configured code, and scopes annotated via `#[cfg(test)]` count as zero ELOC. A module entry file and its child-module files are counted separately.

* **Remediation**: Child-module files below 70 ELOC with no direct out-of-line child modules should be merged into related modules. Files above their applicable 800- or 600-ELOC maximum should be split into dedicated submodules following the Single Responsibility Principle.

### 3.3 Module Implementation (`impl`) Scope Isolation

Keep inherent implementations with their nominal repository type: the target struct, enum, or union must be defined in the same source file. Supported local block items and aliases resolving to those types count. Inherent impls for types in other files, external types, primitive types, and non-nominal targets are reported.

Trait impls are checked separately; do not apply the inherent-impl restriction to them. A trait impl must be placed with its repository-owned anchor in the same analysis context and module namespace. For external traits, the resolver follows orphan-rule order through `Self` and trait type parameters; recognized fundamental wrappers can expose type parameters, while ordinary wrappers such as `Vec` do not. A local trait can anchor an impl with an external target, subject to the direct private inline `Sealed` exception documented in `README_CN.md`. Unknown or unsupported ownership may produce an analysis warning; structural `Self` targets are skipped.

### 3.4 Field Encapsulation and Function Visibility

* **Fields on Types with Behavior**: Module-level and block-level structs, enums, and unions must keep all fields private whenever the type has an inherent or trait `impl`. An `impl` that targets the type through an alias also counts.
* **DTOs**: A struct with no `impl` block may expose fields as a data transfer object. Types with behavior should expose state through methods.

* **Constant and Static Visibility**: Module-scope, associated, and block-level `const` items must use private visibility. Module-scope and block-level `static` items, and foreign static declarations in `extern` blocks, must also use private visibility. Any explicit visibility is non-private, including `pub(self)`. `const fn` items are functions and are not constants for this rule. Trait associated constants without an explicit visibility modifier are not reported because Rust does not allow such a modifier there. Expose values or access needed outside the declaring scope through an associated function or method on a type.

* **Standalone Function Visibility**: Independent functions in non-root modules must remain private. The implementation flags any non-private visibility, including `pub`, `pub(crate)`, and restricted visibility such as `pub(super)`. Expose functional capabilities via associated functions or methods attached to a type instead. Functions in the crate root are outside this rule.

### 3.5 Declaration Before Use

Within one source file, module namespace, and analysis context, module-scope declarations of structs, enums, unions, type aliases, traits, constants, and statics must appear before supported path, call, and non-glob use references that resolve to them. A reference is checked only when its `cfg` condition may coexist with the declaration's condition. The rule does not require every Rust item, including functions or block-local declarations, to appear before use.

Forward type references in struct, enum, and union fields or payloads, type alias right-hand sides, and trait declaration dependencies may be exempt only when that specific resolved reference belongs to a supported closed path back to its owning declaration. Trait declaration dependencies include supertraits, associated type declarations, method signatures, and generic bounds or defaults and where predicates belonging to these declarations. The graph uses resolved local definition identities across all parsed modules in the same Cargo target and analysis context, including inline modules and resolved external module files. Source-order comparison remains within one source file. The complete conjunction of participating declaration, module, and reference `cfg` conditions must be satisfiable after fixing values known for the current target; SCC membership alone is only a search filter. A failed condition parse, incomplete or opaque syntax, unresolved ownership or target, or unsatisfiable path cannot establish an exception.

This exception does not use constant expressions, ordinary expressions, function or method bodies, top-level function signatures, `use` items, or struct expressions as dependency edges. A self-reference does not exempt any other reference from its declaration. The exception does not determine whether recursive layouts or type alias cycles are legal Rust.

### 3.6 Path Attribute Restrictions

In external module declarations (i.e., `mod name;` ending with a semicolon), a `#[path]` string literal, decoded per Rust string literal rules, must not contain a `..` parent-directory component. Both `/` and `\` are path separators. Names such as `foo..rs` or `.../child.rs` are not parent-directory components. This constraint also applies to nested `path` attributes inside `cfg_attr`, even when their configuration is inactive, and does not apply to inline modules.

Source files anywhere under a package's `src/` directory must not contain `#[path]` attributes. This includes direct attributes, attributes injected by `cfg_attr` at any nesting depth, and attributes on inline modules. Attribute contents and whether an enclosing item is disabled by `cfg` do not change this restriction. Determine the source directory relative to the package manifest's parent and compare path components, so `src_extra/` is outside the restriction. Files under `tests/` and `benches/` are exempt from this restriction, even with `--all-targets`. The two constraints are independent; a path containing `..` in `src/` can violate both.

### 3.7 Avoid Unnecessary Crate Visibility

Give an item or associated item `pub(crate)` only if it is referenced from outside its declaring module and that module's descendants, or if another crate-visible API signature that must remain available refers to it. If its references are confined to its declaring module tree, use private visibility instead.

This rule applies only to named declarations whose visibility is exactly `pub(crate)`: module declarations (`mod`); `extern crate` names and individual `use` aliases; structs, enums, unions, type aliases, traits, functions, constants, and statics; foreign functions and statics; and associated functions, type aliases, constants, or statics in traits and `impl` blocks. It does not report `pub`, `pub(super)`, or other `pub(in path)` visibility, struct fields, enum variants, or glob imports themselves.

When a crate-visible API declaration must remain accessible, types and other items referenced by its signature may also need `pub(crate)`. Do not reduce visibility based on an incomplete view: unresolved syntax or macro invocations can hide references, so retain visibility when usage cannot be determined reliably.

### 3.8 Explicit Path-Restricted Visibility Is Forbidden

Never use explicit `pub(in path)` visibility on items, `use` imports, foreign items, fields, or associated declarations. Choose private visibility, `pub`, `pub(crate)`, `pub(super)`, or `pub(self)` according to the intended access boundary. If these forms cannot express the required boundary, restructure the module or API.

---

## 4. Type & Interface Quality

### 4.1 Parameter and Tuple Complexity Limits

* **Function & Method Parameter Ceiling**: Free functions (`fn`) and associated methods (`method`) **must not take more than 5 parameters**, except function items with an explicit `extern` modifier, such as `extern fn`, `extern "C" fn`, or `unsafe extern "C" fn`. The exception applies to the function item regardless of its ABI string; closures inside its body still must not take more than 5 parameters. When a non-extern function's parameter count exceeds 5, refactor the inputs into a structured parameter object or configuration struct (`Params` / `Options`).
* **Closure Parameter Ceiling**: Closures **must not take more than 5 parameters**.
* **Tuple Capacity Ceiling**: Tuple types and tuple expressions may contain at most 2 elements. Combinations of 3 or more related values should be packaged into a named struct with distinct, semantic field names.

---

## 5. Import & Use Directives

### 5.1 Prohibit Inline Fully-Qualified Namespace Paths

The qualified-path check reports supported code references rooted at a crate available to the current Cargo target, or explicitly rooted at `crate::`, `self::`, or `super::`. It applies to paths in types and expressions as well as calls, and to explicit paths in `#[derive(...)]` on struct, enum, and union items, including local type items in blocks. Recursively inspect derives injected by `cfg_attr`, including nested `cfg_attr`, even when a predicate is false; items disabled by their own `cfg` remain excluded. Do not treat other attribute contents as paths for this rule: attribute macros such as `tokio::test` are outside its scope, and proc macros are not expanded. `use` declarations themselves are excluded. Import the name before using it through such a qualified path. This is not a ban on every path containing `::`.

### 5.2 Merge Imports with Shared Prefixes

Merge use declarations that share a path prefix when their visibility and effective `cfg` conditions match. Module-scope imports do not have to be adjacent; block-scope imports at the start of the block are checked too. Aliased and glob leaves are not candidates for common-prefix merging.

### 5.3 Consolidate `use` Statements at the Top

All `use` declarations in a file or scope must be **grouped cleanly at the top of the file**. Never interleave `use` statements between constants, structs, functions, or implementation code.

### 5.4 Conditional Compilation (`cfg`) Import Isolation

* **No Inlined `cfg` Inside Braces**: Never nest `#[cfg(...)]` attributes inside a braced `use { ... }` group. Put the attribute on the complete `use` item.
* **Use Group Order**: In each uninterrupted use sequence, order visibility groups as public, restricted, parent-visible, then private. Each visibility category must appear in one group; within a category, keep each effective `cfg` condition contiguous. Do not repeat a completed visibility or condition group.
* **Use Group Spacing**: Put exactly one blank line between adjacent use items when visibility or effective `cfg` changes. A non-use item or statement, disabled item, opaque node, or recovery node ends the sequence. Module and block scopes are checked independently.

### 5.5 Glob Imports

Glob imports are prohibited in every `use` tree, including nested glob leaves, visibility-qualified imports, block imports, and `super::*`. The static rule reports supported glob leaves in parsed `use` trees; syntax it cannot represent and macro-generated imports are outside its findings. Replace glob imports with explicit imported names. A glob import must not be treated as an exception to the submodule dependency direction above.

### 5.6 Module Scope Declaration Order

Module-scope declarations follow this sequence: `extern crate` statements, consecutive external module declarations (`mod name;`), `use` imports, and then other items. Inline modules (`mod name { ... }`) are general items. In block scopes, `use` imports belong before other statements. Outer attributes such as `#[cfg(...)]` and `#[path = "..."]` stay attached to their declaration. Ordering checks account for configured `cfg` conditions and do not compare branches proven mutually exclusive.

## 6. Cargo Manifest Rule Constraints

### 6.1 Workspace Member Path Dependencies

The workspace member dependency-path restriction applies only to selected non-root workspace member manifests. Check each selected member's `Cargo.toml` once per scan, outside target and target-triple loops, so one manifest produces the same diagnostics regardless of how many Rust targets are selected. Do not inspect unselected members, and do not report the workspace root manifest or a standalone package manifest.

Inspect `[dependencies]`, `[dev-dependencies]`, `[build-dependencies]`, and the matching tables under `[target.<condition>]`. Report each dependency's own `path` key, including aliases and paths outside the workspace. Use parsed manifest syntax with retained source spans; Cargo's resolved dependency graph cannot show whether a path came from the member manifest or was inherited from the workspace root.

Allow dependencies declared with `workspace = true`, including those inheriting a root `[workspace.dependencies]` entry that contains `path`. Ignore root manifest dependencies and target source declarations such as `[lib].path` and `[[bin]].path`. Attach package and manifest identity to each rule diagnostic, include no Rust target information, and honor the resolved rule enabled and severity settings.

Manifest read or TOML parse failures must produce tool diagnostics and make the scan incomplete. Never silently skip a selected member manifest that could not be checked.

---

> **Submission Guidelines**: Prior to committing code or opening a pull request, run all verification suites locally (including `cargo fmt --check`, `cargo clippy -- -D warnings`, and `cargo test`). If any check fails, resolve the issues completely before pushing.

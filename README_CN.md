# cargo-cop

[![CI 状态](https://github.com/shaogme/cargo-cop/actions/workflows/ci.yml/badge.svg)](https://github.com/shaogme/cargo-cop/actions/workflows/ci.yml)

[English](README.md)

`cargo-cop` 是一个 Rust 源码静态检查工具。它会按照仓库规范检查选定的 Cargo package 和 target，覆盖模块布局、可见性、声明顺序、导入组织及源码结构等方面。

项目提供 24 条可配置规则、人类可读和 JSON 报告，以及英文和简体中文规则说明与诊断信息。既可以直接运行 `cargo-cop`，也可以使用 Cargo 子命令 `cargo cop`。

## 检查内容

- Cargo package、target、features 和 target 特定的 `cfg` 条件。
- 从 crate 根文件发现的 Rust 模块，包括 inline module、外部模块和 `#[path]` 属性。
- 下方规则目录列出的源码规范。
- 带稳定规则 ID 和源码位置的人类可读或 JSON 诊断。

`cargo-cop` 使用自有词法分析器、解析器、模块分析和符号索引。它先完成结构解析，并按 target 配置模块和 `cfg`，再解析宏身份并用显式 binding 重新解析输入。同 crate 中在调用点可见的文本作用域定义优先于同名标准宏；crate 内通过 `macro_export`、`use` alias/re-export 和 `macro_use` 可见的本地定义也按源定义身份绑定。对本次选中的 workspace package，导出的声明宏及可解析的公开 re-export 可以向依赖 package 提供 matcher。未选中的 workspace package、registry 或 git 依赖不提供源码定义。扫描器只匹配调用输入，不展开 transcriber，也不把生成的 item 加入分析。matcher 识别 Rust Reference 中的 fragment specifier，并支持精确 token、delimiter 分组和重复；捕获会保留 occurrence 结构与原始源码范围。边界不能由当前解析器安全确定时会报告受限覆盖，不会回退到同名标准宏。标准库宏目录按实际 `rustc` release 和 target 架构筛选可用路径，并将已知但当前不可用的路径与未知宏区分；已知标准宏仍可通过明确路径、已解析的 crate/module alias、宏导入重命名和 crate 内可见 re-export 识别。独立使用 `cop-syntax` 时，调用方须提供身份解析后的 `MacroProfileBinding`；matcher binding 及其定义 edition 由调用方显式传入，syntax crate 不负责名称、作用域或导入解析。状态会区分已知定义受限、无 arm、局部歧义、预算耗尽、capture 无效/受限和成功匹配。

输入 grammar 解析不等于宏展开、编译或类型检查成功。本地 matcher 匹配只记录调用源码中的捕获范围；transcriber 保持 opaque，捕获 item 不会贡献模块、宏定义或 crate 级符号。已支持的 capture 会在原始源码范围内解析；capture grammar 无效与工具暂不支持该语法会分别报告，且不会把已匹配的 arm 改报为无匹配。无 arm、定义不受支持、局部歧义和预算耗尽也是不同结果。`env!` 和 `option_env!` 只检查字符串字面量输入，不读取环境变量；`include_str!` 和 `include_bytes!` 按公开 matcher 解析路径表达式，不读取文件。`include!` 会报告源码展开限制；`thread_local!` 只分析用户写下的声明，不合成宏生成的 wrapper 或方法。`cfg!` 只接受裸 predicate 并记录布尔结果，不裁剪代码；`cfg_select!` 按 target 对有序分支做可达性分析，移除整个 payload 外层花括号后分析表达式或 item。汇编宏只解析可支持的 Rust 输入片段，不验证指令、寄存器、目标架构、安全性或 rustc 专属限制。工具不展开或执行宏，也不替代 `rustc` 或 Clippy 编译被检查的项目。

### `cop-syntax` 关联实参迁移

匹配 `GenericArgumentSyntax::Associated { head, operator, relation, bounds }`，替代旧的 `AssociatedType` 和 `AssociatedConst`。例如，`Iterator<Item: Copy>` 的关系是 `AssociatedRelationSyntax::Bounds`，而 `Iterator<Item = u8>` 是 `TypeEq`。常量等式用 `ConstEq` 保存右值的字节范围，不靠名字猜测常量。遍历时先访问 `head.arguments()` 中可选的 GAT 实参，再访问关系右侧；只配对位置参数时使用 `PathSegmentSyntax::positional_arguments()`。所有范围均为 UTF-8 字节半开区间。这是语法树 API 的破坏性变更，不改变 CLI JSON 格式。

## 开发测试

外部宏验收测试使用单独锁定的 fixture，工作区依赖更新不会改变被测宏的版本。Cargo 缓存为空时，先下载该 fixture 的依赖，再运行工作区测试：

```sh
cargo fetch --locked --manifest-path crates/cargo-cop/tests/fixtures/external-macros/Cargo.toml
cargo test --workspace --locked
```

## 环境要求

- Rust 和 Cargo 1.91 或更高版本（workspace 的最低支持版本为 Rust 1.91）。
- `cargo` 和 `rustc` 可从 `PATH` 调用。

运行时工具会查询 Cargo 元数据和 Rust target 的 `cfg` 信息，但不会构建被检查的 package 或其依赖。

`#[cfg(...)]` 控制源码可用性；已确认身份的 builtin、`core::cfg!` 或 `std::cfg!` 是布尔表达式，只记录求值结果，不删除代码，因此 `if cfg!(...)` 的两个分支都会继续接受常规分析。`cfg_select!` 则按首个匹配的分支分析其 payload。工具不会执行 build script；build script 注入的自定义 cfg 值需通过重复的 `--cfg name`、`--cfg 'name="value"'` 参数或配置文件中的 `[[cfg]]` 显式提供。未提供的自定义值会报告为 Unknown。

源码求值会区分“确定不存在”和“没有证据”。例如，使用 Rust 1.100 的内置目标时，`target_has_atomic = "ptr"` 在 x86-64 Linux 成立、在 `thumbv6m-none-eabi` 不成立，后者仍可能支持相应的原子对齐。只有编译器能完整报告的形态才按缺席判假；基线查询不能证明实际构建的 `target_feature`、`debug_assertions` 或 `panic`。详见[配置说明](docs/config_CN.md#内置-cfg-的证据边界)。

## 构建与安装

```sh
cargo install cargo-cop
```

也可以通过 [cargo-binstall](https://github.com/cargo-bins/cargo-binstall) 安装预编译的 release：

```sh
cargo binstall cargo-cop
```

### 在 GitHub Actions 中安装

在 workflow 中使用此 action 会默认下载并安装最新 release 的预编译二进制：

```yaml
steps:
  - uses: actions/checkout@main
  - uses: shaogme/cargo-cop@main
  - run: cargo cop
```

`version` 默认是 `latest`，也可指定 cargo-cop release 版本；版本号可带或不带 `v` 前缀。`from-source` 默认为 `false`，设置为 `true` 后会从所选 release tag 的源码构建（action 会安装 stable Rust 工具链）。固定版本并下载预编译二进制：

```yaml
steps:
  - uses: actions/checkout@main
  - uses: shaogme/cargo-cop@main
    with:
      version: 0.3.26
  - run: cargo cop --workspace
```

如需从同一版本的源码构建：

```yaml
steps:
  - uses: actions/checkout@main
  - uses: shaogme/cargo-cop@main
    with:
      version: 0.3.26
      from-source: true
  - run: cargo cop --workspace
```

action 会将安装目录加入后续步骤的 `PATH`，并通过 `version` output 暴露实际安装的版本。

安装后可直接运行 `cargo-cop`，也可使用 Cargo 子命令 `cargo cop`：

```sh
cargo-cop --workspace
cargo cop --workspace
```

两种入口接受相同选项，并返回相同扫描退出码。

## 快速开始

在要检查的仓库或项目目录中运行：

```sh
cargo cop
```

在本仓库 checkout 中，也可以不安装直接检查本仓库：

```sh
cargo run -p cargo-cop -- --manifest-path Cargo.toml --workspace
```

按需选择 package、target 或输出格式：

```sh
cargo cop --manifest-path path/to/Cargo.toml --workspace
cargo cop --manifest-path path/to/Cargo.toml --package my-crate
cargo cop --all-targets --target x86_64-unknown-linux-gnu
cargo cop --target x86_64-pc-windows-msvc --target x86_64-unknown-linux-gnu
cargo cop --features serde,logging --no-default-features
cargo cop --format json > cargo-cop-report.json
```

无需选择或扫描 Cargo package，即可查询规则目录：

```sh
cargo cop --list-rules
cargo cop --explain-rule parameter_limit
cargo cop --list-rules --locale zh-CN --format json
```

当指定的 manifest 是 workspace 根 manifest 时，默认选择 workspace 中的全部成员 package。指定 package manifest 时，默认只选择该 package。使用 `--workspace` 可从 package manifest 扫描整个 workspace；也可以重复使用 `--package` 选择特定 package。`--workspace` 和 `--package` 不能同时使用。

默认扫描 `lib`、`bin` 和 `proc-macro` targets。`--all-targets` 会纳入所选 package 声明的所有 targets，例如 examples、tests、benches 和 build scripts。未启用其 `required-features` 的 target 会被跳过。

## 命令行选项

| 选项 | 说明 |
| --- | --- |
| `--manifest-path <PATH>` | 要检查的 Cargo manifest。默认读取当前目录下的 `Cargo.toml`。 |
| `--workspace` | 选择 workspace 中的全部成员 package；不能与 `--package` 同用。 |
| `-p, --package <NAME>` | 选择 workspace package；可重复指定多个 package。 |
| `--target <TRIPLE>` | target 相关分析使用的 triple；可重复指定多个平台。`host` 表示当前 host triple。 |
| `--features <LIST>` | 启用逗号分隔的 package features；可重复指定。可用 `PACKAGE/FEATURE` 限定 package。 |
| `--cfg <CFG>` | 提供自定义 cfg flag（如 `custom_mode`）或 key/value（如 `custom_mode="fast"`）；可重复指定。 |
| `--all-features` | 为所选根 package 启用全部 features。 |
| `--offline` | 不联网解析第三方宏身份；缓存不足时这些身份保持未解析。 |
| `--no-default-features` | 为所选根 package 禁用 default features。 |
| `--all-targets` | 纳入所选 package 声明的所有 Cargo targets。 |
| `--config <PATH>` | 读取指定 TOML 配置文件，替代自动发现的配置。相对路径以当前目录为基准。 |
| `--locale <TAG>` | 选择诊断语言。有效的英语和中文 locale tag（包括地区变体）会解析到已编译的 `en-US` 或 `zh-CN` catalog。 |
| `--format human\|json` | 选择人类可读或 JSON 输出，默认 `human`。 |
| `--list-rules` | 列出全部规则 ID、简述和内置默认值，不扫描项目。 |
| `--explain-rule <ID>` | 查看单条规则的完整说明和配置方式，不扫描项目。 |
| `--disable-rule <ID>` | 关闭一条规则；可重复指定。 |
| `--severity <ID=warning\|error>` | 覆盖规则级别；可重复指定。 |
| `-h, --help` | 显示命令帮助。 |
| `-V, --version` | 显示工具版本。 |

第三方宏 profile 会额外运行完整 Cargo metadata 解析查询。查询可能访问 registry index，并使用 `--locked` 防止更新 `Cargo.lock`；`--locked` 本身不禁止联网。使用 `--offline` 可使该查询保持离线。若解析失败，源码扫描继续进行，但不会为缺少 resolved identity 的依赖套用第三方 profile。

`--list-rules` 和 `--explain-rule` 互斥，且不能与扫描范围或配置覆盖选项组合；可以与 `--format` 和 `--locale` 组合。规则查询使用命令行或环境 locale，不读取项目配置、不发现 workspace，也不查询 Cargo metadata。显示的默认值是工具内置默认值。规则目录 JSON 使用独立的 schema 版本 `1`，扫描诊断 JSON 使用 schema 版本 `5`。

JSON schema 5 的分析代码可扩展。`analysis:macro_expansion_limited` 表示已解析宏输入，但尚未完整建模展开效果或确认特性可用性，并非宏输入不透明。`include_str!` 和 `include_bytes!` 的文件值本身不会使扫描结果变为 `partial`。

Target triple 选择优先级依次为：一项或多项 CLI `--target`（整体替代配置列表）、配置中的 `scan.target_triples`、`CARGO_BUILD_TARGET`、Cargo 的 `build.target` 设置、Rust host triple。proc-macro 和 build-script targets 只使用 host triple，并在 host 上下文中分析一次。跨平台选择只查询 Cargo metadata 和 `rustc --print cfg`，不编译项目，也不要求安装目标平台的标准库。工具不会执行 build script；脚本提供的自定义 cfg 需通过 `--cfg` 或 `[[cfg]]` 显式声明。

Feature 选择根据所选 package 的 Cargo feature 定义计算，处理 default features、可选依赖和 workspace package 间的 feature 传递。如果命令行提供了 `--features`，它会替代配置中的 feature 列表。

Cargo 依赖声明按发起单元的平台判断。交叉编译时，普通和开发依赖使用请求的目标平台，即便该依赖提供过程宏；过程宏自身的依赖以及构建脚本的依赖使用 host。条件成立后仍要分别检查依赖种类和可选依赖是否已启用。未过滤的 Cargo 解析图只用于核对包身份，不代表每个单元实际启用的依赖。

**兼容性变化：** `--cfg` 与 `[[cfg]]` 只配置 Rust 源码，不再激活 `[target.'cfg(...)'.dependencies]`。源码的 `cfg(test)`、`cfg(proc_macro)` 和 package features 也不代入这类条件。对于自定义标记、未建模的编译选项等无法核实的条件，`analysis:unknown_cfg` 在消息中使用 Rust 引用名，`cfg_condition` 则给出规范化的真实谓词，不再填依赖键。

## 规则

默认启用全部规则，级别默认为 `error`。使用 [`--list-rules`](#命令行选项) 和 [`--explain-rule <ID>`](#命令行选项) 浏览规则说明。规则配置和覆盖方式见[配置说明](docs/config_CN.md)。

| 规则 ID | 检查内容 |
| --- | --- |
| `module_file_layout` | 外部子模块文件不能使用 `mod.rs` 布局；crate 根文件不受此项限制。 |
| `no_lint_relaxation` | 禁止 `allow` lint 属性，包括通过 `cfg_attr` 注入的 `allow`。 |
| `item_spacing` | 检查同一 item 作用域内相邻的结构体、枚举、union、类型别名、trait、常量、静态变量、函数和 impl 块之间的空行。除连续同类常量、静态变量或类型别名外，其他受检组合之间留一行，包括 impl 块与其他列出类型的组合；同类常量、静态变量或类型别名之间允许留 0 或 1 个空行。`const fn` 按函数处理。 |
| `child_module_visibility` | 子模块默认私有；仅含嵌套模块、私有、`pub` 或 `pub(crate)` `use` 导入、`macro_rules!` 定义、类型别名、结构体、枚举、trait、union、常量或静态变量时，才可使用 `pub` 或 `pub(crate)`。 |
| `no_parent_path_attribute` | 外部模块的 `#[path]` 属性不能包含 `..` 路径分量，包括嵌套在 `cfg_attr` 中的路径属性。 |
| `no_parent_private_dependency` | 子模块不能通过显式 `super::` 或 `crate::` 路径访问祖先模块的私有 item。 |
| `child_module_line_count` | 每个外部子模块文件最多 800 行有效代码；没有直接外部子模块的文件还须至少有 70 行。空行、注释和 `#[cfg(test)]` 代码不计入。 |
| `impl_locality` | 固有 impl 只能面向同一源文件中定义的仓库类型。这包括函数、闭包或嵌套 block 内声明的局部 struct、enum、union，以及最终指向这些类型的别名；其他文件中的类型、外部类型和基本类型都会报告诊断。 |
| `trait_impl_locality` | trait impl 必须与其仓库内归属类型位于同一 analysis context 和 module namespace；局部 block item 也可作为归属锚点。对外部 trait，按 orphan rule 顺序检查 `Self` 和 trait 类型参数；首个符合顺序约束的本地名义类型作为归属锚点，类型别名会展开泛型实参和默认类型。引用、`Box` 和解析身份明确的 `Pin` 等 fundamental wrapper 可暴露其类型参数；`Vec` 等普通外部 wrapper 不会。对本地 trait，若 `Self` 为外部或基本类型，仍以 trait 定义模块为锚点；但 impl 当前模块的直接 private inline 子模块内若声明 `pub trait Sealed`，外部 target 不会触发 trait 定义作用域诊断。该例外不适用于其他模块可见性、外部子模块或更深层子模块，本地 target 的归属检查仍然生效。结构化 `Self` 目标跳过此规则。已知标准库 trait 按 target edition、std/core prelude 和模块级 `no_implicit_prelude` 解析；已知标准库非 trait 被写入 impl trait 位置时会报告分析 warning。未收录的外部路径保持 opaque；影响锚点判断的未知类型或别名会报告分析 warning。 |
| `private_fields_for_behavior_types` | 有 impl 块的模块级或 block 级 struct、enum 或 union，其字段必须保持私有；通过别名指向该类型的 impl 也计入。 |
| `unnecessary_pub_crate` | 只有当私有模块范围之外的引用或仍保留的 crate 可见 API 的可见类型接口需要时，item 或关联 item 才保留 `pub(crate)`。依赖会沿函数签名、约束、别名、可见字段、枚举 payload 和受支持的 foreign item 传递；函数体和私有字段不计入。遇到无法解析的语法或宏调用时会保守处理。 |
| `child_public_free_functions` | 子模块中的独立函数必须保持私有。 |
| `declaration_before_use` | 在适用的源码作用域中，具名声明必须先于对它的引用。 |
| `parameter_limit` | 函数、方法和闭包的参数数量最多为 5 个；带 `extern` 修饰符的函数项除外。extern 函数体内的闭包仍受限制。 |
| `tuple_arity` | tuple 类型和表达式最多包含 2 个元素。 |
| `no_inline_qualified_path` | 报告代码中以当前 target 可用的 crate 名（包括依赖及集成测试等 target 所链接的 package 自身库）或显式模块路径 `crate::`、`self::`、`super::` 为根的限定路径；使用前应导入所需名称。 |
| `no_glob_imports` | 禁止所有可解析且受支持的 `use` tree glob 叶子，包括嵌套、block 级及不同可见性的导入。在 `Option::{self, *}` 中，`*` 继承 `Option` 路径，诊断只标记星号；`Option::{}` 是空组，不导入名称。`*` 隐去导入名称，可能扩大宏候选集并增加宏身份解析和静态分析的不确定性；请显式导入名称。 |
| `merge_common_prefix_imports` | 合并路径有共同前缀且可见性和有效 `cfg` 条件相同的导入；模块作用域中的导入不要求相邻。 |
| `extern_crate_at_scope_start` | 每个模块作用域中的 `extern crate` 声明必须位于开头。 |
| `imports_at_scope_start` | 模块作用域中的 `use` 位于外部模块声明之后、其他 item 之前；block 导入放在其他语句之前。 |
| `out_of_line_modules_at_scope_start` | 外部模块声明位于 `extern crate` 之后、`use` 和其他 item 之前，并连续排列。 |
| `use_group_spacing` | 模块作用域按 `pub`、受限、`pub(super)`、私有顺序排列 use 组；每个可见性组内相同有效 `cfg` 条件保持连续，可见性或 `cfg` 边界之间恰好留一行空行。非 use 节点会中断分组，block 作用域独立检查。 |
| `cfg_inside_use_tree` | `cfg` 属性应放在完整的 `use` item 上，不能嵌套在花括号 use tree 中。 |
| `no_pub_in_visibility` | 禁止显式 `pub(in path)` 可见性；按访问边界改用私有、`pub(crate)` 或 `pub(super)`。 |

规则 ID 是稳定的配置键。工具错误和分析问题不是规则，不能通过 `--disable-rule` 关闭。

模块作用域的顺序示例：

```rust
extern crate legacy_dep as legacy;

mod alpha;

use crate::alpha::Alpha;
use legacy::Thing;

fn run() {}
```

## 报告与退出码

人类可读输出每条诊断占一行，最后附带汇总信息。JSON 输出使用 schema 版本 `5`，包含 locale、扫描状态、汇总计数和诊断数组。每条诊断在适用时包含诊断类型、级别、规则或问题代码、package、Cargo target 名、target 类型、target triple、源码路径和范围、已渲染的本地化消息、独立 detail，以及 namespace 或 `cfg` 条件。

| 退出码 | 含义 |
| --- | --- |
| `0` | 没有 error 诊断且没有不完整扫描；可以存在 warning，也可以抑制 warning。 |
| `1` | 完整或部分扫描中发现至少一条 `error` 级别诊断。 |
| `2` | 扫描不完整，或发生输入、配置、Cargo、I/O、输出错误。 |

分析 warning 会将状态标记为 `partial`，但单独出现时不会导致非零退出码。分析 error 或工具错误会使扫描不完整。规则可以降为 `warning`；只有配置 `allow_warnings = true` 时，warning 诊断才会从输出中隐藏，隐藏数量记入 `summary.suppressed_warnings`。

默认诊断语言按 `LC_ALL`、`LC_MESSAGES`、`LANG` 的顺序选择。仅当选中的 locale 明确标识 `zh` 语言时使用简体中文；其他 locale（包括 `C` 和 `POSIX`）使用英文。若无法识别任何环境 locale，也回退到英文。`--locale` 优先级高于环境和配置；`[i18n].locale` 优先于环境变量。运行时 locale-tag fallback 接受受支持的英语和中文地区变体，并映射到本 workspace 编译的 catalog：`en-US` 和简体中文 `zh-CN`。其他语言的显式输入仍会报不支持。

## 配置

自动发现的配置文件是 workspace 根目录下的 `cargo-cop.toml`。显式指定 `--config` 后只读取该文件，不会与自动发现的配置合并。若不存在配置文件，则使用内置默认值。

完整说明见[中文配置文档](docs/config_CN.md)或[英文配置文档](docs/config.md)。仓库根目录的 `cargo-cop.toml` 是一个最小示例。

## Workspace 架构

Workspace 将命令行应用与分析流程分层：

| Crate | 职责 |
| --- | --- |
| `cargo-cop` | CLI、配置与扫描流程编排、退出码。 |
| `cop-config` | TOML schema 校验、配置发现、CLI 覆盖解析。 |
| `cop-cargo` | Cargo 元数据、package 和 target 选择、features、依赖和 target `cfg`。 |
| `cop-cfg` | 共享 `cfg` 表达式解析、规范化和三态求值。 |
| `cop-syntax` | 自有 Rust 词法分析器、语法树、解析器和解析覆盖状态。 |
| `cop-analysis` | `cfg` 求值、模块图发现、不可变定义/引用事实、路径解析、API 依赖和 impl 所有者索引、分析状态。 |
| `cop-rules` | 24 条源码规范检查规则。 |
| `cop-model` | 共享规则 ID、诊断、源码位置和扫描状态类型。 |
| `cop-report` | 诊断稳定排序、人类可读和 JSON 渲染。 |
| `cop-i18n` | 英文和简体中文消息。 |

扫描流程为：解析 CLI 和配置 → 查询 Cargo 元数据 → 选择 package 与 target → 解析可达模块文件 → 收集定义和语法引用 → 解析引用并构建不可变索引 → 规则查询事实与源码位置 → 排序并渲染诊断。语法和布局规则仍会读取解析后的语法树来检查结构。

## 开发

```sh
cargo fmt --check
cargo clippy -- -D warnings
cargo test
```

cargo-cop workspace 使用 Rust 2021 edition，最低支持 Rust 1.91。诊断消息通过 u18n 在构建时从英文和简体中文目录编译生成。完整验收测试请使用当前稳定版 Rust：检查标准库 `cfg_select!` 宏的用例要求 Rust 1.95 或更高。许可证条款见 [LICENSE-MIT](LICENSE-MIT) 和 [LICENSE-APACHE](LICENSE-APACHE)。

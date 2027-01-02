use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
    process::{id, Command, Output},
    sync::atomic::{AtomicU64, Ordering},
};

use serde_json::{from_str, json, Value};

use cop_analysis::{
    AnalysisRequest, AnalysisSnapshot, CfgDecision, ConfiguredAstIssueKind, ExternalItemKind,
    ExternalItemSource, ModuleNode, PathNamespace, PathResolutionKind, PathRootKind,
    ProjectAnalyzer, ReferenceKind, ResolutionTarget, SymbolKind, VisibilityResult,
    WorkspaceMacroCatalog,
};
use cop_cargo::{
    CargoDiscovery, CargoDiscoveryRequest, CargoProjectLoader, CargoResolverSource,
    CargoResolverVersion, CargoSelection, FeatureSelection, TargetSelector,
};
use cop_config::{ConfigLoader, ConfigRequest};
use cop_model::{AnalysisIssueKind, DiagnosticKind};
use cop_syntax::{
    AnyhowMacroProfile, AssemblyMacroKind, ItemSyntaxKind, LogMacroProfile, MacroAnalysisCoverage,
    MacroCaptureCoverage, MacroDefinitionState, MacroInputLimit, MacroInputParseResult,
    MacroMatcherOutcome, MacroParserProfile, ParseIssueCode, TokioMacroProfile,
    TracingMacroProfile,
};

static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    root: PathBuf,
}

struct RunOutput {
    status: i32,
    stdout: String,
    stderr: String,
}

struct ExpectedPathDiagnostic {
    line: usize,
    start_column: usize,
    end_column: usize,
    expected_path: &'static str,
}

struct ModulePathExpectation {
    parent: &'static str,
    child: &'static str,
    path: &'static str,
}

struct VisibilityExcerpt<'a> {
    path: &'a str,
    line: usize,
    text: String,
}

struct ConfiguredNodeExpectation<'a> {
    marker: &'a str,
    kind: &'a str,
    decision: CfgDecision,
}

impl Fixture {
    fn new() -> Self {
        let sequence = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
        let root = env::temp_dir().join(format!("cargo-cop-acceptance-{}-{sequence}", id()));
        fs::create_dir_all(&root).expect("创建临时 fixture 目录");
        Self { root }
    }

    fn write(&self, relative_path: &str, contents: &str) {
        let path = self.root.join(relative_path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("创建 fixture 父目录");
        }
        fs::write(path, contents).expect("写入 fixture 文件");
    }

    fn run(&self, arguments: &[&str]) -> RunOutput {
        let output = Command::new(env!("CARGO_BIN_EXE_cargo-cop"))
            .args(arguments)
            .current_dir(&self.root)
            .output()
            .expect("运行 cargo-cop");
        RunOutput::from(output)
    }

    fn enable_declarative_macro_expansion_scan(&self) {
        self.write(
            "cargo-cop.toml",
            "version = 4\n\n[scan]\nscan_declarative_macro_expansions = true\n",
        );
    }

    fn run_cargo_subcommand(&self, arguments: &[&str]) -> RunOutput {
        let binary = PathBuf::from(env!("CARGO_BIN_EXE_cargo-cop"));
        let mut paths =
            env::split_paths(&env::var_os("PATH").unwrap_or_default()).collect::<Vec<_>>();
        paths.insert(0, binary.parent().expect("二进制目录").to_path_buf());
        let path = env::join_paths(paths).expect("组装 PATH");
        let output = Command::new("cargo")
            .arg("cop")
            .args(arguments)
            .current_dir(&self.root)
            .env("PATH", path)
            .output()
            .expect("运行 cargo cop");
        RunOutput::from(output)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl RunOutput {
    fn from(output: Output) -> Self {
        Self {
            status: output.status.code().unwrap_or(255),
            stdout: String::from_utf8(output.stdout).expect("stdout UTF-8"),
            stderr: String::from_utf8(output.stderr).expect("stderr UTF-8"),
        }
    }

    fn has_rule(&self, rule: &str) -> bool {
        self.stdout.contains(&format!("\"rule_id\":\"{rule}\""))
            || self.stdout.contains(&format!("[{rule}]"))
    }
}

fn package_manifest(name: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n")
}

fn analyze_fixture(fixture: &Fixture) -> AnalysisSnapshot {
    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    analyze_discovery(discovery, fixture)
}

fn analyze_fixture_offline(fixture: &Fixture) -> AnalysisSnapshot {
    let discovery = CargoProjectLoader::discover(
        CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")).with_offline(true),
    )
    .expect("Cargo metadata");
    analyze_discovery(discovery, fixture)
}

fn analyze_discovery(discovery: CargoDiscovery, fixture: &Fixture) -> AnalysisSnapshot {
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), true, true))
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select package and target");
    let package = project.packages().first().expect("selected package");
    ProjectAnalyzer::analyze(AnalysisRequest::new(package)).expect("analyze selected package")
}

fn write_locked_external_macro_fixture(fixture: &Fixture) {
    fixture.write(
        "Cargo.toml",
        include_str!("fixtures/external-macros/Cargo.toml"),
    );
    fixture.write(
        "Cargo.lock",
        include_str!("fixtures/external-macros/Cargo.lock"),
    );
}

fn write_locked_log_history_fixture(fixture: &Fixture) {
    fixture.write(
        "Cargo.toml",
        include_str!("fixtures/log-history/Cargo.toml"),
    );
    fixture.write(
        "Cargo.lock",
        include_str!("fixtures/log-history/Cargo.lock"),
    );
    fixture.write(
        "src/lib.rs",
        include_str!("fixtures/log-history/src/lib.rs"),
    );
}

fn generate_offline_lockfile(fixture: &Fixture) {
    let output = Command::new("cargo")
        .arg("generate-lockfile")
        .arg("--offline")
        .arg("--manifest-path")
        .arg(fixture.root.join("Cargo.toml"))
        .output()
        .expect("生成离线 fixture lockfile");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn code_lines_for_count(line_count: usize) -> String {
    (0..line_count)
        .map(|index| format!("fn item_{index}() {{}}\n"))
        .collect()
}

fn item_spacing_diagnostics(output: &RunOutput) -> Vec<Value> {
    let report = from_str::<Value>(&output.stdout).expect("JSON 报告");
    report["diagnostics"]
        .as_array()
        .expect("诊断数组")
        .iter()
        .filter(|diagnostic| diagnostic["rule_id"] == "item_spacing")
        .cloned()
        .collect()
}

fn rule_diagnostics(output: &RunOutput, rule_id: &str) -> Vec<Value> {
    let report = from_str::<Value>(&output.stdout).expect("JSON 报告");
    report["diagnostics"]
        .as_array()
        .expect("诊断数组")
        .iter()
        .filter(|diagnostic| diagnostic["rule_id"] == rule_id)
        .cloned()
        .collect()
}

fn diagnostic_message(diagnostic: &Value) -> &str {
    diagnostic["message"].as_str().expect("已渲染诊断消息")
}

fn diagnostic_excerpt<'a>(source: &'a str, diagnostic: &Value) -> &'a str {
    let line = usize::try_from(diagnostic["start"]["line"].as_u64().expect("诊断起始行"))
        .expect("诊断起始行范围");
    let start_column = usize::try_from(diagnostic["start"]["column"].as_u64().expect("诊断起始列"))
        .expect("诊断起始列范围");
    let end_column = usize::try_from(diagnostic["end"]["column"].as_u64().expect("诊断结束列"))
        .expect("诊断结束列范围");
    let source_line = source.lines().nth(line - 1).expect("诊断对应源码行");
    &source_line[start_column - 1..end_column - 1]
}

#[derive(Debug, Eq, PartialEq)]
enum SpacingExpectation {
    Exact(i64),
    AtMost(i64),
}

fn spacing_values(diagnostic: &Value) -> (SpacingExpectation, i64) {
    let message = diagnostic_message(diagnostic);
    let (expectation, values) = if let Some((_, values)) = message.split_once("require ") {
        let (expected, actual) = values
            .split_once(" blank lines; found ")
            .expect("英文精确间距消息");
        (
            SpacingExpectation::Exact(expected.parse().expect("预期空行数")),
            actual,
        )
    } else if let Some((_, values)) = message.split_once("at most ") {
        let (maximum, actual) = values
            .split_once(" blank lines; found ")
            .expect("英文间距上限消息");
        (
            SpacingExpectation::AtMost(maximum.parse().expect("最多空行数")),
            actual,
        )
    } else if let Some((_, values)) = message.split_once("应有 ") {
        let (expected, actual) = values
            .split_once(" 个空行，当前有 ")
            .expect("中文精确间距参数");
        (
            SpacingExpectation::Exact(expected.parse().expect("预期空行数")),
            actual,
        )
    } else {
        let (_, values) = message.split_once("最多允许 ").expect("中文间距上限消息");
        let (maximum, actual) = values
            .split_once(" 个空行，当前有 ")
            .expect("中文间距上限参数");
        (
            SpacingExpectation::AtMost(maximum.parse().expect("最多空行数")),
            actual,
        )
    };
    let actual = values
        .split_whitespace()
        .next()
        .expect("实际空行数")
        .parse()
        .expect("实际空行数");
    (expectation, actual)
}

fn reported_import_line(diagnostic: &Value) -> usize {
    let message = diagnostic_message(diagnostic);
    let value = if let Some((_, value)) = message.split_once("line ") {
        value
    } else {
        message.split_once("第 ").expect("中文导入行号").1
    };
    let start = value
        .find(|character: char| character.is_ascii_digit())
        .expect("导入行号");
    let digits = value[start..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>();
    digits.parse().expect("导入行号")
}

fn has_diagnostic_message_fragment(output: &RunOutput, fragment: &str) -> bool {
    from_str::<Value>(&output.stdout)
        .ok()
        .and_then(|report| report.get("diagnostics").and_then(Value::as_array).cloned())
        .is_some_and(|diagnostics| {
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic_message(diagnostic).contains(fragment))
        })
}

fn diagnostic_name(diagnostic: &Value) -> &str {
    let message = diagnostic_message(diagnostic);
    let (prefix, suffix) = if message.starts_with("The crate-visible declaration ") {
        ("The crate-visible declaration ", " can be private")
    } else {
        ("crate 可见声明 ", " 可以改为私有")
    };
    message
        .strip_prefix(prefix)
        .and_then(|value| value.strip_suffix(suffix))
        .expect("规则消息中包含声明名称")
}

fn message_contains_either(diagnostic: &Value, english: &str, chinese: &str) -> bool {
    let message = diagnostic_message(diagnostic);
    message.contains(english) || message.contains(chinese)
}

fn write_package(root: &Path, name: &str, source: &str) {
    fs::create_dir_all(root.join(name).join("src")).expect("创建 package 源码目录");
    fs::write(root.join(name).join("Cargo.toml"), package_manifest(name))
        .expect("写入 package manifest");
    fs::write(root.join(name).join("src/lib.rs"), source).expect("写入 package 根源码");
}

#[test]
fn cfg_macro_values_are_target_scoped_and_do_not_change_availability() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[[test]]\nname = \"integration\"\npath = \"tests/integration.rs\"\n",
    );
    fixture.write(
        "src/lib.rs",
        "pub fn check() { let _ = cfg!(flavor = \"fast\"); let _ = cfg!(any()); let _ = cfg!(test); }\n",
    );
    fixture.write(
        "tests/integration.rs",
        "#[test]\nfn check() { let _ = cfg!(flavor = \"fast\"); let _ = cfg!(test); }\n",
    );
    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[[cfg]]\npackage = \"sample\"\ntarget = \"sample\"\nname = \"flavor\"\nvalue = \"fast\"\n\n[[cfg]]\npackage = \"sample\"\ntarget = \"integration\"\nname = \"flavor\"\nvalue = \"slow\"\n",
    );
    let config = ConfigLoader::load(ConfigRequest::new(
        Some(fixture.root.join("cargo-cop.toml")),
        fixture.root.clone(),
        fixture.root.clone(),
    ))
    .expect("读取 cfg 配置");
    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo 元数据");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, true))
            .with_all_targets(true)
            .with_cfg_overrides(config.cfg_overrides().to_vec())
            .with_current_directory(fixture.root.clone()),
    )
    .expect("选择所有 targets");
    let package = project.packages().first().expect("选中的 package");
    let snapshot =
        ProjectAnalyzer::analyze(AnalysisRequest::new(package)).expect("catalog messages render");
    let mut lib_flavor = Vec::new();
    let mut integration_flavor = Vec::new();
    let mut lib_test = Vec::new();
    let mut false_predicates = 0;
    for fact in snapshot.facts().cfg_macros() {
        let module = snapshot
            .modules()
            .get(fact.module_id().index())
            .expect("cfg macro module");
        let configured = module
            .configured_ast()
            .node(fact.ast_node_id())
            .expect("cfg macro AST node");
        assert_eq!(configured.availability_decision(), CfgDecision::True);
        match fact.predicate().normalized().as_str() {
            "flavor = \"fast\"" if module.target_name() == "sample" => {
                lib_flavor.push(fact.decision());
            }
            "flavor = \"fast\"" if module.target_name() == "integration" => {
                integration_flavor.push(fact.decision());
            }
            "test" if module.target_name() == "sample" => lib_test.push(fact.decision()),
            "any()" => {
                assert_eq!(fact.decision(), CfgDecision::False);
                false_predicates += 1;
            }
            _ => {}
        }
    }

    assert!(!lib_flavor.is_empty());
    assert!(lib_flavor
        .iter()
        .all(|decision| *decision == CfgDecision::True));
    assert_eq!(integration_flavor, [CfgDecision::False]);
    assert!(lib_test.contains(&CfgDecision::False));
    assert!(lib_test.contains(&CfgDecision::True));
    assert!(false_predicates > 0);
}

#[test]
fn cfg_macro_unknown_reports_predicate_span_and_cli_values_resolve_it() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "pub fn check() { let _ = cfg!(custom_mode = \"fast\"); }\n";
    fixture.write("src/lib.rs", source);

    let unknown = fixture.run(&["--format", "json"]);
    let unknown_report = from_str::<Value>(&unknown.stdout).expect("JSON 报告");
    let unknown_diagnostic = unknown_report["diagnostics"]
        .as_array()
        .expect("诊断数组")
        .iter()
        .find(|diagnostic| diagnostic["analysis_issue"] == "unknown_cfg")
        .expect("unknown_cfg 诊断");
    let start = source.find("custom_mode").expect("predicate 起点");

    assert_eq!(unknown.status, 0, "{}", unknown.stdout);
    assert_eq!(unknown_report["status"], "partial");
    assert!(diagnostic_message(unknown_diagnostic).contains("custom_mode = \"fast\""));
    assert_eq!(unknown_diagnostic["start"]["column"], start + 1);
    assert_eq!(
        unknown_diagnostic["end"]["column"],
        start + "custom_mode = \"fast\"".len() + 1
    );

    let resolved = fixture.run(&["--format", "json", "--cfg", "custom_mode=\"fast\""]);
    assert_eq!(resolved.status, 0, "{}", resolved.stdout);
    assert!(!resolved
        .stdout
        .contains("\"analysis_issue\":\"unknown_cfg\""));
}

#[test]
fn cfg_candidate_shadowed_by_macro_rules_stays_opaque() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "macro_rules! cfg { ($($tokens:tt)*) => { false } }\npub fn check() { let _ = cfg!(custom_mode); }\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let report = from_str::<Value>(&output.stdout).expect("JSON 报告");
    let diagnostics = report["diagnostics"].as_array().expect("诊断数组");

    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(!diagnostics
        .iter()
        .any(|diagnostic| diagnostic["analysis_issue"] == "unknown_cfg"));
    assert!(!diagnostics
        .iter()
        .any(|diagnostic| diagnostic["analysis_issue"] == "parser_coverage"));
}

#[test]
fn cfg_candidate_with_macro_use_import_stays_opaque() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "#[macro_use]\nextern crate std;\npub fn check() { let _ = cfg!(custom_mode); }\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let report = from_str::<Value>(&output.stdout).expect("JSON 报告");
    let diagnostics = report["diagnostics"].as_array().expect("诊断数组");

    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(!diagnostics
        .iter()
        .any(|diagnostic| diagnostic["analysis_issue"] == "unknown_cfg"));
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic["analysis_issue"] == "parser_coverage"
            && message_contains_either(
                diagnostic,
                "Could not confirm this cfg! call",
                "无法确认此 cfg! 调用",
            )
    }));
}

#[test]
fn cfg_candidate_with_macro_use_module_stays_opaque() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[rules.child_module_line_count]\nenabled = false\n",
    );
    fixture.write(
        "src/lib.rs",
        "#[macro_use]\nmod macros;\npub fn check() { let _ = cfg!(custom_mode); }\n",
    );
    fixture.write(
        "src/macros.rs",
        "macro_rules! cfg { ($($tokens:tt)*) => { false } }\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let report = from_str::<Value>(&output.stdout).expect("JSON 报告");
    let diagnostics = report["diagnostics"].as_array().expect("诊断数组");

    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(!diagnostics
        .iter()
        .any(|diagnostic| diagnostic["analysis_issue"] == "unknown_cfg"));
    assert!(!diagnostics
        .iter()
        .any(|diagnostic| diagnostic["analysis_issue"] == "parser_coverage"));
}

#[test]
fn cfg_candidate_before_macro_use_module_declaration_is_evaluated() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[rules.child_module_line_count]\nenabled = false\n\n[rules.out_of_line_modules_at_scope_start]\nenabled = false\n",
    );
    fixture.write(
        "src/lib.rs",
        "pub fn check() { let _ = cfg!(custom_mode); }\n#[macro_use]\nmod macros;\n",
    );
    fixture.write(
        "src/macros.rs",
        "macro_rules! cfg { ($($tokens:tt)*) => { false } }\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let report = from_str::<Value>(&output.stdout).expect("JSON 报告");
    let diagnostics = report["diagnostics"].as_array().expect("诊断数组");

    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic["analysis_issue"] == "unknown_cfg"));
    assert!(!diagnostics.iter().any(|diagnostic| {
        diagnostic["analysis_issue"] == "parser_coverage"
            && message_contains_either(
                diagnostic,
                "Could not confirm this cfg! call",
                "无法确认此 cfg! 调用",
            )
    }));
}

#[test]
fn malformed_builtin_cfg_predicate_reports_the_failing_source_position() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "pub fn check() { let _ = cfg!(not(unix, windows)); }\n";
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);
    let report = from_str::<Value>(&output.stdout).expect("JSON 报告");
    let diagnostic = report["diagnostics"]
        .as_array()
        .expect("诊断数组")
        .iter()
        .find(|diagnostic| {
            diagnostic["analysis_issue"] == "parser_coverage"
                && message_contains_either(
                    diagnostic,
                    "Could not parse the cfg! predicate",
                    "无法解析此处的 cfg! predicate",
                )
        })
        .expect("malformed cfg predicate 诊断");
    let failing_token = source.find("windows").expect("错误参数位置");

    assert_eq!(output.status, 2, "{}", output.stdout);
    assert_eq!(diagnostic["start"]["column"], failing_token + 1);
    assert_eq!(diagnostic["end"]["column"], failing_token + 2);
    assert!(!output.stdout.contains("\"analysis_issue\":\"unknown_cfg\""));
}

#[test]
fn scoped_custom_cfg_values_are_not_proof_of_cargo_dependency_activation() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\nmembers = [\"vendor\"]\nresolver = \"2\"\n\n[target.'cfg(custom_link)'.dependencies]\nvendor = { path = \"vendor\" }\n",
    );
    fixture.write("src/lib.rs", "fn direct() { let _ = vendor::Thing; }\n");
    fixture.write(
        "vendor/Cargo.toml",
        "[package]\nname = \"vendor\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write("vendor/src/lib.rs", "pub struct Thing;\n");
    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[[cfg]]\npackage = \"app\"\ntarget = \"app\"\nname = \"custom_link\"\n",
    );

    let output = fixture.run(&["--format", "json", "--package", "app"]);

    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(!output.has_rule("no_inline_qualified_path"));
    let report: Value = from_str(&output.stdout).unwrap();
    assert_eq!(report["diagnostics"][0]["analysis_issue"], "unknown_cfg");
    assert_eq!(report["diagnostics"][0]["cfg_condition"], "custom_link");
    assert!(report["diagnostics"][0]["path"].is_null());
}

#[test]
fn scans_direct_binary_and_cargo_subcommand_with_identical_output() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "pub fn ready() {}\n");
    let direct = fixture.run(&["--format", "json"]);
    let cargo = fixture.run_cargo_subcommand(&["--format", "json"]);
    assert_eq!(direct.status, 0, "{}", direct.stderr);
    assert_eq!(cargo.status, 0, "{}", cargo.stderr);
    assert_eq!(direct.stdout, cargo.stdout);
    assert!(direct.stdout.contains("\"schema_version\":5"));
    assert!(direct.stdout.contains("\"status\":\"complete\""));
}

#[test]
fn selects_workspace_packages_and_all_targets() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"first\", \"second\"]\nresolver = \"2\"\n",
    );
    write_package(
        &fixture.root,
        "first",
        "#[allow(dead_code)]\nfn first() {}\n",
    );
    write_package(
        &fixture.root,
        "second",
        "#[allow(dead_code)]\nfn second() {}\n",
    );
    fixture.write(
        "first/examples/example.rs",
        "#[allow(dead_code)]\nfn example_only() {}\nfn main() {}\n",
    );
    fixture.write(
        "first/Cargo.toml",
        "[package]\nname = \"first\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[[example]]\nname = \"example\"\npath = \"examples/example.rs\"\n",
    );
    let workspace = fixture.run(&["--format", "json"]);
    let package = fixture.run(&["--format", "json", "--package", "first"]);
    let all_targets = fixture.run(&["--format", "json", "--package", "first", "--all-targets"]);
    let package_manifest =
        fixture.run(&["--format", "json", "--manifest-path", "first/Cargo.toml"]);
    let package_workspace = fixture.run(&[
        "--format",
        "json",
        "--manifest-path",
        "first/Cargo.toml",
        "--workspace",
    ]);
    assert_eq!(workspace.status, 1, "{}", workspace.stderr);
    assert!(workspace.stdout.contains("\"package\":\"first\""));
    assert!(workspace.stdout.contains("\"package\":\"second\""));
    assert_eq!(package.status, 1, "{}", package.stderr);
    assert!(package.stdout.contains("\"package\":\"first\""));
    assert!(!package.stdout.contains("\"package\":\"second\""));
    assert!(!package.stdout.contains("example_only"));
    assert_eq!(all_targets.status, 1, "{}", all_targets.stderr);
    assert!(all_targets.stdout.contains("examples/example.rs"));
    assert_eq!(package_manifest.status, 1, "{}", package_manifest.stderr);
    assert!(package_manifest.stdout.contains("\"package\":\"first\""));
    assert!(!package_manifest.stdout.contains("\"package\":\"second\""));
    assert_eq!(package_workspace.status, 1, "{}", package_workspace.stderr);
    assert!(package_workspace.stdout.contains("\"package\":\"first\""));
    assert!(package_workspace.stdout.contains("\"package\":\"second\""));
}

#[test]
fn applies_config_severity_and_command_line_precedence() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "#[allow(dead_code)]\nfn unused() {}\n");
    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[rules.no_lint_relaxation]\nseverity = \"warning\"\n",
    );
    let configured = fixture.run(&["--format", "json"]);
    let overridden = fixture.run(&["--format", "json", "--severity", "no_lint_relaxation=error"]);
    let disabled = fixture.run(&["--format", "json", "--disable-rule", "no_lint_relaxation"]);
    assert_eq!(configured.status, 0, "{}", configured.stderr);
    assert!(configured.stdout.contains("\"severity\":\"warning\""));
    assert_eq!(overridden.status, 1, "{}", overridden.stderr);
    assert!(overridden.stdout.contains("\"severity\":\"error\""));
    assert_eq!(disabled.status, 0, "{}", disabled.stderr);
    assert!(!disabled.has_rule("no_lint_relaxation"));
}

#[test]
fn displays_warnings_by_default() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "include!(\"generated.rs\");\n");
    fixture.write("src/generated.rs", "pub fn generated() {}\n");

    let output = fixture.run(&["--format", "json"]);
    let report = from_str::<Value>(&output.stdout).expect("JSON 报告");

    assert_eq!(output.status, 0, "{}", output.stderr);
    assert_eq!(report["status"], "partial");
    assert_eq!(report["summary"]["warnings"], 1);
    assert_eq!(report["summary"]["suppressed_warnings"], 0);
    assert_eq!(report["diagnostics"][0]["analysis_issue"], "dynamic_input");
}

#[test]
fn excludes_include_macros_inside_false_trait_members() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "trait Conditional { #[cfg(any())] fn disabled() { include!(\"hidden.rs\"); } }\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 0, "{}", output.stderr);
    assert!(!output
        .stdout
        .contains("\"analysis_issue\":\"dynamic_input\""));
}

#[test]
fn only_complete_standard_include_paths_receive_dynamic_input_diagnostics() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("include_identity"));
    fixture.write(
        "src/lib.rs",
        "std::include!(\"generated.rs\");\ncustom::include!(\"custom.rs\");\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let diagnostics = snapshot.diagnostics();

    assert_eq!(
        diagnostics
            .iter()
            .filter(|diagnostic| matches!(
                diagnostic.kind(),
                DiagnosticKind::Analysis(AnalysisIssueKind::DynamicInput)
            ))
            .count(),
        1
    );
    assert!(diagnostics.iter().any(|diagnostic| matches!(
        diagnostic.kind(),
        DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
    )));
}

#[test]
fn suppresses_warnings_but_preserves_errors_and_partial_status() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "mod child;\n#[cfg(mystery_flag)]\nmod conditional;\ninclude!(\"generated.rs\");\nmake_modules!();\n#[allow(dead_code)]\nfn relaxed() {}\nstruct First;\nstruct Second;\n",
    );
    fixture.write("src/child.rs", "pub fn exposed() {}\n");
    fixture.write("src/conditional.rs", "pub fn conditional() {}\n");
    fixture.write("src/generated.rs", "pub fn generated() {}\n");
    fixture.write(
        "cargo-cop.toml",
        "version = 4\nallow_warnings = true\n\n[rules.no_lint_relaxation]\nseverity = \"warning\"\n\n[rules.item_spacing]\nseverity = \"warning\"\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let report = from_str::<Value>(&output.stdout).expect("JSON 报告");
    let diagnostics = report["diagnostics"].as_array().expect("诊断数组");

    assert_eq!(output.status, 1, "{}", output.stderr);
    assert_eq!(report["status"], "partial");
    assert_eq!(report["summary"]["warnings"], 0);
    assert!(report["summary"]["suppressed_warnings"]
        .as_u64()
        .is_some_and(|count| count >= 5));
    let error_count = report["summary"]["errors"].as_u64().expect("错误数");
    assert!(error_count > 0);
    assert_eq!(diagnostics.len() as u64, error_count);
    assert!(diagnostics
        .iter()
        .all(|diagnostic| diagnostic["severity"] == "error"));
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic["rule_id"] == "child_public_free_functions"));

    fixture.write("src/lib.rs", "mod absent;\ninclude!(\"generated.rs\");\n");
    let incomplete = fixture.run(&["--format", "json"]);
    let incomplete_report = from_str::<Value>(&incomplete.stdout).expect("JSON 部分扫描报告");

    assert_eq!(incomplete.status, 2, "{}", incomplete.stderr);
    assert_eq!(incomplete_report["status"], "incomplete");
    assert_eq!(incomplete_report["summary"]["suppressed_warnings"], 1);
}

#[test]
fn uses_one_resolved_locale_for_help_and_json_messages() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"member\"]\nresolver = \"2\"\n",
    );
    fixture.write("member/Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "member/src/lib.rs",
        "#[allow(dead_code)]\nfn hidden() {}\n\npub struct First;\npub struct Second;\n",
    );
    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[i18n]\nlocale = \"en-US\"\n",
    );

    let help = fixture.run(&["--manifest-path", "member/Cargo.toml", "--help"]);
    let configured = fixture.run(&["--manifest-path", "member/Cargo.toml", "--format", "json"]);
    let overridden = fixture.run(&[
        "--manifest-path",
        "member/Cargo.toml",
        "--format",
        "json",
        "--locale",
        "zh-CN",
    ]);
    let english_human = fixture.run(&[
        "--manifest-path",
        "member/Cargo.toml",
        "--format",
        "human",
        "--locale",
        "en-US",
    ]);
    let chinese_human = fixture.run(&[
        "--manifest-path",
        "member/Cargo.toml",
        "--format",
        "human",
        "--locale",
        "zh-CN",
    ]);
    let regional_fallback = fixture.run(&[
        "--manifest-path",
        "member/Cargo.toml",
        "--format",
        "json",
        "--locale",
        "en-150",
    ]);
    let invalid_arguments = fixture.run(&["--format", "json", "--locale", "en-US", "--unknown"]);
    let english = from_str::<Value>(&configured.stdout).expect("英文 JSON 报告");
    let chinese = from_str::<Value>(&overridden.stdout).expect("中文 JSON 报告");
    let argument_error = from_str::<Value>(&invalid_arguments.stdout).expect("参数错误 JSON 报告");
    let english_spacing_diagnostics = rule_diagnostics(&configured, "item_spacing");
    let chinese_spacing_diagnostics = rule_diagnostics(&overridden, "item_spacing");
    let english_diagnostic = &english_spacing_diagnostics[0];
    let chinese_diagnostic = &chinese_spacing_diagnostics[0];
    let english_diagnostics = english["diagnostics"].as_array().expect("英文诊断数组");
    let chinese_diagnostics = chinese["diagnostics"].as_array().expect("中文诊断数组");

    assert!(help.stdout.contains("Usage: cargo-cop"));
    assert_eq!(configured.status, 1, "{}", configured.stderr);
    assert_eq!(overridden.status, configured.status);
    assert_eq!(english["locale"], "en-US");
    assert_eq!(chinese["locale"], "zh-CN");
    assert_eq!(english["status"], chinese["status"]);
    assert_eq!(english["summary"], chinese["summary"]);
    assert_eq!(english_diagnostic["rule_id"], "item_spacing");
    assert_eq!(english_diagnostic["rule_id"], chinese_diagnostic["rule_id"]);
    assert_ne!(english_diagnostic["message"], chinese_diagnostic["message"]);
    assert_eq!(english["diagnostics"].as_array().map(Vec::len), Some(2));
    assert_eq!(english_human.status, configured.status);
    assert_eq!(chinese_human.status, configured.status);
    assert_eq!(regional_fallback.status, configured.status);
    assert_eq!(
        from_str::<Value>(&regional_fallback.stdout).expect("regional locale JSON")["locale"],
        "en-US"
    );
    for diagnostic in english_diagnostics {
        assert!(english_human
            .stdout
            .contains(diagnostic_message(diagnostic)));
    }
    for diagnostic in chinese_diagnostics {
        assert!(chinese_human
            .stdout
            .contains(diagnostic_message(diagnostic)));
    }
    assert_eq!(invalid_arguments.status, 2);
    assert_eq!(argument_error["locale"], "en-US");
    assert_eq!(argument_error["diagnostics"][0]["tool_error"], "arguments");
}

#[test]
fn queries_the_localized_rule_catalog_without_project_discovery() {
    let fixture = Fixture::new();
    fixture.write("cargo-cop.toml", "not a valid configuration file");

    let listed = fixture.run(&["--list-rules", "--format", "json", "--locale", "en-US"]);
    let listed_report = from_str::<Value>(&listed.stdout).expect("规则目录 JSON");
    let listed_rules = listed_report["rules"].as_array().expect("规则数组");
    let rule_ids = listed_rules
        .iter()
        .map(|rule| rule["rule_id"].as_str().expect("规则 ID"))
        .collect::<Vec<_>>();

    assert_eq!(listed.status, 0, "{}", listed.stderr);
    assert_eq!(listed_report["schema_version"], 1);
    assert_eq!(listed_report["kind"], "rule_catalog");
    assert_eq!(
        rule_ids,
        [
            "module_file_layout",
            "no_lint_relaxation",
            "item_spacing",
            "item_trivia_order",
            "child_module_visibility",
            "no_parent_path_attribute",
            "no_path_attribute_in_src",
            "no_parent_private_dependency",
            "child_module_line_count",
            "crate_root_line_count",
            "impl_locality",
            "trait_impl_locality",
            "private_fields_for_behavior_types",
            "private_constants",
            "private_statics",
            "child_public_free_functions",
            "declaration_before_use",
            "parameter_limit",
            "tuple_arity",
            "no_inline_qualified_path",
            "no_glob_imports",
            "merge_common_prefix_imports",
            "extern_crate_at_scope_start",
            "imports_at_scope_start",
            "out_of_line_modules_at_scope_start",
            "use_group_spacing",
            "cfg_inside_use_tree",
            "unnecessary_pub_crate",
            "no_pub_in_visibility",
            "no_member_path_dependencies",
        ]
    );
    for rule in listed_rules {
        assert!(!rule["summary"].as_str().expect("规则简述").is_empty());
        assert!(!rule["description"]
            .as_str()
            .expect("规则完整说明")
            .is_empty());
        assert_eq!(rule["default_enabled"], true);
        assert_eq!(rule["default_severity"], "error");
    }
    let inherent_rule = listed_rules
        .iter()
        .find(|rule| rule["rule_id"] == "impl_locality")
        .expect("固有 impl 规则");
    assert!(inherent_rule["description"]
        .as_str()
        .expect("固有 impl 说明")
        .contains("same source file"));
    let trait_rule = listed_rules
        .iter()
        .find(|rule| rule["rule_id"] == "trait_impl_locality")
        .expect("trait impl 规则");
    let trait_description = trait_rule["description"].as_str().expect("trait impl 说明");
    assert!(trait_description.contains("module namespace"));
    assert!(trait_description.contains("primitive"));
    assert!(trait_description.contains("external trait"));
    let glob_rule = listed_rules
        .iter()
        .find(|rule| rule["rule_id"] == "no_glob_imports")
        .expect("glob 导入规则");
    let glob_summary = glob_rule["summary"].as_str().expect("glob 规则简述");
    let glob_description = glob_rule["description"]
        .as_str()
        .expect("glob 规则完整说明");
    assert!(glob_summary.contains('*'));
    assert!(glob_summary.contains("uncertain"));
    assert!(glob_summary.contains("explicitly"));
    assert!(glob_description.contains("macro candidates"));
    assert!(glob_description.contains("static analysis"));
    assert!(glob_description.contains("explicit imported names"));
    let parent_private_rule = listed_rules
        .iter()
        .find(|rule| rule["rule_id"] == "no_parent_private_dependency")
        .expect("祖先私有依赖规则");
    assert!(!parent_private_rule["description"]
        .as_str()
        .expect("祖先私有依赖说明")
        .contains("super::*"));
    let path_attribute_rule = listed_rules
        .iter()
        .find(|rule| rule["rule_id"] == "no_path_attribute_in_src")
        .expect("src 路径属性规则");
    let path_attribute_description = path_attribute_rule["description"]
        .as_str()
        .expect("src 路径属性规则说明");
    assert!(path_attribute_description.contains("src/"));
    assert!(path_attribute_description.contains("tests/"));
    assert!(path_attribute_description.contains("benches/"));

    for rule_id in [
        "impl_locality",
        "trait_impl_locality",
        "no_pub_in_visibility",
        "use_group_spacing",
        "no_glob_imports",
        "no_path_attribute_in_src",
        "crate_root_line_count",
        "private_constants",
        "private_statics",
    ] {
        let explanation = fixture.run(&[
            "--explain-rule",
            rule_id,
            "--format",
            "json",
            "--locale",
            "en-US",
        ]);
        let report = from_str::<Value>(&explanation.stdout).expect("规则说明 JSON");
        assert_eq!(explanation.status, 0, "{}", explanation.stderr);
        assert_eq!(report["rule"]["rule_id"], rule_id);
        assert!(!report["rule"]["description"]
            .as_str()
            .expect("完整规则说明")
            .is_empty());
    }

    for locale in ["en-US", "zh-CN"] {
        let explanation = fixture.run(&[
            "--explain-rule",
            "crate_root_line_count",
            "--format",
            "json",
            "--locale",
            locale,
        ]);
        let report = from_str::<Value>(&explanation.stdout).expect("crate root 规则说明 JSON");
        assert_eq!(explanation.status, 0, "{}", explanation.stderr);
        assert_eq!(report["rule"]["rule_id"], "crate_root_line_count");
        assert_eq!(report["rule"]["default_enabled"], true);
        assert_eq!(report["rule"]["default_severity"], "error");
        assert!(!report["rule"]["summary"]
            .as_str()
            .expect("crate root 规则简述")
            .is_empty());
        assert!(!report["rule"]["description"]
            .as_str()
            .expect("crate root 规则说明")
            .is_empty());
        let description = report["rule"]["description"]
            .as_str()
            .expect("crate root 规则说明");
        assert!(description.contains("600"));
        assert!(description.contains("Cargo.toml"));
    }

    let cargo_list =
        fixture.run_cargo_subcommand(&["--list-rules", "--format", "json", "--locale", "en-US"]);
    assert_eq!(cargo_list.status, 0, "{}", cargo_list.stderr);
    assert_eq!(cargo_list.stdout, listed.stdout);

    let chinese_list = fixture.run(&["--list-rules", "--format", "json", "--locale", "zh-CN"]);
    let chinese_report = from_str::<Value>(&chinese_list.stdout).expect("中文规则目录 JSON");
    let chinese_rules = chinese_report["rules"].as_array().expect("中文规则数组");
    assert_eq!(chinese_list.status, 0, "{}", chinese_list.stderr);
    assert_eq!(chinese_rules.len(), listed_rules.len());
    for (english, chinese) in listed_rules.iter().zip(chinese_rules) {
        assert_eq!(english["rule_id"], chinese["rule_id"]);
        assert_ne!(english["summary"], chinese["summary"]);
        assert_ne!(english["description"], chinese["description"]);
    }
    for rule_id in ["private_constants", "private_statics"] {
        for locale in ["en-US", "zh-CN"] {
            let explanation = fixture.run(&[
                "--explain-rule",
                rule_id,
                "--format",
                "json",
                "--locale",
                locale,
            ]);
            let report = from_str::<Value>(&explanation.stdout).expect("localized rule JSON");
            assert_eq!(explanation.status, 0, "{}", explanation.stderr);
            assert_eq!(report["rule"]["rule_id"], rule_id);
            assert_eq!(report["rule"]["default_enabled"], true);
            assert_eq!(report["rule"]["default_severity"], "error");
            assert!(!report["rule"]["summary"]
                .as_str()
                .expect("localized rule summary")
                .is_empty());
            assert!(!report["rule"]["description"]
                .as_str()
                .expect("localized rule description")
                .is_empty());
        }
    }
    let chinese_glob_rule = chinese_rules
        .iter()
        .find(|rule| rule["rule_id"] == "no_glob_imports")
        .expect("中文 glob 导入规则");
    let chinese_glob_summary = chinese_glob_rule["summary"]
        .as_str()
        .expect("中文 glob 规则简述");
    let chinese_glob_description = chinese_glob_rule["description"]
        .as_str()
        .expect("中文 glob 规则完整说明");
    assert!(chinese_glob_summary.contains('*'));
    assert!(chinese_glob_summary.contains("不确定性"));
    assert!(chinese_glob_summary.contains("显式导入"));
    assert!(chinese_glob_description.contains("宏候选集"));
    assert!(chinese_glob_description.contains("静态分析"));
    assert!(chinese_glob_description.contains("显式导入名称"));

    let cargo_subcommand = fixture.run_cargo_subcommand(&[
        "--explain-rule",
        "parameter_limit",
        "--format",
        "json",
        "--locale",
        "zh-CN",
    ]);
    let explained_report = from_str::<Value>(&cargo_subcommand.stdout).expect("中文规则说明 JSON");
    let explained_rule = &explained_report["rule"];
    assert_eq!(cargo_subcommand.status, 0, "{}", cargo_subcommand.stderr);
    assert_eq!(explained_report["schema_version"], 1);
    assert_eq!(explained_report["kind"], "rule_catalog");
    assert_eq!(explained_rule["rule_id"], "parameter_limit");
    assert_eq!(explained_rule["default_enabled"], true);
    assert_eq!(explained_rule["default_severity"], "error");
    assert!(explained_rule["summary"]
        .as_str()
        .expect("规则简述")
        .contains('参'));
    assert!(!explained_rule["description"]
        .as_str()
        .expect("规则完整说明")
        .is_empty());

    let direct_explanation = fixture.run(&[
        "--explain-rule",
        "parameter_limit",
        "--format",
        "json",
        "--locale",
        "zh-CN",
    ]);
    assert_eq!(
        direct_explanation.status, 0,
        "{}",
        direct_explanation.stderr
    );
    assert_eq!(direct_explanation.stdout, cargo_subcommand.stdout);

    let human = fixture.run(&["--explain-rule", "parameter_limit"]);
    assert_eq!(human.status, 0, "{}", human.stderr);
    assert!(human.stdout.contains("[rules.parameter_limit]"));
    assert!(human.stdout.contains("--disable-rule parameter_limit"));
    assert!(human
        .stdout
        .contains("--severity parameter_limit=warning|error"));

    let human_list = fixture.run(&["--list-rules"]);
    assert_eq!(human_list.status, 0, "{}", human_list.stderr);
    assert!(human_list.stdout.contains("Rule catalog (30 rules):"));
    assert!(human_list
        .stdout
        .contains("crate_root_line_count [enabled, error]"));
    assert!(human_list
        .stdout
        .contains("parameter_limit [enabled, error]"));
    assert!(human_list
        .stdout
        .contains("no_pub_in_visibility [enabled, error]"));
    assert!(human_list
        .stdout
        .contains("no_member_path_dependencies [enabled, error]"));
    assert!(human_list
        .stdout
        .contains("use_group_spacing [enabled, error]"));
    assert!(human_list
        .stdout
        .contains("item_trivia_order [enabled, error]"));
    assert!(human_list
        .stdout
        .contains("private_constants [enabled, error]"));
    assert!(human_list
        .stdout
        .contains("private_statics [enabled, error]"));
    assert!(human_list
        .stdout
        .contains("no_path_attribute_in_src [enabled, error]"));
}

#[test]
fn checks_private_constants_and_statics_across_supported_item_scopes() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("private_constants_statics"));
    let source = "pub const PUBLIC_CONSTANT: usize = 1;\n\
pub(crate) const CRATE_CONSTANT: usize = 2;\n\
pub(super) const PARENT_CONSTANT: usize = 3;\n\
pub(self) const SELF_CONSTANT: usize = 4;\n\
const PRIVATE_CONSTANT: usize = 5;\n\
const fn constant_function() -> usize { 6 }\n\
struct AssociatedConstants;\n\
impl AssociatedConstants {\n\
    pub const ASSOCIATED_CONSTANT: usize = 7;\n\
    const PRIVATE_ASSOCIATED_CONSTANT: usize = 8;\
}\n\
trait TraitConstants {\n\
    const TRAIT_CONSTANT: usize;\
}\n\
pub static PUBLIC_STATIC: usize = 1;\n\
pub(crate) static CRATE_STATIC: usize = 2;\n\
pub(super) static PARENT_STATIC: usize = 3;\n\
pub(self) static SELF_STATIC: usize = 4;\n\
static PRIVATE_STATIC: usize = 5;\
\
extern \"C\" {\n\
    pub static FOREIGN_STATIC: usize;\n\
    static PRIVATE_FOREIGN_STATIC: usize;\n\
}\n\
fn block_items() {\n\
    pub const BLOCK_CONSTANT: usize = 9;\n\
    const PRIVATE_BLOCK_CONSTANT: usize = 10;\n\
    pub static BLOCK_STATIC: usize = 9;\n\
    static PRIVATE_BLOCK_STATIC: usize = 10;\n\
}\n\
#[cfg(any())] pub const DISABLED_CONSTANT: usize = 11;\n\
#[cfg(all())] pub const ENABLED_CONSTANT: usize = 12;\n\
#[cfg(any())] pub static DISABLED_STATIC: usize = 11;\n\
#[cfg(all())] pub static ENABLED_STATIC: usize = 12;\n";
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);
    let constants = rule_diagnostics(&output, "private_constants");
    let statics = rule_diagnostics(&output, "private_statics");
    assert_eq!(output.status, 1, "{}", output.stderr);
    assert_eq!(constants.len(), 7, "{}", output.stdout);
    assert_eq!(statics.len(), 7, "{}", output.stdout);
    assert!(constants
        .iter()
        .chain(&statics)
        .all(|diagnostic| diagnostic["severity"] == "error"));
    let constant_excerpts = constants
        .iter()
        .map(|diagnostic| diagnostic_excerpt(source, diagnostic))
        .collect::<Vec<_>>();
    for expected in [
        "pub const PUBLIC_CONSTANT: usize = 1;",
        "pub(crate) const CRATE_CONSTANT: usize = 2;",
        "pub(super) const PARENT_CONSTANT: usize = 3;",
        "pub(self) const SELF_CONSTANT: usize = 4;",
        "pub const ASSOCIATED_CONSTANT: usize = 7;",
        "pub const BLOCK_CONSTANT: usize = 9;",
        "#[cfg(all())] pub const ENABLED_CONSTANT: usize = 12;",
    ] {
        assert!(constant_excerpts.contains(&expected), "missing {expected}");
    }
    let static_excerpts = statics
        .iter()
        .map(|diagnostic| diagnostic_excerpt(source, diagnostic))
        .collect::<Vec<_>>();
    for expected in [
        "pub static PUBLIC_STATIC: usize = 1;",
        "pub(crate) static CRATE_STATIC: usize = 2;",
        "pub(super) static PARENT_STATIC: usize = 3;",
        "pub(self) static SELF_STATIC: usize = 4;",
        "pub static FOREIGN_STATIC: usize;",
        "pub static BLOCK_STATIC: usize = 9;",
        "#[cfg(all())] pub static ENABLED_STATIC: usize = 12;",
    ] {
        assert!(static_excerpts.contains(&expected), "missing {expected}");
    }
    assert!(constants.iter().all(|diagnostic| {
        !diagnostic_message(diagnostic).is_empty()
            && diagnostic_message(diagnostic).contains("private")
    }));
    assert!(statics.iter().all(|diagnostic| {
        !diagnostic_message(diagnostic).is_empty()
            && diagnostic_message(diagnostic).contains("private")
    }));

    let cli_overrides = fixture.run(&[
        "--format",
        "json",
        "--disable-rule",
        "private_constants",
        "--severity",
        "private_statics=warning",
    ]);
    assert!(rule_diagnostics(&cli_overrides, "private_constants").is_empty());
    let cli_statics = rule_diagnostics(&cli_overrides, "private_statics");
    assert_eq!(cli_statics.len(), 7, "{}", cli_overrides.stdout);
    assert!(cli_statics
        .iter()
        .all(|diagnostic| diagnostic["severity"] == "warning"));

    fixture.write(
        "rules.toml",
        "version = 4\n\n[rules.private_constants]\nseverity = \"warning\"\n\n[rules.private_statics]\nenabled = false\n",
    );
    let config_overrides = fixture.run(&["--format", "json", "--config", "rules.toml"]);
    let config_constants = rule_diagnostics(&config_overrides, "private_constants");
    assert_eq!(config_constants.len(), 7, "{}", config_overrides.stdout);
    assert!(config_constants
        .iter()
        .all(|diagnostic| diagnostic["severity"] == "warning"));
    assert!(rule_diagnostics(&config_overrides, "private_statics").is_empty());
}

#[test]
fn grouped_globs_are_linted_at_the_star_with_the_effective_path() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("grouped_globs"));
    for source in [
        "use core::option::Option::{self, *};\n",
        "pub use core::option::Option::{{*}};\n",
        "pub(crate) use core::option::Option::{*};\n",
        "fn local() { use core::option::Option::{self as Alias, /* keep */ *,}; }\n",
    ] {
        fixture.write("src/lib.rs", source);
        let output = fixture.run(&["--format", "json", "--locale", "en-US"]);
        assert_eq!(output.status, 1, "{}", output.stdout);
        let globs = rule_diagnostics(&output, "no_glob_imports");
        assert_eq!(globs.len(), 1, "{}", output.stdout);
        assert_eq!(diagnostic_excerpt(source, &globs[0]), "*");
        assert!(diagnostic_message(&globs[0]).contains("core::option::Option hides"));
        let disabled = fixture.run(&["--format", "json", "--disable-rule", "no_glob_imports"]);
        assert_eq!(disabled.status, 0, "{}", disabled.stdout);
    }
}

#[test]
fn grouped_globs_preserve_siblings_and_bind_only_explicit_names() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("use_leaf_projection"));
    let source = "use core::{fmt, option::{Option::{self, *},}, result::Result};\n\
        use core::marker::{};\n\
        use core::hash::Hash as _;\n\
        #[cfg(any())] use core::iter::{*};\n\
        fn f() { use core::option::Option::*; use core::result::Result::{self as R, *}; use core::mem::{}; }\n";
    fixture.write("src/lib.rs", source);
    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let imports = snapshot
        .facts()
        .use_references_for_module(root)
        .collect::<Vec<_>>();
    assert!(imports.iter().all(|reference| reference.is_supported()));
    let paths = imports
        .iter()
        .map(|reference| (reference.segments().join("::"), reference.is_glob()))
        .collect::<Vec<_>>();
    assert_eq!(
        paths,
        [
            ("core::fmt".to_owned(), false),
            ("core::option::Option::self".to_owned(), false),
            ("core::option::Option".to_owned(), true),
            ("core::result::Result".to_owned(), false),
            ("core::hash::Hash".to_owned(), false),
            ("core::option::Option".to_owned(), true),
            ("core::result::Result::self".to_owned(), false),
            ("core::result::Result".to_owned(), true),
        ]
    );
    assert_eq!(
        imports
            .iter()
            .filter(|reference| reference.is_glob())
            .map(|reference| &source[reference.bounds()])
            .collect::<Vec<_>>(),
        ["*", "core::option::Option::*", "*"]
    );
    let mut bindings = snapshot
        .symbols()
        .definitions()
        .iter()
        .filter(|definition| definition.kind() == SymbolKind::UseAlias)
        .map(|definition| definition.name())
        .collect::<Vec<_>>();
    bindings.sort_unstable();
    assert_eq!(bindings, ["Option", "R", "Result", "fmt"]);
}

#[test]
fn empty_and_anonymous_imports_do_not_shadow_standard_macro_profiles() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("empty_macro_imports"));
    fixture.write(
        "src/lib.rs",
        "use core::{};\nuse std::{fmt::Debug as _};\nfn local() { use core::{}; core::assert!(true); std::assert!(true); }\n",
    );
    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let calls = root
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status())
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 2);
    assert!(
        calls
            .iter()
            .all(|status| matches!(status, MacroInputParseResult::Parsed(_))),
        "{calls:?}"
    );
}

#[test]
fn reports_supported_glob_use_leaves_with_precise_spans_and_configuration() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("glob_imports"));
    let source = "mod foo { pub mod bar { pub struct A; } pub struct Baz; pub mod nested { pub mod qux { pub struct C; } pub mod inner { pub struct D; } } }\n\
use crate::foo::*;\n\
use crate::foo::{bar::*, Baz, nested::{qux::*, inner::*}};\n\
pub use crate::foo::*;\n\
pub(crate) use crate::foo::nested::*;\n\
pub(in crate) use crate::foo::bar::*;\n\
#[cfg(any())]\nuse crate::foo::*;\n\
fn local() { use crate::foo::bar::*; let product = 2 * 3; let pointer: *const u8 = core::ptr::null(); let mutable: *mut u8 = core::ptr::null_mut(); }\n\
macro_rules! generated_import { () => { use crate::foo::*; }; }\n\
macro_rules! repeated_tokens { ($($value:tt)*) => {}; }\n\
mod parent;\n";
    let child_helpers = (0..70)
        .map(|index| format!("fn helper_{index}() {{}}\n\n"))
        .collect::<String>();
    let child_source = format!("use super::*;\nuse super::private_module::*;\n\n{child_helpers}");
    fixture.write("src/lib.rs", source);
    fixture.write("src/parent/child.rs", &child_source);
    fixture.write(
        "src/parent.rs",
        "mod private_module { pub struct Hidden; }\npub mod child;\n",
    );

    let default = fixture.run(&["--format", "json", "--locale", "en-US"]);
    let glob_diagnostics = rule_diagnostics(&default, "no_glob_imports");
    assert_eq!(glob_diagnostics.len(), 10, "{}", default.stdout);
    assert_eq!(default.status, 1, "{}", default.stderr);
    assert!(glob_diagnostics
        .iter()
        .all(|diagnostic| diagnostic["severity"] == "error"));
    assert!(rule_diagnostics(&default, "no_parent_private_dependency").is_empty());

    let mut root_excerpts = Vec::new();
    let mut child_excerpts = Vec::new();
    for diagnostic in &glob_diagnostics {
        let path = diagnostic["path"].as_str().expect("诊断路径");
        let excerpt = if path.ends_with("parent/child.rs") {
            diagnostic_excerpt(&child_source, diagnostic)
        } else {
            diagnostic_excerpt(source, diagnostic)
        };
        assert!(excerpt.contains('*'), "{excerpt:?}");
        assert!(diagnostic_message(diagnostic).contains('*'));
        assert!(diagnostic_message(diagnostic).contains("explicitly"));
        assert!(diagnostic_message(diagnostic).contains("uncertain"));
        if path.ends_with("parent/child.rs") {
            child_excerpts.push(excerpt.to_owned());
        } else {
            root_excerpts.push(excerpt.to_owned());
        }
    }
    assert_eq!(
        root_excerpts.iter().map(String::as_str).collect::<Vec<_>>(),
        [
            "crate::foo::*",
            "bar::*",
            "qux::*",
            "inner::*",
            "crate::foo::*",
            "crate::foo::nested::*",
            "crate::foo::bar::*",
            "crate::foo::bar::*",
        ]
    );
    assert_eq!(
        child_excerpts
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["super::*", "super::private_module::*"]
    );

    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[rules.no_glob_imports]\nenabled = false\n",
    );
    let disabled = fixture.run(&["--format", "json"]);
    assert!(
        rule_diagnostics(&disabled, "no_glob_imports").is_empty(),
        "{}",
        disabled.stdout
    );

    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[rules.no_glob_imports]\nseverity = \"warning\"\n",
    );
    let warning = fixture.run(&["--format", "json"]);
    let warning_diagnostics = rule_diagnostics(&warning, "no_glob_imports");
    assert_eq!(warning_diagnostics.len(), 10, "{}", warning.stdout);
    assert!(warning_diagnostics
        .iter()
        .all(|diagnostic| diagnostic["severity"] == "warning"));

    let chinese = fixture.run(&["--format", "json", "--locale", "zh-CN"]);
    let chinese_diagnostics = rule_diagnostics(&chinese, "no_glob_imports");
    assert_eq!(chinese_diagnostics.len(), 10, "{}", chinese.stdout);
    assert!(chinese_diagnostics.iter().all(|diagnostic| {
        diagnostic_message(diagnostic).contains('*')
            && diagnostic_message(diagnostic).contains("显式导入")
            && diagnostic_message(diagnostic).contains("不确定性")
    }));
}

#[test]
fn reports_only_explicit_pub_in_visibility_at_each_local_scope() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "pub( /* comment */ in crate) struct Root;\npub(crate) struct CrateVisible;\npub(super) struct ParentVisible;\npub(self) struct SelfVisible;\n#[cfg(any())]\npub(in crate) struct Disabled;\n#[cfg(mystery_cfg)]\npub(in crate) struct Unknown;\npub(in crate) mod restricted_api { pub(crate) struct Inner; }\nmod api {\n    pub(in crate::api) use core::fmt::Debug;\n    pub(crate) struct Record {\n        pub(in crate::api) field: u8,\n        pub(super) visible_to_parent: u8,\n    }\n    struct Local;\n    impl Local { pub(in crate::api) fn method() {} }\n    extern \"C\" { pub(in crate::api) fn foreign(); }\n    mod nested { pub(in crate::api::nested) fn nested_item() {} pub(super) fn parent_item() {} }\n}\nmod external;\n";
    fixture.write("src/lib.rs", source);
    fixture.write(
        "src/external.rs",
        "pub(in crate::external) struct External;\npub(self) struct LocalOnly;\n",
    );

    let default = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&default, "no_pub_in_visibility");
    assert_eq!(diagnostics.len(), 9, "{}", default.stdout);

    let mut actual = diagnostics
        .iter()
        .map(|diagnostic| {
            let path = diagnostic["path"].as_str().expect("诊断路径");
            let line = usize::try_from(diagnostic["start"]["line"].as_u64().expect("诊断起始行"))
                .expect("诊断起始行范围");
            let start =
                usize::try_from(diagnostic["start"]["column"].as_u64().expect("诊断起始列"))
                    .expect("诊断起始列范围");
            let end = usize::try_from(diagnostic["end"]["column"].as_u64().expect("诊断结束列"))
                .expect("诊断结束列范围");
            let file = match path {
                "src/lib.rs" => source,
                "src/external.rs" => {
                    "pub(in crate::external) struct External;\npub(self) struct LocalOnly;\n"
                }
                other => panic!("意外的诊断路径：{other}"),
            };
            let line_text = file.lines().nth(line - 1).expect("诊断源码行");
            VisibilityExcerpt {
                path,
                line,
                text: line_text[start - 1..end - 1].to_owned(),
            }
        })
        .collect::<Vec<_>>();
    actual.sort_by(|left, right| (left.path, left.line).cmp(&(right.path, right.line)));
    let reported = actual
        .iter()
        .map(|excerpt| (excerpt.path, excerpt.text.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(
        reported,
        [
            ("src/external.rs", "pub(in crate::external)"),
            ("src/lib.rs", "pub( /* comment */ in crate)"),
            ("src/lib.rs", "pub(in crate)"),
            ("src/lib.rs", "pub(in crate)"),
            ("src/lib.rs", "pub(in crate::api)"),
            ("src/lib.rs", "pub(in crate::api)"),
            ("src/lib.rs", "pub(in crate::api)"),
            ("src/lib.rs", "pub(in crate::api)"),
            ("src/lib.rs", "pub(in crate::api::nested)"),
        ],
        "{}",
        default.stdout
    );

    let warning = fixture.run(&[
        "--format",
        "json",
        "--severity",
        "no_pub_in_visibility=warning",
    ]);
    assert!(rule_diagnostics(&warning, "no_pub_in_visibility")
        .iter()
        .all(|diagnostic| diagnostic["severity"] == "warning"));

    let disabled = fixture.run(&["--format", "json", "--disable-rule", "no_pub_in_visibility"]);
    assert!(rule_diagnostics(&disabled, "no_pub_in_visibility").is_empty());
}

#[test]
fn rejects_invalid_rule_queries_and_query_option_conflicts() {
    let fixture = Fixture::new();
    let unknown = fixture.run(&[
        "--explain-rule",
        "not_a_rule",
        "--format",
        "json",
        "--locale",
        "zh-CN",
    ]);
    let unknown_report = from_str::<Value>(&unknown.stdout).expect("未知规则错误 JSON");
    assert_eq!(unknown.status, 2);
    assert_eq!(unknown_report["schema_version"], 5);
    assert_eq!(unknown_report["diagnostics"][0]["tool_error"], "arguments");
    assert!(unknown_report["diagnostics"][0]["message"]
        .as_str()
        .expect("本地化错误消息")
        .contains("未知规则"));

    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "pub fn ready() {}\n");
    for arguments in [
        vec![
            "--disable-rule",
            "cfg_use_group_spacing",
            "--format",
            "json",
        ],
        vec![
            "--severity",
            "cfg_use_group_spacing=warning",
            "--format",
            "json",
        ],
        vec![
            "--explain-rule",
            "cfg_use_group_spacing",
            "--format",
            "json",
        ],
    ] {
        let removed_id = fixture.run(&arguments);
        let report = from_str::<Value>(&removed_id.stdout).expect("已移除规则 ID 错误 JSON");
        assert_eq!(removed_id.status, 2, "{}", removed_id.stdout);
        assert!(report["diagnostics"][0]["message"]
            .as_str()
            .expect("未知规则 ID 消息")
            .contains("cfg_use_group_spacing"));
    }

    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[rules.cfg_use_group_spacing]\nenabled = false\n",
    );
    let removed_config = fixture.run(&["--format", "json"]);
    assert_eq!(removed_config.status, 2, "{}", removed_config.stdout);
    assert!(removed_config.stdout.contains("cfg_use_group_spacing"));

    for arguments in [
        vec![
            "--list-rules",
            "--explain-rule",
            "parameter_limit",
            "--format",
            "json",
        ],
        vec!["--list-rules", "--workspace", "--format", "json"],
        vec![
            "--explain-rule",
            "parameter_limit",
            "--config",
            "missing.toml",
            "--format",
            "json",
        ],
    ] {
        let conflict = fixture.run(&arguments);
        let report = from_str::<Value>(&conflict.stdout).expect("参数冲突 JSON");
        assert_eq!(conflict.status, 2, "{}", conflict.stdout);
        assert_eq!(report["schema_version"], 5);
        assert_eq!(report["diagnostics"][0]["tool_error"], "arguments");
    }
}

#[test]
fn resolves_relative_explicit_config_without_merging_discovered_config() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "#[allow(dead_code)]\nfn ready() {}\n");
    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[rules.no_lint_relaxation]\nenabled = false\n",
    );
    fixture.write(
        "config/alternate.toml",
        "version = 4\n\n[rules.no_lint_relaxation]\nseverity = \"warning\"\n",
    );

    let explicit = fixture.run(&["--format", "json", "--config", "config/alternate.toml"]);
    let missing = fixture.run(&["--format", "json", "--config", "config/missing.toml"]);

    assert_eq!(explicit.status, 0, "{}", explicit.stdout);
    assert!(explicit.has_rule("no_lint_relaxation"));
    assert!(explicit.stdout.contains("\"severity\":\"warning\""));
    assert_eq!(missing.status, 2, "{}", missing.stdout);
    assert!(missing.stdout.contains("\"tool_error\":\"configuration\""));
}

#[test]
fn rejects_unknown_requested_features_instead_of_ignoring_them() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nknown = []\n",
    );
    fixture.write("src/lib.rs", "pub fn ready() {}\n");

    let output = fixture.run(&[
        "--format",
        "json",
        "--features",
        "typo",
        "--locale",
        "zh-CN",
    ]);

    assert_eq!(output.status, 2, "{}", output.stdout);
    assert!(output.stdout.contains("\"tool_error\":\"arguments\""));
    assert!(output.stdout.contains("未声明 feature"));
}

#[test]
fn reports_unknown_cfg_dynamic_inputs_and_module_path_ambiguity() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "#[allow(dead_code)]\nfn relaxed() {}\n#[cfg(mystery_flag)]\nmod conditional;\ninclude!(\"generated.rs\");\nmake_modules!();\n",
    );
    fixture.write("src/conditional.rs", "pub fn conditional() {}\n");
    fixture.write("src/generated.rs", "pub fn generated() {}\n");
    let incomplete = fixture.run(&["--format", "json"]);
    assert_eq!(incomplete.status, 1, "{}", incomplete.stderr);
    assert!(incomplete.stdout.contains("\"status\":\"partial\""));
    assert!(incomplete
        .stdout
        .contains("\"analysis_issue\":\"unknown_cfg\""));
    assert!(incomplete
        .stdout
        .contains("\"analysis_issue\":\"dynamic_input\""));
    assert!(incomplete
        .stdout
        .contains("\"analysis_issue\":\"macro_expansion_limited\""));
    assert!(incomplete.has_rule("no_lint_relaxation"));

    fixture.write("src/lib.rs", "mod duplicate;\nmod absent;\n");
    fixture.write("src/duplicate.rs", "pub fn from_file() {}\n");
    fixture.write("src/duplicate/mod.rs", "pub fn from_directory() {}\n");
    let ambiguous = fixture.run(&["--format", "json"]);
    assert_eq!(ambiguous.status, 2, "{}", ambiguous.stderr);
    assert!(ambiguous
        .stdout
        .contains("\"analysis_issue\":\"ambiguous_module\""));
    assert!(ambiguous
        .stdout
        .contains("\"analysis_issue\":\"missing_module\""));
    assert!(!ambiguous
        .stdout
        .contains(&fixture.root.to_string_lossy().to_string()));
}

#[test]
fn leaves_module_path_unresolved_when_cfg_attr_path_is_unknown() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nselected = []\n",
    );
    fixture.write(
        "src/lib.rs",
        "#[cfg_attr(custom_mode, path = \"alternate.rs\")]\nmod direct;\n#[cfg_attr(feature = \"selected\", cfg_attr(nested_mode, path = \"alternate_nested.rs\"))]\nmod nested;\n",
    );
    fixture.write("src/direct.rs", "pub fn direct_default_branch() {}\n");
    fixture.write("src/alternate.rs", "pub fn alternate_branch() {}\n");
    fixture.write("src/nested.rs", "pub fn nested_default_branch() {}\n");
    fixture.write(
        "src/alternate_nested.rs",
        "pub fn nested_alternate_branch() {}\n",
    );

    let output = fixture.run(&[
        "--format",
        "json",
        "--features",
        "selected",
        "--disable-rule",
        "no_path_attribute_in_src",
    ]);

    assert_eq!(output.status, 0, "{}", output.stdout);
    assert_eq!(
        output
            .stdout
            .matches("\"analysis_issue\":\"unknown_cfg\"")
            .count(),
        2,
        "{}",
        output.stdout
    );
    assert!(
        !output.stdout.contains("parser_coverage"),
        "{}",
        output.stdout
    );
    assert!(
        !output.stdout.contains("missing_module"),
        "{}",
        output.stdout
    );
    assert!(
        !output.stdout.contains("direct_default_branch"),
        "{}",
        output.stdout
    );
    assert!(
        !output.stdout.contains("nested_default_branch"),
        "{}",
        output.stdout
    );
    assert!(
        !output.stdout.contains("alternate_branch"),
        "{}",
        output.stdout
    );
    assert!(
        !output.stdout.contains("nested_alternate_branch"),
        "{}",
        output.stdout
    );
}

#[test]
fn evaluates_cfg_false_true_and_unknown_branches_without_guessing() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\ndefault = []\nenabled = []\n",
    );
    fixture.write(
        "src/lib.rs",
        "#[cfg(any())]\nmod disabled;\n#[cfg(feature = \"enabled\")]\nmod feature;\n",
    );
    fixture.write("src/feature.rs", "pub fn visible() {}\n");
    let disabled = fixture.run(&["--format", "json"]);
    let enabled = fixture.run(&["--format", "json", "--features", "enabled"]);
    fixture.write(
        "src/lib.rs",
        "#[cfg(mystery_flag)]\nmod conditional;\n#[cfg(any())]\nmod disabled;\n",
    );
    fixture.write("src/conditional.rs", "fn conditional() {}\n");
    let unknown = fixture.run(&["--format", "json"]);
    assert_eq!(disabled.status, 0, "{}", disabled.stderr);
    assert!(!disabled.stdout.contains("feature.rs"));
    assert_eq!(enabled.status, 1, "{}", enabled.stderr);
    assert!(enabled.has_rule("child_public_free_functions"));
    assert_eq!(unknown.status, 1, "{}", unknown.stdout);
    assert!(unknown
        .stdout
        .contains("\"analysis_issue\":\"unknown_cfg\""));
    assert!(!unknown.stdout.contains("missing_module"));
}

#[test]
fn keeps_false_and_unknown_configured_nodes_queryable_by_ast_id() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "#[cfg(any())]\nmod disabled {\n    #[cfg(mystery_child)]\n    fn nested() {}\n}\n#[cfg(mystery_function)]\nfn uncertain() {}\n#[cfg(any()) trailing]\nfn malformed() {}\n#[path = \"chosen.rs\"]\nmod chosen;\n#[cfg_attr(mystery_path, path = \"alternate.rs\")]\nmod routed;\nfn local_scope() {\n    #[cfg(any())]\n    fn hidden_local() {}\n}\n";
    fixture.write("src/lib.rs", source);
    fixture.write("src/chosen.rs", "pub fn chosen() {}\n");
    fixture.write("src/alternate.rs", "pub fn alternate() {}\n");

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo 元数据");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, true))
            .with_current_directory(fixture.root.clone()),
    )
    .expect("选择 package 与 target");
    let package = project.packages().first().expect("选中的 package");
    let snapshot =
        ProjectAnalyzer::analyze(AnalysisRequest::new(package)).expect("catalog messages render");
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate 根模块");
    let parsed = module.parse_output();
    let configured = module.configured_ast();

    assert_eq!(configured.nodes().len(), parsed.syntax_nodes().len());
    for node in parsed.syntax_nodes() {
        assert!(
            configured.node(node.id()).is_some(),
            "AST ID {:?}",
            node.id()
        );
    }

    let node_at = |marker: &str| {
        let offset = source.find(marker).expect("源码标记");
        parsed
            .syntax_nodes()
            .iter()
            .filter(|node| node.start() <= offset && offset < node.end())
            .min_by_key(|node| node.end().saturating_sub(node.start()))
            .expect("对应 item 节点")
    };
    let nested = configured
        .node(node_at("fn nested").id())
        .expect("false 后代节点");
    assert_eq!(nested.availability_decision(), CfgDecision::False);
    let mut parent = nested.parent();
    while let Some(parent_id) = parent {
        let ancestor = configured.node(parent_id).expect("父节点配置记录");
        if ancestor.parent().is_none() {
            break;
        }
        assert_eq!(ancestor.availability_decision(), CfgDecision::False);
        parent = ancestor.parent();
    }

    let uncertain = configured
        .node(node_at("fn uncertain").id())
        .expect("unknown 节点");
    assert_eq!(uncertain.availability_decision(), CfgDecision::Unknown);
    assert!(uncertain
        .availability_condition()
        .is_some_and(|condition| condition.contains("mystery_function")));
    let hidden_local = configured
        .node(node_at("fn hidden_local").id())
        .expect("false local item");
    assert_eq!(hidden_local.availability_decision(), CfgDecision::False);

    let chosen = configured
        .node(node_at("mod chosen").id())
        .expect("带 path 属性的 module 节点");
    assert_eq!(chosen.attribute_evaluation().path(), Some("chosen.rs"));
    let routed = configured
        .node(node_at("mod routed").id())
        .expect("带未知 path 条件的 module 节点");
    assert!(routed.attribute_evaluation().path_unknown());
    assert!(routed.issues().iter().any(|issue| {
        issue.kind() == ConfiguredAstIssueKind::UnknownCfg
            && issue
                .condition()
                .is_some_and(|condition| condition.contains("mystery_path"))
    }));
    let malformed = configured
        .node(node_at("fn malformed").id())
        .expect("malformed 属性节点");
    assert!(malformed.attribute_evaluation().is_malformed());
    assert!(malformed.issues().iter().any(|issue| {
        issue.kind() == ConfiguredAstIssueKind::MalformedAttribute
            && parsed
                .source()
                .slice(issue.start(), issue.end())
                .is_some_and(|range| range == "trailing")
    }));
    assert_eq!(
        configured
            .node_for_range(uncertain.start(), uncertain.end())
            .map(|node| node.ast_node_id()),
        Some(uncertain.ast_node_id())
    );
    assert!(configured
        .enabled_nodes()
        .all(|node| node.availability_decision() == CfgDecision::True));
    assert!(configured.potentially_enabled_nodes().count() > configured.enabled_nodes().count());
}

#[test]
fn preserves_cfg_decisions_across_configured_ast_node_kinds() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "#[cfg(custom_item)] struct Conditional;\nstruct Record { #[cfg(any())] hidden_field: u8, #[cfg(all())] visible_field: u16 }\nenum Choice { #[cfg(custom_variant)] Conditional, Visible }\nfn generic<#[cfg(any())] HiddenGeneric, #[cfg(custom_generic)] PossibleGeneric>() {}\nfn inspect(#[cfg(any())] hidden_parameter: u8, #[cfg(custom_parameter)] possible_parameter: u8) {\n    #[cfg(any())] let hidden_statement = 0;\n    #[cfg(custom_statement)] let possible_statement = 0;\n    #[cfg(any())] fn hidden_local() {}\n    match 0 { #[cfg(any())] 1 => (), #[cfg(custom_arm)] _ => (), _ => () };\n    let _ = #[cfg(custom_expression)] value.member;\n    let _closure = |#[cfg(any())] hidden_closure: u8, #[cfg(custom_closure)] possible_closure: u8| ();\n    use crate::{#[cfg(any())] missing::Hidden as HiddenUse, #[cfg(custom_use)] existing::Visible as VisibleUse};\n}\n";
    fixture.write("src/lib.rs", source);
    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo 元数据");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, true))
            .with_current_directory(fixture.root.clone()),
    )
    .expect("选择 package 与 target");
    let package = project.packages().first().expect("选中的 package");
    let snapshot =
        ProjectAnalyzer::analyze(AnalysisRequest::new(package)).expect("catalog messages render");
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate 根模块");
    let parsed = module.parse_output();
    let configured = module.configured_ast();
    let cases = [
        ConfiguredNodeExpectation {
            marker: "Conditional;",
            kind: "Item",
            decision: CfgDecision::Unknown,
        },
        ConfiguredNodeExpectation {
            marker: "hidden_field",
            kind: "Field",
            decision: CfgDecision::False,
        },
        ConfiguredNodeExpectation {
            marker: "visible_field",
            kind: "Field",
            decision: CfgDecision::True,
        },
        ConfiguredNodeExpectation {
            marker: "Conditional, Visible",
            kind: "EnumVariant",
            decision: CfgDecision::Unknown,
        },
        ConfiguredNodeExpectation {
            marker: "HiddenGeneric",
            kind: "GenericParameter",
            decision: CfgDecision::False,
        },
        ConfiguredNodeExpectation {
            marker: "PossibleGeneric",
            kind: "GenericParameter",
            decision: CfgDecision::Unknown,
        },
        ConfiguredNodeExpectation {
            marker: "hidden_parameter",
            kind: "Parameter",
            decision: CfgDecision::False,
        },
        ConfiguredNodeExpectation {
            marker: "possible_parameter",
            kind: "Parameter",
            decision: CfgDecision::Unknown,
        },
        ConfiguredNodeExpectation {
            marker: "hidden_statement",
            kind: "Statement",
            decision: CfgDecision::False,
        },
        ConfiguredNodeExpectation {
            marker: "possible_statement",
            kind: "Statement",
            decision: CfgDecision::Unknown,
        },
        ConfiguredNodeExpectation {
            marker: "hidden_local",
            kind: "LocalItem",
            decision: CfgDecision::False,
        },
        ConfiguredNodeExpectation {
            marker: "1 =>",
            kind: "MatchArm",
            decision: CfgDecision::False,
        },
        ConfiguredNodeExpectation {
            marker: "#[cfg(custom_arm)]",
            kind: "MatchArm",
            decision: CfgDecision::Unknown,
        },
        ConfiguredNodeExpectation {
            marker: "value.member",
            kind: "Expression",
            decision: CfgDecision::Unknown,
        },
        ConfiguredNodeExpectation {
            marker: "hidden_closure",
            kind: "Parameter",
            decision: CfgDecision::False,
        },
        ConfiguredNodeExpectation {
            marker: "possible_closure",
            kind: "Parameter",
            decision: CfgDecision::Unknown,
        },
        ConfiguredNodeExpectation {
            marker: "HiddenUse",
            kind: "UseTree",
            decision: CfgDecision::False,
        },
        ConfiguredNodeExpectation {
            marker: "VisibleUse",
            kind: "UseTree",
            decision: CfgDecision::Unknown,
        },
    ];

    for expectation in cases {
        let offset = source.find(expectation.marker).expect("源码标记");
        let node = parsed
            .syntax_nodes()
            .iter()
            .filter(|node| {
                format!("{:?}", node.kind()) == expectation.kind
                    && node.start() <= offset
                    && offset < node.end()
            })
            .min_by_key(|node| node.end().saturating_sub(node.start()))
            .unwrap_or_else(|| {
                let containing = parsed
                    .syntax_nodes()
                    .iter()
                    .filter(|node| node.start() <= offset && offset < node.end())
                    .map(|node| {
                        format!(
                            "{:?}: {}",
                            node.kind(),
                            parsed
                                .source()
                                .slice(node.start(), node.end())
                                .unwrap_or_default()
                        )
                    })
                    .collect::<Vec<_>>();
                panic!(
                    "找不到 {} 节点: {}; {containing:?}",
                    expectation.kind, expectation.marker
                )
            });
        let configured_node = configured.node(node.id()).expect("配置 AST 节点");
        assert_eq!(
            configured_node.availability_decision(),
            expectation.decision,
            "{}",
            expectation.marker
        );
        if expectation.decision != CfgDecision::True {
            assert!(configured_node.availability_condition().is_some());
        }
    }
}

#[test]
fn parses_comments_inside_recursive_cfg_attr_arguments() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nenabled = []\n",
    );
    fixture.write(
        "src/lib.rs",
        "#[cfg_attr(feature = \"enabled\", /* comma, ) */ cfg_attr(all(feature = \"enabled\" /* comma, ) */, feature = \"enabled\"), cfg(any()) /* trailing, ) */))]\nfn hidden() {}\nfn active() {}\n",
    );

    let output = fixture.run(&["--format", "json", "--features", "enabled"]);

    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(output.stdout.contains("\"status\":\"complete\""));
    assert!(!output.stdout.contains("malformed_cfg_attribute"));
    assert!(!output.stdout.contains("hidden"));
}

#[test]
fn reports_missing_inclusive_end_but_not_an_open_loop_in_a_test_target() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "");
    let path = "tests/range_forks.rs";
    let valid = "#[test]\nfn check() {\n    for step in 0.. {\n        assert_eq!(step, 0);\n        if step == 0 { break; }\n    }\n}\n";
    fixture.write(path, valid);
    let args = [
        "--all-targets",
        "--all-features",
        "--workspace",
        "--format",
        "json",
    ];
    let clean = fixture.run(&args);
    assert_eq!(clean.status, 0, "{}", clean.stdout);
    let report = from_str::<Value>(&clean.stdout).expect("JSON 报告");
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .all(|diagnostic| { diagnostic["analysis_issue"] != "parser_coverage" }),
        "{}",
        clean.stdout
    );

    fixture.write(path, &valid.replace("0.. {", "0..= {"));
    let invalid = fixture.run(&args);
    assert_eq!(invalid.status, 2, "{}", invalid.stdout);
    let report = from_str::<Value>(&invalid.stdout).expect("JSON 报告");
    let [issue] = report["diagnostics"].as_array().unwrap().as_slice() else {
        panic!("{}", invalid.stdout);
    };
    assert_eq!(issue["analysis_issue"], "parser_coverage");
    assert_eq!(issue["path"], path);
    assert_eq!(issue["target"], "range_forks");
    assert_eq!(issue["target_kind"][0], "test");
    assert_eq!(issue["start"]["line"], 3);
    assert_eq!(issue["start"]["column"], 18);
    assert_eq!(issue["end"]["column"], 21);
}

#[test]
fn quote_interpolation_hash_does_not_report_an_invalid_attribute() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "fn lower() { parameter.bounds.push(parse2(quote!(#trait_name))?); }\n",
    );

    let output = fixture.run(&["--format", "json", "--locale", "en-US"]);
    let report = from_str::<Value>(&output.stdout).expect("JSON 报告");
    let diagnostics = report["diagnostics"].as_array().expect("诊断数组");

    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic["analysis_issue"] == "parser_coverage"
            && diagnostic_message(diagnostic)
                .contains("Macro input is opaque and its internal Rust syntax is not analyzed")
    }));
    assert!(
        !diagnostics.iter().any(|diagnostic| {
            diagnostic["analysis_issue"] == "parser_coverage"
                && diagnostic_message(diagnostic)
                    .contains("An opening bracket is required after the attribute marker #")
        }),
        "quote! 插值中的 # 不应被解释为属性标记：{}",
        output.stdout
    );
}

#[test]
fn locates_malformed_stacked_cfg_at_the_attribute_that_failed() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "#[cfg(mystery_parent)]\n#[cfg(not())]\nfn uncertain() {}\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let report = from_str::<Value>(&output.stdout).expect("JSON 报告");
    let malformed = report["diagnostics"]
        .as_array()
        .expect("诊断数组")
        .iter()
        .find(|diagnostic| {
            diagnostic["analysis_issue"] == "parser_coverage"
                && message_contains_either(
                    diagnostic,
                    "Could not reliably interpret a cfg/path attribute",
                    "cfg/path 属性无法可靠解释",
                )
        })
        .expect("malformed 属性诊断");

    assert_eq!(malformed["start"]["line"], 2, "{}", output.stdout);
    assert_eq!(malformed["start"]["column"], 3, "{}", output.stdout);
}

#[test]
fn locates_trailing_cfg_attribute_tokens_at_the_unexpected_range() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "#[cfg(any()) trailing]\nfn hidden() {}\nfn active() {}\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let report = from_str::<Value>(&output.stdout).expect("JSON 报告");
    let malformed = report["diagnostics"]
        .as_array()
        .expect("诊断数组")
        .iter()
        .find(|diagnostic| {
            diagnostic["analysis_issue"] == "parser_coverage"
                && message_contains_either(
                    diagnostic,
                    "Could not reliably interpret a cfg/path attribute",
                    "cfg/path 属性无法可靠解释",
                )
        })
        .expect("malformed 属性诊断");

    assert_eq!(malformed["start"]["line"], 1, "{}", output.stdout);
    assert_eq!(malformed["start"]["column"], 14, "{}", output.stdout);
    assert_eq!(malformed["end"]["column"], 22, "{}", output.stdout);
}

#[test]
fn rejects_value_arguments_in_cfg_metadata_positions() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "#[cfg(any(256))]\nfn malformed_cfg() {}\n#[cfg_attr(all(), 256)]\nfn malformed_nested_attribute() {}\n#[cfg_attr(256, path = \"ignored.rs\")]\nfn malformed_predicate() {}\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let report = from_str::<Value>(&output.stdout).expect("JSON 报告");
    let malformed_lines = report["diagnostics"]
        .as_array()
        .expect("诊断数组")
        .iter()
        .filter(|diagnostic| {
            diagnostic["analysis_issue"] == "parser_coverage"
                && message_contains_either(
                    diagnostic,
                    "Could not reliably interpret a cfg/path attribute",
                    "cfg/path 属性无法可靠解释",
                )
        })
        .map(|diagnostic| diagnostic["start"]["line"].as_u64().expect("诊断行号"))
        .collect::<Vec<_>>();

    assert_eq!(malformed_lines, [1, 3, 5], "{}", output.stdout);
}

#[test]
fn filters_false_trait_and_impl_members_and_reports_unknown_members() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nenabled = []\n",
    );
    fixture.write(
        "src/lib.rs",
        "trait Contract {\n    #[cfg(any())]\n    #[allow(dead_code)]\n    fn disabled(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8);\n    fn active();\n}\n\nstruct Service;\n\n#[cfg(feature = \"enabled\")]\nimpl Service {\n    #[cfg(any())]\n    fn disabled(&self, a: u8, b: u8, c: u8, d: u8, e: u8, f: u8) {}\n    #[cfg(custom_mode)]\n    fn possible(&self, a: u8, b: u8, c: u8, d: u8, e: u8, f: u8) {}\n}\n",
    );

    let output = fixture.run(&["--format", "json", "--features", "enabled"]);

    assert_eq!(output.status, 1, "{}", output.stdout);
    let parameter_diagnostics = rule_diagnostics(&output, "parameter_limit");
    assert_eq!(parameter_diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(
        parameter_diagnostics[0]["cfg_condition"],
        "all(custom_mode, feature = \"enabled\")"
    );
    assert!(output.stdout.contains("\"analysis_issue\":\"unknown_cfg\""));
    assert!(!output.has_rule("no_lint_relaxation"));
}

#[test]
fn filters_inactive_fields_and_match_arms_and_keeps_unknown_conditions() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nenabled = []\n",
    );
    fixture.write(
        "src/lib.rs",
        "#[cfg(any())]\nstruct Disabled { #[cfg(hidden_condition)] pub hidden: u8 }\n#[cfg(any())]\nimpl Disabled {}\n\nstruct Record {\n    #[cfg(any())] pub inactive: u8,\n    #[cfg(feature = \"enabled\")] pub gated: u8,\n    #[cfg(custom_field)] pub uncertain: u8,\n    pub current: u8,\n}\n\nimpl Record {}\n\npub fn variants(value: u8) {\n    match value {\n        #[cfg(any())] 0 => (1, 2, 3),\n        #[cfg(custom_arm)] 1 => (1, 2, 3),\n        _ => (),\n    }\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let private_fields = rule_diagnostics(&output, "private_fields_for_behavior_types");
    let tuple_arity = rule_diagnostics(&output, "tuple_arity");
    let report = from_str::<Value>(&output.stdout).expect("JSON 报告");
    let unknown_cfg = report["diagnostics"]
        .as_array()
        .expect("诊断数组")
        .iter()
        .filter(|diagnostic| diagnostic["analysis_issue"] == "unknown_cfg")
        .count();

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(private_fields.len(), 2, "{}", output.stdout);
    assert_eq!(tuple_arity.len(), 1, "{}", output.stdout);
    assert_eq!(unknown_cfg, 2, "{}", output.stdout);
    assert!(private_fields
        .iter()
        .any(|diagnostic| diagnostic["cfg_condition"] == "custom_field"));
    assert_eq!(tuple_arity[0]["cfg_condition"], "custom_arm");
    assert!(!output.stdout.contains("hidden_condition"));
}

#[test]
fn inherits_unknown_ancestor_conditions_and_prunes_false_field_descendants() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "#[cfg(custom_parent)]\nstruct Record {\n    #[cfg(any())] pub inactive: u8,\n    #[cfg(custom_child)] pub conditional: u16,\n    pub inherited: u32,\n}\nimpl Record {}\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let fields = rule_diagnostics(&output, "private_fields_for_behavior_types");
    let report = from_str::<Value>(&output.stdout).expect("JSON 报告");
    let unknown_cfg = report["diagnostics"]
        .as_array()
        .expect("诊断数组")
        .iter()
        .filter(|diagnostic| diagnostic["analysis_issue"] == "unknown_cfg")
        .count();

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(fields.len(), 2, "{}", output.stdout);
    assert!(fields
        .iter()
        .any(|diagnostic| diagnostic["cfg_condition"] == "custom_parent"));
    assert!(fields.iter().any(
        |diagnostic| diagnostic["cfg_condition"]
            .as_str()
            .is_some_and(|condition| {
                condition.contains("custom_child") && condition.contains("custom_parent")
            })
    ));
    assert_eq!(unknown_cfg, 2, "{}", output.stdout);
    assert!(!output.stdout.contains("inactive"));
    assert!(output.stdout.contains("\"status\":\"partial\""));
}

#[test]
fn omits_false_use_tree_branches_from_import_rules_and_symbol_aliases() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "mod parent { pub struct Secret; }\nuse crate::{#[cfg(any())] parent::Secret as Later};\n\nfn use_alias() { let _ = Later; }\n\nstruct Later;\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert!(output.has_rule("declaration_before_use"));
    assert!(!output.has_rule("cfg_inside_use_tree"));
}

#[test]
fn omits_false_nested_block_use_branches_from_local_symbols() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "mod parent { pub struct Secret; }\nfn use_alias() {\n    use crate::{#[cfg(any())] parent::Secret as Later};\n    let _ = Later;\n}\n\nstruct Later;\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert!(
        output.has_rule("declaration_before_use"),
        "{}",
        output.stdout
    );
    assert!(!output.has_rule("cfg_inside_use_tree"), "{}", output.stdout);
}

#[test]
fn resolves_aliases_from_grouped_block_use_leaves() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "mod diagnostics { pub enum CodecStage { Conversion } }\nfn imported() {\n    use crate::diagnostics::{CodecStage as Stage};\n    let _ = Stage;\n}\n";
    fixture.write("src/lib.rs", source);
    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo 元数据");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, true))
            .with_current_directory(fixture.root.clone()),
    )
    .expect("选择 package 与 target");
    let package = project.packages().first().expect("选中的 package");
    let snapshot =
        ProjectAnalyzer::analyze(AnalysisRequest::new(package)).expect("catalog messages render");
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate 根模块");
    let offset = source.find("let _ = Stage").expect("别名引用位置") + "let _ = ".len();
    let resolution = snapshot.symbols().resolve_path_at(
        module,
        &["Stage".to_owned()],
        Some(offset..offset + "Stage".len()),
    );

    assert_eq!(resolution.kind(), PathResolutionKind::Local);
    assert_eq!(resolution.alias_chain(), ["Stage"]);
    assert_eq!(
        match resolution.target() {
            ResolutionTarget::Definition(definition) => snapshot
                .facts()
                .definition(*definition)
                .map(|record| record.name()),
            _ => None,
        },
        Some("CodecStage")
    );
}

#[test]
fn resolves_block_impl_targets_to_their_lexical_type_definitions() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "fn build() {\n    struct Local;\n    enum LocalEnum { Value }\n    union LocalUnion { pub field: u32 }\n    let Local = 0;\n    impl Local {}\n    impl LocalEnum {}\n    impl LocalUnion {}\n    trait LocalTrait {}\n    impl LocalTrait for Local {}\n    impl core::fmt::Debug for Local {}\n    let closure = || {\n        struct Captured;\n        impl Captured {}\n    };\n    {\n        struct Local;\n        impl Local {}\n    }\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);
    assert!(
        rule_diagnostics(&output, "impl_locality").is_empty(),
        "{}\n{}",
        output.stdout,
        output.stderr
    );
    assert!(
        rule_diagnostics(&output, "trait_impl_locality").is_empty(),
        "{}\n{}",
        output.stdout,
        output.stderr
    );
    assert!(!output
        .stdout
        .contains("Could not resolve the type ownership"));
    assert!(!output
        .stdout
        .contains("Could not resolve the trait ownership"));
    assert!(output.stdout.contains("\"status\":\"complete\""));

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo 元数据");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, true))
            .with_current_directory(fixture.root.clone()),
    )
    .expect("选择 package 与 target");
    let package = project.packages().first().expect("选中的 package");
    let snapshot =
        ProjectAnalyzer::analyze(AnalysisRequest::new(package)).expect("catalog messages render");
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate 根模块");
    let implementations = snapshot
        .facts()
        .impls_for_module(module)
        .collect::<Vec<_>>();

    assert_eq!(implementations.len(), 7);
    for implementation in implementations {
        let owner = implementation.owner().expect("局部 impl owner");
        let definition = snapshot.facts().definition(owner).expect("词法定义");
        assert!(definition.lexical_record().is_some());
        assert!(snapshot
            .facts()
            .has_impl_for(owner, implementation.condition()));
    }
}

#[test]
fn block_impl_associated_items_do_not_become_module_symbols() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "struct Local;\nfn build() {\n    struct Local;\n    impl Local { fn block_only() {} }\n    trait LocalTrait { fn trait_only(); }\n}\n",
    );

    let snapshot = analyze_fixture(&fixture);
    assert!(!snapshot.facts().symbols().symbols().iter().any(|symbol| {
        symbol.kind() == SymbolKind::AssociatedItem
            && matches!(symbol.name(), "block_only" | "trait_only")
    }));
}

#[test]
fn cfg_block_type_falls_back_to_the_outer_import_when_its_branch_is_inactive() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "mod remote;\nuse remote::Outer as T;\nfn build() {\n    #[cfg(custom_cfg)]\n    struct T;\n    impl T {}\n}\n",
    );
    fixture.write("src/remote.rs", "pub struct Outer;\n");

    let snapshot = analyze_fixture(&fixture);
    let facts = snapshot.facts();
    let outer = facts
        .symbols()
        .definitions()
        .iter()
        .find(|definition| definition.name() == "Outer" && definition.kind() == SymbolKind::Struct)
        .expect("外层结构体定义");
    let local = facts
        .symbols()
        .definitions()
        .iter()
        .find(|definition| {
            definition.name() == "T"
                && definition.kind() == SymbolKind::Struct
                && definition.lexical_record().is_some()
        })
        .expect("cfg 局部结构体定义");

    assert!(facts.has_impl_for(outer.definition_id(), None));
    assert!(!facts.has_impl_for(outer.definition_id(), Some("custom_cfg")));
    assert!(facts.has_impl_for(outer.definition_id(), Some("not(custom_cfg)")));
    assert!(facts.has_impl_for(local.definition_id(), Some("custom_cfg")));
    assert!(!facts.has_impl_for(local.definition_id(), Some("not(custom_cfg)")));

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "impl_locality");
    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert!(diagnostic_message(&diagnostics[0]).contains("Outer"));
}

#[test]
fn cfg_local_use_alias_conditions_restrict_impl_owner_associations() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "pub struct Local;\nfn build() {\n    #[cfg(custom_cfg)]\n    use crate::Local as Alias;\n    impl Alias {}\n}\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let local = snapshot
        .facts()
        .symbols()
        .definitions()
        .iter()
        .find(|definition| definition.name() == "Local" && definition.kind() == SymbolKind::Struct)
        .expect("结构体定义");

    assert!(snapshot.facts().has_impl_for(local.definition_id(), None));
    assert!(snapshot
        .facts()
        .has_impl_for(local.definition_id(), Some("custom_cfg")));
    assert!(!snapshot
        .facts()
        .has_impl_for(local.definition_id(), Some("not(custom_cfg)")));
}

#[test]
fn indexes_nominal_owner_through_reference_type_aliases() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "fn build() {\n    struct Local { pub value: u8 }\n    type Ref<T> = &T;\n    trait LocalTrait {}\n    impl LocalTrait for Ref<Local> {}\n}\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let facts = snapshot.facts();
    let local = facts
        .symbols()
        .definitions()
        .iter()
        .find(|definition| definition.name() == "Local" && definition.kind() == SymbolKind::Struct)
        .expect("词法结构体定义");
    assert!(facts.has_impl_for(local.definition_id(), None));
    assert!(facts
        .impl_owners()
        .iter()
        .any(|implementation| { implementation.owner() == Some(local.definition_id()) }));

    let output = fixture.run(&["--format", "json"]);
    assert_eq!(
        rule_diagnostics(&output, "private_fields_for_behavior_types").len(),
        1,
        "{}",
        output.stdout
    );
    assert!(
        rule_diagnostics(&output, "trait_impl_locality").is_empty(),
        "{}",
        output.stdout
    );
}

#[test]
fn inherent_impls_reject_aliases_to_fundamental_wrappers() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "fn build() {\n    struct Local;\n    type Ref<T> = &T;\n    impl Ref<Local> {}\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);
    assert_eq!(
        rule_diagnostics(&output, "impl_locality").len(),
        1,
        "{}",
        output.stdout
    );
    assert!(!output
        .stdout
        .contains("Could not resolve the type ownership"));
}

#[test]
fn associated_constraints_collect_only_real_type_references() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("associated_constraints"));
    let source = r#"
pub struct Input;
pub struct Output;
pub struct Helper;
pub trait Bound<T> {}
pub trait Family {
    type Out<T>;
    type Other;
}

pub trait Use: Family<Out<Input>: Bound<Option<Output>> + Fn(&Helper) -> Input, Other = Output> {
    type Error: Family<Out<Helper>: Bound<Self::Item>>;
    type Item;
}

#[cfg(any())]
pub trait Disabled: Family<Other: DisabledOnly = Output> {}
"#;
    fixture.write("src/lib.rs", source);
    let snapshot = analyze_fixture(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let references = snapshot
        .facts()
        .references_for_module(module)
        .collect::<Vec<_>>();
    for (path, expected) in [
        (
            "Family<Out<Input>: Bound<Option<Output>> + Fn(&Helper) -> Input, Other = Output>",
            1,
        ),
        ("Family<Out<Helper>: Bound<Self::Item>>", 1),
        ("Bound<Option<Output>>", 1),
        ("Option<Output>", 1),
        ("Bound<Self::Item>", 1),
        ("Self::Item", 1),
        ("Fn", 1),
        ("Input", 2),
        ("Output", 2),
        ("Helper", 2),
    ] {
        let matches = references
            .iter()
            .filter(|reference| {
                reference.namespace() == PathNamespace::Type
                    && reference.kind() == ReferenceKind::Path
                    && &source[reference.bounds()] == path
            })
            .count();
        assert_eq!(matches, expected, "{path}: {references:?}");
    }
    assert!(!references.iter().any(|reference| {
        reference
            .segments()
            .iter()
            .any(|name| matches!(name.as_str(), "Out" | "Other" | "DisabledOnly"))
    }));
    let output = fixture.run(&["--format", "json"]);
    assert!(
        !output.stdout.contains("parser_coverage"),
        "{}",
        output.stdout
    );
    assert!(output.status <= 1, "{}", output.stdout);
}

#[test]
fn associated_arguments_neither_bind_positional_parameters_nor_expose_their_owner() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("associated_owners"));
    fixture.write(
        "src/lib.rs",
        r#"
fn build() {
    struct Owner;
    struct Nested;
    trait LocalTrait {}
    trait Bound<T> {}
    type Identity<T> = T;

    impl LocalTrait for Identity<Owner, Item: Bound<Nested>> {}
}
"#,
    );
    let snapshot = analyze_fixture(&fixture);
    let facts = snapshot.facts();
    for (name, expected) in [("Owner", true), ("Nested", false)] {
        let local = facts
            .symbols()
            .definitions()
            .iter()
            .find(|definition| definition.name() == name && definition.kind() == SymbolKind::Struct)
            .expect("local definition");
        assert_eq!(
            facts.has_impl_for(local.definition_id(), None),
            expected,
            "{name}"
        );
    }
    let output = fixture.run(&["--format", "json"]);
    assert!(
        rule_diagnostics(&output, "trait_impl_locality").is_empty(),
        "{}",
        output.stdout
    );
    assert!(
        !output
            .stdout
            .contains("Could not resolve the type ownership"),
        "{}",
        output.stdout
    );
    assert!(
        !output.stdout.contains("parser_coverage"),
        "{}",
        output.stdout
    );
}

#[test]
fn indexes_alias_owners_through_fundamental_wrappers_and_elided_lifetimes() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "fn build() {\n    struct Local { pub value: u8 }\n    type Boxed<T> = Box<T>;\n    type Borrowed<'a, T> = &'a T;\n    trait LocalTrait {}\n    impl LocalTrait for Boxed<Local> {}\n    impl LocalTrait for Borrowed<Local> {}\n}\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let facts = snapshot.facts();
    let local = facts
        .symbols()
        .definitions()
        .iter()
        .find(|definition| definition.name() == "Local" && definition.kind() == SymbolKind::Struct)
        .expect("词法结构体定义");
    assert!(facts.has_impl_for(local.definition_id(), None));

    let output = fixture.run(&["--format", "json"]);
    assert_eq!(
        rule_diagnostics(&output, "private_fields_for_behavior_types").len(),
        1,
        "{}",
        output.stdout
    );
    assert!(
        rule_diagnostics(&output, "trait_impl_locality").is_empty(),
        "{}",
        output.stdout
    );
    assert!(!output
        .stdout
        .contains("Could not resolve the type ownership"));
}

#[test]
fn cfg_exclusive_aliases_report_each_cross_file_impl_owner_branch() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "pub struct Local;\nmod remote;\nfn build() {\n    #[cfg(custom_cfg)]\n    type Alias = Local;\n    #[cfg(not(custom_cfg))]\n    type Alias = remote::Remote;\n    impl Alias {}\n}\n",
    );
    fixture.write("src/remote.rs", "pub struct Remote;\n");

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "impl_locality");
    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert!(diagnostic_message(&diagnostics[0]).contains("Remote"));
}

#[test]
fn indexes_block_impls_through_generic_type_aliases() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "fn build() {\n    struct Local { pub value: u8 }\n    type Direct<T> = T;\n    type Defaulted<T = Local> = T;\n    type Chain<T = Local> = Direct<T>;\n    trait LocalTrait {}\n    impl Direct<Local> {}\n    impl Defaulted {}\n    impl Chain {}\n    impl LocalTrait for Chain {}\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);
    assert!(
        rule_diagnostics(&output, "impl_locality").is_empty(),
        "{}",
        output.stdout
    );
    assert!(
        rule_diagnostics(&output, "trait_impl_locality").is_empty(),
        "{}",
        output.stdout
    );
    assert!(!output
        .stdout
        .contains("Could not resolve the type ownership"));
    assert!(!output
        .stdout
        .contains("Could not resolve the trait ownership"));
    assert_eq!(
        rule_diagnostics(&output, "private_fields_for_behavior_types").len(),
        1,
        "{}",
        output.stdout
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo 元数据");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, true))
            .with_current_directory(fixture.root.clone()),
    )
    .expect("选择 package 与 target");
    let package = project.packages().first().expect("选中的 package");
    let snapshot =
        ProjectAnalyzer::analyze(AnalysisRequest::new(package)).expect("catalog messages render");
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate 根模块");
    let implementations = snapshot
        .facts()
        .impls_for_module(module)
        .collect::<Vec<_>>();
    assert_eq!(implementations.len(), 4);
    let owners = implementations
        .iter()
        .map(|implementation| implementation.owner().expect("名义类型 owner"))
        .collect::<BTreeSet<_>>();
    assert_eq!(owners.len(), 1);
    let owner = *owners.first().expect("局部名义类型");
    assert_eq!(
        snapshot
            .facts()
            .definition(owner)
            .map(|record| record.name()),
        Some("Local")
    );
    assert!(snapshot.facts().has_impl_for(owner, None));
    assert!(implementations.iter().all(|implementation| {
        implementation
            .direct_target()
            .is_some_and(|target| target != owner && snapshot.facts().type_alias(target).is_some())
    }));
}

#[test]
fn keeps_module_analysis_and_diagnostics_on_the_same_unknown_cfg_condition() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "#[cfg(custom_gate)]\n#[allow(dead_code)]\nmod child;\n",
    );
    fixture.write("src/child.rs", "pub struct Item;\n\npub fn exposed() {}\n");
    let output = fixture.run(&["--format", "json"]);
    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo 元数据");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, true))
            .with_current_directory(fixture.root.clone()),
    )
    .expect("选择 package 与 target");
    let package = project.packages().first().expect("选中的 package");
    let snapshot =
        ProjectAnalyzer::analyze(AnalysisRequest::new(package)).expect("catalog messages render");
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate 根模块");
    let child = snapshot
        .modules()
        .iter()
        .find(|module| module.namespace() == ["child"])
        .expect("cfg 条件下发现的子模块");
    let symbol = snapshot
        .symbols()
        .symbols()
        .iter()
        .find(|symbol| symbol.name() == "Item")
        .expect("子模块符号");

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(child.cfg_condition(), Some("custom_gate"));
    assert!(root.lint_relaxations().iter().any(|attribute| {
        attribute.decision() == CfgDecision::Unknown && attribute.condition() == Some("custom_gate")
    }));
    assert_eq!(symbol.cfg_condition(), Some("custom_gate"));
    let diagnostics = rule_diagnostics(&output, "child_public_free_functions");
    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(diagnostics[0]["cfg_condition"], "custom_gate");
    let lint_diagnostics = rule_diagnostics(&output, "no_lint_relaxation");
    assert_eq!(lint_diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(lint_diagnostics[0]["cfg_condition"], "custom_gate");
}

#[test]
fn analyzes_supported_items_around_function_body_opaque_syntax() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "mod child;\n");
    fixture.write(
        "src/child.rs",
        "pub fn opaque_body() { hidden!(); }\npub fn available() {}\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert!(output.stdout.contains("\"status\":\"partial\""));
    assert!(output
        .stdout
        .contains("\"analysis_issue\":\"parser_coverage\""));
    assert_eq!(
        rule_diagnostics(&output, "child_public_free_functions").len(),
        2,
        "{}",
        output.stdout
    );
}

#[test]
fn skips_item_spacing_between_provably_exclusive_cfg_nodes() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "#[cfg(custom)]\nstruct First;\n#[cfg(not(custom))]\nstruct Second;\n",
    );

    let exclusive = fixture.run(&["--format", "json"]);
    assert!(!exclusive.has_rule("item_spacing"), "{}", exclusive.stdout);

    fixture.write(
        "src/lib.rs",
        "#[cfg(custom)]\nstruct First;\n#[cfg(custom)]\nstruct Second;\n",
    );
    let compatible = fixture.run(&["--format", "json"]);
    assert!(compatible.has_rule("item_spacing"), "{}", compatible.stdout);
}

#[test]
fn evaluates_cfg_attr_cfg_injections_as_implications() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nouter = []\ninner = []\n",
    );
    fixture.write(
        "src/lib.rs",
        "#[cfg_attr(feature = \"outer\", cfg(feature = \"inner\"))]\nfn gated(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8) {}\n",
    );

    let outer_disabled = fixture.run(&["--format", "json"]);
    let injected_false = fixture.run(&["--format", "json", "--features", "outer"]);
    let injected_true = fixture.run(&["--format", "json", "--features", "outer,inner"]);

    assert!(
        outer_disabled.has_rule("parameter_limit"),
        "{}",
        outer_disabled.stdout
    );
    assert!(
        !injected_false.has_rule("parameter_limit"),
        "{}",
        injected_false.stdout
    );
    assert!(
        injected_true.has_rule("parameter_limit"),
        "{}",
        injected_true.stdout
    );

    fixture.write(
        "src/lib.rs",
        "#[cfg_attr(custom_gate, cfg(any()))]\nfn possible(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8) {}\n",
    );
    let unknown = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&unknown, "parameter_limit");
    assert_eq!(diagnostics.len(), 1, "{}", unknown.stdout);
    assert_eq!(diagnostics[0]["cfg_condition"], "not(custom_gate)");
    assert!(unknown
        .stdout
        .contains("\"analysis_issue\":\"unknown_cfg\""));
}

#[test]
fn conditionally_active_local_bindings_only_shadow_coexisting_references() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "fn use_false_binding() {\n    #[cfg(any())] let Later = 0;\n    let _ = Later;\n}\n\nfn use_exclusive_binding() {\n    #[cfg(custom_mode)] let Other = 0;\n    #[cfg(not(custom_mode))] let _ = Other;\n}\n\nstruct Later;\nstruct Other;\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "declaration_before_use");

    assert_eq!(diagnostics.len(), 2, "{}", output.stdout);
    assert!(diagnostics.iter().any(|diagnostic| diagnostic["message"]
        .as_str()
        .is_some_and(|value| value.contains("Later"))));
    assert!(diagnostics.iter().any(|diagnostic| diagnostic["message"]
        .as_str()
        .is_some_and(|value| value.contains("Other"))));
}

#[test]
fn exempts_only_forward_edges_inside_recursive_type_structures() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("recursive_types"));
    let source = r#"
struct OneWay {
    next: Later,
}

struct Later;

struct PairA {
    next: Option<Box<PairB>>,
}

struct PairB {
    previous: Option<Box<PairA>>,
}

struct ChainA {
    next: Option<Box<ChainB>>,
}

struct ChainB {
    next: Option<Box<ChainC>>,
}

struct ChainC {
    previous: Option<Box<ChainA>>,
}

struct AliasOwner {
    next: AliasLink,
}

type AliasLink = Option<Box<AliasBack>>;

struct AliasBack {
    previous: AliasOwner,
}

struct RingStart {
    next: RingEnum,
}

enum RingEnum {
    Next(RingUnion),
}

union RingUnion {
    value: std::mem::ManuallyDrop<RingStart>,
}

struct RingOutside {
    inside: RingBack,
    outside: Terminal,
}

struct RingBack {
    previous: RingOutside,
}

struct Terminal;

struct SelfReference {
    next: Option<Box<SelfReference>>,
}

struct InfiniteA {
    next: InfiniteB,
}

struct InfiniteB {
    next: InfiniteA,
}

type AliasCycleA = AliasCycleB;
type AliasCycleB = AliasCycleA;
"#;
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "declaration_before_use");

    assert_eq!(diagnostics.len(), 2, "{}", output.stdout);
    assert!(diagnostics
        .iter()
        .any(|diagnostic| { diagnostic_excerpt(source, diagnostic) == "Later" }));
    assert!(diagnostics
        .iter()
        .any(|diagnostic| { diagnostic_excerpt(source, diagnostic) == "Terminal" }));
    assert!(!diagnostics.iter().any(|diagnostic| {
        [
            "PairB",
            "ChainB",
            "ChainC",
            "AliasLink",
            "RingEnum",
            "InfiniteB",
            "AliasCycleB",
        ]
        .contains(&diagnostic_excerpt(source, diagnostic))
    }));
}

#[test]
fn recognizes_recursive_cycles_through_trait_object_signatures() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("recursive_trait_object"));
    let source = r#"
enum ReflectRef {
    Sequence(&'static dyn SequenceView),
}

trait SequenceView {
    fn get(&self) -> ReflectRef;
}
"#;
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "declaration_before_use");

    assert!(diagnostics.is_empty(), "{}", output.stdout);
}

#[test]
fn opaque_type_macro_input_cannot_complete_a_recursive_type_path() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("opaque_recursive_type"));
    let source = r#"
struct OpaqueA {
    next: OpaqueB,
}

struct OpaqueB {
    previous: opaque_type!(OpaqueA),
}
"#;
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "declaration_before_use");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(diagnostic_excerpt(source, &diagnostics[0]), "OpaqueB");
}

#[test]
fn only_references_in_closed_declaration_cycles_are_exempt() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &package_manifest("recursive_reference_positions"),
    );
    let source = r#"
use ImportedLater as Imported;

fn signature(value: SignatureLater) -> SignatureLater {
    value
}

struct RecursiveA {
    next: RecursiveB,
}

struct RecursiveB {
    previous: RecursiveA,
}

struct Generic<T: BoundLater>
where
    T: WhereLater,
{
    next: RecursiveB,
}

const EARLY: usize = LATE;
const LATE: usize = 1;

fn body() {
    let _: BodyLater;
}

fn struct_expression() {
    let _ = ExpressionLater { value: 0 };
}

struct SignatureLater;
trait BoundLater {}
trait WhereLater {}
struct BodyLater;
struct ExpressionLater {
    value: u8,
}
struct ImportedLater;
"#;
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "declaration_before_use");
    let excerpts = diagnostics
        .iter()
        .map(|diagnostic| diagnostic_excerpt(source, diagnostic))
        .collect::<Vec<_>>();

    assert_eq!(diagnostics.len(), 8, "{}", output.stdout);
    for expected in [
        "SignatureLater",
        "BoundLater",
        "WhereLater",
        "LATE",
        "BodyLater",
        "ExpressionLater",
        "ImportedLater as Imported",
    ] {
        assert!(excerpts.contains(&expected), "{expected}: {excerpts:?}");
    }
    assert!(!excerpts.contains(&"RecursiveB"), "{excerpts:?}");
}

#[test]
fn generic_and_where_bounds_participate_in_declaration_cycles() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &package_manifest("generic_declaration_cycles"),
    );
    let source = r#"
struct GenericOwner<T: GenericView> {
    value: T,
}

trait GenericView: Sized {
    fn get(&self) -> GenericOwner<Self>;
}

struct WhereOwner<T>
where
    T: WhereView,
{
    value: T,
}

trait WhereView: Sized {
    fn get(&self) -> WhereOwner<Self>;
}
"#;
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "declaration_before_use");

    assert!(diagnostics.is_empty(), "{}", output.stdout);
}

#[test]
fn method_bodies_do_not_complete_declaration_cycles() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &package_manifest("method_body_declaration_cycle"),
    );
    let source = r#"
struct BodyOwner {
    view: &'static dyn BodyView,
}

trait BodyView {
    fn inspect() {
        let _: BodyOwner;
    }
}
"#;
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "declaration_before_use");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(diagnostic_excerpt(source, &diagnostics[0]), "BodyView");
}

#[test]
fn trait_associated_value_expressions_do_not_complete_declaration_cycles() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &package_manifest("associated_value_expression_cycle"),
    );
    let source = r#"
struct ExprOwner {
    view: &'static dyn ExprView,
}

trait ExprView {
    const HANDLER: fn() = |value: &ExprOwner| {};
}
"#;
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "declaration_before_use");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(diagnostic_excerpt(source, &diagnostics[0]), "ExprView");
}

#[test]
fn trait_supertraits_and_associated_type_bounds_participate_in_cycles() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("trait_declaration_cycles"));
    let source = r#"
trait SuperView: SuperBase {}

trait SuperBase {
    fn view(&self) -> &'static dyn SuperView;
}

struct AssocOwner;

trait AssocView {
    type Item: AssocBound;
}

trait AssocBound {
    fn owner(&self, view: &'static dyn AssocView<Item = AssocOwner>);
}
"#;
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "declaration_before_use");

    assert!(diagnostics.is_empty(), "{}", output.stdout);
}

#[test]
fn declaration_cycles_can_cross_resolved_module_files() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &package_manifest("cross_module_declaration_cycle"),
    );
    fixture.write(
        "src/lib.rs",
        "#[path = \"cycles/left.rs\"]\nmod left;\nmod right;\nmod inline {\n    pub(crate) struct Bridge {\n        back: crate::left::Begin,\n    }\n}\n",
    );
    fixture.write(
        "src/cycles/left.rs",
        "use crate::right::Remote;\n\npub(crate) struct Begin {\n    next: Finish,\n}\n\npub(crate) struct Finish {\n    remote: Remote,\n}\n",
    );
    fixture.write(
        "src/right.rs",
        "use crate::inline::Bridge;\n\npub(crate) struct Remote {\n    bridge: Bridge,\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "declaration_before_use");

    assert!(diagnostics.is_empty(), "{}", output.stdout);
}

#[test]
fn recursive_type_cfg_conditions_require_one_satisfiable_closed_path() {
    let satisfiable_fixture = Fixture::new();
    satisfiable_fixture.write("Cargo.toml", &package_manifest("recursive_cfg_satisfiable"));
    let satisfiable_source = r#"
#[cfg_attr(outer, cfg_attr(inner, cfg(custom_gate)))]
struct NestedA {
    next: NestedB,
}

struct NestedB {
    previous: NestedA,
}
"#;
    satisfiable_fixture.write("src/lib.rs", satisfiable_source);
    let snapshot = analyze_fixture(&satisfiable_fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let nested_edge = snapshot
        .facts()
        .references_for_module(module)
        .find(|reference| {
            reference
                .segments()
                .last()
                .is_some_and(|name| name == "NestedB")
        })
        .expect("forward type edge");
    let condition = nested_edge.condition().expect("effective cfg condition");
    assert!(condition.contains("outer"), "{condition}");
    assert!(condition.contains("inner"), "{condition}");
    let satisfiable_output = satisfiable_fixture.run(&["--format", "json"]);
    assert!(
        !satisfiable_output.has_rule("declaration_before_use"),
        "{}",
        satisfiable_output.stdout
    );

    let impossible_fixture = Fixture::new();
    impossible_fixture.write("Cargo.toml", &package_manifest("recursive_cfg_impossible"));
    let impossible_source = r#"
struct ImpossibleA {
    #[cfg(all(a, b))]
    next: ImpossibleB,
}

struct ImpossibleB {
    #[cfg(any(not(a), c))]
    next: ImpossibleC,
}

struct ImpossibleC {
    #[cfg(any(not(b), not(c)))]
    previous: ImpossibleA,
}
"#;
    impossible_fixture.write("src/lib.rs", impossible_source);
    let impossible = impossible_fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&impossible, "declaration_before_use");
    let excerpts = diagnostics
        .iter()
        .map(|diagnostic| diagnostic_excerpt(impossible_source, diagnostic))
        .collect::<Vec<_>>();

    assert_eq!(diagnostics.len(), 2, "{}", impossible.stdout);
    assert!(excerpts.contains(&"ImpossibleB"), "{excerpts:?}");
    assert!(excerpts.contains(&"ImpossibleC"), "{excerpts:?}");
}

#[test]
fn conditionally_active_local_items_shadow_only_when_enabled() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "fn false_local_item() {\n    #[cfg(any())] struct Later;\n    let _ = Later;\n}\n\nfn active_local_item() {\n    struct Later;\n    let _ = Later;\n}\n\nstruct Later;\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "declaration_before_use");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert!(diagnostics[0]["message"]
        .as_str()
        .is_some_and(|message| message.contains("Later")));
}

#[test]
fn evaluates_hyphenated_features_and_cfg_boolean_identities() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nfast-path = []\n",
    );
    fixture.write(
        "src/lib.rs",
        "#[cfg(all(feature = \"fast-path\", not(any())))]\nmod all_branch;\n#[cfg(any(feature = \"fast-path\", target_os = \"definitely-not-a-real-os\"))]\nmod any_branch;\n",
    );
    fixture.write("src/all_branch.rs", "pub fn all_enabled() {}\n");
    fixture.write("src/any_branch.rs", "pub fn any_enabled() {}\n");

    let disabled = fixture.run(&["--format", "json"]);
    let enabled = fixture.run(&["--format", "json", "--features", "fast-path"]);

    assert_eq!(disabled.status, 0, "{}", disabled.stdout);
    assert!(!disabled.stdout.contains("src/all_branch.rs"));
    assert_eq!(enabled.status, 1, "{}", enabled.stdout);
    assert_eq!(
        enabled
            .stdout
            .matches("\"rule_id\":\"child_public_free_functions\"")
            .count(),
        2,
        "{}",
        enabled.stdout
    );
}

#[test]
fn decodes_escaped_cfg_feature_names() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nfeature-name = []\n",
    );
    fixture.write(
        "src/lib.rs",
        "#[cfg(feature = \"feature\\x2dname\")]\nmod escaped;\n#[cfg(feature = \"feature\\u{2d}name\")]\nmod unicode_escaped;\n",
    );
    fixture.write("src/escaped.rs", "pub fn escaped_feature() {}\n");
    fixture.write(
        "src/unicode_escaped.rs",
        "pub fn unicode_escaped_feature() {}\n",
    );

    let enabled = fixture.run(&["--format", "json", "--features", "feature-name"]);

    assert_eq!(enabled.status, 1, "{}", enabled.stdout);
    assert!(enabled.stdout.contains("src/escaped.rs"));
    assert!(enabled.stdout.contains("src/unicode_escaped.rs"));
    assert!(!enabled
        .stdout
        .contains("\"analysis_issue\":\"unknown_cfg\""));
}

#[test]
fn preserves_exact_target_triple_dependency_matching() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\nmembers = [\"vendor\"]\nresolver = \"2\"\n\n[target.x86_64-unknown-linux-gnu.dependencies]\nvendor = { path = \"vendor\" }\n",
    );
    fixture.write("src/lib.rs", "fn direct() { let _ = vendor::Thing; }\n");
    fixture.write(
        "vendor/Cargo.toml",
        "[package]\nname = \"vendor\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write("vendor/src/lib.rs", "pub struct Thing;\n");

    let matching = fixture.run(&[
        "--format",
        "json",
        "--package",
        "app",
        "--target",
        "x86_64-unknown-linux-gnu",
    ]);
    let other = fixture.run(&[
        "--format",
        "json",
        "--package",
        "app",
        "--target",
        "aarch64-unknown-linux-gnu",
    ]);
    let combined = fixture.run(&[
        "--format",
        "json",
        "--package",
        "app",
        "--target",
        "x86_64-unknown-linux-gnu",
        "--target",
        "aarch64-unknown-linux-gnu",
    ]);

    assert_eq!(matching.status, 1, "{}", matching.stdout);
    assert!(matching.has_rule("no_inline_qualified_path"));
    assert_eq!(other.status, 0, "{}", other.stdout);
    assert!(!other.has_rule("no_inline_qualified_path"));
    let diagnostics = rule_diagnostics(&combined, "no_inline_qualified_path");
    assert_eq!(combined.status, 1, "{}", combined.stdout);
    assert_eq!(diagnostics.len(), 1, "{}", combined.stdout);
    assert_eq!(diagnostics[0]["target_triple"], "x86_64-unknown-linux-gnu");
}

#[test]
fn scans_multiple_target_triples_with_separate_cfg_and_diagnostics() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "pub struct Marker;\n#[cfg(windows)]\nmod windows;\n#[cfg(unix)]\nmod unix;\nfn common() { let _ = crate::Marker; }\n",
    );
    fixture.write(
        "src/windows.rs",
        "fn windows_only() { let _ = crate::Marker; }\n",
    );
    fixture.write("src/unix.rs", "fn unix_only() { let _ = crate::Marker; }\n");

    let output = fixture.run(&[
        "--format",
        "json",
        "--target",
        "x86_64-pc-windows-msvc",
        "--target",
        "x86_64-pc-windows-msvc",
        "--target",
        "x86_64-unknown-linux-gnu",
    ]);
    let diagnostics = rule_diagnostics(&output, "no_inline_qualified_path");
    let common = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic["path"] == "src/lib.rs")
        .collect::<Vec<_>>();
    let windows = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic["path"] == "src/windows.rs")
        .collect::<Vec<_>>();
    let unix = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic["path"] == "src/unix.rs")
        .collect::<Vec<_>>();

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(common.len(), 2, "{}", output.stdout);
    assert_eq!(windows.len(), 1, "{}", output.stdout);
    assert_eq!(unix.len(), 1, "{}", output.stdout);
    assert_eq!(
        windows[0]["target_triple"], "x86_64-pc-windows-msvc",
        "{}",
        output.stdout
    );
    assert_eq!(
        unix[0]["target_triple"], "x86_64-unknown-linux-gnu",
        "{}",
        output.stdout
    );
    assert!(common
        .iter()
        .any(|diagnostic| { diagnostic["target_triple"] == "x86_64-pc-windows-msvc" }));
    assert!(common
        .iter()
        .any(|diagnostic| { diagnostic["target_triple"] == "x86_64-unknown-linux-gnu" }));
    assert!(diagnostics.iter().all(|diagnostic| {
        diagnostic["target"] == "sample" && diagnostic["target_kind"][0] == "lib"
    }));
}

#[test]
fn analyzes_host_only_targets_once_across_a_target_matrix() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\nbuild = \"build.rs\"\n\n[lib]\nproc-macro = true\n\n[[bin]]\nname = \"sample-bin\"\npath = \"src/main.rs\"\n",
    );
    fixture.write("build.rs", "fn main() {}\n");
    fixture.write("src/lib.rs", "extern crate proc_macro;\n");
    fixture.write("src/main.rs", "fn main() {}\n");

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo 元数据");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, true))
            .with_all_targets(true)
            .with_target_triples(Some(vec![
                "x86_64-pc-windows-msvc".to_owned(),
                "x86_64-unknown-linux-gnu".to_owned(),
            ]))
            .with_current_directory(fixture.root.clone()),
    )
    .expect("选择多 triple 上下文");
    let targets = project.packages()[0].targets();
    let host_only_count = targets
        .iter()
        .filter(|target| {
            target
                .kind()
                .iter()
                .any(|kind| matches!(kind.as_str(), "proc-macro" | "custom-build"))
        })
        .count();
    let build_script_count = targets
        .iter()
        .filter(|target| target.kind().iter().any(|kind| kind == "custom-build"))
        .count();
    let proc_macros = targets
        .iter()
        .filter(|target| target.kind().iter().any(|kind| kind == "proc-macro"))
        .collect::<Vec<_>>();
    let binary_triples = targets
        .iter()
        .filter(|target| target.kind().iter().any(|kind| kind == "bin"))
        .map(|target| target.target_triple())
        .collect::<BTreeSet<_>>();

    assert_eq!(host_only_count, 3, "{targets:#?}");
    assert_eq!(build_script_count, 1, "{targets:#?}");
    assert_eq!(proc_macros.len(), 2, "{targets:#?}");
    assert_ne!(proc_macros[0].cfg_test(), proc_macros[1].cfg_test());
    assert_eq!(
        proc_macros[0].target_triple(),
        proc_macros[1].target_triple()
    );
    assert_eq!(
        binary_triples,
        BTreeSet::from(["x86_64-pc-windows-msvc", "x86_64-unknown-linux-gnu",])
    );
}

#[test]
fn evaluates_cfg_target_dependencies_for_the_selected_target() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\nmembers = [\"vendor\"]\nresolver = \"2\"\n\n[target.'cfg(unix)'.dependencies]\nvendor = { path = \"vendor\" }\n",
    );
    fixture.write("src/lib.rs", "fn direct() { let _ = vendor::Thing; }\n");
    fixture.write(
        "vendor/Cargo.toml",
        "[package]\nname = \"vendor\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write("vendor/src/lib.rs", "pub struct Thing;\n");

    let output = fixture.run(&["--format", "json", "--target", "host"]);

    assert_eq!(
        output.status,
        if cfg!(unix) { 1 } else { 0 },
        "{}",
        output.stdout
    );
    assert_eq!(
        output.has_rule("no_inline_qualified_path"),
        cfg!(unix),
        "{}",
        output.stdout
    );
}

#[test]
fn propagates_weak_dependency_features_only_after_activation() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\nmembers = [\"dep\"]\nresolver = \"2\"\n\n[features]\nactivate = [\"dep:dep\"]\nforward = [\"dep?/extra\"]\n\n[dependencies]\ndep = { path = \"dep\", optional = true, default-features = false }\n",
    );
    fixture.write("src/lib.rs", "pub fn app_ready() {}\n");
    fixture.write(
        "dep/Cargo.toml",
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\ndefault = []\nextra = []\n",
    );
    fixture.write(
        "dep/src/lib.rs",
        "#[cfg(feature = \"extra\")]\nmod extra;\n",
    );
    fixture.write("dep/src/extra.rs", "pub fn enabled_feature() {}\n");

    let weak_only = fixture.run(&["--format", "json", "--features", "app/forward"]);
    let activated = fixture.run(&["--format", "json", "--features", "app/activate,app/forward"]);

    assert_eq!(weak_only.status, 0, "{}", weak_only.stdout);
    assert!(!weak_only.stdout.contains("dep/src/extra.rs"));
    assert_eq!(activated.status, 1, "{}", activated.stdout);
    assert!(activated.stdout.contains("dep/src/extra.rs"));
    assert!(activated.has_rule("child_public_free_functions"));
}

#[test]
fn uses_only_the_requested_manifest_and_rejects_selection_conflicts() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "pub fn ready() {}\n");
    fs::create_dir_all(fixture.root.join("nested")).expect("创建无 manifest 的子目录");

    let missing = Command::new(env!("CARGO_BIN_EXE_cargo-cop"))
        .arg("--format")
        .arg("json")
        .current_dir(fixture.root.join("nested"))
        .output()
        .expect("在子目录运行 cargo-cop");
    let missing = RunOutput::from(missing);
    let conflict = fixture.run(&["--format", "json", "--workspace", "--package", "sample"]);

    assert_eq!(missing.status, 2, "{}", missing.stdout);
    assert!(missing.stdout.contains("\"tool_error\":\"manifest\""));
    assert_eq!(conflict.status, 2, "{}", conflict.stdout);
    assert!(conflict.stdout.contains("\"tool_error\":\"arguments\""));
}

#[test]
fn does_not_apply_module_layout_to_a_custom_crate_root() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"src/mod.rs\"\n",
    );
    fixture.write("src/mod.rs", "mod child;\n");
    fixture.write("src/child/mod.rs", "fn private_child() {}\n");

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(
        output
            .stdout
            .matches("\"rule_id\":\"module_file_layout\"")
            .count(),
        1,
        "{}",
        output.stdout
    );
    assert!(output.stdout.contains("src/child/mod.rs"));
}

#[test]
fn stops_recursive_module_file_cycles_without_losing_sibling_contexts() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "#[path = \"a.rs\"] mod first;\n#[path = \"a.rs\"] mod second;\n",
    );
    fixture.write("src/a.rs", "#[path = \"../src/a.rs\"] mod nested;\n");

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 2, "{}", output.stdout);
    assert_eq!(
        output
            .stdout
            .matches("\"analysis_issue\":\"module_cycle\"")
            .count(),
        2,
        "{}",
        output.stdout
    );
    assert_eq!(
        output
            .stdout
            .matches("\"rule_id\":\"no_parent_path_attribute\"")
            .count(),
        2,
        "{}",
        output.stdout
    );
    assert!(output.stdout.contains("crate::first::nested"));
    assert!(output.stdout.contains("crate::second::nested"));
    assert!(!output
        .stdout
        .contains(&fixture.root.to_string_lossy().to_string()));
}

#[test]
fn rejects_parent_traversal_in_external_module_path_attributes() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        r##"#[path = "../x.rs"] mod direct;
#[path = "parts/../../x.rs"] mod nested_parent;
#[path = "..\\x.rs"] mod windows_parent;
#[path = "\x2e\x2e/x.rs"] mod hex_parent;
#[path = "\u{2e}\u{2e}/x.rs"] mod unicode_parent;
#[path = r"../x.rs"] mod raw_parent;
#[path = "../\
    x.rs"] mod continued_parent;
#[cfg_attr(any(), path = "../x.rs")] mod conditional;
#[cfg_attr(all(), cfg_attr(any(), path = "../x.rs"))] mod nested_conditional;
#[path = "child/file.rs"] mod allowed_child;
#[path = "./x.rs"] mod allowed_dot;
#[path = "foo..rs"] mod allowed_name;
#[path = ".../x.rs"] mod allowed_ellipsis;
#[path = "../x.rs"] mod inline { fn item() {} }
"##,
    );
    fixture.write("x.rs", "");
    fixture.write("src/..\\x.rs", "");
    fixture.write("src/parts/marker.rs", "");
    fixture.write("src/conditional.rs", "");
    fixture.write("src/nested_conditional.rs", "");
    fixture.write("src/child/file.rs", "");
    fixture.write("src/x.rs", "");
    fixture.write("src/foo..rs", "");
    fixture.write("src/.../x.rs", "");

    let default = fixture.run(&[
        "--format",
        "json",
        "--disable-rule",
        "child_module_line_count",
        "--disable-rule",
        "no_path_attribute_in_src",
    ]);
    let warning = fixture.run(&[
        "--format",
        "json",
        "--disable-rule",
        "child_module_line_count",
        "--disable-rule",
        "no_path_attribute_in_src",
        "--severity",
        "no_parent_path_attribute=warning",
    ]);
    let disabled = fixture.run(&[
        "--format",
        "json",
        "--disable-rule",
        "child_module_line_count",
        "--disable-rule",
        "no_parent_path_attribute",
        "--disable-rule",
        "no_path_attribute_in_src",
    ]);
    let chinese = fixture.run(&[
        "--format",
        "json",
        "--disable-rule",
        "child_module_line_count",
        "--disable-rule",
        "no_path_attribute_in_src",
        "--locale",
        "zh-CN",
    ]);
    let default_report = from_str::<Value>(&default.stdout).expect("默认 JSON 报告");
    let chinese_report = from_str::<Value>(&chinese.stdout).expect("中文 JSON 报告");
    let diagnostics = rule_diagnostics(&default, "no_parent_path_attribute");
    let warning_diagnostics = rule_diagnostics(&warning, "no_parent_path_attribute");
    let chinese_diagnostics = rule_diagnostics(&chinese, "no_parent_path_attribute");
    let expected_lines = [1, 2, 3, 4, 5, 6, 7, 9, 10];

    assert_eq!(default.status, 1, "{}", default.stdout);
    assert_eq!(diagnostics.len(), 9, "{}", default.stdout);
    assert_eq!(default_report["summary"]["errors"], 9);
    assert!(diagnostics
        .iter()
        .enumerate()
        .all(|(index, diagnostic)| diagnostic["start"]["line"] == expected_lines[index]));
    assert_eq!(warning.status, 0, "{}", warning.stdout);
    assert_eq!(warning_diagnostics.len(), 9);
    assert!(warning_diagnostics
        .iter()
        .all(|diagnostic| diagnostic["severity"] == "warning"));
    assert_eq!(disabled.status, 0, "{}", disabled.stdout);
    assert!(!disabled.has_rule("no_parent_path_attribute"));
    assert_eq!(chinese.status, default.status);
    assert_eq!(chinese_report["locale"], "zh-CN");
    assert_eq!(chinese_diagnostics.len(), 9);
    assert_eq!(
        chinese_diagnostics[0]["rule_id"],
        "no_parent_path_attribute"
    );
    assert!(chinese_diagnostics[0]["message"]
        .as_str()
        .is_some_and(|message| message.contains("访问父目录")));
}

#[test]
fn rejects_path_attributes_only_in_package_src_files() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &format!(
            "{}\n[[bin]]\nname = \"src-extra\"\npath = \"src_extra/main.rs\"\n\n[[bench]]\nname = \"path-bench\"\nharness = false\n",
            package_manifest("path_scope")
        ),
    );
    let root_source = "#[path = \"root.rs\"] mod direct;\n#[cfg_attr(any(), path = \"../unused.rs\")] mod conditional;\n#[cfg_attr(all(), cfg_attr(any(), path = \"deep.rs\"))] mod nested;\n#[cfg(any())]\n#[path = \"disabled.rs\"] mod disabled;\nmod parent;\n";
    let parent_source = "#[path = \"child.rs\"] mod child;\n";
    fixture.write("src/lib.rs", root_source);
    fixture.write("src/root.rs", "fn root_module() {}\n");
    fixture.write("src/conditional.rs", "fn conditional_module() {}\n");
    fixture.write("src/nested.rs", "fn nested_module() {}\n");
    fixture.write("src/parent.rs", parent_source);
    fixture.write("src/child.rs", "fn parent_child_module() {}\n");
    fixture.write(
        "src_extra/main.rs",
        "#[path = \"helper.rs\"] mod helper;\nfn main() {}\n",
    );
    fixture.write("src_extra/helper.rs", "fn helper() {}\n");
    fixture.write("shared.rs", "fn support() {}\n");
    fixture.write(
        "tests/paths.rs",
        "#[path = \"../shared.rs\"] mod support;\n",
    );
    fixture.write(
        "benches/paths.rs",
        "#[path = \"../shared.rs\"] mod support;\n",
    );

    let default = fixture.run(&[
        "--format",
        "json",
        "--all-targets",
        "--disable-rule",
        "child_module_line_count",
    ]);
    let warning = fixture.run(&[
        "--format",
        "json",
        "--all-targets",
        "--disable-rule",
        "child_module_line_count",
        "--severity",
        "no_path_attribute_in_src=warning",
        "--severity",
        "no_parent_path_attribute=warning",
    ]);
    let disabled = fixture.run(&[
        "--format",
        "json",
        "--all-targets",
        "--disable-rule",
        "child_module_line_count",
        "--disable-rule",
        "no_path_attribute_in_src",
        "--disable-rule",
        "no_parent_path_attribute",
    ]);
    let chinese = fixture.run(&[
        "--format",
        "json",
        "--all-targets",
        "--disable-rule",
        "child_module_line_count",
        "--locale",
        "zh-CN",
    ]);
    let human = fixture.run(&[
        "--format",
        "human",
        "--all-targets",
        "--disable-rule",
        "child_module_line_count",
    ]);
    let diagnostics = rule_diagnostics(&default, "no_path_attribute_in_src");
    let warning_diagnostics = rule_diagnostics(&warning, "no_path_attribute_in_src");
    let chinese_diagnostics = rule_diagnostics(&chinese, "no_path_attribute_in_src");

    assert_eq!(default.status, 1, "{}", default.stdout);
    assert_eq!(diagnostics.len(), 5, "{}", default.stdout);
    let parent_diagnostics = rule_diagnostics(&default, "no_parent_path_attribute");
    assert_eq!(parent_diagnostics.len(), 3, "{}", default.stdout);
    assert!(parent_diagnostics
        .iter()
        .any(|diagnostic| diagnostic["path"] == "tests/paths.rs"));
    assert!(parent_diagnostics
        .iter()
        .any(|diagnostic| diagnostic["path"] == "benches/paths.rs"));
    assert!(diagnostics.iter().all(|diagnostic| diagnostic["path"]
        .as_str()
        .is_some_and(|path| path.starts_with("src/"))));
    assert!(diagnostics.iter().all(|diagnostic| {
        let source = match diagnostic["path"].as_str() {
            Some("src/lib.rs") => root_source,
            Some("src/parent.rs") => parent_source,
            _ => return false,
        };
        diagnostic_excerpt(source, diagnostic).contains("path")
    }));
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic["cfg_condition"].as_str().is_some()));
    assert_eq!(warning.status, 0, "{}", warning.stdout);
    assert_eq!(warning_diagnostics.len(), 5);
    assert_eq!(
        rule_diagnostics(&warning, "no_parent_path_attribute").len(),
        3
    );
    assert!(warning_diagnostics
        .iter()
        .all(|diagnostic| diagnostic["severity"] == "warning"));
    assert_eq!(disabled.status, 0, "{}", disabled.stdout);
    assert!(!disabled.has_rule("no_path_attribute_in_src"));
    assert_eq!(chinese.status, 1, "{}", chinese.stdout);
    assert_eq!(chinese_diagnostics.len(), 5);
    assert!(diagnostic_message(&chinese_diagnostics[0]).contains("禁止"));
    assert_eq!(human.status, 1, "{}", human.stderr);
    assert!(human.has_rule("no_path_attribute_in_src"));
}

#[test]
fn reports_parser_coverage_failures_as_incomplete_scans() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "fn broken() {\n");

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 2, "{}", output.stderr);
    assert!(output.stdout.contains("\"status\":\"incomplete\""));
    assert!(output
        .stdout
        .contains("\"analysis_issue\":\"parser_coverage\""));
}

#[test]
fn continues_rules_in_recovered_regions_after_a_local_parser_issue() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "mod child;\n");
    fixture.write("src/child.rs", "fn () {}\npub fn exposed() {}\n");

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 2, "{}", output.stderr);
    assert!(
        output.has_rule("child_public_free_functions"),
        "{}",
        output.stdout
    );
    assert!(output
        .stdout
        .contains("\"analysis_issue\":\"parser_coverage\""));
}

#[test]
fn reports_invalid_radix_literals_as_incomplete_scans() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "const INVALID: u8 = 0x;\n");

    let invalid = fixture.run(&["--format", "json", "--locale", "zh-CN"]);

    assert_eq!(invalid.status, 2, "{}", invalid.stdout);
    assert!(invalid.stdout.contains("\"status\":\"incomplete\""));
    assert!(invalid
        .stdout
        .contains("\"analysis_issue\":\"parser_coverage\""));
    assert!(
        has_diagnostic_message_fragment(&invalid, "基数前缀后需要至少一个数字"),
        "{}",
        invalid.stdout
    );

    fixture.write(
        "src/lib.rs",
        "const HEX: u16 = 0x_FF;\nconst OCTAL: u16 = 0o755;\nconst BINARY: u16 = 0b_1010;\n",
    );

    let valid = fixture.run(&["--format", "json"]);

    assert_eq!(valid.status, 0, "{}", valid.stdout);
    assert!(valid.stdout.contains("\"status\":\"complete\""));
}

#[test]
fn resolves_qualified_paths_with_imports_and_local_shadowing() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "use std::mem;\nfn imported() { mem::drop(1); }\nfn direct() { std::mem::drop(1); }\n",
    );
    let output = fixture.run(&["--format", "json"]);
    assert_eq!(output.status, 1, "{}", output.stderr);
    assert_eq!(
        output
            .stdout
            .matches("\"rule_id\":\"no_inline_qualified_path\"")
            .count(),
        1
    );
    fixture.write(
        "src/lib.rs",
        "mod std { pub struct Marker; }\nfn shadowed() { let _ = std::Marker; }\n",
    );
    let shadowed = fixture.run(&["--format", "json"]);
    assert_eq!(shadowed.status, 0, "{}", shadowed.stderr);
    assert!(!shadowed.has_rule("no_inline_qualified_path"));
}

#[test]
fn reports_current_crate_qualified_paths_and_accepts_imported_names() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "use crate::diagnostics::CodecStage;\nmod diagnostics { pub enum CodecStage { Conversion } }\nfn read_sequence() { let _ = crate::diagnostics::CodecStage::Conversion; }\n\nfn imported_sequence() { let _ = CodecStage::Conversion; }\n";
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 1, "{}", output.stdout);
    let diagnostics = rule_diagnostics(&output, "no_inline_qualified_path");
    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    let diagnostic = &diagnostics[0];
    let line = usize::try_from(diagnostic["start"]["line"].as_u64().expect("诊断起始行"))
        .expect("诊断起始行范围");
    let start_column = usize::try_from(diagnostic["start"]["column"].as_u64().expect("诊断起始列"))
        .expect("诊断起始列范围");
    let end_column = usize::try_from(diagnostic["end"]["column"].as_u64().expect("诊断结束列"))
        .expect("诊断结束列范围");
    let source_line = source.lines().nth(line - 1).expect("诊断对应源码行");
    assert_eq!(
        &source_line[start_column - 1..end_column - 1],
        "crate::diagnostics::CodecStage::Conversion"
    );

    fixture.write(
        "src/lib.rs",
        "use crate::diagnostics::CodecStage;\nmod diagnostics { pub enum CodecStage { Conversion } }\nfn read_sequence() { let _ = CodecStage::Conversion; }\n",
    );
    let imported = fixture.run(&["--format", "json"]);

    assert_eq!(imported.status, 0, "{}", imported.stdout);
    assert!(!imported.has_rule("no_inline_qualified_path"));
}

#[test]
fn reports_external_qualified_paths_in_nested_call_arguments() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "fn build() {\n    consume(\n        wrapper(\n            std::path::PathBuf::from(\n                std::path::Path::new(\"input.txt\"),\n            ),\n        ),\n        std::path::Path::new(\"fallback.txt\"),\n    );\n}\n";
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert!(output.stdout.contains("\"status\":\"complete\""));
    let diagnostics = rule_diagnostics(&output, "no_inline_qualified_path");
    assert_eq!(diagnostics.len(), 3, "{}", output.stdout);
    for (diagnostic, expected) in diagnostics.iter().zip([
        ExpectedPathDiagnostic {
            line: 4,
            start_column: 13,
            end_column: 37,
            expected_path: "std::path::PathBuf::from",
        },
        ExpectedPathDiagnostic {
            line: 5,
            start_column: 17,
            end_column: 37,
            expected_path: "std::path::Path::new",
        },
        ExpectedPathDiagnostic {
            line: 8,
            start_column: 9,
            end_column: 29,
            expected_path: "std::path::Path::new",
        },
    ]) {
        assert_eq!(diagnostic["start"]["line"], expected.line);
        assert_eq!(diagnostic["start"]["column"], expected.start_column);
        assert_eq!(diagnostic["end"]["line"], expected.line);
        assert_eq!(diagnostic["end"]["column"], expected.end_column);
        let source_line = source
            .lines()
            .nth(expected.line - 1)
            .expect("诊断对应源码行");
        assert_eq!(
            &source_line[expected.start_column - 1..expected.end_column - 1],
            expected.expected_path
        );
    }
}

#[test]
fn reports_self_crate_qualified_paths_in_all_test_targets() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("typol-core"));
    fixture.write("src/lib.rs", "pub struct Marker;\n");
    fixture.write(
        "tests/qualified_path.rs",
        "fn takes_self_crate_type(_: typol_core::Marker) {}\n",
    );

    let output = fixture.run(&["--all-targets", "--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "no_inline_qualified_path");

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(diagnostics[0]["target"], "qualified_path");
    assert_eq!(diagnostics[0]["target_kind"][0], "test");
    assert_eq!(diagnostics[0]["path"], "tests/qualified_path.rs");
    assert!(diagnostic_message(&diagnostics[0]).contains("typol_core::Marker"));

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo 元数据");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), true, true))
            .with_all_targets(true)
            .with_current_directory(fixture.root.clone()),
    )
    .expect("选择 package 与 target");
    let package = project.packages().first().expect("选中的 package");
    let snapshot = ProjectAnalyzer::analyze(AnalysisRequest::new(package)).expect("分析 target");
    let reference = snapshot
        .facts()
        .references()
        .iter()
        .find(|reference| {
            reference.kind() != ReferenceKind::Use
                && reference
                    .segments()
                    .iter()
                    .map(String::as_str)
                    .eq(["typol_core", "Marker"])
        })
        .expect("自身库的限定路径");
    assert_eq!(
        reference.resolution().kind(),
        PathResolutionKind::ExternalCrate
    );
    assert_eq!(
        reference.resolution().root().kind(),
        PathRootKind::ExternPreludeCrate
    );
    assert_eq!(
        reference.resolution().root().external_crate(),
        Some("typol_core")
    );
}

#[test]
fn reports_self_crate_paths_inside_nested_assert_matches_macros() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("dev-env-provider"));
    fixture.write(
        "src/lib.rs",
        "pub enum ProtocolError { UnsupportedProtocol { found: u32, expected: u32 } }\n\npub enum ProtocolCodecError { Protocol { source: ProtocolError } }\n\npub fn decode_request(_: &[u8]) -> Result<(), ProtocolCodecError> { Ok(()) }\n",
    );
    let source = "fn control(_: dev_env_provider::ProtocolCodecError) {}\n\nfn rejects_a_wrong_version_as_a_typed_protocol_error() {\n    let bytes = [];\n    assert!(matches!(\n        dev_env_provider::decode_request(&bytes),\n        Err(dev_env_provider::ProtocolCodecError::Protocol {\n            source: dev_env_provider::ProtocolError::UnsupportedProtocol {\n                found: 2,\n                expected: 1,\n            },\n        })\n    ));\n}\n";
    fixture.write("tests/protocol_decoder.rs", source);

    let output = fixture.run(&["--all-targets", "--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "no_inline_qualified_path");

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(diagnostics.len(), 4, "{}", output.stdout);
    let mut excerpts = diagnostics
        .iter()
        .map(|diagnostic| {
            assert_eq!(diagnostic["path"], "tests/protocol_decoder.rs");
            assert_eq!(diagnostic["target"], "protocol_decoder");
            assert_eq!(diagnostic["target_kind"], json!(["test"]));
            diagnostic_excerpt(source, diagnostic).to_owned()
        })
        .collect::<Vec<_>>();
    let mut expected = [
        "dev_env_provider::ProtocolCodecError",
        "dev_env_provider::decode_request",
        "dev_env_provider::ProtocolCodecError::Protocol",
        "dev_env_provider::ProtocolError::UnsupportedProtocol",
    ]
    .map(str::to_owned);
    excerpts.sort();
    expected.sort();
    assert_eq!(excerpts, expected, "{}", output.stdout);
}

#[test]
fn resolves_imported_and_shadowed_paths_inside_known_macro_profiles() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "use std::mem as memory;\n\nmod core { pub enum Marker { Variant } }\n\npub fn check() {\n    assert_eq!(memory::size_of::<u8>(), 4);\n    assert!(matches!(core::Marker::Variant, core::Marker::Variant));\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo 元数据");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), true, true))
            .with_current_directory(fixture.root.clone()),
    )
    .expect("选择 package 与 target");
    let package = project.packages().first().expect("选中的 package");
    let snapshot = ProjectAnalyzer::analyze(AnalysisRequest::new(package)).expect("分析 target");
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate 根模块");
    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(!output.has_rule("no_inline_qualified_path"));
    assert_eq!(
        snapshot
            .facts()
            .references_for_module(module)
            .filter(|reference| reference
                .segments()
                .iter()
                .map(String::as_str)
                .eq(["memory", "size_of"]))
            .count(),
        1
    );
    assert_eq!(
        snapshot
            .facts()
            .references_for_module(module)
            .filter(|reference| reference
                .segments()
                .iter()
                .map(String::as_str)
                .eq(["core", "Marker", "Variant"]))
            .count(),
        2
    );
}

#[test]
fn analysis_binds_resolved_standard_profiles_and_local_matchers() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = r#"
assert!(true);

macro_rules! local_tokens { ($token:tt) => {}; }
local_tokens!(answer);

use std::assert_eq as compare;

fn matches(_: bool) {}

pub fn inspect(value: bool) {
    compare!(value, true);
    matches!(value, true);
    custom::matches!(value, true);
    let _ = json!({"key": value});
    let _ = error!("value {}", value);
    crate::exported::imported_match!(value, true);
    wrapper::check!(value, true);
}

mod local_macro {
    macro_rules! matches { ($value:expr, $pattern:pat) => {}; }

    pub fn inspect(value: bool) {
        matches!(value, true);
        std::matches!(value, true);
    }
}

#[macro_use]
mod imported_macros {
    macro_rules! format { ($($tokens:tt)*) => {}; }
}

mod exported_macros {
    #[macro_export]
    macro_rules! exported_matches { ($value:expr, $pattern:pat) => {}; }
}

pub fn inspect_imported_and_exported(value: bool) {
    format!("{}", value);
    crate::exported_matches!(value, true);
}

pub mod exported {
    pub use std::matches as imported_match;
}

pub mod wrapper {
    pub use crate::exported::imported_match as check;
}

mod glob_blocked {
    use unknown_macros::*;

    pub fn inspect() {
        let _ = format!("value");
    }
}
"#;
    fixture.write("src/lib.rs", source);
    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), true, true))
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select package and target");
    let package = project.packages().first().expect("selected package");
    let snapshot = ProjectAnalyzer::analyze(AnalysisRequest::new(package)).expect("analyze");
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module");
    let statuses = module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| {
            let text = module
                .parse_output()
                .source()
                .slice(invocation.start(), invocation.end())
                .expect("macro call source range");
            (text, invocation.input().status().clone())
        })
        .collect::<Vec<_>>();

    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("assert!(true)")
            && status == &MacroInputParseResult::Parsed(MacroParserProfile::Assert)
    }));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("compare!")
            && status == &MacroInputParseResult::Parsed(MacroParserProfile::AssertEq)
    }));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("matches!(value")
            && status == &MacroInputParseResult::Parsed(MacroParserProfile::Matches)
    }));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("custom::matches!") && status == &MacroInputParseResult::Unbound
    }));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("json!") && status == &MacroInputParseResult::Unbound
    }));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("error!") && status == &MacroInputParseResult::Unbound
    }));
    assert!(
        statuses.iter().any(|(text, status)| {
            text.starts_with("matches!(value")
                && matches!(
                    status,
                    MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                        capture_coverage: MacroCaptureCoverage::Complete,
                        ..
                    })
                )
        }),
        "{statuses:?}"
    );
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("local_tokens!(answer)")
            && matches!(
                status,
                MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                    arm_index: 0,
                    capture_coverage: MacroCaptureCoverage::Complete,
                    ..
                })
            )
    }));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("std::matches!")
            && status == &MacroInputParseResult::Parsed(MacroParserProfile::Matches)
    }));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("crate::exported::imported_match!")
            && status == &MacroInputParseResult::Parsed(MacroParserProfile::Matches)
    }));
    assert!(
        statuses.iter().any(|(text, status)| {
            text.starts_with("wrapper::check!")
                && status == &MacroInputParseResult::Parsed(MacroParserProfile::Matches)
        }),
        "{statuses:?}"
    );
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("format!(\"value\")")
            && matches!(
                status,
                MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                    capture_coverage: MacroCaptureCoverage::Complete,
                    ..
                })
            )
    }));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("format!(\"{}\"")
            && matches!(
                status,
                MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                    capture_coverage: MacroCaptureCoverage::Complete,
                    ..
                })
            )
    }));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("crate::exported_matches!")
            && matches!(
                status,
                MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                    capture_coverage: MacroCaptureCoverage::Complete,
                    ..
                })
            )
    }));
}

#[test]
fn local_macro_export_aliases_and_reexports_keep_the_source_definition_identity() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("local_macro_paths"));
    fixture.write(
        "src/lib.rs",
        "#[macro_export]\nmacro_rules! exported_macro { ($value:literal) => {}; }\n\
         use crate::exported_macro as imported_macro;\n\
         pub mod facade { pub use crate::exported_macro as via_facade; }\n\
         mod macro_facade { macro_rules! glob_visible { ($value:literal) => {}; } pub(crate) use glob_visible; }\n\
         #[macro_export]\n\
         macro_rules! glob_exported { ($value:literal) => {}; }\n\
         pub mod macro_module { pub use crate::glob_exported; }\n\
         pub mod glob_facade { pub use crate::macro_module::*; }\n\
         use crate::macro_facade::*;\n\
         mod private_macros { macro_rules! hidden { ($value:literal) => {}; } }\n\
         pub fn inspect() {\n\
             crate::exported_macro!(1);\n\
             imported_macro!(2);\n\
             crate::facade::via_facade!(3);\n\
             glob_visible!(4);\n\
             crate::glob_facade::glob_exported!(5);\n\
             crate::private_macros::hidden!(4);\n\
         }\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let statuses = root
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| {
            let text = root
                .parse_output()
                .source()
                .slice(invocation.start(), invocation.end())
                .expect("macro call range");
            (text.to_owned(), invocation.input().status().clone())
        })
        .collect::<Vec<_>>();

    for prefix in [
        "crate::exported_macro!",
        "imported_macro!",
        "crate::facade::via_facade!",
        "glob_visible!",
        "crate::glob_facade::glob_exported!",
    ] {
        assert!(
            statuses.iter().any(|(text, status)| {
                text.starts_with(prefix)
                    && matches!(
                        status,
                        MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                            arm_index: 0,
                            capture_coverage: MacroCaptureCoverage::Complete,
                            ..
                        })
                    )
            }),
            "{prefix}: {statuses:?}"
        );
    }
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("crate::private_macros::hidden!")
            && status == &MacroInputParseResult::Unbound
    }));
}

#[test]
fn cfg_disabled_inner_macro_use_does_not_hide_outer_local_import() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("cfg_disabled_macro_use"));
    fixture.write(
        "src/lib.rs",
        "mod outer_macros {\n\
             macro_rules! local_imported { (outer $value:ident) => {}; }\n\
             pub(crate) use local_imported;\n\
         }\n\
         use crate::outer_macros::local_imported;\n\
         pub fn inspect() {\n\
             #[cfg(any())]\n\
             use crate::disabled_macros::local_imported;\n\
             local_imported!(outer call);\n\
         }\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let invocation = root
        .parse_output()
        .syntax_nodes()
        .iter()
        .find_map(|node| node.macro_invocation())
        .expect("macro invocation");

    assert!(matches!(
        invocation.input().status(),
        MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
            arm_index: 0,
            capture_coverage: MacroCaptureCoverage::Complete,
            ..
        })
    ));
}

#[test]
fn captured_nested_calls_resolve_without_registering_captured_macro_definitions() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("captured_macro_scope"));
    fixture.write(
        "src/lib.rs",
        "macro_rules! nested { ($value:literal) => {}; }\n\
         macro_rules! outer_expr { ($value:expr) => {}; }\n\
         macro_rules! outer_block { ($value:block) => {}; }\n\
         pub fn inspect() {\n\
             outer_expr!(nested!(1));\n\
             outer_block!({ macro_rules! captured { ($value:literal) => {}; } captured!(2); });\n\
         }\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let statuses = root
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| {
            let text = root
                .parse_output()
                .source()
                .slice(invocation.start(), invocation.end())
                .expect("macro source range");
            (text.to_owned(), invocation.input().status().clone())
        })
        .collect::<Vec<_>>();

    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("nested!(1)")
            && matches!(
                status,
                MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                    capture_coverage: MacroCaptureCoverage::Complete,
                    ..
                })
            )
    }));
    assert!(
        statuses.iter().any(|(text, status)| {
            text.starts_with("captured!(2)") && status == &MacroInputParseResult::Unbound
        }),
        "{statuses:?}"
    );
}

#[test]
fn invalid_macro_capture_does_not_hide_paths_from_other_complete_captures() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("partial_macro_capture"));
    fixture.write(
        "src/lib.rs",
        "macro_rules! inspect { ($path:expr, $bad:expr) => {}; }\n\
         pub fn call() { inspect!(outside::Thing, let invalid =); }\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let status = root
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|segment| segment.name() == "inspect")
        })
        .map(|invocation| invocation.input().status())
        .expect("inspect invocation");

    assert!(matches!(
        status,
        MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
            capture_coverage: MacroCaptureCoverage::Invalid,
            ..
        })
    ));
    assert!(snapshot
        .facts()
        .references_for_module(root)
        .any(|reference| reference.segments() == ["outside", "Thing"]));
}

#[test]
fn unknown_cfg_local_macro_keeps_an_uncertain_identity_status() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("uncertain_local_macro"));
    fixture.write(
        "src/lib.rs",
        "#[cfg(mystery_mode)]\nmacro_rules! uncertain { ($value:tt) => {}; }\n\
         pub fn call() { uncertain!(value); }\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let status = root
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|segment| segment.name() == "uncertain")
        })
        .map(|invocation| invocation.input().status())
        .expect("uncertain invocation");

    assert_eq!(
        status,
        &MacroInputParseResult::Matcher(MacroMatcherOutcome::IdentityUncertain)
    );
    assert!(snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroMatcherLimited)
    }));
}

#[test]
fn malformed_local_cfg_macro_shadows_the_standard_cfg_grammar() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("malformed_cfg_macro"));
    fixture.write(
        "src/lib.rs",
        "macro_rules! cfg { () {} }\n\
         pub fn call() { let _ = cfg!(mystery_mode); }\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let status = root
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|segment| segment.name() == "cfg")
        })
        .map(|invocation| invocation.input().status())
        .expect("cfg invocation");

    assert_eq!(
        status,
        &MacroInputParseResult::Matcher(MacroMatcherOutcome::DefinitionUnavailable(
            MacroDefinitionState::Invalid
        ))
    );
    assert!(!snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::UnknownCfg)
    }));
    assert!(snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroDefinitionInvalid)
    }));
}

#[test]
fn external_modules_inherit_macro_use_context_from_their_parent_modules() {
    for import_kind in ["extern", "module"] {
        let fixture = Fixture::new();
        if import_kind == "extern" {
            fixture.write(
                "Cargo.toml",
                &format!(
                    "{}\n[dependencies]\nmacro_owner = {{ path = \"macro_owner\" }}\n",
                    package_manifest("inherited_macro_use_sample")
                ),
            );
            fixture.write(
                "macro_owner/Cargo.toml",
                "[package]\nname = \"macro_owner\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            );
            fixture.write(
                "macro_owner/src/lib.rs",
                "#[macro_export]\nmacro_rules! format { ($($input:tt)*) => { () }; }\n#[macro_export]\nmacro_rules! cfg { ($($input:tt)*) => { false }; }\n",
            );
            fixture.write(
                "src/lib.rs",
                "mod child;\n#[macro_use]\nextern crate macro_owner;\n",
            );
        } else {
            fixture.write(
                "Cargo.toml",
                &package_manifest("inherited_macro_use_sample"),
            );
            fixture.write("src/lib.rs", "#[macro_use]\nmod macros;\nmod child;\n");
            fixture.write(
                "src/macros.rs",
                "macro_rules! format { ($($input:tt)*) => { () }; }\nmacro_rules! cfg { ($($input:tt)*) => { false }; }\n",
            );
        }
        fixture.write(
            "src/child.rs",
            "pub fn inspect() { let _ = format!(\"value\"); let _ = cfg!(custom_mode); }\n",
        );

        let snapshot = analyze_fixture(&fixture);
        let child = snapshot
            .modules()
            .iter()
            .find(|module| {
                module
                    .namespace()
                    .last()
                    .is_some_and(|name| name == "child")
            })
            .expect("external child module");
        let format_status = child
            .parse_output()
            .syntax_nodes()
            .iter()
            .filter_map(|node| node.macro_invocation())
            .find(|invocation| {
                invocation
                    .path()
                    .segments()
                    .last()
                    .is_some_and(|segment| segment.name() == "format")
            })
            .map(|invocation| invocation.input().status().clone())
            .expect("format invocation");

        if import_kind == "extern" {
            assert_eq!(
                format_status,
                MacroInputParseResult::ExternalDefinitionUnavailable {
                    dependency: "macro_owner".to_owned(),
                }
            );
        } else {
            assert!(matches!(
                format_status,
                MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                    capture_coverage: MacroCaptureCoverage::Complete,
                    ..
                })
            ));
        }
        let has_opaque_cfg_issue = child
            .configured_ast()
            .issues()
            .iter()
            .any(|issue| issue.kind() == ConfiguredAstIssueKind::OpaqueCfgMacro);
        assert_eq!(has_opaque_cfg_issue, import_kind == "extern");
    }
}

#[test]
fn dependency_macro_calls_keep_an_external_definition_unavailable_identity() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &format!(
            "{}\n[dependencies]\nmacro_owner = {{ path = \"macro_owner\" }}\n",
            package_manifest("external_macro_identity")
        ),
    );
    fixture.write(
        "macro_owner/Cargo.toml",
        "[package]\nname = \"macro_owner\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "macro_owner/src/lib.rs",
        "#[macro_export]\nmacro_rules! custom_macro { ($value:expr) => {}; }\n",
    );
    fixture.write(
        "src/lib.rs",
        "use macro_owner::custom_macro as imported_macro;\n\
         pub fn inspect() { macro_owner::custom_macro!(1); imported_macro!(2); }\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let statuses = root
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status().clone())
        .collect::<Vec<_>>();

    assert_eq!(
        statuses,
        vec![
            MacroInputParseResult::ExternalDefinitionUnavailable {
                dependency: "macro_owner".to_owned(),
            },
            MacroInputParseResult::ExternalDefinitionUnavailable {
                dependency: "macro_owner".to_owned(),
            },
        ]
    );
    assert!(root
        .configured_ast()
        .resolved_macros()
        .iter()
        .all(|resolved| resolved.external_dependency() == Some("macro_owner")));
}

#[test]
fn external_and_local_glob_imports_keep_the_macro_identity_uncertain() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &format!(
            "{}\n[dependencies]\nmacro_owner = {{ path = \"macro_owner\" }}\n",
            package_manifest("ambiguous_glob_macro")
        ),
    );
    fixture.write(
        "macro_owner/Cargo.toml",
        "[package]\nname = \"macro_owner\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "macro_owner/src/lib.rs",
        "#[macro_export]\nmacro_rules! shared_name { ($value:literal) => {}; }\n",
    );
    fixture.write(
        "src/lib.rs",
        "mod local_macros {\n\
             macro_rules! shared_name { ($value:ident) => {}; }\n\
             pub(crate) use shared_name;\n\
         }\n\
         use crate::local_macros::*;\n\
         use macro_owner::*;\n\
         pub fn inspect() { shared_name!(identifier); }\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let status = root
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|segment| segment.name() == "shared_name")
        })
        .map(|invocation| invocation.input().status())
        .expect("glob imported macro invocation");

    assert_eq!(
        status,
        &MacroInputParseResult::Matcher(MacroMatcherOutcome::IdentityUncertain)
    );
}

#[test]
fn external_modules_inherit_prior_textual_macro_definitions() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &package_manifest("textual_macro_scope_sample"),
    );
    fixture.write(
        "src/lib.rs",
        "macro_rules! format { ($($input:tt)*) => { () }; }\nmacro_rules! cfg { ($($input:tt)*) => { false }; }\nmod child;\n",
    );
    fixture.write(
        "src/child.rs",
        "pub fn inspect() { let _ = format!(\"value\"); let _ = cfg!(custom_mode); }\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let child = snapshot
        .modules()
        .iter()
        .find(|module| {
            module
                .namespace()
                .last()
                .is_some_and(|name| name == "child")
        })
        .expect("external child module");
    let statuses = child
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| {
            let text = child
                .parse_output()
                .source()
                .slice(invocation.start(), invocation.end())
                .expect("macro call source range");
            (text, invocation.input().status().clone())
        })
        .collect::<Vec<_>>();

    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("format!")
            && matches!(
                status,
                MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                    capture_coverage: MacroCaptureCoverage::Complete,
                    ..
                })
            )
    }));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("cfg!")
            && matches!(
                status,
                MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                    capture_coverage: MacroCaptureCoverage::Complete,
                    ..
                })
            )
    }));
    assert!(!child
        .configured_ast()
        .issues()
        .iter()
        .any(|issue| issue.kind() == ConfiguredAstIssueKind::OpaqueCfgMacro));
}

#[test]
fn external_modules_do_not_inherit_textual_macros_declared_after_them() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("late_textual_macro_sample"));
    fixture.write(
        "src/lib.rs",
        "mod child;\nmacro_rules! format { ($($input:tt)*) => { () }; }\n",
    );
    fixture.write(
        "src/child.rs",
        "pub fn inspect() { let _ = format!(\"value\"); }\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let child = snapshot
        .modules()
        .iter()
        .find(|module| {
            module
                .namespace()
                .last()
                .is_some_and(|name| name == "child")
        })
        .expect("external child module");
    let status = child
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|segment| segment.name() == "format")
        })
        .map(|invocation| invocation.input().status().clone())
        .expect("format invocation");

    assert_eq!(
        status,
        MacroInputParseResult::Parsed(MacroParserProfile::Format)
    );
}

#[test]
fn resolves_external_macro_profiles_through_crate_root_aliases() {
    for declaration in ["use serde_json as sj;", "extern crate serde_json as sj;"] {
        let fixture = Fixture::new();
        write_locked_external_macro_fixture(&fixture);
        fixture.write(
            "src/lib.rs",
            &format!("{declaration}\npub fn inspect() {{ let _ = sj::json!({{\"key\": 1}}); }}\n"),
        );

        let snapshot = analyze_fixture_offline(&fixture);
        let module = snapshot
            .modules()
            .iter()
            .find(|module| module.is_crate_root())
            .expect("crate root module");
        let status = module
            .parse_output()
            .syntax_nodes()
            .iter()
            .filter_map(|node| node.macro_invocation())
            .find(|invocation| {
                invocation
                    .path()
                    .segments()
                    .last()
                    .is_some_and(|segment| segment.name() == "json")
            })
            .map(|invocation| invocation.input().status().clone())
            .expect("json invocation");

        assert_eq!(
            status,
            MacroInputParseResult::Parsed(MacroParserProfile::Json),
            "{declaration}"
        );
    }
}

#[test]
fn crate_root_aliases_respect_local_modules_and_unique_macro_identity() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &format!(
            "{}\n[dependencies]\nserde_json = \"1\"\n",
            package_manifest("macro_alias_shadow_sample")
        ),
    );
    fixture.write(
        "src/lib.rs",
        r#"
mod serde_json {
    macro_rules! json { ($($input:tt)*) => { () }; }
    pub(crate) use json;
}

use serde_json as sj;

pub fn inspect() {
    let _ = sj::json!({"key": 1});
}
"#,
    );

    let snapshot = analyze_fixture(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module");
    let status = module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|segment| segment.name() == "json")
        })
        .map(|invocation| invocation.input().status().clone())
        .expect("json invocation");

    assert!(matches!(
        status,
        MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
            capture_coverage: MacroCaptureCoverage::Complete,
            ..
        })
    ));

    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("macro_identity_ambiguity"));
    fixture.write(
        "src/lib.rs",
        "use std::format as m;\nuse std::panic as m;\npub fn inspect() { let _ = m!(\"value\"); }\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module");
    let status = module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|segment| segment.name() == "m")
        })
        .map(|invocation| invocation.input().status().clone())
        .expect("ambiguous macro invocation");

    assert_eq!(status, MacroInputParseResult::Unbound);
}

#[test]
fn type_items_shadow_external_macro_crate_roots() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &format!(
            "{}\n[dependencies]\nserde_json = \"1\"\n",
            package_manifest("macro_type_shadow_sample")
        ),
    );
    fixture.write(
        "src/lib.rs",
        r#"
mod struct_shadow {
    struct serde_json;
    pub fn inspect() { let _ = serde_json::json!({"key": 1}); }
}
mod enum_shadow {
    enum serde_json { Variant }
    pub fn inspect() { let _ = serde_json::json!({"key": 2}); }
}
mod union_shadow {
    union serde_json { value: () }
    pub fn inspect() { let _ = serde_json::json!({"key": 3}); }
}
mod trait_shadow {
    trait serde_json {}
    pub fn inspect() { let _ = serde_json::json!({"key": 4}); }
}
mod alias_shadow {
    type serde_json = ();
    pub fn inspect() { let _ = serde_json::json!({"key": 5}); }
}
"#,
    );

    let snapshot = analyze_fixture(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module");
    let statuses = module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .filter(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|segment| segment.name() == "json")
        })
        .map(|invocation| invocation.input().status().clone())
        .collect::<Vec<_>>();

    assert_eq!(statuses.len(), 5);
    assert!(statuses
        .iter()
        .all(|status| status == &MacroInputParseResult::Unbound));
}

#[test]
fn macro_profile_resolution_handles_scope_cycles_and_uncertain_imports() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("macro_resolution_edges"));
    fixture.write(
        "src/lib.rs",
        r#"
mod a { pub use crate::b::matches; }
mod b { pub use crate::a::matches; }

pub mod other { pub struct Thing; }

#[cfg(custom_cfg)]
use crate::other::Thing;
#[cfg(custom_cfg)]
use std::assert_eq as maybe_matches;

pub fn inspect(value: Option<u8>) {
    let _ = format!("{:?}", value);
    let _ = maybe_matches!(value, Some(_));
    let _ = a::matches!(value, Some(_));
    {
        use std::assert_eq as matches;
        let _ = matches!(value, Some(_));
    }
    let _ = matches!(value, Some(_));
}
"#,
    );
    let snapshot = analyze_fixture(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module");
    let statuses = module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| {
            let text = module
                .parse_output()
                .source()
                .slice(invocation.start(), invocation.end())
                .expect("macro call source range");
            (text, invocation.input().status().clone())
        })
        .collect::<Vec<_>>();

    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("format!")
            && status == &MacroInputParseResult::Parsed(MacroParserProfile::Format)
    }));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("maybe_matches!") && status == &MacroInputParseResult::Unbound
    }));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("a::matches!") && status == &MacroInputParseResult::Unbound
    }));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("matches!")
            && status == &MacroInputParseResult::Parsed(MacroParserProfile::AssertEq)
    }));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("matches!")
            && status == &MacroInputParseResult::Parsed(MacroParserProfile::Matches)
    }));
}

#[test]
fn macro_profile_resolution_respects_no_std_and_cfg_disabled_cfg_shadows() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("macro_resolution_cfg"));
    fixture.write(
        "src/lib.rs",
        r#"#![no_std]
#[cfg(any())]
macro_rules! cfg { ($($tokens:tt)*) => { false } }
#[cfg(any())]
use core::cfg as cfg;

pub fn inspect(value: Option<u8>) {
    let _ = std::matches!(value, Some(_));
    let _ = cfg!(unix);
}

#[no_implicit_prelude]
pub mod std_context {
    extern crate std;

    pub fn inspect(value: Option<u8>) {
        let _ = std::matches!(value, Some(_));
    }
}
"#,
    );
    let snapshot = analyze_fixture(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module");
    let statuses = module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| {
            let text = module
                .parse_output()
                .source()
                .slice(invocation.start(), invocation.end())
                .expect("macro call source range");
            (text, invocation.input().status().clone())
        })
        .collect::<Vec<_>>();

    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("std::matches!") && status == &MacroInputParseResult::Unbound
    }));
    assert!(snapshot.facts().cfg_macros().iter().any(|cfg_macro| {
        module
            .parse_output()
            .source()
            .slice(
                cfg_macro.predicate_bounds().start,
                cfg_macro.predicate_bounds().end,
            )
            .is_some_and(|predicate| predicate == "unix")
    }));

    let restricted = snapshot
        .modules()
        .iter()
        .find(|module| {
            module
                .namespace()
                .last()
                .is_some_and(|name| name == "std_context")
        })
        .expect("module with explicit std import");
    assert!(restricted
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .any(|invocation| {
            invocation.input().status()
                == &MacroInputParseResult::Parsed(MacroParserProfile::Matches)
                && restricted
                    .parse_output()
                    .source()
                    .slice(invocation.start(), invocation.end())
                    .is_some_and(|text| text.starts_with("std::matches!"))
        }));
}

#[test]
fn no_std_accepts_explicitly_renamed_std_crate_for_macro_profiles() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("no_std_renamed_std_sample"));
    fixture.write(
        "src/lib.rs",
        "#![no_std]\nextern crate std as runtime;\npub fn inspect(value: Option<u8>) { let _ = runtime::matches!(value, Some(_)); let _ = std::matches!(value, Some(_)); }\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module");
    let status = module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .first()
                .is_some_and(|segment| segment.name() == "runtime")
        })
        .map(|invocation| invocation.input().status().clone())
        .expect("renamed std macro invocation");

    assert_eq!(
        status,
        MacroInputParseResult::Parsed(MacroParserProfile::Matches)
    );
    let unaliased_status = module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .first()
                .is_some_and(|segment| segment.name() == "std")
        })
        .map(|invocation| invocation.input().status().clone())
        .expect("unavailable std macro invocation");
    assert_eq!(unaliased_status, MacroInputParseResult::Unbound);
}

#[test]
fn analysis_binds_profiles_from_selected_external_macro_dependencies() {
    let fixture = Fixture::new();
    write_locked_external_macro_fixture(&fixture);
    fixture.write(
        "src/lib.rs",
        include_str!("fixtures/external-macros/src/lib.rs"),
    );
    let snapshot = analyze_fixture_offline(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module");
    let statuses = module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| {
            let text = module
                .parse_output()
                .source()
                .slice(invocation.start(), invocation.end())
                .expect("macro call source range");
            (text, invocation.input().status().clone())
        })
        .collect::<Vec<_>>();

    let expected = [
        ("serde_json::json!", MacroParserProfile::Json),
        (
            "log::trace!",
            MacroParserProfile::Log(LogMacroProfile::Trace),
        ),
        (
            "log::debug!",
            MacroParserProfile::Log(LogMacroProfile::Debug),
        ),
        ("log::info!", MacroParserProfile::Log(LogMacroProfile::Info)),
        (
            "log::info!(value =",
            MacroParserProfile::Log(LogMacroProfile::Info),
        ),
        ("log::warn!", MacroParserProfile::Log(LogMacroProfile::Warn)),
        (
            "log::error!",
            MacroParserProfile::Log(LogMacroProfile::Error),
        ),
        ("log::log!", MacroParserProfile::Log(LogMacroProfile::Log)),
        (
            "log::log_enabled!",
            MacroParserProfile::Log(LogMacroProfile::LogEnabled),
        ),
        (
            "tracing::trace!",
            MacroParserProfile::Tracing(TracingMacroProfile::Trace),
        ),
        (
            "tracing::debug!",
            MacroParserProfile::Tracing(TracingMacroProfile::Debug),
        ),
        (
            "tracing::info!",
            MacroParserProfile::Tracing(TracingMacroProfile::Info),
        ),
        (
            "tracing::warn!",
            MacroParserProfile::Tracing(TracingMacroProfile::Warn),
        ),
        (
            "tracing::error!",
            MacroParserProfile::Tracing(TracingMacroProfile::Error),
        ),
        (
            "tracing::event!",
            MacroParserProfile::Tracing(TracingMacroProfile::Event),
        ),
        (
            "tracing::span!",
            MacroParserProfile::Tracing(TracingMacroProfile::Span),
        ),
        (
            "tracing::trace_span!",
            MacroParserProfile::Tracing(TracingMacroProfile::TraceSpan),
        ),
        (
            "tracing::debug_span!",
            MacroParserProfile::Tracing(TracingMacroProfile::DebugSpan),
        ),
        (
            "tracing::info_span!",
            MacroParserProfile::Tracing(TracingMacroProfile::InfoSpan),
        ),
        (
            "tracing::warn_span!",
            MacroParserProfile::Tracing(TracingMacroProfile::WarnSpan),
        ),
        (
            "tracing::error_span!",
            MacroParserProfile::Tracing(TracingMacroProfile::ErrorSpan),
        ),
        (
            "anyhow::anyhow!",
            MacroParserProfile::Anyhow(AnyhowMacroProfile::Anyhow),
        ),
        (
            "anyhow::bail!",
            MacroParserProfile::Anyhow(AnyhowMacroProfile::Bail),
        ),
        (
            "anyhow::ensure!",
            MacroParserProfile::Anyhow(AnyhowMacroProfile::Ensure),
        ),
        (
            "anyhow::format_err!",
            MacroParserProfile::Anyhow(AnyhowMacroProfile::FormatErr),
        ),
    ];
    assert_eq!(statuses.len(), expected.len(), "{statuses:?}");
    for (prefix, profile) in expected {
        assert!(
            statuses.iter().any(|(text, status)| {
                text.starts_with(prefix) && status == &MacroInputParseResult::Parsed(profile)
            }),
            "missing {prefix} with {profile:?}: {statuses:?}"
        );
    }
}

#[test]
fn analysis_binds_the_historical_log_macro_release() {
    let fixture = Fixture::new();
    write_locked_log_history_fixture(&fixture);
    let snapshot = analyze_fixture_offline(&fixture);
    let status = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module")
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|segment| segment.name() == "error")
        })
        .map(|invocation| invocation.input().status().clone())
        .expect("historical log invocation");

    assert_eq!(
        status,
        MacroInputParseResult::Parsed(MacroParserProfile::Log(LogMacroProfile::Error))
    );
}

#[test]
fn same_named_path_dependency_does_not_receive_a_crates_io_macro_profile() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &format!(
            "{}\n[dependencies]\nserde_json = {{ path = \"serde_json\" }}\n",
            package_manifest("macro_path_fork_sample")
        ),
    );
    fixture.write(
        "serde_json/Cargo.toml",
        "[package]\nname = \"serde_json\"\nversion = \"1.0.154\"\nedition = \"2021\"\n",
    );
    fixture.write("serde_json/src/lib.rs", "");
    fixture.write(
        "src/lib.rs",
        "pub fn inspect() { let _ = serde_json::json!({\"key\": 1}); }\n",
    );

    generate_offline_lockfile(&fixture);
    let snapshot = analyze_fixture_offline(&fixture);
    let status = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module")
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|segment| segment.name() == "json")
        })
        .map(|invocation| invocation.input().status().clone())
        .expect("json invocation");

    assert_eq!(
        status,
        MacroInputParseResult::ExternalDefinitionUnavailable {
            dependency: "serde_json".to_owned()
        }
    );
}

#[test]
fn missing_lockfile_keeps_macro_identity_unresolved_without_creating_a_lockfile() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &format!(
            "{}\n[dependencies]\nserde_json = \"=1.0.154\"\n",
            package_manifest("macro_identity_without_lock")
        ),
    );
    fixture.write(
        "src/lib.rs",
        "pub fn inspect() { let _ = serde_json::json!({\"key\": 1}); let _ = format!(\"{}\", 1); }\n",
    );

    let snapshot = analyze_fixture_offline(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module");
    let statuses = root
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| {
            let call = root
                .parse_output()
                .source()
                .slice(invocation.start(), invocation.end())
                .expect("macro source range");
            (call, invocation.input().status().clone())
        })
        .collect::<Vec<_>>();

    assert!(statuses.iter().any(|(call, status)| {
        call.starts_with("serde_json::json!")
            && status
                == &MacroInputParseResult::ThirdPartyIdentityUnknown {
                    dependency: "serde_json".to_owned(),
                }
    }));
    assert!(statuses.iter().any(|(call, status)| {
        call.starts_with("format!")
            && status == &MacroInputParseResult::Parsed(MacroParserProfile::Format)
    }));
    assert!(!fixture.root.join("Cargo.lock").exists());
}

#[test]
fn macro_use_extern_crate_imports_dependency_macros_before_its_declaration() {
    for attribute in ["#[macro_use]", "#[cfg_attr(unix, macro_use)]"] {
        let fixture = Fixture::new();
        fixture.write(
            "Cargo.toml",
            &format!(
                "{}\n[dependencies]\nmacro_owner = {{ path = \"macro_owner\" }}\n",
                package_manifest("late_macro_use_sample")
            ),
        );
        fixture.write(
            "macro_owner/Cargo.toml",
            "[package]\nname = \"macro_owner\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        );
        fixture.write(
            "macro_owner/src/lib.rs",
            "#[macro_export]\nmacro_rules! format { ($($input:tt)*) => { () }; }\n",
        );
        fixture.write(
            "src/lib.rs",
            &format!(
                "pub fn inspect() {{ let _ = format!(\"value\"); }}\n{attribute}\nextern crate macro_owner;\n"
            ),
        );

        let snapshot = analyze_fixture(&fixture);
        let module = snapshot
            .modules()
            .iter()
            .find(|module| module.is_crate_root())
            .expect("crate root module");
        let status = module
            .parse_output()
            .syntax_nodes()
            .iter()
            .filter_map(|node| node.macro_invocation())
            .find(|invocation| {
                invocation
                    .path()
                    .segments()
                    .last()
                    .is_some_and(|segment| segment.name() == "format")
            })
            .map(|invocation| invocation.input().status().clone())
            .expect("format invocation");

        assert_eq!(
            status,
            MacroInputParseResult::ExternalDefinitionUnavailable {
                dependency: "macro_owner".to_owned(),
            },
            "{attribute}"
        );
    }
}

#[test]
fn named_macro_use_imports_do_not_claim_other_dependency_macro_names() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &format!(
            "{}\n[dependencies]\nmacro_owner = {{ path = \"macro_owner\" }}\n",
            package_manifest("named_macro_use_sample")
        ),
    );
    fixture.write(
        "macro_owner/Cargo.toml",
        "[package]\nname = \"macro_owner\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "macro_owner/src/lib.rs",
        "#[macro_export]\nmacro_rules! format { ($($input:tt)*) => { () }; }\n",
    );
    fixture.write(
        "src/lib.rs",
        "#[macro_use(format)]\nextern crate macro_owner;\n\
         pub fn inspect() { let _ = format!(\"value\"); let _ = json!({}); }\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let statuses = root
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| {
            (
                invocation
                    .path()
                    .segments()
                    .last()
                    .expect("macro name")
                    .name()
                    .to_owned(),
                invocation.input().status().clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(statuses.iter().any(|(name, status)| {
        name == "format"
            && status
                == &MacroInputParseResult::ExternalDefinitionUnavailable {
                    dependency: "macro_owner".to_owned(),
                }
    }));
    assert!(statuses
        .iter()
        .any(|(name, status)| name == "json" && status == &MacroInputParseResult::Unbound));
}

#[test]
fn standard_env_macro_profiles_resolve_explicit_paths_and_aliases() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("std_env_macro_sample"));
    fixture.write(
        "src/lib.rs",
        "use std::env as build_env;\npub fn inspect() { let _ = std::env!(\"APP_NAME\"); let _ = build_env!(\"APP_NAME\"); }\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module");
    let statuses = module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| {
            let text = module
                .parse_output()
                .source()
                .slice(invocation.start(), invocation.end())
                .expect("macro call source range");
            (text, invocation.input().status().clone())
        })
        .collect::<Vec<_>>();

    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("std::env!")
            && status == &MacroInputParseResult::Parsed(MacroParserProfile::Env)
    }));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("build_env!")
            && status == &MacroInputParseResult::Parsed(MacroParserProfile::Env)
    }));
}

#[test]
fn file_macro_profiles_parse_literal_and_expression_paths_without_reading_files() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("string_macro_profiles"));
    fixture.write(
        "src/lib.rs",
        r#"
pub fn inspect() {
    let _ = std::include_str!("unused.txt",);
    let _ = std::include_bytes!("unused.bin",);
    let _ = std::option_env!("UNSET_CARGO_COP_TEST_ENV",);
    let _ = ::core::include_str!("unused.txt",);
    let _ = core::include_bytes!("unused.bin",);
    let _ = core::option_env!("UNSET_CARGO_COP_TEST_ENV",);
    let _ = std::include_str!(concat!("unused", ".txt"));
    let _ = core::include_bytes!(concat!("unused", ".bin"),);
}
"#,
    );

    let snapshot = analyze_fixture(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module");
    let statuses = module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .filter(|invocation| {
            invocation.path().segments().last().is_some_and(|segment| {
                matches!(
                    segment.name(),
                    "include_str" | "include_bytes" | "option_env"
                )
            })
        })
        .map(|invocation| invocation.input().status().clone())
        .collect::<Vec<_>>();

    assert_eq!(statuses.len(), 8);
    assert_eq!(
        statuses,
        [
            MacroInputParseResult::Parsed(MacroParserProfile::SingleTrailing),
            MacroInputParseResult::Parsed(MacroParserProfile::SingleTrailing),
            MacroInputParseResult::Parsed(MacroParserProfile::StringLiteral),
            MacroInputParseResult::Parsed(MacroParserProfile::SingleTrailing),
            MacroInputParseResult::Parsed(MacroParserProfile::SingleTrailing),
            MacroInputParseResult::Parsed(MacroParserProfile::StringLiteral),
            MacroInputParseResult::Parsed(MacroParserProfile::SingleTrailing),
            MacroInputParseResult::Parsed(MacroParserProfile::SingleTrailing),
        ]
    );
    assert!(module.parse_output().syntax_nodes().iter().any(|node| {
        node.macro_invocation().is_some_and(|invocation| {
            module
                .parse_output()
                .source()
                .slice(invocation.start(), invocation.end())
                .is_some_and(|call| call.contains("concat!(\"unused\""))
                && invocation.input().status()
                    == &MacroInputParseResult::Parsed(MacroParserProfile::Literals)
        })
    }));
    let coverage_limits = module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .filter_map(|invocation| match invocation.analysis_coverage() {
            MacroAnalysisCoverage::Complete => None,
            MacroAnalysisCoverage::Limited(limits) => Some(limits.as_slice()),
        })
        .flatten()
        .copied()
        .collect::<Vec<_>>();
    assert_eq!(coverage_limits.len(), 8);
    assert_eq!(
        coverage_limits
            .iter()
            .filter(|limit| **limit == MacroInputLimit::FileRead)
            .count(),
        6
    );
    assert_eq!(
        coverage_limits
            .iter()
            .filter(|limit| **limit == MacroInputLimit::EnvironmentRead)
            .count(),
        2
    );
    let issues = module.parse_output().issues();
    assert_eq!(issues.len(), 2);
    assert!(issues.iter().all(|issue| {
        issue.code() == ParseIssueCode::MacroExpansionLimited
            && module
                .parse_output()
                .source()
                .slice(issue.start(), issue.end())
                .is_some_and(|call| call.contains("option_env!"))
    }));
}

#[test]
fn bare_standard_macro_names_resolve_in_std_and_core_preludes() {
    let std_fixture = Fixture::new();
    std_fixture.write("Cargo.toml", &package_manifest("std_macro_prelude"));
    std_fixture.write(
        "src/lib.rs",
        r#"
pub fn inspect(value: bool) {
    debug_assert!(value);
    debug_assert_eq!(value, true);
    debug_assert_ne!(value, false);
    let _ = format_args!("value {}", value);
    print!("value {}", value);
    eprint!("value {}", value);
}
"#,
    );

    let std_snapshot = analyze_fixture(&std_fixture);
    let std_module = std_snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("std crate root module");
    let std_profiles = std_module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status().clone())
        .collect::<Vec<_>>();

    assert_eq!(std_profiles.len(), 6);
    assert!(std_profiles.iter().all(|status| matches!(
        status,
        MacroInputParseResult::Parsed(
            MacroParserProfile::Assert
                | MacroParserProfile::AssertEq
                | MacroParserProfile::AssertNe
                | MacroParserProfile::Format
        )
    )));

    let core_fixture = Fixture::new();
    core_fixture.write("Cargo.toml", &package_manifest("core_macro_prelude"));
    core_fixture.write(
        "src/lib.rs",
        r#"#![no_std]
pub fn inspect(value: bool) {
    debug_assert!(value);
    debug_assert_eq!(value, true);
    debug_assert_ne!(value, false);
    let _ = format_args!("value {}", value);
    let _ = include_str!("unused.txt",);
    let _ = include_bytes!("unused.bin",);
    let _ = option_env!("UNSET_CARGO_COP_TEST_ENV",);
}
"#,
    );

    let core_snapshot = analyze_fixture(&core_fixture);
    let core_module = core_snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("core crate root module");
    let core_profiles = core_module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status().clone())
        .collect::<Vec<_>>();

    assert_eq!(core_profiles.len(), 7);
    assert!(core_profiles.iter().all(|status| matches!(
        status,
        MacroInputParseResult::Parsed(
            MacroParserProfile::Assert
                | MacroParserProfile::AssertEq
                | MacroParserProfile::AssertNe
                | MacroParserProfile::Format
                | MacroParserProfile::SingleTrailing
                | MacroParserProfile::StringLiteral
        )
    )));
}

#[test]
fn alloc_macro_profiles_require_an_explicit_alloc_crate_import() {
    let missing_import = Fixture::new();
    missing_import.write("Cargo.toml", &package_manifest("alloc_without_import"));
    missing_import.write(
        "src/lib.rs",
        "#![no_std]\npub fn inspect() { let _ = alloc::vec![1]; }\n",
    );

    let missing_snapshot = analyze_fixture(&missing_import);
    let missing_module = missing_snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module");
    let missing_status = missing_module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .next()
        .expect("alloc::vec invocation")
        .input()
        .status();
    assert_eq!(missing_status, &MacroInputParseResult::Unbound);

    let imported = Fixture::new();
    imported.write("Cargo.toml", &package_manifest("alloc_with_import"));
    imported.write(
        "src/lib.rs",
        "#![no_std]\nextern crate alloc;\npub fn inspect() { let _ = alloc::vec![1]; }\n",
    );

    let imported_snapshot = analyze_fixture(&imported);
    let imported_module = imported_snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module");
    let imported_status = imported_module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .next()
        .expect("alloc::vec invocation")
        .input()
        .status();
    assert_eq!(
        imported_status,
        &MacroInputParseResult::Parsed(MacroParserProfile::Vec)
    );

    let renamed = Fixture::new();
    renamed.write("Cargo.toml", &package_manifest("alloc_renamed_import"));
    renamed.write(
        "src/lib.rs",
        "#![no_std]\nextern crate alloc as heap;\npub fn inspect() { let _ = alloc::vec![1]; let _ = heap::vec![2]; }\n",
    );

    let renamed_snapshot = analyze_fixture(&renamed);
    let renamed_module = renamed_snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module");
    let renamed_statuses = renamed_module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| {
            (
                invocation.path().segments()[0].name(),
                invocation.input().status().clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(renamed_statuses
        .iter()
        .any(|(root, status)| *root == "alloc" && status == &MacroInputParseResult::Unbound));
    assert!(renamed_statuses.iter().any(|(root, status)| {
        *root == "heap" && status == &MacroInputParseResult::Parsed(MacroParserProfile::Vec)
    }));
}

#[test]
fn resolves_pointer_and_offset_of_macro_identities_across_standard_paths_and_aliases() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("standard_macro_paths"));
    fixture.write(
        "src/lib.rs",
        r#"
extern crate std as runtime;
use std as standard;
use standard::ptr as pointer;
use pointer as pointer_alias;
use std::ptr::addr_of as address;

pub fn inspect<T>(value: T) {
    let _ = std::ptr::addr_of!(value.field);
    let _ = ::core::ptr::addr_of_mut!((*value).field);
    let _ = ::runtime::ptr::addr_of!(value.field);
    let _ = ::pointer::addr_of!(value.field);
    let _ = pointer_alias::addr_of!(value.field);
    let _ = standard::ptr::addr_of!(value.field);
    let _ = pointer::addr_of!(value.field);
    let _ = address!(value.field);
    let _ = std::mem::offset_of!(Outer<Left, Right>, nested.0.field,);
    let _ = core::mem::offset_of!(Outer<Left, Right>, nested.field);
    std::debug_assert!(true);
    let _ = std::format_args!("value {}", value);
    let _ = std::option_env!("UNSET_CARGO_COP_TEST_ENV");
    let _ = std::include_str!("file-that-is-not-read.txt");
    let _ = std::include_bytes!("file-that-is-not-read.bin");
}
"#,
    );

    let snapshot = analyze_fixture(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module");
    let statuses = module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| {
            let text = module
                .parse_output()
                .source()
                .slice(invocation.start(), invocation.end())
                .expect("macro call source range");
            (text, invocation.input().status().clone())
        })
        .collect::<Vec<_>>();

    assert_eq!(statuses.len(), 15);
    assert!(statuses.iter().all(|(_, status)| matches!(
        status,
        MacroInputParseResult::Parsed(
            MacroParserProfile::SingleExpression
                | MacroParserProfile::OffsetOf
                | MacroParserProfile::Assert
                | MacroParserProfile::FormatLine
                | MacroParserProfile::Panic
                | MacroParserProfile::Format
                | MacroParserProfile::SingleTrailing
                | MacroParserProfile::StringLiteral
        )
    )));
    let [issue] = module.parse_output().issues() else {
        panic!("expected only the environment-read limit");
    };
    assert_eq!(issue.code(), ParseIssueCode::MacroExpansionLimited);
    assert!(module
        .parse_output()
        .source()
        .slice(issue.start(), issue.end())
        .is_some_and(|call| call.starts_with("std::option_env!")));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("std::include_str!")
            && status == &MacroInputParseResult::Parsed(MacroParserProfile::SingleTrailing)
    }));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("std::include_bytes!")
            && status == &MacroInputParseResult::Parsed(MacroParserProfile::SingleTrailing)
    }));
}

#[test]
fn resolves_assembly_macro_profiles_through_standard_paths_and_aliases() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("assembly_macro_paths"));
    let source = r#"
extern crate std as runtime;
use std as standard;
use standard::arch as architecture;
use architecture::asm as inline_alias;
use std::arch::global_asm as global_alias;
use std::arch::naked_asm as naked_alias;

pub mod assembly_reexports {
    pub use core::arch::naked_asm as exported_naked;
}
use assembly_reexports::exported_naked as reexported_naked;

pub fn inspect() {
    unsafe {
        core::arch::asm!(concat!("TEMPLATE_ONLY", " {template placeholder}"), in(reg) Later);
        std::arch::global_asm!("GLOBAL_TEMPLATE_ONLY", options(att_syntax));
        ::core::arch::naked_asm!("ret", options(noreturn));
        ::runtime::arch::asm!("", in(reg) 1);
        architecture::global_asm!("", sym handler);
        inline_alias!("", in(reg) 2);
        global_alias!("", sym handler);
        naked_alias!("", sym handler);
        reexported_naked!("", sym handler);
    }
}

struct Later;
struct TEMPLATE_ONLY;
struct GLOBAL_TEMPLATE_ONLY;

mod local_macro {
    macro_rules! asm { ($($tokens:tt)*) => {}; }

    pub fn inspect() {
        asm!("local macro input stays opaque");
    }
}

mod ambiguous_import {
    use core::arch::asm as candidate;
    use std::arch::asm as candidate;

    pub fn inspect() {
        candidate!("ambiguous input stays opaque");
    }
}

mod shadowed_core {
    mod core {
        pub mod arch {}
    }

    pub fn inspect() {
        core::arch::asm!("shadowed root stays opaque");
    }
}
"#;
    fixture.write("src/lib.rs", source);
    let snapshot = analyze_fixture(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module");
    let statuses = module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| {
            let call = module
                .parse_output()
                .source()
                .slice(invocation.start(), invocation.end())
                .expect("macro call source range");
            (call, invocation.input().status().clone())
        })
        .collect::<Vec<_>>();
    let resolved = [
        ("core::arch::asm!", AssemblyMacroKind::Inline),
        ("std::arch::global_asm!", AssemblyMacroKind::Global),
        ("::core::arch::naked_asm!", AssemblyMacroKind::Naked),
        ("::runtime::arch::asm!", AssemblyMacroKind::Inline),
        ("architecture::global_asm!", AssemblyMacroKind::Global),
        ("inline_alias!", AssemblyMacroKind::Inline),
        ("global_alias!", AssemblyMacroKind::Global),
        ("naked_alias!", AssemblyMacroKind::Naked),
        ("reexported_naked!", AssemblyMacroKind::Naked),
    ];
    for (prefix, kind) in resolved {
        assert!(
            statuses.iter().any(|(call, status)| {
                call.starts_with(prefix)
                    && status == &MacroInputParseResult::Parsed(MacroParserProfile::Assembly(kind))
            }),
            "{prefix}: {statuses:?}"
        );
    }
    assert!(statuses.iter().any(|(call, status)| {
        call.contains("local macro input")
            && matches!(
                status,
                MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                    capture_coverage: MacroCaptureCoverage::Complete,
                    ..
                })
            )
    }));
    for marker in ["candidate!(", "shadowed root stays opaque"] {
        assert!(
            statuses.iter().any(|(call, status)| {
                call.contains(marker) && status == &MacroInputParseResult::Unbound
            }),
            "{marker}: {statuses:?}"
        );
    }

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "declaration_before_use");
    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(diagnostic_excerpt(source, &diagnostics[0]), "Later");
}

#[test]
fn rejects_standard_macro_reexports_through_inaccessible_modules() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("private_macro_reexport"));
    fixture.write(
        "src/lib.rs",
        r#"
mod outer {
    mod hidden {
        pub use core::ptr::addr_of;

        pub fn inspect(value: &i32) {
            let _ = addr_of!(*value);
        }
    }

    pub mod visible {
        pub use core::ptr::addr_of;
    }
}

pub fn inspect(value: &i32) {
    let _ = outer::hidden::addr_of!(*value);
    let _ = outer::visible::addr_of!(*value);
}
"#,
    );

    let snapshot = analyze_fixture(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module");
    let statuses = module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| {
            let text = module
                .parse_output()
                .source()
                .slice(invocation.start(), invocation.end())
                .expect("macro call source range");
            (text, invocation.input().status())
        })
        .collect::<Vec<_>>();

    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("outer::hidden::addr_of!") && *status == &MacroInputParseResult::Unbound
    }));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("outer::visible::addr_of!")
            && *status == &MacroInputParseResult::Parsed(MacroParserProfile::SingleExpression)
    }));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("addr_of!")
            && *status == &MacroInputParseResult::Parsed(MacroParserProfile::SingleExpression)
    }));
}

#[test]
fn known_target_specific_macro_paths_keep_unavailability_distinct_from_unknown_identity() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("target_macro_availability"));
    fixture.write(
        "src/lib.rs",
        "pub fn inspect() { let _ = std::arch::is_riscv_feature_detected!(\"zba\"); }\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module");
    let invocation = module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|segment| segment.name() == "is_riscv_feature_detected")
        })
        .expect("known target-specific standard macro");

    assert!(matches!(
        invocation.input().status(),
        MacroInputParseResult::Parsed(MacroParserProfile::StringLiteral)
            | MacroInputParseResult::Limited(
                MacroInputLimit::CompilerVersion | MacroInputLimit::Target
            )
    ));
    if matches!(
        invocation.input().status(),
        MacroInputParseResult::Limited(_)
    ) {
        assert!(snapshot.diagnostics().iter().any(|diagnostic| {
            diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::UnsupportedMacroInput)
        }));
    }
}

#[test]
fn no_implicit_prelude_blocks_2015_standard_macro_prelude() {
    let legacy_fixture = Fixture::new();
    legacy_fixture.write(
        "Cargo.toml",
        "[package]\nname = \"legacy_macro_prelude\"\nversion = \"0.1.0\"\nedition = \"2015\"\n",
    );
    legacy_fixture.write(
        "src/lib.rs",
        "#[no_implicit_prelude]\nmod legacy { pub fn inspect() { let _ = format!(\"value\"); let _ = vec![1]; } }\n",
    );
    let legacy_snapshot = analyze_fixture(&legacy_fixture);
    let legacy_module = legacy_snapshot
        .modules()
        .iter()
        .find(|module| {
            module
                .namespace()
                .last()
                .is_some_and(|name| name == "legacy")
        })
        .expect("legacy module");
    let legacy_statuses = legacy_module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status())
        .collect::<Vec<_>>();
    assert_eq!(legacy_statuses.len(), 2);
    assert!(legacy_statuses
        .iter()
        .all(|status| **status == MacroInputParseResult::Unbound));

    let modern_fixture = Fixture::new();
    modern_fixture.write(
        "Cargo.toml",
        "[package]\nname = \"modern_macro_prelude\"\nversion = \"0.1.0\"\nedition = \"2018\"\n",
    );
    modern_fixture.write(
        "src/lib.rs",
        "#[no_implicit_prelude]\nmod restricted { pub fn inspect(value: bool) { assert!(value); panic!(\"failure\"); let _ = env!(\"APP_NAME\"); let _ = format_args!(\"value\"); let _ = include_str!(\"missing.txt\",); let _ = include_bytes!(\"missing.bin\",); let _ = option_env!(\"APP_NAME\",); let _ = cfg_select! { true => { 1 }, _ => { 2 } }; unreachable!(\"failure\"); assert_eq!(value, true); let _ = debug_assert!(value); let _ = format!(\"value\"); } }\n",
    );
    let modern_snapshot = analyze_fixture(&modern_fixture);
    let modern_module = modern_snapshot
        .modules()
        .iter()
        .find(|module| {
            module
                .namespace()
                .last()
                .is_some_and(|name| name == "restricted")
        })
        .expect("restricted module");
    let statuses = modern_module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| {
            (
                invocation.path().segments().last().unwrap().name(),
                invocation.input().status().clone(),
            )
        })
        .collect::<Vec<_>>();
    assert!(statuses.iter().any(|(name, status)| {
        *name == "assert" && status == &MacroInputParseResult::Parsed(MacroParserProfile::Assert)
    }));
    assert!(statuses.iter().any(|(name, status)| {
        *name == "panic" && status == &MacroInputParseResult::Parsed(MacroParserProfile::Panic)
    }));
    assert!(statuses.iter().any(|(name, status)| {
        *name == "env" && status == &MacroInputParseResult::Parsed(MacroParserProfile::Env)
    }));
    assert!(statuses.iter().any(|(name, status)| {
        *name == "cfg_select"
            && status == &MacroInputParseResult::Parsed(MacroParserProfile::CfgSelect)
    }));
    assert!(statuses.iter().any(|(name, status)| {
        *name == "unreachable"
            && status == &MacroInputParseResult::Parsed(MacroParserProfile::Unreachable)
    }));
    for name in ["format_args", "include_str", "include_bytes", "option_env"] {
        let expected = if name == "format_args" {
            MacroParserProfile::Format
        } else if name == "include_str" || name == "include_bytes" {
            MacroParserProfile::SingleTrailing
        } else {
            MacroParserProfile::StringLiteral
        };
        assert!(statuses.iter().any(|(actual, status)| *actual == name
            && status == &MacroInputParseResult::Parsed(expected)));
    }
    assert!(statuses
        .iter()
        .any(|(name, status)| *name == "assert_eq" && status == &MacroInputParseResult::Unbound));
    assert!(
        statuses
            .iter()
            .any(|(name, status)| *name == "debug_assert"
                && status == &MacroInputParseResult::Unbound)
    );
    assert!(statuses
        .iter()
        .any(|(name, status)| *name == "format" && status == &MacroInputParseResult::Unbound));
}

#[test]
fn format_assignment_arguments_keep_qualified_paths_in_reference_facts() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("format_assignment_paths"));
    fixture.write(
        "src/lib.rs",
        "mod dependency { pub fn slot() -> &'static mut i32 { loop {} } }\nfn inspect(rhs: i32) { let _ = crate::dependency::slot(); let _ = format!(\"{:?}\", *crate::dependency::slot() = rhs); }\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "no_inline_qualified_path");

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(diagnostics.len(), 2, "{}", output.stdout);
    assert!(diagnostics
        .iter()
        .all(|diagnostic| { diagnostic_message(diagnostic).contains("crate::dependency::slot") }));
}

#[test]
fn analysis_uses_edition_and_prelude_context_for_macro_profiles() {
    for edition in ["2015", "2018", "2021", "2024"] {
        let fixture = Fixture::new();
        fixture.write(
            "Cargo.toml",
            &format!(
                "[package]\nname = \"edition_sample\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n"
            ),
        );
        fixture.write(
            "src/lib.rs",
            r#"
pub fn inspect(value: Option<u8>) {
    assert!(matches!(value, Some(_)));
    let _ = format!("{:?}", value);
    let _ = vec![value];
    std::println!();
    std::eprintln!();
    std::panic!();
}
"#,
        );
        let snapshot = analyze_fixture(&fixture);
        let module = snapshot
            .modules()
            .iter()
            .find(|module| module.is_crate_root())
            .expect("crate root module");
        let statuses = module
            .parse_output()
            .syntax_nodes()
            .iter()
            .filter_map(|node| node.macro_invocation())
            .map(|invocation| {
                let text = module
                    .parse_output()
                    .source()
                    .slice(invocation.start(), invocation.end())
                    .expect("macro call source range");
                (text, invocation.input().status().clone())
            })
            .collect::<Vec<_>>();
        assert!(statuses.iter().any(|(text, status)| {
            text.starts_with("assert!")
                && status == &MacroInputParseResult::Parsed(MacroParserProfile::Assert)
        }));
        assert!(statuses.iter().any(|(text, status)| {
            text.starts_with("matches!")
                && status == &MacroInputParseResult::Parsed(MacroParserProfile::Matches)
        }));
        assert!(statuses.iter().any(|(text, status)| {
            text.starts_with("format!")
                && status == &MacroInputParseResult::Parsed(MacroParserProfile::Format)
        }));
        assert!(statuses.iter().any(|(text, status)| {
            text.starts_with("vec!")
                && status == &MacroInputParseResult::Parsed(MacroParserProfile::Vec)
        }));
        for (prefix, profile) in [
            ("std::println!", MacroParserProfile::FormatLine),
            ("std::eprintln!", MacroParserProfile::FormatLine),
            ("std::panic!", MacroParserProfile::Panic),
        ] {
            assert!(statuses.iter().any(|(text, status)| {
                text.starts_with(prefix) && status == &MacroInputParseResult::Parsed(profile)
            }));
        }
    }

    for edition in ["2018", "2021"] {
        let fixture = Fixture::new();
        fixture.write(
            "Cargo.toml",
            &format!(
                "[package]\nname = \"panic_edition_sample\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n"
            ),
        );
        fixture.write(
            "src/lib.rs",
            "pub fn inspect(payload: i32) { std::panic!(payload); }\n",
        );
        let snapshot = analyze_fixture(&fixture);
        let module = snapshot
            .modules()
            .iter()
            .find(|module| module.is_crate_root())
            .expect("crate root module");
        let status = module
            .parse_output()
            .syntax_nodes()
            .iter()
            .filter_map(|node| node.macro_invocation())
            .find(|invocation| {
                invocation
                    .path()
                    .segments()
                    .last()
                    .is_some_and(|segment| segment.name() == "panic")
            })
            .map(|invocation| invocation.input().status().clone())
            .expect("panic invocation");
        let expected = if edition == "2018" {
            MacroInputParseResult::Parsed(MacroParserProfile::Panic)
        } else {
            MacroInputParseResult::InvalidGrammar
        };
        assert_eq!(status, expected, "edition {edition}");
    }

    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("no_std_sample"));
    fixture.write(
        "src/lib.rs",
        r#"#![no_std]
#[cfg(any())]
macro_rules! matches { ($($tokens:tt)*) => {}; }

pub fn inspect(value: Option<u8>) {
    matches!(value, Some(_));
    let _ = format!("{:?}", value);
    let _ = vec![value];
}

#[no_implicit_prelude]
mod blocked {
    pub fn inspect(value: Option<u8>) {
        matches!(value, Some(_));
        let _ = env!("APP_NAME");
        core::matches!(value, Some(_));
    }
}
"#,
    );
    let snapshot = analyze_fixture(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module");
    let statuses = module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| {
            let text = module
                .parse_output()
                .source()
                .slice(invocation.start(), invocation.end())
                .expect("macro call source range");
            (text, invocation.input().status().clone())
        })
        .collect::<Vec<_>>();
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("matches!(value")
            && status == &MacroInputParseResult::Parsed(MacroParserProfile::Matches)
    }));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("format!") && status == &MacroInputParseResult::Unbound
    }));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("vec!") && status == &MacroInputParseResult::Unbound
    }));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("matches!(value") && status == &MacroInputParseResult::Unbound
    }));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("env!")
            && status == &MacroInputParseResult::Parsed(MacroParserProfile::Env)
    }));
    assert!(statuses.iter().any(|(text, status)| {
        text.starts_with("core::matches!")
            && status == &MacroInputParseResult::Parsed(MacroParserProfile::Matches)
    }));
}

#[test]
fn macro_profiles_are_isolated_per_shared_module_instance() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("shared_module_sample"));
    fixture.write(
        "src/lib.rs",
        "#[path = \"shared.rs\"] mod std_context;\n\n#[no_implicit_prelude]\n#[path = \"shared.rs\"] mod no_implicit_context;\n",
    );
    fixture.write(
        "src/shared.rs",
        "pub fn inspect() { let _ = format!(\"value\"); }\n",
    );
    let snapshot = analyze_fixture(&fixture);
    let std_module = snapshot
        .modules()
        .iter()
        .find(|module| {
            module
                .namespace()
                .last()
                .is_some_and(|name| name == "std_context")
        })
        .expect("std-prelude module instance");
    let restricted_module = snapshot
        .modules()
        .iter()
        .find(|module| {
            module
                .namespace()
                .last()
                .is_some_and(|name| name == "no_implicit_context")
        })
        .expect("no_implicit_prelude module instance");
    let status_for = |module: &ModuleNode| {
        module
            .parse_output()
            .syntax_nodes()
            .iter()
            .filter_map(|node| node.macro_invocation())
            .find(|invocation| {
                invocation
                    .path()
                    .segments()
                    .last()
                    .is_some_and(|segment| segment.name() == "format")
            })
            .map(|invocation| invocation.input().status().clone())
            .expect("format! invocation")
    };

    assert_eq!(std_module.file_path(), restricted_module.file_path());
    assert_eq!(
        status_for(std_module),
        MacroInputParseResult::Parsed(MacroParserProfile::Format)
    );
    assert_eq!(
        status_for(restricted_module),
        MacroInputParseResult::Unbound
    );
}

#[test]
fn keeps_opaque_cfg_and_profile_fallback_inputs_out_of_path_references() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "mod model { pub struct Marker; }\n\nfn inspect() {\n    custom_dsl!({ crate::model::Marker });\n    assert!(crate::model::Marker + , true);\n    let _ = cfg!(crate::model::Marker);\n    let _ = cfg!(target_os = \"linux\");\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo 元数据");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), true, true))
            .with_current_directory(fixture.root.clone()),
    )
    .expect("选择 package 与 target");
    let package = project.packages().first().expect("选中的 package");
    let snapshot = ProjectAnalyzer::analyze(AnalysisRequest::new(package)).expect("分析 target");
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate 根模块");
    assert_eq!(output.status, 2, "{}", output.stdout);
    assert!(output.stdout.contains("\"status\":\"incomplete\""));
    assert!(output
        .stdout
        .contains("\"analysis_issue\":\"parser_coverage\""));
    assert!(!output.has_rule("no_inline_qualified_path"));
    assert!(!snapshot
        .facts()
        .references_for_module(module)
        .any(|reference| {
            reference.segments().len() >= 3
                && reference
                    .segments()
                    .iter()
                    .take(3)
                    .map(String::as_str)
                    .eq(["crate", "model", "Marker"])
        }));
    assert!(!snapshot.facts().cfg_macros().is_empty());
    assert_eq!(
        snapshot
            .facts()
            .references_for_module(module)
            .filter(|reference| reference.kind() == ReferenceKind::Macro
                && reference
                    .segments()
                    .iter()
                    .map(String::as_str)
                    .eq(["custom_dsl"]))
            .count(),
        1
    );
}

#[test]
fn uses_the_cargo_library_target_name_for_self_library_paths() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"typol-core\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\nname = \"custom_library\"\n",
    );
    fixture.write("src/lib.rs", "pub struct Marker;\n");
    fixture.write(
        "tests/qualified_path.rs",
        "fn takes_self_crate_type(_: custom_library::Marker) {}\n",
    );

    let output = fixture.run(&["--all-targets", "--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "no_inline_qualified_path");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(diagnostics[0]["target"], "qualified_path");
    assert_eq!(diagnostics[0]["path"], "tests/qualified_path.rs");
    assert!(diagnostic_message(&diagnostics[0]).contains("custom_library::Marker"));
}

#[test]
fn accepts_imported_names_from_the_package_library_in_test_targets() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("typol-core"));
    fixture.write("src/lib.rs", "pub struct Marker;\n");
    fixture.write(
        "tests/imported.rs",
        "use typol_core::Marker;\n\nfn takes_self_crate_type(_: Marker) {}\n",
    );

    let output = fixture.run(&["--all-targets", "--format", "json"]);

    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(!output.has_rule("no_inline_qualified_path"));
}

#[test]
fn reports_dev_dependency_paths_in_test_targets() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\nmembers = [\"vendor\"]\nresolver = \"2\"\n\n[dev-dependencies]\nvendor = { path = \"vendor\" }\n",
    );
    fixture.write("src/lib.rs", "pub struct Root;\n");
    fixture.write("vendor/Cargo.toml", &package_manifest("vendor"));
    fixture.write("vendor/src/lib.rs", "pub struct Thing;\n");
    fixture.write(
        "tests/dependency_path.rs",
        "fn takes_dev_dependency_type(_: vendor::Thing) {}\n",
    );

    let output = fixture.run(&["--all-targets", "--format", "json", "--package", "app"]);
    let diagnostics = rule_diagnostics(&output, "no_inline_qualified_path");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(diagnostics[0]["target"], "dependency_path");
    assert_eq!(diagnostics[0]["target_kind"][0], "test");
    assert_eq!(diagnostics[0]["path"], "tests/dependency_path.rs");
    assert!(diagnostic_message(&diagnostics[0]).contains("vendor::Thing"));
}

#[test]
fn scopes_self_library_roots_to_linkable_targets_and_respects_local_shadowing() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("typol-core"));
    fixture.write("src/lib.rs", "pub struct Marker;\n");
    fixture.write("build.rs", "fn takes(_: typol_core::Marker) {}\n");
    fixture.write(
        "examples/qualified_path.rs",
        "fn takes_self_crate_type(_: typol_core::Marker) {}\n",
    );
    fixture.write(
        "tests/shadowed.rs",
        "mod typol_core { pub struct Marker; }\n\nfn local_module() { let _: typol_core::Marker; }\n\nfn local_binding(typol_core: u8) { let _ = typol_core::Marker; }\n",
    );

    let output = fixture.run(&["--all-targets", "--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "no_inline_qualified_path");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(diagnostics[0]["target"], "qualified_path");
    assert_eq!(diagnostics[0]["target_kind"][0], "example");
    assert_eq!(diagnostics[0]["path"], "examples/qualified_path.rs");
}

#[test]
fn reports_external_paths_when_the_crate_is_reexported_by_its_own_name() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\nmembers = [\"opeo\"]\nresolver = \"2\"\n\n[dependencies]\nopeo = { path = \"opeo\" }\n",
    );
    fixture.write(
        "opeo/Cargo.toml",
        "[package]\nname = \"opeo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "opeo/src/lib.rs",
        "pub struct Out<'source, 'slot, T>(pub &'source &'slot T);\n",
    );
    let callback_module = "    use opeo::Out;\n\n    struct Error;\n\n    type ResultValue = ();\n\n    fn callback(\n        operation: impl for<'call> FnOnce(opeo::Out<'call, 'call, Error>) -> ResultValue,\n    ) {\n        let _ = operation;\n    }\n";
    fixture.write(
        "src/lib.rs",
        &format!("mod callback {{\n{callback_module}}}\n"),
    );

    let direct = fixture.run(&["--all-features", "--all-targets", "--format", "json"]);

    let direct_diagnostics = rule_diagnostics(&direct, "no_inline_qualified_path");
    assert_eq!(direct_diagnostics.len(), 1, "{}", direct.stdout);
    assert!(
        diagnostic_message(&direct_diagnostics[0]).contains("opeo::Out"),
        "{}",
        direct.stdout
    );

    fixture.write(
        "src/lib.rs",
        &format!("pub use opeo;\n\nmod callback {{\n{callback_module}}}\n"),
    );
    let reexported = fixture.run(&["--all-features", "--all-targets", "--format", "json"]);

    let reexported_diagnostics = rule_diagnostics(&reexported, "no_inline_qualified_path");
    assert_eq!(reexported_diagnostics.len(), 1, "{}", reexported.stdout);
    assert!(
        diagnostic_message(&reexported_diagnostics[0]).contains("opeo::Out"),
        "{}",
        reexported.stdout
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo 元数据");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), true, true))
            .with_current_directory(fixture.root.clone()),
    )
    .expect("选择 package 与 target");
    let package = project.packages().first().expect("选中的 package");
    let snapshot =
        ProjectAnalyzer::analyze(AnalysisRequest::new(package)).expect("catalog messages render");
    let reference = snapshot
        .facts()
        .references()
        .iter()
        .find(|reference| {
            reference.kind() != ReferenceKind::Use
                && reference
                    .segments()
                    .iter()
                    .map(String::as_str)
                    .eq(["opeo", "Out"])
        })
        .expect("回调类型中的外部 crate 路径");
    let resolution = reference.resolution();
    assert_eq!(resolution.kind(), PathResolutionKind::ExternalCrate);
    assert_eq!(resolution.root().kind(), PathRootKind::UseAlias);
    assert_eq!(resolution.root().external_crate(), Some("opeo"));
    assert!(resolution.is_external_crate_qualifier());
}

#[test]
fn reports_local_roots_in_nested_calls_closures_and_trait_impl_methods() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "mod diagnostics { pub enum CodecStage { Conversion } }\n\nmod outer {\n    pub mod diagnostics { pub enum CodecStage { Conversion } }\n\n    pub mod child {\n        pub enum LocalStage { Conversion }\n\n        fn consume<T>(_: T) {}\n\n        fn wrap<T>(value: T) -> T { value }\n\n        fn nested_call_and_closure() {\n            consume(wrap(crate::diagnostics::CodecStage::Conversion));\n            let _closure = || crate::diagnostics::CodecStage::Conversion;\n            let _ = self::LocalStage::Conversion;\n            let _ = super::diagnostics::CodecStage::Conversion;\n        }\n\n        trait Operation {\n            fn convert() { let _ = crate::diagnostics::CodecStage::Conversion; }\n        }\n\n        struct Worker;\n\n        impl Operation for Worker {\n            fn convert() { let _ = crate::diagnostics::CodecStage::Conversion; }\n        }\n    }\n}\n";
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 1, "{}", output.stdout);
    let diagnostics = rule_diagnostics(&output, "no_inline_qualified_path");
    assert_eq!(diagnostics.len(), 6, "{}", output.stdout);
    let paths = diagnostics
        .iter()
        .map(|diagnostic| {
            let line = usize::try_from(diagnostic["start"]["line"].as_u64().expect("诊断起始行"))
                .expect("诊断起始行范围");
            let start_column =
                usize::try_from(diagnostic["start"]["column"].as_u64().expect("诊断起始列"))
                    .expect("诊断起始列范围");
            let end_column =
                usize::try_from(diagnostic["end"]["column"].as_u64().expect("诊断结束列"))
                    .expect("诊断结束列范围");
            let source_line = source.lines().nth(line - 1).expect("诊断对应源码行");
            source_line[start_column - 1..end_column - 1].to_owned()
        })
        .collect::<Vec<_>>();
    assert_eq!(
        paths
            .iter()
            .filter(|path| path.as_str() == "crate::diagnostics::CodecStage::Conversion")
            .count(),
        4
    );
    assert!(paths
        .iter()
        .any(|path| path == "self::LocalStage::Conversion"));
    assert!(paths
        .iter()
        .any(|path| path == "super::diagnostics::CodecStage::Conversion"));
}

#[test]
fn reports_qualified_paths_in_derive_attributes_and_ignores_attribute_macros() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "#[derive(crate::Direct)]\nstruct Direct;\n\n#[derive(Unqualified)]\nstruct Unqualified;\n\n#[cfg_attr(any(), derive(crate::Disabled))]\nstruct InactiveDerive;\n\n#[cfg_attr(any(), cfg_attr(any(), derive(crate::Nested)))]\nenum Nested {}\n\n#[derive(crate::First, crate::Second)]\nunion Several { first: u8, second: u8 }\n\nfn local_types() {\n    #[derive(crate::LocalStruct)]\n    struct LocalStruct;\n\n    #[derive(crate::LocalEnum)]\n    enum LocalEnum { Value }\n\n    #[derive(crate::LocalUnion)]\n    union LocalUnion { value: u8 }\n}\n\n#[tokio::test]\nfn attribute_macro() {}\n";
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "no_inline_qualified_path");
    let excerpts = diagnostics
        .iter()
        .map(|diagnostic| diagnostic_excerpt(source, diagnostic))
        .collect::<BTreeSet<_>>();

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(diagnostics.len(), 8, "{}", output.stdout);
    assert_eq!(
        excerpts,
        BTreeSet::from([
            "crate::Direct",
            "crate::Disabled",
            "crate::Nested",
            "crate::First",
            "crate::Second",
            "crate::LocalStruct",
            "crate::LocalEnum",
            "crate::LocalUnion",
        ])
    );
}

#[test]
fn reports_external_crate_root_aliases_without_misclassifying_local_names() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\nmembers = [\"vendor\"]\nresolver = \"2\"\n\n[dependencies]\nvendor = { path = \"vendor\" }\n",
    );
    fixture.write("vendor/Cargo.toml", &package_manifest("vendor"));
    fixture.write("vendor/src/lib.rs", "pub struct Thing;\n");
    fixture.write(
        "src/lib.rs",
        "fn local_alias() { use vendor as external; let _ = external::Thing; }\n",
    );

    let local_alias = fixture.run(&["--format", "json", "--package", "app"]);
    assert_eq!(local_alias.status, 1, "{}", local_alias.stdout);
    assert_eq!(
        local_alias
            .stdout
            .matches("\"rule_id\":\"no_inline_qualified_path\"")
            .count(),
        1,
        "{}",
        local_alias.stdout
    );

    fixture.write(
        "src/lib.rs",
        "fn local_group_alias() { use vendor::{self as external}; let _ = external::Thing; }\n",
    );
    let local_group_alias = fixture.run(&["--format", "json", "--package", "app"]);
    assert_eq!(local_group_alias.status, 1, "{}", local_group_alias.stdout);
    assert!(local_group_alias.has_rule("no_inline_qualified_path"));

    fixture.write(
        "src/lib.rs",
        "use vendor as external;\nfn module_alias() { let _ = external::Thing; }\n",
    );
    let module_alias = fixture.run(&["--format", "json", "--package", "app"]);
    assert_eq!(module_alias.status, 1, "{}", module_alias.stdout);
    assert!(module_alias.has_rule("no_inline_qualified_path"));

    fixture.write(
        "src/lib.rs",
        "use vendor::Thing;\nuse vendor::Thing as Imported;\nfn bare_item() { let _ = Thing; let _ = Imported::Associated; }\n",
    );
    let imported_items = fixture.run(&["--format", "json", "--package", "app"]);
    assert_eq!(imported_items.status, 0, "{}", imported_items.stdout);
    assert!(!imported_items.has_rule("no_inline_qualified_path"));

    fixture.write(
        "src/lib.rs",
        "mod local { pub struct Thing; }\nfn local_module() { mod vendor { pub struct Thing; } let _ = vendor::Thing; }\nfn parameter(vendor: u8) { let _ = vendor::Thing; }\nfn local_binding() { let vendor = 1; let _ = vendor::Thing; }\nfn local_use_alias() { use crate::local as vendor; let _ = vendor::Thing; }\n",
    );
    let local_names = fixture.run(&["--format", "json", "--package", "app"]);
    assert!(!local_names.has_rule("no_inline_qualified_path"));
}

#[test]
fn preserves_absolute_roots_when_a_local_module_shadows_an_external_crate() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "mod std {}\n\nfn direct() { ::std::mem::drop(1); }\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(
        output
            .stdout
            .matches("\"rule_id\":\"no_inline_qualified_path\"")
            .count(),
        1,
        "{}",
        output.stdout
    );
    assert!(output.stdout.contains("::std::mem::drop"));
    assert!(!output.stdout.contains("::::std::mem::drop"));
}

#[test]
fn ignores_declaration_name_shadowed_by_a_local_binding() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "fn local_pattern() { let mut Later = 1; let _ = Later; }\n\nfn parameter_pattern(Later: u8) -> u8 { Later }\n\nfn closure_pattern() { let closure = |Later: u8| Later; }\n\nstruct Later;\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(!output.has_rule("declaration_before_use"));
}

#[test]
fn recognizes_bindings_in_destructuring_patterns() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "struct Record { value: u8 }\n\nfn destructured() { let (_, Later) = (1, 2); let _ = Later; let Record { value: Another } = make(); let _ = Another; }\n\nstruct Later;\n\nstruct Another;\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(!output.has_rule("declaration_before_use"));
}

#[test]
fn keeps_type_references_in_a_shadowing_let_declaration() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "fn local_type() { let mut Later: Later; }\n\nstruct Later;\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(
        output
            .stdout
            .matches("\"rule_id\":\"declaration_before_use\"")
            .count(),
        1,
        "{}",
        output.stdout
    );
}

#[test]
fn local_bindings_do_not_escape_blocks_or_macro_token_trees() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "fn scoped_pattern() { { let mut Later = 1; let _ = Later; } opaque!(let Later = 2); let _ = Later; }\n\nstruct Later;\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(
        output
            .stdout
            .matches("\"rule_id\":\"declaration_before_use\"")
            .count(),
        1,
        "{}",
        output.stdout
    );
}

#[test]
fn decodes_escaped_module_paths_in_path_and_cfg_attr_attributes() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nselected = []\n",
    );
    fixture.write(
        "src/lib.rs",
        r##"#[path = "hex\x2ers"] mod hex;
#[path = "continued/\
    child.rs"] mod continued;
#[path = r#"raw.rs"#] mod raw;
#[cfg_attr(feature = "selected", path = "unicode\u{2e}rs")]
mod selected;
"##,
    );
    fixture.write("src/hex.rs", "pub fn hex_path() {}\n");
    fixture.write("src/continued/child.rs", "pub fn continued_path() {}\n");
    fixture.write("src/raw.rs", "pub fn raw_path() {}\n");
    fixture.write("src/selected.rs", "fn default_path() {}\n");
    fixture.write("src/unicode.rs", "pub fn unicode_path() {}\n");

    let hex = fixture.run(&["--format", "json"]);
    let unicode = fixture.run(&["--format", "json", "--features", "selected"]);

    assert_eq!(hex.status, 1, "{}", hex.stdout);
    assert!(hex.stdout.contains("src/hex.rs"));
    assert!(hex.stdout.contains("src/continued/child.rs"));
    assert!(hex.stdout.contains("src/raw.rs"));
    assert!(!hex.stdout.contains("missing_module"));
    assert_eq!(unicode.status, 1, "{}", unicode.stdout);
    assert!(unicode.stdout.contains("src/unicode.rs"));
    assert!(!unicode.stdout.contains("missing_module"));
}

#[test]
fn resolves_cli_target_over_configured_target_and_reports_invalid_target() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "pub fn ready() {}\n");
    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[scan]\ntarget_triples = [\"not-a-rust-target\"]\n",
    );
    let invalid = fixture.run(&["--format", "json"]);
    let overridden = fixture.run(&["--format", "json", "--target", "host"]);
    let invalid_cli = fixture.run(&["--format", "json", "--target", "not-a-rust-target"]);
    assert_eq!(invalid.status, 2, "{}", invalid.stderr);
    assert!(invalid.stdout.contains("\"kind\":\"tool\""));
    assert!(invalid.stdout.contains("\"tool_error\":\"configuration\""));
    assert_eq!(overridden.status, 0, "{}", overridden.stderr);
    assert_eq!(invalid_cli.status, 2, "{}", invalid_cli.stderr);
    assert!(invalid_cli.stdout.contains("\"tool_error\":\"arguments\""));
}

#[test]
fn output_order_is_byte_stable_across_repeated_runs() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "#[allow(dead_code)]\nfn alpha() {}\n#[allow(unused_variables)]\nfn beta(value: u8) {}\n",
    );
    let first = fixture.run(&["--format", "json"]);
    let second = fixture.run(&["--format", "json"]);
    assert_eq!(first.status, 1, "{}", first.stderr);
    assert_eq!(first.stdout, second.stdout);
}

#[test]
fn preserves_module_context_and_checks_visibility_and_impl_ownership() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "pub mod legacy;\n#[path = \"shared.rs\"] mod left;\n#[path = \"shared.rs\"] mod right;\nmod definitions;\nmod extension;\n",
    );
    fixture.write(
        "src/legacy/mod.rs",
        "pub fn exposed() {}\npub struct State { pub value: u8 }\nimpl State {}\npub struct Data { pub value: u8 }\n",
    );
    fixture.write("src/shared.rs", "pub fn shared() {}\n");
    fixture.write("src/definitions.rs", "pub struct Remote;\n");
    fixture.write("src/extension.rs", "impl crate::definitions::Remote {}\n");

    let output = fixture.run(&["--format", "json"]);
    assert_eq!(output.status, 1, "{}", output.stderr);
    assert!(output.has_rule("module_file_layout"));
    assert!(output.has_rule("child_module_visibility"));
    assert!(output.has_rule("child_public_free_functions"));
    assert!(output.has_rule("private_fields_for_behavior_types"));
    assert!(output.has_rule("impl_locality"));
    assert!(output.stdout.contains("crate::left"));
    assert!(output.stdout.contains("crate::right"));
    assert!(!output
        .stdout
        .contains("类型 \"Data\" 必须将所有字段设为私有"));
}

#[test]
fn allows_declaration_only_public_child_modules_in_inline_and_external_sources() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "pub mod inline_api {\n    pub use crate::types::PublicType;\n    pub(crate) use crate::types::PublicType as CrateType;\n    macro_rules! helper { () => {} }\n    type Alias = u8;\n    pub struct Record;\n    pub enum State { Ready }\n    #[cfg(any())]\n    fn disabled() {}\n    mod nested { fn implementation() {} }\n}\npub(crate) mod crate_api { pub(crate) use crate::types::PublicType; type Alias = u8; }\npub(crate) mod empty_api {}\n#[path = \"shared.rs\"] pub mod first_api;\n#[path = \"shared.rs\"] pub mod second_api;\n#[path = \"crate_shared.rs\"] pub(crate) mod crate_external;\nmod private_inline { struct Local; impl Local {} fn hidden() {} }\nmod private_external;\nmod types { pub struct PublicType; }\n",
    );
    fixture.write("src/shared.rs", "pub struct SharedType;\n");
    fixture.write("src/crate_shared.rs", "pub enum SharedState { Ready }\n");
    fixture.write("src/private_external.rs", "pub fn implementation() {}\n");

    let output = fixture.run(&["--format", "json"]);

    assert!(
        !output.has_rule("child_module_visibility"),
        "{}",
        output.stdout
    );
    assert!(
        !output.stdout.contains("macro_generated_module"),
        "{}",
        output.stdout
    );
}

#[test]
fn rejects_non_declarative_items_and_unsupported_module_visibility() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "pub mod has_function { fn hidden() {} }\npub mod has_impl { struct Local; impl Local {} }\npub mod has_restricted_use { pub(super) use core::fmt::Debug; }\npub mod has_macro_call { make_modules!(); }\npub mod has_unknown_cfg { #[cfg(mystery_flag)] fn possibly_enabled() {} }\npub(super) mod restricted { struct Local; }\npub(in crate) mod path_restricted { struct Local; }\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(
        rule_diagnostics(&output, "child_module_visibility").len(),
        7,
        "{}",
        output.stdout
    );
}

#[test]
fn rejects_public_modules_without_resolved_or_complete_child_sources() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "pub mod missing;\npub mod incomplete;\n#[cfg(any())]\npub mod disabled;\n",
    );
    fixture.write("src/incomplete.rs", "pub struct Record;\nfn broken( {\n");

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(
        rule_diagnostics(&output, "child_module_visibility").len(),
        2,
        "{}",
        output.stdout
    );
    assert!(output
        .stdout
        .contains("\"analysis_issue\":\"missing_module\""));
    assert!(output
        .stdout
        .contains("\"analysis_issue\":\"parser_coverage\""));
}

#[test]
fn evaluates_feature_gated_items_for_public_child_module_visibility() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nimplementation = []\n",
    );
    fixture.write(
        "src/lib.rs",
        "pub mod api { #[cfg(feature = \"implementation\")] fn implementation() {} }\n",
    );

    let without_feature = fixture.run(&["--format", "json"]);
    let with_feature = fixture.run(&["--format", "json", "--features", "implementation"]);

    assert!(
        !without_feature.has_rule("child_module_visibility"),
        "{}",
        without_feature.stdout
    );
    assert!(
        with_feature.has_rule("child_module_visibility"),
        "{}",
        with_feature.stdout
    );
}

#[test]
fn replaces_private_child_module_id_in_configuration_and_cli() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "pub mod api { fn implementation() {} }\n");
    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[rules.private_child_modules]\nenabled = false\n",
    );

    let old_config = fixture.run(&["--format", "json"]);
    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[rules.child_module_visibility]\nseverity = \"warning\"\n",
    );
    let new_config = fixture.run(&["--format", "json"]);
    let old_cli = fixture.run(&[
        "--format",
        "json",
        "--disable-rule",
        "private_child_modules",
    ]);
    let new_cli = fixture.run(&[
        "--format",
        "json",
        "--severity",
        "child_module_visibility=warning",
    ]);

    assert_eq!(old_config.status, 2, "{}", old_config.stdout);
    assert_eq!(old_cli.status, 2, "{}", old_cli.stdout);
    assert_eq!(new_config.status, 0, "{}", new_config.stdout);
    assert_eq!(new_cli.status, 0, "{}", new_cli.stdout);
    assert!(new_config.has_rule("child_module_visibility"));
    assert!(new_config.stdout.contains("\"severity\":\"warning\""));
    assert!(new_cli.stdout.contains("\"severity\":\"warning\""));
}

#[test]
fn counts_only_active_code_lines_at_module_thresholds() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "mod below;\nmod boundary;\nmod upper;\nmod above;\n",
    );
    let below = (0..69)
        .map(|index| format!("fn item_{index}() {{}}\n\n"))
        .collect::<String>()
        + "#[cfg(test)]\nmod tests {\nfn ignored() {}\n}\n// 注释行；comment-only line\n";
    let boundary = (0..70)
        .map(|index| format!("fn item_{index}() {{}}\n\n"))
        .collect::<String>();
    let upper = format!(
        "fn count_lines() {{\n{}}}\n",
        (0..798)
            .map(|index| format!("    let _value_{index} = {index};\n"))
            .collect::<String>()
    );
    let above = format!(
        "fn count_lines() {{\n{}}}\n",
        (0..799)
            .map(|index| format!("    let _value_{index} = {index};\n"))
            .collect::<String>()
    );
    fixture.write("src/below.rs", &below);
    fixture.write("src/boundary.rs", &boundary);
    fixture.write("src/upper.rs", &upper);
    fixture.write("src/above.rs", &above);

    let output = fixture.run(&["--format", "json"]);
    assert_eq!(output.status, 1, "{}", output.stderr);
    assert_eq!(
        output
            .stdout
            .matches("\"rule_id\":\"child_module_line_count\"")
            .count(),
        2
    );
    assert!(has_diagnostic_message_fragment(&output, "69"));
    assert!(has_diagnostic_message_fragment(&output, "801"));
    assert!(!has_diagnostic_message_fragment(&output, "is 70;"));
    assert!(!has_diagnostic_message_fragment(&output, "is 800;"));
}

#[test]
fn all_targets_reports_one_child_module_line_count_across_test_cfg_contexts() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "mod filesystem;\n");
    let source_with_shared_lines = |shared_line_count: usize| {
        let body = (0..shared_line_count - 2)
            .map(|index| format!("    let _value_{index} = {index};\n"))
            .collect::<String>();
        format!(
            "fn count_lines() {{\n{body}    #[cfg(not(test))]\n    let _release_only = true;\n}}\n"
        )
    };
    fixture.write("src/filesystem.rs", &source_with_shared_lines(800));

    let arguments = ["--format", "json", "--locale", "en-US", "--all-targets"];
    let baseline = fixture.run(&arguments);
    let baseline_diagnostics = rule_diagnostics(&baseline, "child_module_line_count");

    assert_eq!(baseline.status, 1, "{}", baseline.stdout);
    assert_eq!(baseline_diagnostics.len(), 1, "{}", baseline.stdout);
    assert!(diagnostic_message(&baseline_diagnostics[0]).contains("is 802;"));

    fixture.write("src/filesystem.rs", &source_with_shared_lines(801));
    let extended = fixture.run(&arguments);
    let extended_diagnostics = rule_diagnostics(&extended, "child_module_line_count");

    assert_eq!(extended.status, 1, "{}", extended.stdout);
    assert_eq!(extended_diagnostics.len(), 1, "{}", extended.stdout);
    assert!(diagnostic_message(&extended_diagnostics[0]).contains("is 803;"));
}

#[test]
fn all_targets_checks_modules_reachable_in_only_one_test_mode() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "#[cfg(test)] mod test_only;\n#[cfg(not(test))] mod non_test_only;\n",
    );
    fixture.write("src/test_only.rs", &code_lines_for_count(801));
    fixture.write("src/non_test_only.rs", &code_lines_for_count(801));

    let output = fixture.run(&["--format", "json", "--all-targets"]);
    let diagnostics = rule_diagnostics(&output, "child_module_line_count");

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(diagnostics.len(), 2, "{}", output.stdout);
    assert!(diagnostics.iter().all(|diagnostic| {
        diagnostic_message(diagnostic).contains("is 801;")
            && matches!(
                diagnostic["path"].as_str(),
                Some("src/test_only.rs" | "src/non_test_only.rs")
            )
    }));
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic["path"] == "src/test_only.rs"));
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic["path"] == "src/non_test_only.rs"));
}

#[test]
fn test_and_bench_targets_check_test_only_child_modules_once() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[[test]]\nname = \"integration\"\npath = \"tests/integration.rs\"\n\n[[bench]]\nname = \"performance\"\npath = \"benches/performance.rs\"\n",
    );
    fixture.write("src/lib.rs", "");
    fixture.write("tests/integration.rs", "mod test_child;\n");
    fixture.write("tests/test_child.rs", &code_lines_for_count(801));
    fixture.write("benches/performance.rs", "mod bench_child;\n");
    fixture.write("benches/bench_child.rs", &code_lines_for_count(801));

    let output = fixture.run(&["--format", "json", "--all-targets"]);
    let diagnostics = rule_diagnostics(&output, "child_module_line_count");

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(diagnostics.len(), 2, "{}", output.stdout);
    assert!(diagnostics.iter().all(|diagnostic| {
        diagnostic_message(diagnostic).contains("is 801;")
            && diagnostic["target_kind"]
                .as_array()
                .is_some_and(|kinds| kinds.iter().any(|kind| kind == "test" || kind == "bench"))
    }));
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic["target"] == "integration"));
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic["target"] == "performance"));
}

#[test]
fn child_module_line_count_preserves_target_triple_and_namespace_instances() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"src/lib.rs\"\n\n[[bin]]\nname = \"worker\"\npath = \"src/main.rs\"\n",
    );
    fixture.write(
        "src/lib.rs",
        "mod shared;\n#[path = \"shared.rs\"] mod alias;\n",
    );
    fixture.write("src/main.rs", "mod shared;\nfn main() {}\n");
    fixture.write("src/shared.rs", &code_lines_for_count(801));

    let output = fixture.run(&[
        "--format",
        "json",
        "--all-targets",
        "--target",
        "x86_64-unknown-linux-gnu",
        "--target",
        "aarch64-unknown-linux-gnu",
        "--target",
        "x86_64-unknown-linux-gnu",
    ]);
    let diagnostics = rule_diagnostics(&output, "child_module_line_count");

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(diagnostics.len(), 6, "{}", output.stdout);
    assert!(diagnostics.iter().all(|diagnostic| {
        diagnostic["path"] == "src/shared.rs" && diagnostic_message(diagnostic).contains("is 801;")
    }));
    for triple in ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"] {
        let triple_diagnostics = diagnostics
            .iter()
            .filter(|diagnostic| diagnostic["target_triple"] == triple)
            .collect::<Vec<_>>();
        assert_eq!(triple_diagnostics.len(), 3, "{}", output.stdout);
        assert!(triple_diagnostics.iter().any(|diagnostic| {
            diagnostic["target"] == "sample" && diagnostic["namespace"] == "crate::shared"
        }));
        assert!(triple_diagnostics.iter().any(|diagnostic| {
            diagnostic["target"] == "sample" && diagnostic["namespace"] == "crate::alias"
        }));
        assert!(triple_diagnostics.iter().any(|diagnostic| {
            diagnostic["target"] == "worker" && diagnostic["namespace"] == "crate::shared"
        }));
        assert!(triple_diagnostics.iter().all(|diagnostic| {
            if diagnostic["target"] == "sample" {
                diagnostic["target_kind"] == json!(["lib"])
            } else {
                diagnostic["target_kind"] == json!(["bin"])
            }
        }));
    }
}

#[test]
fn child_module_line_count_reports_only_outside_the_inclusive_bounds() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "mod sixty_nine;\nmod seventy;\nmod eight_hundred;\nmod eight_hundred_one;\n",
    );
    fixture.write("src/sixty_nine.rs", &code_lines_for_count(69));
    fixture.write("src/seventy.rs", &code_lines_for_count(70));
    fixture.write("src/eight_hundred.rs", &code_lines_for_count(800));
    fixture.write("src/eight_hundred_one.rs", &code_lines_for_count(801));

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "child_module_line_count");

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(diagnostics.len(), 2, "{}", output.stdout);
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic["path"] == "src/sixty_nine.rs"
            && diagnostic_message(diagnostic).contains("is 69;")
    }));
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic["path"] == "src/eight_hundred_one.rs"
            && diagnostic_message(diagnostic).contains("is 801;")
    }));
    assert!(diagnostics
        .iter()
        .all(|diagnostic| diagnostic["path"] != "src/seventy.rs"
            && diagnostic["path"] != "src/eight_hundred.rs"));
}

#[test]
fn child_module_line_count_drops_the_minimum_for_direct_external_children() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "mod below;\nmod boundary;\nmod upper;\nmod above;\nmod path_child;\n",
    );
    let write_parent = |name: &str, line_count: usize, declaration: &str| {
        let parent = format!("{}{declaration}", code_lines_for_count(line_count - 1));
        fixture.write(&format!("src/{name}.rs"), &parent);
        fixture.write(&format!("src/{name}/child.rs"), &code_lines_for_count(70));
    };
    write_parent("below", 69, "mod child;\n");
    write_parent("boundary", 70, "mod child;\n");
    write_parent("upper", 800, "mod child;\n");
    write_parent("above", 801, "mod child;\n");
    let path_parent = format!(
        "{}#[path = \"selected.rs\"]\nmod child;\n",
        code_lines_for_count(68)
    );
    fixture.write("src/path_child.rs", &path_parent);
    fixture.write("src/path_child/selected.rs", &code_lines_for_count(70));

    let output = fixture.run(&["--format", "json", "--locale", "en-US"]);
    let diagnostics = rule_diagnostics(&output, "child_module_line_count");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(diagnostics[0]["path"], "src/above.rs");
    assert!(diagnostic_message(&diagnostics[0]).contains("at most 800"));

    let chinese = fixture.run(&["--format", "json", "--locale", "zh-CN"]);
    let chinese_diagnostics = rule_diagnostics(&chinese, "child_module_line_count");
    assert_eq!(chinese_diagnostics.len(), 1, "{}", chinese.stdout);
    assert!(diagnostic_message(&chinese_diagnostics[0]).contains("不得超过 800 行"));
}

#[test]
fn child_module_line_count_requires_the_minimum_without_a_direct_external_child() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "mod inline_only;\nmod inline_descendant;\nmod cfg_disabled;\nmod missing;\nmod unknown_cfg;\n",
    );
    fixture.write(
        "src/inline_only.rs",
        &format!(
            "{}mod inline {{ fn value() {{}} }}\n",
            code_lines_for_count(68)
        ),
    );
    fixture.write(
        "src/inline_descendant.rs",
        &format!("{}mod inline {{ mod child; }}\n", code_lines_for_count(68)),
    );
    fixture.write(
        "src/inline_descendant/inline/child.rs",
        &code_lines_for_count(70),
    );
    fixture.write(
        "src/cfg_disabled.rs",
        &format!("{}#[cfg(any())]\nmod child;\n", code_lines_for_count(69)),
    );
    fixture.write("src/cfg_disabled/child.rs", &code_lines_for_count(70));
    fixture.write(
        "src/missing.rs",
        &format!("{}mod absent;\n", code_lines_for_count(68)),
    );
    fixture.write(
        "src/unknown_cfg.rs",
        &format!(
            "{}#[cfg(maybe_child)]\nmod child;\n",
            code_lines_for_count(67)
        ),
    );
    fixture.write("src/unknown_cfg/child.rs", &code_lines_for_count(70));

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "child_module_line_count");

    assert_eq!(diagnostics.len(), 4, "{}", output.stdout);
    assert!(diagnostics.iter().all(|diagnostic| {
        matches!(
            diagnostic["path"].as_str(),
            Some(
                "src/inline_only.rs"
                    | "src/inline_descendant.rs"
                    | "src/cfg_disabled.rs"
                    | "src/missing.rs"
            )
        ) && diagnostic_message(diagnostic).contains("between 70 and 800")
    }));
    assert!(output
        .stdout
        .contains("\"analysis_issue\":\"missing_module\""));
}

#[test]
fn all_targets_uses_test_only_children_for_grouped_line_count_limits() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "mod small;\nmod large;\n");
    fixture.write(
        "src/small.rs",
        &format!(
            "{}#[cfg(test)]\nmod test_child;\n",
            code_lines_for_count(69)
        ),
    );
    fixture.write(
        "src/large.rs",
        &format!(
            "{}#[cfg(test)]\nmod test_child;\n",
            code_lines_for_count(801)
        ),
    );
    fixture.write("src/small/test_child.rs", &code_lines_for_count(70));
    fixture.write("src/large/test_child.rs", &code_lines_for_count(70));

    let output = fixture.run(&["--format", "json", "--all-targets"]);
    let diagnostics = rule_diagnostics(&output, "child_module_line_count");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(diagnostics[0]["path"], "src/large.rs");
    assert!(diagnostic_message(&diagnostics[0]).contains("at most 800"));
}

#[test]
fn excludes_false_cfg_items_from_child_module_line_counts() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "mod child;\n");
    let inactive_body = (0..80)
        .map(|index| format!("    let _value_{index} = {index};\n"))
        .collect::<String>();
    let active_items = (0..70)
        .map(|index| format!("pub fn active_{index}() {{}}\n\n"))
        .collect::<String>();
    let child = format!("{active_items}\n#[cfg(any())]\nfn inactive() {{\n{inactive_body}}}\n");
    fixture.write("src/child.rs", &child);

    let output = fixture.run(&[
        "--format",
        "json",
        "--disable-rule",
        "child_public_free_functions",
    ]);

    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(!output.has_rule("child_module_line_count"));
}

#[test]
fn crate_root_line_count_checks_library_and_binary_boundaries() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"src/lib.rs\"\n\n[[bin]]\nname = \"worker\"\npath = \"src/main.rs\"\n",
    );
    fixture.write("src/lib.rs", &code_lines_for_count(600));
    fixture.write("src/main.rs", &code_lines_for_count(600));

    let passing = fixture.run(&[
        "--format",
        "json",
        "--all-targets",
        "--disable-rule",
        "item_spacing",
    ]);
    assert_eq!(passing.status, 0, "{}", passing.stdout);
    assert!(rule_diagnostics(&passing, "crate_root_line_count").is_empty());

    fixture.write("src/lib.rs", &code_lines_for_count(601));
    let oversized_library = fixture.run(&[
        "--format",
        "json",
        "--all-targets",
        "--disable-rule",
        "item_spacing",
    ]);
    let library_diagnostics = rule_diagnostics(&oversized_library, "crate_root_line_count");
    assert_eq!(oversized_library.status, 1, "{}", oversized_library.stdout);
    assert_eq!(library_diagnostics.len(), 1, "{}", oversized_library.stdout);
    assert_eq!(library_diagnostics[0]["path"], "src/lib.rs");
    assert_eq!(library_diagnostics[0]["target"], "sample");
    assert_eq!(library_diagnostics[0]["target_kind"], json!(["lib"]));
    assert!(diagnostic_message(&library_diagnostics[0]).contains("is 601"));
    assert!(diagnostic_message(&library_diagnostics[0]).contains("at most 600"));
    assert_eq!(library_diagnostics[0]["start"]["line"], 1);
    assert_eq!(library_diagnostics[0]["start"]["column"], 1);
    assert!(library_diagnostics[0]["target_triple"].is_string());

    fixture.write("src/lib.rs", &code_lines_for_count(600));
    fixture.write("src/main.rs", &code_lines_for_count(601));
    let oversized_binary = fixture.run(&[
        "--format",
        "json",
        "--all-targets",
        "--disable-rule",
        "item_spacing",
    ]);
    let binary_diagnostics = rule_diagnostics(&oversized_binary, "crate_root_line_count");
    assert_eq!(oversized_binary.status, 1, "{}", oversized_binary.stdout);
    assert_eq!(binary_diagnostics.len(), 1, "{}", oversized_binary.stdout);
    assert_eq!(binary_diagnostics[0]["path"], "src/main.rs");
    assert_eq!(binary_diagnostics[0]["target"], "worker");
    assert_eq!(binary_diagnostics[0]["target_kind"], json!(["bin"]));
    assert!(diagnostic_message(&binary_diagnostics[0]).contains("is 601"));

    let chinese = fixture.run(&[
        "--format",
        "json",
        "--locale",
        "zh-CN",
        "--all-targets",
        "--disable-rule",
        "item_spacing",
    ]);
    let chinese_diagnostics = rule_diagnostics(&chinese, "crate_root_line_count");
    assert_eq!(chinese.status, 1, "{}", chinese.stdout);
    assert_eq!(chinese_diagnostics.len(), 1, "{}", chinese.stdout);
    assert!(diagnostic_message(&chinese_diagnostics[0]).contains("有效代码行数为 601"));
    assert!(diagnostic_message(&chinese_diagnostics[0]).contains("不得超过 600 行"));
}

#[test]
fn crate_root_line_count_excludes_non_code_lines_and_inactive_code() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let ignored = code_lines_for_count(10);
    let test_only = code_lines_for_count(10);
    let source = format!(
        "{}// comment one\n\n// comment two\n#[cfg(any())]\nmod inactive {{\n{}\n}}\n#[cfg(test)]\nmod tests {{\n{}\n}}\n",
        code_lines_for_count(600),
        ignored,
        test_only
    );
    fixture.write("src/lib.rs", &source);

    let output = fixture.run(&[
        "--format",
        "json",
        "--all-targets",
        "--disable-rule",
        "item_spacing",
    ]);
    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(rule_diagnostics(&output, "crate_root_line_count").is_empty());

    fixture.write("src/lib.rs", &format!("{source}fn active_extra() {{}}\n"));
    let extended = fixture.run(&[
        "--format",
        "json",
        "--all-targets",
        "--disable-rule",
        "item_spacing",
    ]);
    let diagnostics = rule_diagnostics(&extended, "crate_root_line_count");
    assert_eq!(extended.status, 1, "{}", extended.stdout);
    assert_eq!(diagnostics.len(), 1, "{}", extended.stdout);
    assert!(diagnostic_message(&diagnostics[0]).contains("is 601"));
}

#[test]
fn crate_root_line_count_checks_custom_bin_lib_and_proc_macro_paths() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"proc-macros\"]\nresolver = \"2\"\n\n[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"source/library.rs\"\n\n[[bin]]\nname = \"worker\"\npath = \"source/worker.rs\"\n",
    );
    fixture.write("source/library.rs", &code_lines_for_count(601));
    fixture.write("source/worker.rs", &code_lines_for_count(601));
    fixture.write(
        "proc-macros/Cargo.toml",
        "[package]\nname = \"proc-macros\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\nproc-macro = true\npath = \"code/entry.rs\"\n",
    );
    fixture.write("proc-macros/code/entry.rs", &code_lines_for_count(601));

    let output = fixture.run(&[
        "--format",
        "json",
        "--workspace",
        "--all-targets",
        "--disable-rule",
        "item_spacing",
    ]);
    let diagnostics = rule_diagnostics(&output, "crate_root_line_count");
    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(diagnostics.len(), 3, "{}", output.stdout);
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic["path"] == "source/library.rs"
            && diagnostic["target"] == "sample"
            && diagnostic["target_kind"] == json!(["lib"])
    }));
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic["path"] == "source/worker.rs"
            && diagnostic["target"] == "worker"
            && diagnostic["target_kind"] == json!(["bin"])
    }));
    assert!(
        diagnostics.iter().any(|diagnostic| {
            diagnostic["path"] == "proc-macros/code/entry.rs"
                && diagnostic["target"] == "proc_macros"
                && diagnostic["target_kind"] == json!(["proc-macro"])
        }),
        "{}",
        output.stdout
    );
}

#[test]
fn crate_root_line_count_deduplicates_test_contexts_and_keeps_targets_and_triples() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"src/lib.rs\"\n\n[[bin]]\nname = \"worker\"\npath = \"src/main.rs\"\n",
    );
    fixture.write("src/lib.rs", &code_lines_for_count(601));
    fixture.write("src/main.rs", &code_lines_for_count(601));

    let output = fixture.run(&[
        "--format",
        "json",
        "--all-targets",
        "--target",
        "x86_64-unknown-linux-gnu",
        "--target",
        "aarch64-unknown-linux-gnu",
        "--disable-rule",
        "item_spacing",
    ]);
    let diagnostics = rule_diagnostics(&output, "crate_root_line_count");
    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(diagnostics.len(), 4, "{}", output.stdout);
    for triple in ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"] {
        let triple_diagnostics = diagnostics
            .iter()
            .filter(|diagnostic| diagnostic["target_triple"] == triple)
            .collect::<Vec<_>>();
        assert_eq!(triple_diagnostics.len(), 2, "{}", output.stdout);
        assert!(triple_diagnostics.iter().any(|diagnostic| {
            diagnostic["target"] == "sample"
                && diagnostic["target_kind"] == json!(["lib"])
                && diagnostic["path"] == "src/lib.rs"
        }));
        assert!(triple_diagnostics.iter().any(|diagnostic| {
            diagnostic["target"] == "worker"
                && diagnostic["target_kind"] == json!(["bin"])
                && diagnostic["path"] == "src/main.rs"
        }));
    }
}

#[test]
fn crate_root_line_count_ignores_other_target_kinds_and_keeps_child_rule() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\nbuild = \"script/custom_build.rs\"\n\n[[test]]\nname = \"integration\"\npath = \"checks/integration.rs\"\n\n[[bench]]\nname = \"performance\"\npath = \"benchmarks/performance.rs\"\n\n[[example]]\nname = \"demo\"\npath = \"examples/demo.rs\"\n",
    );
    fixture.write("src/lib.rs", "");
    fixture.write("script/custom_build.rs", &code_lines_for_count(601));
    fixture.write("checks/integration.rs", &code_lines_for_count(601));
    fixture.write("benchmarks/performance.rs", &code_lines_for_count(601));
    fixture.write("examples/demo.rs", &code_lines_for_count(601));

    let output = fixture.run(&[
        "--format",
        "json",
        "--all-targets",
        "--disable-rule",
        "item_spacing",
    ]);
    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(rule_diagnostics(&output, "crate_root_line_count").is_empty());

    fixture.write(
        "src/lib.rs",
        &format!("{}mod child;\n", code_lines_for_count(600)),
    );
    fixture.write("src/child.rs", &code_lines_for_count(801));
    let module_output = fixture.run(&["--format", "json", "--disable-rule", "item_spacing"]);
    let root_diagnostics = rule_diagnostics(&module_output, "crate_root_line_count");
    let child_diagnostics = rule_diagnostics(&module_output, "child_module_line_count");
    assert_eq!(module_output.status, 1, "{}", module_output.stdout);
    assert_eq!(root_diagnostics.len(), 1, "{}", module_output.stdout);
    assert_eq!(child_diagnostics.len(), 1, "{}", module_output.stdout);
    assert_eq!(root_diagnostics[0]["path"], "src/lib.rs");
    assert_eq!(child_diagnostics[0]["path"], "src/child.rs");
}

#[test]
fn crate_root_line_count_obeys_disabled_and_warning_settings() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", &code_lines_for_count(601));
    fixture.write(
        "disabled.toml",
        "version = 4\n\n[rules.crate_root_line_count]\nenabled = false\n",
    );
    let disabled = fixture.run(&[
        "--format",
        "json",
        "--config",
        "disabled.toml",
        "--disable-rule",
        "item_spacing",
    ]);
    assert_eq!(disabled.status, 0, "{}", disabled.stdout);
    assert!(rule_diagnostics(&disabled, "crate_root_line_count").is_empty());

    fixture.write(
        "warning.toml",
        "version = 4\n\n[rules.crate_root_line_count]\nseverity = \"warning\"\n",
    );
    let warning = fixture.run(&[
        "--format",
        "json",
        "--config",
        "warning.toml",
        "--disable-rule",
        "item_spacing",
    ]);
    let diagnostics = rule_diagnostics(&warning, "crate_root_line_count");
    assert_eq!(warning.status, 0, "{}", warning.stdout);
    assert_eq!(diagnostics.len(), 1, "{}", warning.stdout);
    assert_eq!(diagnostics[0]["severity"], "warning");
}

#[test]
fn detects_syntax_limits_and_ignores_macro_and_literal_contents() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "fn forward(value: Later) -> Later { value }\n\nfn five(a: u8, b: u8, c: u8, d: u8, e: u8) {}\n\nfn six(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8) {}\n\nstruct Later;\n\nstruct Holder;\n\nimpl Holder {\n    fn receiver_six(&self, a: u8, b: u8, c: u8, d: u8, e: u8) {}\n}\n\nfn nested() {\n    let closure = |a, b, c, d, e, f| (a, b, c, d, e, f);\n    let _single = (1,);\n    let _wide = (1, 2, 3);\n    let _text = \"std::mem::drop(1)\";\n    opaque!(std::mem::drop(1));\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);
    assert_eq!(output.status, 1, "{}", output.stderr);
    assert!(output.has_rule("declaration_before_use"));
    assert!(output.has_rule("parameter_limit"));
    assert!(output.has_rule("tuple_arity"));
    assert!(!output.has_rule("no_inline_qualified_path"));
    assert_eq!(
        output
            .stdout
            .matches("\"rule_id\":\"parameter_limit\"")
            .count(),
        3
    );
}

#[test]
fn exempts_extern_function_items_but_checks_nested_closures_and_foreign_declarations() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        r#"extern fn rust_abi(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8) {}

extern "C" fn c_abi(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8) {}

unsafe extern "C" fn unsafe_c_abi(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8) {}

fn plain(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8) {}

unsafe fn unsafe_only(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8) {}

extern "C" fn with_closure(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8) {
    let _closure = |a, b, c, d, e, f| ();
}

struct Service;

impl Service {
    fn receiver_six(&self, a: u8, b: u8, c: u8, d: u8, e: u8) {}

    extern fn rust_method(&self, a: u8, b: u8, c: u8, d: u8, e: u8) {}

    extern "C" fn c_method(&self, a: u8, b: u8, c: u8, d: u8, e: u8) {}

    unsafe extern "C" fn unsafe_c_method(&self, a: u8, b: u8, c: u8, d: u8, e: u8) {}
}

extern "C" {
    fn foreign(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8);
}
"#,
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "parameter_limit");
    let lines = diagnostics
        .iter()
        .map(|diagnostic| diagnostic["start"]["line"].as_u64().expect("诊断行号"))
        .collect::<Vec<_>>();

    assert_eq!(diagnostics.len(), 4, "{}", output.stdout);
    assert_eq!(lines, [7, 9, 12, 18]);
}

#[test]
fn reports_opaque_macro_input_without_evaluating_its_cfg_tokens() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "fn opaque() { hidden!({ #[cfg(macro_only_cfg)] let value = 0; }); assert!(#[cfg(macro_only_cfg)] true); }\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(output.stdout.contains("\"status\":\"partial\""));
    assert!(output
        .stdout
        .contains("\"analysis_issue\":\"parser_coverage\""));
    assert!(!output.stdout.contains("\"analysis_issue\":\"unknown_cfg\""));
    assert!(!output.stdout.contains("macro_only_cfg"));
}

#[test]
fn filters_false_closure_parameters_and_marks_unknown_parameter_limits() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "fn closures() {\n    let _reduced = |#[cfg(any())] hidden: u8, a: u8, b: u8, c: u8, d: u8, e: u8| ();\n    let _possible = |#[cfg(custom_parameter)] hidden: u8, a: u8, b: u8, c: u8, d: u8, e: u8| ();\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "parameter_limit");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(diagnostics[0]["cfg_condition"], "custom_parameter");
    assert!(output.stdout.contains("\"analysis_issue\":\"unknown_cfg\""));
}

#[test]
fn skips_opaque_macro_coverage_inside_false_cfg_ancestors() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "#[cfg(any())]\nfn inactive() { hidden!({ #[cfg(macro_only_cfg)] let value = 0; }); }\nfn active() {}\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(output.stdout.contains("\"status\":\"complete\""));
    assert!(!output
        .stdout
        .contains("\"analysis_issue\":\"parser_coverage\""));
    assert!(!output.stdout.contains("macro_only_cfg"));
}

#[test]
fn does_not_count_turbofish_call_arguments_as_tuple_expressions() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "fn generic<T>(first: T, second: T, third: T) {}\n\nfn const_generic<const FLAG: bool>(first: u8, second: u8, third: u8) {}\n\nfn caller() {\n    generic::<Vec<Vec<u8>>>(1, 2, 3);\n    const_generic::<{ 2 > 1 }>(1, 2, 3);\n    let _ = true > (1, 2, 3);\n    let _ = generic::<Vec<Vec<u8>>>(1, 2, 3) >> (1, 2, 3);\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(
        output.stdout.matches("\"rule_id\":\"tuple_arity\"").count(),
        2,
        "{}",
        output.stdout
    );
    assert!(output
        .stdout
        .contains("\"start\":{\"column\":20,\"line\":8}"));
}

#[test]
fn checks_import_spacing_in_module_and_nested_block_scopes() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "use std::fmt::Debug;\nuse std::fmt::Display;\n\n#[cfg(unix)]\nuse crate::left::One;\n#[cfg(windows)]\nuse crate::right::Two;\nuse std::{fmt, #[cfg(unix)] io};\n\nfn body() {\n    let value = 1;\n    use std::path::Path;\n    {\n        use std::time::Duration;\n        let nested = 2;\n        use std::collections::HashMap;\n    }\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);
    assert_eq!(output.status, 1, "{}", output.stderr);
    assert!(output.stdout.contains("\"status\":\"complete\""));
    assert!(output.has_rule("merge_common_prefix_imports"));
    assert!(!output.has_rule("use_group_spacing"));
    assert!(output.has_rule("cfg_inside_use_tree"));
    assert!(output.has_rule("imports_at_scope_start"));
}

#[test]
fn merges_module_import_leaf_pairs_with_the_longest_common_prefix() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "use crate::{model::nested::First, model::Second};\nuse crate::{model::nested::Third, model::Fourth};\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "merge_common_prefix_imports");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(diagnostics[0]["start"]["line"], 2);
    assert_eq!(reported_import_line(&diagnostics[0]), 1);
    assert!(diagnostic_message(&diagnostics[0]).contains("crate::model::nested"));
}

#[test]
fn merges_module_multi_leaf_imports_with_single_leaf_imports() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "use crate::{model::First, model::Second};\nuse crate::model::Third;\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "merge_common_prefix_imports");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(diagnostics[0]["start"]["line"], 2);
    assert_eq!(reported_import_line(&diagnostics[0]), 1);
    assert!(diagnostic_message(&diagnostics[0]).contains("crate::model"));
}

#[test]
fn compares_only_ordinary_leaf_pairs_in_module_imports() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "use crate::{model::Alias as FirstAlias, model::*};\nuse crate::{model::Alias as SecondAlias, model::*};\nuse crate::{model::First, model::Alias as ThirdAlias, model::*};\nuse crate::{model::Second, model::Alias as FourthAlias, model::*};\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "merge_common_prefix_imports");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(diagnostics[0]["start"]["line"], 4);
    assert_eq!(reported_import_line(&diagnostics[0]), 3);
    assert!(diagnostic_message(&diagnostics[0]).contains("crate::model"));
}

#[test]
fn merges_nonadjacent_module_imports_with_a_different_root_between() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "use crate::parser::block::patterns::{PatternInput, PatternParser};\n\nuse super::super::expression::{ExpressionInput, ExpressionParser};\n\nuse crate::parser::types::{TypeInput, TypeParser};\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "merge_common_prefix_imports");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(diagnostics[0]["start"]["line"], 5);
    assert_eq!(reported_import_line(&diagnostics[0]), 1);
    assert!(diagnostic_message(&diagnostics[0]).contains("crate::parser"));
}

#[test]
fn reports_each_nonadjacent_import_once_using_the_nearest_compatible_import() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "use crate::model::First;\nfn separator() {}\nuse crate::model::Second;\nuse std::fmt::Debug;\nfn another_separator() {}\nuse crate::model::Third;\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "merge_common_prefix_imports");

    assert_eq!(diagnostics.len(), 2, "{}", output.stdout);
    assert_eq!(diagnostics[0]["start"]["line"], 3);
    assert_eq!(reported_import_line(&diagnostics[0]), 1);
    assert_eq!(diagnostics[1]["start"]["line"], 6);
    assert_eq!(reported_import_line(&diagnostics[1]), 3);
    assert!(diagnostic_message(&diagnostics[1]).contains("crate::model"));
}

#[test]
fn ignores_incompatible_module_imports_and_false_cfg_leaves() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nfirst = []\nsecond = []\n",
    );
    fixture.write(
        "src/lib.rs",
        "use core::{model::First, model::Second};\n#[cfg(any())]\nuse crate::{model::InactiveFirst, model::InactiveSecond};\nuse std::{model::Third, model::Fourth};\npub use crate::{model::Fifth, model::Sixth};\n#[cfg(feature = \"first\")]\nuse crate::{model::Seventh, model::Eighth};\n#[cfg(feature = \"second\")]\nuse crate::{model::Ninth, model::Tenth};\nfn separator() {}\nuse crate::{model::Eleventh, model::Twelfth};\n",
    );

    let output = fixture.run(&["--format", "json", "--features", "first,second"]);

    assert!(
        rule_diagnostics(&output, "merge_common_prefix_imports").is_empty(),
        "{}",
        output.stdout
    );
}

#[test]
fn ignores_parser_unsupported_module_use_leaves() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "use crate::{#[broken(,)] model::First, model::*};\nuse crate::model::Third;\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert!(
        rule_diagnostics(&output, "merge_common_prefix_imports").is_empty(),
        "{}",
        output.stdout
    );
}

#[test]
fn does_not_compare_branches_inside_one_module_use_tree() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "use crate::{model::First, model::Second};\n");

    let output = fixture.run(&["--format", "json"]);

    assert!(
        rule_diagnostics(&output, "merge_common_prefix_imports").is_empty(),
        "{}",
        output.stdout
    );
}

#[test]
fn merges_block_multi_leaf_imports_and_keeps_source_order_for_equal_prefixes() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "fn body() {\n    use crate::{alpha::left::First, beta::right::Second};\n    use crate::{alpha::left::Third, beta::right::Fourth};\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "merge_common_prefix_imports");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(diagnostics[0]["start"]["line"], 3);
    assert_eq!(reported_import_line(&diagnostics[0]), 2);
    assert!(diagnostic_message(&diagnostics[0]).contains("crate::alpha::left"));
}

#[test]
fn merges_block_multi_leaf_imports_with_single_leaf_imports() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "fn body() {\n    use crate::{model::First, model::Second};\n    use crate::model::Third;\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "merge_common_prefix_imports");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(diagnostics[0]["start"]["line"], 3);
    assert_eq!(reported_import_line(&diagnostics[0]), 2);
    assert!(diagnostic_message(&diagnostics[0]).contains("crate::model"));
}

#[test]
fn preserves_single_leaf_block_import_diagnostic_parameters() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "fn body() {\n    use crate::model::First;\n    use crate::model::Second;\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "merge_common_prefix_imports");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(diagnostics[0]["start"]["line"], 3);
    assert_eq!(reported_import_line(&diagnostics[0]), 2);
    assert!(diagnostic_message(&diagnostics[0]).contains("crate::model"));
}

#[test]
fn ignores_block_imports_that_are_not_at_scope_start_for_prefix_merging() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "fn body() {\n    let value = 1;\n    use crate::{model::First, model::Second};\n    use crate::{model::Third, model::Fourth};\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert!(
        rule_diagnostics(&output, "merge_common_prefix_imports").is_empty(),
        "{}",
        output.stdout
    );
}

#[test]
fn accepts_extern_crates_modules_and_imports_in_module_scope_order() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nbeta = []\n",
    );
    fixture.write(
        "src/lib.rs",
        "#[cfg(feature = \"beta\")]\nextern crate std as standard;\nextern crate core as primitive;\n#[path = \"parts/alpha.rs\"]\nmod alpha;\n#[cfg(feature = \"beta\")]\nmod beta;\nuse standard::fmt::Debug;\nuse primitive::marker::Copy;\nmod nested_scope {\n    mod child;\n    use crate::alpha::Alpha;\n    fn nested() {}\n}\nmod inline_after_imports {\n    fn ready() {}\n}\nfn run() {}\n",
    );
    fixture.write("src/parts/alpha.rs", "pub struct Alpha;\n");
    fixture.write("src/beta.rs", "pub struct Beta;\n");
    fixture.write("src/nested_scope/child.rs", "pub struct Child;\n");

    let output = fixture.run(&[
        "--format",
        "json",
        "--features",
        "beta",
        "--disable-rule",
        "child_module_line_count",
        "--disable-rule",
        "no_path_attribute_in_src",
    ]);

    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(output.stdout.contains("\"status\":\"complete\""));
    assert!(!output.has_rule("out_of_line_modules_at_scope_start"));
    assert!(!output.has_rule("imports_at_scope_start"));
    assert!(!output.has_rule("extern_crate_at_scope_start"));
}

#[test]
fn resolves_extern_crate_aliases_for_use_and_qualified_paths() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "extern crate std as standard;\nuse standard::mem;\nfn direct() { standard::mem::drop(1); mem::drop(2); }\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(
        output
            .stdout
            .matches("\"rule_id\":\"no_inline_qualified_path\"")
            .count(),
        1,
        "{}",
        output.stdout
    );
    assert!(output.stdout.contains("standard::mem::drop"));
    assert!(!output.has_rule("imports_at_scope_start"));
    assert!(!output.has_rule("out_of_line_modules_at_scope_start"));
}

#[test]
fn reports_module_scope_order_violations_on_the_late_items() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "mod before_crate;\n#[cfg(any())]\nextern crate std as after_module;\n\nuse std::fmt::Debug;\n#[cfg(any())]\nextern crate std as after_use;\n\nfn run() {}\nuse core::fmt::Debug;\nmod after_use;\n#[cfg(any())]\nmod inactive_scope {\n    fn first() {}\n    use std::fmt::Debug;\n}\n",
    );
    fixture.write("src/before_crate.rs", "pub struct BeforeCrate;\n");
    fixture.write("src/after_use.rs", "pub struct AfterUse;\n");

    let chinese = fixture.run(&[
        "--format",
        "json",
        "--locale",
        "zh-CN",
        "--disable-rule",
        "child_module_line_count",
        "--disable-rule",
        "use_group_spacing",
    ]);
    let english = fixture.run(&[
        "--format",
        "json",
        "--locale",
        "en-US",
        "--disable-rule",
        "child_module_line_count",
        "--disable-rule",
        "use_group_spacing",
    ]);

    assert_eq!(chinese.status, 1, "{}", chinese.stdout);
    assert_eq!(english.status, 1, "{}", english.stdout);
    let extern_crates = rule_diagnostics(&chinese, "extern_crate_at_scope_start");
    assert!(extern_crates.is_empty(), "{}", chinese.stdout);
    let english_extern_crates = rule_diagnostics(&english, "extern_crate_at_scope_start");
    assert!(english_extern_crates.is_empty(), "{}", english.stdout);

    let imports = rule_diagnostics(&chinese, "imports_at_scope_start");
    assert_eq!(imports.len(), 1, "{}", chinese.stdout);
    assert_eq!(
        imports
            .iter()
            .map(|diagnostic| diagnostic["start"]["line"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        vec![10]
    );
    assert!(imports[0]["message"]
        .as_str()
        .unwrap()
        .contains("模块作用域中的 use 声明"));
    let english_imports = rule_diagnostics(&english, "imports_at_scope_start");
    assert!(english_imports[0]["message"]
        .as_str()
        .unwrap()
        .contains("Module-scope use declarations"));

    let modules = rule_diagnostics(&chinese, "out_of_line_modules_at_scope_start");
    assert_eq!(modules.len(), 1, "{}", chinese.stdout);
    assert_eq!(modules[0]["start"]["line"], 11);
    assert!(modules[0]["message"]
        .as_str()
        .unwrap()
        .contains("外部模块声明必须位于 extern crate 声明之后"));
    let english_modules = rule_diagnostics(&english, "out_of_line_modules_at_scope_start");
    assert!(english_modules[0]["message"]
        .as_str()
        .unwrap()
        .contains("Out-of-line module declarations must follow extern crate declarations"));
}

#[test]
fn checks_late_extern_crates_in_each_module_scope_but_not_function_blocks() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "extern crate std as root_prefix;\nmod external_scope;\nfn root_item() {}\n#[cfg(any())]\nextern crate core as root_late;\nmod inline_scope {\n    extern crate std as inline_prefix;\n    fn inline_item() {}\n    #[cfg(any())]\n    extern crate core as inline_late;\n    fn nested_block() {\n        extern crate alloc;\n    }\n}\n",
    );
    fixture.write(
        "src/external_scope.rs",
        "extern crate std as child_prefix;\nfn child_item() {}\n#[cfg(any())]\nextern crate core as child_late;\n",
    );

    let output = fixture.run(&[
        "--format",
        "json",
        "--disable-rule",
        "child_module_line_count",
        "--disable-rule",
        "item_spacing",
    ]);

    assert_eq!(output.status, 0, "{}", output.stdout);
    let extern_crates = rule_diagnostics(&output, "extern_crate_at_scope_start");
    assert!(extern_crates.is_empty(), "{}", output.stdout);
    assert!(!output.has_rule("imports_at_scope_start"));
    assert!(!output.has_rule("out_of_line_modules_at_scope_start"));
}

#[test]
fn configures_extern_crate_order_rule_and_allows_disabling_it() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "fn run() {}\nextern crate std;\n");
    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[rules.extern_crate_at_scope_start]\nenabled = false\nseverity = \"warning\"\n",
    );

    let configured_disabled = fixture.run(&["--format", "json"]);
    assert_eq!(
        configured_disabled.status, 0,
        "{}",
        configured_disabled.stdout
    );
    assert!(!configured_disabled.has_rule("extern_crate_at_scope_start"));

    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[rules.extern_crate_at_scope_start]\nenabled = true\nseverity = \"warning\"\n",
    );
    let warning = fixture.run(&["--format", "json"]);
    let error = fixture.run(&[
        "--format",
        "json",
        "--severity",
        "extern_crate_at_scope_start=error",
    ]);
    let cli_disabled = fixture.run(&[
        "--format",
        "json",
        "--disable-rule",
        "extern_crate_at_scope_start",
    ]);

    assert_eq!(warning.status, 0, "{}", warning.stdout);
    assert!(warning.has_rule("extern_crate_at_scope_start"));
    assert!(warning.stdout.contains("\"severity\":\"warning\""));
    assert_eq!(error.status, 1, "{}", error.stdout);
    assert!(error.stdout.contains("\"severity\":\"error\""));
    assert_eq!(cli_disabled.status, 0, "{}", cli_disabled.stdout);
    assert!(!cli_disabled.has_rule("extern_crate_at_scope_start"));
}

#[test]
fn skips_target_specific_order_checks_inside_files_disabled_by_cfg_attributes() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "mod disabled;\n");
    fixture.write(
        "src/disabled.rs",
        "#![cfg(any())]\nfn first() {}\nuse std::fmt::Debug;\n",
    );

    let output = fixture.run(&[
        "--format",
        "json",
        "--disable-rule",
        "child_module_line_count",
    ]);

    assert_eq!(output.status, 0, "{}", output.stdout);
    let imports = rule_diagnostics(&output, "imports_at_scope_start");
    assert!(imports.is_empty(), "{}", output.stdout);

    fixture.write(
        "src/lib.rs",
        "#![cfg(any())]\nfn first() {}\nuse std::fmt::Debug;\n",
    );
    let root_output = fixture.run(&[
        "--format",
        "json",
        "--disable-rule",
        "child_module_line_count",
    ]);
    assert_eq!(root_output.status, 0, "{}", root_output.stdout);
    let root_imports = rule_diagnostics(&root_output, "imports_at_scope_start");
    assert!(root_imports.is_empty(), "{}", root_output.stdout);
}

#[test]
fn reports_each_out_of_line_module_after_the_module_prefix() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "use crate::types::Thing;\nmod after_import;\nfn run() {}\nmod after_function;\n",
    );
    fixture.write("src/after_import.rs", "pub struct First;\n");
    fixture.write("src/after_function.rs", "pub struct Second;\n");

    let output = fixture.run(&[
        "--format",
        "json",
        "--disable-rule",
        "child_module_line_count",
    ]);

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(
        output
            .stdout
            .matches("\"rule_id\":\"out_of_line_modules_at_scope_start\"")
            .count(),
        2,
        "{}",
        output.stdout
    );
    assert!(!output.has_rule("imports_at_scope_start"));
}

#[test]
fn keeps_inline_module_and_block_import_order_checks_separate() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "mod inline_first {}\nuse crate::Thing;\nfn body() {\n    let value = 1;\n    use crate::Other;\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(
        output
            .stdout
            .matches("\"rule_id\":\"imports_at_scope_start\"")
            .count(),
        2,
        "{}",
        output.stdout
    );
    assert!(!output.has_rule("out_of_line_modules_at_scope_start"));
}

#[test]
fn configures_out_of_line_module_order_rule_and_allows_disabling_it() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "fn run() {}\nmod child;\n");
    fixture.write("src/child.rs", "pub struct Child;\n");
    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[rules.out_of_line_modules_at_scope_start]\nseverity = \"warning\"\n",
    );

    let warning = fixture.run(&[
        "--format",
        "json",
        "--disable-rule",
        "child_module_line_count",
    ]);
    let disabled = fixture.run(&[
        "--format",
        "json",
        "--disable-rule",
        "child_module_line_count",
        "--disable-rule",
        "out_of_line_modules_at_scope_start",
    ]);

    assert_eq!(warning.status, 0, "{}", warning.stdout);
    assert!(warning.has_rule("out_of_line_modules_at_scope_start"));
    assert!(warning.stdout.contains("\"severity\":\"warning\""));
    assert_eq!(disabled.status, 0, "{}", disabled.stdout);
    assert!(!disabled.has_rule("out_of_line_modules_at_scope_start"));
}

#[test]
fn normalizes_stacked_cfg_conditions_before_import_grouping() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\na = []\nb = []\n",
    );
    fixture.write(
        "src/lib.rs",
        "#[cfg(all(feature = \"a\", feature = \"b\"))]\nuse crate::module::First;\n\n#[cfg(feature = \"b\")]\n#[cfg(feature = \"a\")]\nuse core::fmt::Debug;\n\n#[cfg(feature = \"b\")]\n#[cfg(feature = \"a\")]\nuse crate::module::Second;\n",
    );

    let output = fixture.run(&["--format", "json", "--features", "a,b"]);

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(
        output
            .stdout
            .matches("\"rule_id\":\"merge_common_prefix_imports\"")
            .count(),
        1,
        "{}",
        output.stdout
    );
    let diagnostics = rule_diagnostics(&output, "merge_common_prefix_imports");
    assert_eq!(diagnostics[0]["start"]["line"], 8);
    assert_eq!(reported_import_line(&diagnostics[0]), 1);
    assert!(diagnostic_message(&diagnostics[0]).contains("crate::module"));
    assert!(!output.has_rule("use_group_spacing"));
}

#[test]
fn skips_targets_until_their_required_features_are_enabled() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nextra = []\n\n[[example]]\nname = \"gated\"\npath = \"examples/gated.rs\"\nrequired-features = [\"extra\"]\n",
    );
    fixture.write("src/lib.rs", "pub fn ready() {}\n");
    fixture.write(
        "examples/gated.rs",
        "#[allow(dead_code)]\nfn gated_only() {}\nfn main() {}\n",
    );

    let skipped = fixture.run(&["--format", "json", "--all-targets"]);
    let selected = fixture.run(&["--format", "json", "--all-targets", "--features", "extra"]);
    assert_eq!(skipped.status, 0, "{}", skipped.stderr);
    assert!(!skipped.stdout.contains("examples/gated.rs"));
    assert_eq!(selected.status, 1, "{}", selected.stderr);
    assert!(selected.stdout.contains("examples/gated.rs"));
}

#[test]
fn rejects_invalid_configuration_without_falling_back_to_defaults() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "pub fn ready() {}\n");
    fixture.write("cargo-cop.toml", "version = 4\nunknown = true\n");

    let output = fixture.run(&["--format", "json"]);
    assert_eq!(output.status, 2, "{}", output.stderr);
    assert!(output.stdout.contains("\"kind\":\"tool\""));
    assert!(output.stdout.contains("\"tool_error\":\"configuration\""));
    assert!(!output.stdout.contains("\"status\":\"complete\""));
}

#[test]
fn checks_parent_private_access_spacing_and_nested_lint_attributes() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nextra = []\n",
    );
    fixture.write(
        "src/lib.rs",
        "struct First;\nstruct Second;\n\nstruct Third;\n\n/// 保留文档注释；Retained documentation\nstruct Fourth;\n\n\nstruct Fifth;\n\n#[cfg_attr(all(unix, feature = \"extra\"), cfg_attr(unix, allow(dead_code)))]\nfn relaxed() {}\n\nmod parent;\n",
    );
    fixture.write(
        "src/parent.rs",
        "struct Secret;\n\npub struct Visible;\nmod child;\n",
    );
    let child_source = "use super::Secret as Hidden;\nuse super::Visible as Public;\nuse super::*;\nfn references() { let _ = super::Secret; let _ = crate::parent::Secret; }\n";
    fixture.write("src/parent/child.rs", child_source);

    let inactive = fixture.run(&["--format", "json"]);
    assert!(
        !inactive.has_rule("no_lint_relaxation"),
        "{}",
        inactive.stdout
    );

    let output = fixture.run(&["--format", "json", "--features", "extra"]);
    assert_eq!(output.status, 1, "{}", output.stderr);
    assert!(output.has_rule("no_parent_private_dependency"));
    let glob_diagnostics = rule_diagnostics(&output, "no_glob_imports");
    assert_eq!(glob_diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(
        diagnostic_excerpt(
            "use super::Secret as Hidden;\nuse super::Visible as Public;\nuse super::*;\nfn references() { let _ = super::Secret; let _ = crate::parent::Secret; }\n",
            &glob_diagnostics[0]
        ),
        "super::*"
    );
    let parent_private_diagnostics = rule_diagnostics(&output, "no_parent_private_dependency");
    let mut parent_private_paths = parent_private_diagnostics
        .iter()
        .map(|diagnostic| {
            (
                diagnostic["start"]["line"].as_u64().expect("诊断起始行"),
                diagnostic_excerpt(child_source, diagnostic),
            )
        })
        .collect::<Vec<_>>();
    parent_private_paths.sort_unstable();
    assert_eq!(
        parent_private_paths,
        [
            (1, "super::Secret as Hidden"),
            (4, "crate::parent::Secret"),
            (4, "super::Secret"),
        ]
    );
    assert!(output.has_rule("item_spacing"));
    assert!(output.has_rule("no_lint_relaxation"));
    assert_eq!(
        output
            .stdout
            .matches("\"rule_id\":\"item_spacing\"")
            .count(),
        2,
        "{}",
        output.stdout
    );
}

#[test]
fn accepts_adjacent_same_kind_const_static_and_type_definitions() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "const FIRST: u8 = 1;\nconst SECOND: u8 = 2;\n\nconst THIRD: u8 = 3;\n\nstatic FIRST_STATIC: u8 = 1;\nstatic SECOND_STATIC: u8 = 2;\n\nstatic THIRD_STATIC: u8 = 3;\n\ntype FirstAlias = u8;\ntype SecondAlias = u8;\n\ntype ThirdAlias = u8;\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(
        item_spacing_diagnostics(&output).is_empty(),
        "{}",
        output.stdout
    );
}

#[test]
fn reports_maximum_spacing_for_repeated_special_definitions() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "const FIRST: u8 = 1;\n\n\nconst SECOND: u8 = 2;\n\n\n\nconst THIRD: u8 = 3;\n\nstatic FIRST_STATIC: u8 = 1;\n\n\nstatic SECOND_STATIC: u8 = 2;\n\n\n\nstatic THIRD_STATIC: u8 = 3;\n\ntype FirstAlias = u8;\n\n\ntype SecondAlias = u8;\n\n\n\ntype ThirdAlias = u8;\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = item_spacing_diagnostics(&output);
    let chinese = fixture.run(&["--format", "json", "--locale", "zh-CN"]);
    let chinese_diagnostics = item_spacing_diagnostics(&chinese);

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(chinese.status, 1, "{}", chinese.stdout);
    assert_eq!(diagnostics.len(), 6, "{}", output.stdout);
    assert!(diagnostics
        .iter()
        .all(|diagnostic| spacing_values(diagnostic).0 == SpacingExpectation::AtMost(1)));
    let actual_lines = diagnostics
        .iter()
        .map(|diagnostic| Some(spacing_values(diagnostic).1))
        .collect::<Vec<_>>();
    assert_eq!(
        actual_lines,
        [Some(2), Some(3), Some(2), Some(3), Some(2), Some(3)]
    );
    assert_eq!(chinese_diagnostics.len(), 6, "{}", chinese.stdout);
    assert!(chinese_diagnostics.iter().all(|diagnostic| {
        diagnostic_message(diagnostic).contains("最多允许 1 个空行")
            && spacing_values(diagnostic).0 == SpacingExpectation::AtMost(1)
    }));
}

#[test]
fn requires_one_line_between_different_and_regular_definition_kinds() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "const VALUE: u8 = 1;\nstatic FIRST: u8 = 1;\nstatic SECOND: u8 = 2;\n\n\ntype Alias = u8;\nconst OTHER: u8 = 2;\nconst fn compute() {}\n\nstruct First;\nstruct Second;\n\nenum Choice { One }\n\nunion Number { value: u32 }\n\ntrait Contract {}\n\nfn run() {}\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = item_spacing_diagnostics(&output);

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(diagnostics.len(), 5, "{}", output.stdout);
    assert!(diagnostics
        .iter()
        .all(|diagnostic| spacing_values(diagnostic).0 == SpacingExpectation::Exact(1)));
    let actual_lines = diagnostics
        .iter()
        .map(|diagnostic| Some(spacing_values(diagnostic).1))
        .collect::<Vec<_>>();
    assert_eq!(actual_lines, [Some(0), Some(2), Some(0), Some(0), Some(0)]);
}

#[test]
fn ignores_item_spacing_pairs_separated_by_cfg_disabled_items() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = include_str!("fixtures/cfg_filtered_item_spacing.rs").replace(
        "#[cfg(all(not(test), target_arch = \"aarch64\"))]",
        "#[cfg(any())]",
    );
    let source =
        format!("{source}\n#[cfg(not(test))]\nfn inspect_raw(raw: u8) {{ consume(&raw); }}\n");
    fixture.write("src/main.rs", &source);
    fixture.write("src/app.rs", "fn placeholder() {}\n");
    fixture.write("src/memory_helpers.rs", "fn placeholder() {}\n");

    let output = fixture.run(&[
        "--format",
        "json",
        "--all-targets",
        "--all-features",
        "--workspace",
        "--disable-rule",
        "child_module_line_count",
    ]);
    let diagnostics = item_spacing_diagnostics(&output);
    let diagnostic = diagnostics
        .iter()
        .find(|diagnostic| diagnostic["start"]["line"] == 151);
    assert!(diagnostic.is_none(), "{}", output.stdout);
    assert!(!has_diagnostic_message_fragment(
        &output,
        "The syntax construct was incomplete at end of input",
    ));
    assert!(!has_diagnostic_message_fragment(
        &output,
        "语法结构在输入结束前未完成",
    ));
}

#[test]
fn treats_cfg_disabled_items_as_spacing_boundaries_in_all_scopes() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "struct RootBefore;\n#[cfg(any())]\nstruct RootDisabled;\n\n\nstruct RootAfter;\n\ntrait Contract {\n    fn before();\n    #[cfg(any())]\n    const DISABLED: u8 = 0;\n\n\n    fn after();\n}\n\nstruct Service;\n\nimpl Service {\n    fn before(&self) {}\n    #[cfg(any())]\n    const DISABLED: u8 = 0;\n\n\n    fn after(&self) {}\n}\n\n#[cfg(test)]\nmod tests {\n    struct Before;\n    #[cfg(any())]\n    struct Disabled;\n\n\n    struct After;\n}\n",
    );

    let regular_targets = fixture.run(&["--format", "json"]);
    let all_targets = fixture.run(&["--format", "json", "--all-targets"]);

    assert!(
        item_spacing_diagnostics(&regular_targets).is_empty(),
        "{}",
        regular_targets.stdout
    );
    assert!(
        item_spacing_diagnostics(&all_targets).is_empty(),
        "{}",
        all_targets.stdout
    );
}

#[test]
fn requires_one_line_between_impl_blocks_and_every_checked_definition_kind() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "struct Target;\n\nimpl Target {}\nstruct StructAfterImpl;\nimpl Target {}\nenum EnumAfterImpl { Value }\nimpl Target {}\nunion UnionAfterImpl { value: u8 }\nimpl Target {}\ntype AliasAfterImpl = u8;\nimpl Target {}\ntrait TraitAfterImpl {}\nimpl Target {}\nconst CONSTANT: u8 = 0;\nimpl Target {}\nstatic STATIC: u8 = 0;\nimpl Target {}\nfn function_after_impl() {}\nimpl Target {}\nimpl Target {}\nstruct StructAfterImplPair;\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = item_spacing_diagnostics(&output);

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(diagnostics.len(), 18, "{}", output.stdout);
    assert!(diagnostics.iter().all(|diagnostic| {
        spacing_values(diagnostic).0 == SpacingExpectation::Exact(1)
            && Some(spacing_values(diagnostic).1) == Some(0)
    }));
}

#[test]
fn checks_item_spacing_independently_in_modules_traits_and_impls() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "const ROOT_FIRST: u8 = 1;\nmod nested {\n    const FIRST: u8 = 1;\n    const SECOND: u8 = 2;\n    const THIRD: u8 = 3;\n\n    const FOURTH: u8 = 4;\n}\nconst ROOT_SECOND: u8 = 2;\n\ntrait Contract {\n    const FIRST: u8 = 1;\n    const SECOND: u8 = 2;\n\n    fn first();\n    fn second();\n}\n\nstruct Service;\n\nimpl Service {\n    const FIRST: u8 = 1;\n    const SECOND: u8 = 2;\n\n    fn first(&self) {}\n    fn second(&self) {}\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = item_spacing_diagnostics(&output);

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(diagnostics.len(), 2, "{}", output.stdout);
    let expected_actual = diagnostics
        .iter()
        .map(|diagnostic| (spacing_values(diagnostic).0, spacing_values(diagnostic).1))
        .collect::<Vec<_>>();
    assert_eq!(
        expected_actual,
        [
            (SpacingExpectation::Exact(1), 0),
            (SpacingExpectation::Exact(1), 0)
        ]
    );
}

#[test]
fn counts_comment_lines_and_keeps_attributes_with_their_definitions() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "const FIRST: u8 = 1;\n// 行注释不是空行 / A line comment is not a blank line.\nconst SECOND: u8 = 2;\n\n/* 块注释属于源码 trivia / A block comment is source trivia. */\n#[doc = \"attached documentation\"]\nstatic FIRST_STATIC: u8 = 1;\n\n/* 上面的空行仍计数 / The blank line above still counts. */\nstatic SECOND_STATIC: u8 = 2;\n\ntype FirstAlias = u8;\n/// 文档注释附属于下一个别名 / Documentation belongs to the next alias.\ntype SecondAlias = u8;\n\nstruct First;\n/// 文档注释不能替代必需间距 / Documentation does not replace required spacing.\nstruct Second;\n\nstruct Third;\n\n/// 此属性仍附属于下一个定义 / This attribute stays with the next definition.\n#[derive(Clone)]\nstruct Fourth;\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = item_spacing_diagnostics(&output);

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    let expected_actual = diagnostics
        .iter()
        .map(|diagnostic| (spacing_values(diagnostic).0, spacing_values(diagnostic).1))
        .collect::<Vec<_>>();
    assert_eq!(expected_actual, [(SpacingExpectation::Exact(1), 0)]);
}

#[test]
fn accepts_sibling_item_separators_in_blank_comment_attribute_order() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "mod plain { struct A; struct B; }\n\
        mod blank_lines { struct A;\n\n    \nstruct B; }\n\
        mod comments { struct A;\n// line comment\n/* block comment */\nstruct B; }\n\
        mod block_comment_lines { struct A;\n/* block comment\n    \n*/\nstruct B; }\n\
        mod attributes { struct A;\n#[derive(Clone)]\n#[doc = \"explicit doc\"]\nstruct B; }\n\
        mod documented_attributes { struct A;\n/// documentation\n#[derive(Clone)]\nstruct B; }\n\
        mod multiline_attribute { struct A;\n#[cfg_attr(\n    any(),\n    /* attribute comment */\n\n    allow(dead_code)\n)]\nstruct B; }\n";
    let source = source.replace('\n', "\r\n");
    fixture.write("src/lib.rs", &source);

    let output = fixture.run(&["--format", "json"]);

    assert!(
        rule_diagnostics(&output, "item_trivia_order").is_empty(),
        "{}",
        output.stdout
    );
}

#[test]
fn reports_the_first_sibling_item_separator_order_inversion() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "mod comment_then_blank { struct A;\n// first comment\n\nstruct B; }\n\
        mod attribute_then_comment { struct A;\n#[derive(Clone)]\n// late comment\nstruct B; }\n\
        mod attribute_then_blank { struct A;\n#[derive(Clone)]\n\nstruct B; }\n\
        mod interleaved { struct A;\n// early comment\n#[derive(Clone)]\n// late comment\n#[derive(Debug)]\nstruct B; }\n";
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json", "--locale", "en-US"]);
    let diagnostics = rule_diagnostics(&output, "item_trivia_order");
    let excerpts = diagnostics
        .iter()
        .map(|diagnostic| diagnostic_excerpt(source, diagnostic))
        .collect::<Vec<_>>();
    let warning = fixture.run(&[
        "--format",
        "json",
        "--severity",
        "item_trivia_order=warning",
    ]);
    let disabled = fixture.run(&["--format", "json", "--disable-rule", "item_trivia_order"]);
    let chinese = fixture.run(&["--format", "json", "--locale", "zh-CN"]);

    assert_eq!(diagnostics.len(), 4, "{}", output.stdout);
    assert_eq!(excerpts, ["", "// late comment", "", "// late comment"]);
    assert!(diagnostics.iter().all(|diagnostic| {
        diagnostic_message(diagnostic).contains("blank lines must come before comments")
    }));
    assert!(
        rule_diagnostics(&warning, "item_trivia_order")
            .iter()
            .all(|diagnostic| diagnostic["severity"] == "warning"),
        "{}",
        warning.stdout
    );
    assert!(
        rule_diagnostics(&disabled, "item_trivia_order").is_empty(),
        "{}",
        disabled.stdout
    );
    assert!(rule_diagnostics(&chinese, "item_trivia_order")
        .iter()
        .all(|diagnostic| diagnostic_message(diagnostic).contains("外层属性")));
}

#[test]
fn checks_item_trivia_order_in_associated_foreign_and_block_scopes() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "struct Service;\n\
        trait Contract {\n    fn first();\n    #[doc = \"method\"]\n    // late trait comment\n    fn second();\n}\n\
        impl Contract for Service {\n    fn first() {}\n    // early impl comment\n\n    fn second() {}\n}\n\
        extern \"C\" {\n    fn first();\n    #[link_name = \"foreign_second\"]\n    // late foreign comment\n    fn second();\n}\n\
        fn body() {\n    struct First;\n    #[derive(Clone)]\n    // late block comment\n    struct Second;\n}\n";
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "item_trivia_order");
    let excerpts = diagnostics
        .iter()
        .map(|diagnostic| diagnostic_excerpt(source, diagnostic))
        .collect::<Vec<_>>();

    assert_eq!(diagnostics.len(), 4, "{}", output.stdout);
    assert_eq!(
        excerpts,
        [
            "// late trait comment",
            "",
            "// late foreign comment",
            "// late block comment"
        ]
    );
}

#[test]
fn reports_outer_attribute_before_doc_comments_on_single_associated_item() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &format!("{}[features]\npanic-api = []\n", package_manifest("sample")),
    );
    let source = r#"trait Release {}

struct Box<T, A>(T, A);

impl<T, A: Release> Box<T, A> {
    #[cfg(feature = "panic-api")]
    /// Like [`Self::try_new_in`].
    /// Use the fallible constructor to recover the inputs.
    #[track_caller]
    pub fn new_in(value: T, allocator: A) -> Self {
        Self(value, allocator)
    }
}
"#;
    fixture.write("src/lib.rs", source);

    let output = fixture.run_cargo_subcommand(&[
        "--all-targets",
        "--all-features",
        "--workspace",
        "--format",
        "json",
    ]);
    let diagnostics = rule_diagnostics(&output, "item_trivia_order");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(
        diagnostic_excerpt(source, &diagnostics[0]),
        "/// Like [`Self::try_new_in`]."
    );
}

#[test]
fn accepts_scope_start_item_trivia_in_blank_comment_attribute_order() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "mod documented {\n    // documentation follows comments\n    #[derive(Clone)]\n    struct Only;\n}\n\
         mod plain {\n    struct Only;\n}\n\
         mod inner_attribute {\n    #![cfg_attr(\n        any(),\n        // This comment belongs to the inner attribute.\n        allow(dead_code)\n    )]\n    #[derive(Clone)]\n    struct Only;\n}\n\
         mod use_boundary {\n    use core::fmt::Debug;\n    #[derive(Clone)]\n    // This is after the item's attribute.\n    struct After;\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert!(
        rule_diagnostics(&output, "item_trivia_order").is_empty(),
        "{}",
        output.stdout
    );
}

#[test]
fn ignores_inner_doc_comments_at_crate_and_inline_module_scope_starts() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        r#"//! Crate-level line documentation.

/*! Crate-level block documentation.

   This blank line belongs to the block comment.
*/

mod documented {
    //! Module-level line documentation.

    /*! Module-level block documentation.

       This blank line belongs to the block comment.
    */

    #[derive(Clone)]
    struct Only;
}
"#,
    );

    let output = fixture.run(&["--format", "json"]);

    assert!(
        rule_diagnostics(&output, "item_trivia_order").is_empty(),
        "{}",
        output.stdout
    );
}

#[test]
fn keeps_outer_doc_comments_in_scope_start_separator_order() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "mod line_doc {\n    /// Outer line documentation.\n\n    struct Only;\n}\n\
        mod block_doc {\n    /** Outer block documentation. */\n\n    struct Only;\n}\n";
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "item_trivia_order");

    assert_eq!(diagnostics.len(), 2, "{}", output.stdout);
    assert!(diagnostics
        .iter()
        .all(|diagnostic| diagnostic_excerpt(source, diagnostic).is_empty()));
}

#[test]
fn keeps_multiline_doc_comment_contents_out_of_blank_line_counts() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "struct First;\n/** Outer documentation.\n\n    This blank line belongs to the comment.\n*/\n\nstruct Second;\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert!(
        rule_diagnostics(&output, "item_spacing").is_empty(),
        "{}",
        output.stdout
    );
}

#[test]
fn reports_scope_start_trivia_in_a_single_block_item() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "fn body() {\n    #[derive(Clone)]\n    /// Documentation follows an outer attribute.\n    #[repr(C)]\n    struct Only;\n}\n";
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "item_trivia_order");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(
        diagnostic_excerpt(source, &diagnostics[0]),
        "/// Documentation follows an outer attribute."
    );
}

#[test]
fn rejects_the_legacy_item_trivia_order_rule_id() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "struct Only;\n");

    let cli = fixture.run(&[
        "--format",
        "json",
        "--disable-rule",
        "sibling_item_trivia_order",
    ]);
    let cli_report = from_str::<Value>(&cli.stdout).expect("旧 CLI 规则 ID 错误 JSON");
    assert_eq!(cli.status, 2, "{}", cli.stdout);
    assert_eq!(cli_report["diagnostics"][0]["tool_error"], "arguments");

    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[rules.sibling_item_trivia_order]\nenabled = false\n",
    );
    let config = fixture.run(&["--format", "json"]);
    let config_report = from_str::<Value>(&config.stdout).expect("旧配置规则 ID 错误 JSON");
    assert_eq!(config.status, 2, "{}", config.stdout);
    assert_eq!(
        config_report["diagnostics"][0]["tool_error"],
        "configuration"
    );
}

#[test]
fn cfg_disabled_sibling_items_remain_boundaries_for_trivia_order() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "struct Before;\n// comment before disabled item\n\n#[cfg(any())]\nstruct Disabled;\n#[derive(Clone)]\n// comment after disabled item\nstruct After;\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert!(
        rule_diagnostics(&output, "item_trivia_order").is_empty(),
        "{}",
        output.stdout
    );
}

#[test]
fn non_item_scope_children_break_sibling_item_pairs() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "mod use_boundary {\n    struct Before;\n    use core::fmt::Debug;\n    // comment after the use\n\n    struct After;\n}\n\
        fn statement_boundary() {\n    struct Before;\n    let boundary = ();\n    #[derive(Clone)]\n    // late comment\n    struct After;\n    let _ = boundary;\n}\n\
        mod macro_item {\n    unknown_macro!();\n    #[derive(Clone)]\n    // late macro comment\n    struct After;\n}\n\
        mod macro_payload {\n    unknown_payload! {\n        fn hidden() {\n            struct Before;\n            #[derive(Clone)]\n            // payload comment\n            struct After;\n        }\n    }\n}\n";
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "item_trivia_order");
    let excerpts = diagnostics
        .iter()
        .map(|diagnostic| diagnostic_excerpt(source, diagnostic))
        .collect::<Vec<_>>();

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(excerpts, ["// late macro comment"]);
}

#[test]
fn skips_provably_exclusive_cfg_siblings_but_checks_unknown_compatible_siblings() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "#[cfg(custom_flag)]\nstruct ExclusiveBefore;\n#[cfg(not(custom_flag))]\n// late exclusive comment\nstruct ExclusiveAfter;\n\
        #[cfg(unknown_left)]\nstruct UnknownBefore;\n#[cfg(unknown_right)]\n// late unknown comment\nstruct UnknownAfter;\n";
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "item_trivia_order");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(
        diagnostic_excerpt(source, &diagnostics[0]),
        "// late unknown comment"
    );
}

#[test]
fn projects_cfg_select_siblings_without_visiting_ordinary_macro_payloads() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "core::cfg_select! {\n    true => {\n        struct SelectedBefore;\n        #[doc = \"selected\"]\n        // late selected comment\n        struct SelectedAfter;\n        trait SelectedContract {\n            fn first();\n            #[doc = \"selected method\"]\n            // late selected method comment\n            fn second();\n        }\n    }\n    false => {\n        struct InactiveBefore;\n        #[doc = \"inactive\"]\n        // late inactive comment\n        struct InactiveAfter;\n        trait InactiveContract {\n            fn first();\n            #[doc = \"inactive method\"]\n            // late inactive method comment\n            fn second();\n        }\n    }\n}\n\
        macro_payload! {\n    fn hidden() {\n        struct Before;\n        #[derive(Clone)]\n        // ordinary macro payload comment\n        struct After;\n    }\n}\n";
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "item_trivia_order");

    assert_eq!(diagnostics.len(), 2, "{}", output.stdout);
    assert_eq!(
        diagnostics
            .iter()
            .map(|diagnostic| diagnostic_excerpt(source, diagnostic))
            .collect::<Vec<_>>(),
        [
            "// late selected comment",
            "// late selected method comment"
        ]
    );
}

#[test]
fn activates_renamed_optional_dependencies_only_when_requested() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\nmembers = [\"dep\"]\nresolver = \"2\"\n\n[dependencies]\nlocal_alias = { package = \"local-dep\", path = \"dep\", optional = true }\n",
    );
    fixture.write(
        "src/lib.rs",
        "#[cfg(feature = \"local_alias\")]\nmod enabled;\n",
    );
    fixture.write("src/enabled.rs", "pub fn enabled_only() {}\n");
    fixture.write(
        "dep/Cargo.toml",
        "[package]\nname = \"local-dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write("dep/src/lib.rs", "pub fn dependency() {}\n");

    let disabled = fixture.run(&["--format", "json", "--package", "app"]);
    let enabled = fixture.run(&[
        "--format",
        "json",
        "--package",
        "app",
        "--features",
        "app/local_alias",
    ]);
    assert_eq!(disabled.status, 0, "{}", disabled.stderr);
    assert!(!disabled.stdout.contains("enabled.rs"));
    assert_eq!(enabled.status, 1, "{}", enabled.stderr);
    assert!(enabled.stdout.contains("enabled.rs"));
    assert!(enabled.has_rule("child_public_free_functions"));
}

#[test]
fn resolves_path_attributes_relative_to_the_current_source_file() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "mod parent;\n");
    fixture.write("src/parent.rs", "#[path = \"a.rs\"] mod child;\n");
    fixture.write("src/a.rs", "fn source_file_sibling() {}\n");
    fixture.write("src/parent/a.rs", "fn module_directory_child() {}\n");

    let snapshot = analyze_fixture(&fixture);
    let child = snapshot
        .modules()
        .iter()
        .find(|module| module.namespace() == ["parent", "child"])
        .expect("path 属性指定的子模块");

    assert_eq!(child.file_path(), fixture.root.join("src/a.rs"));
}

#[test]
fn resolves_root_path_attributes_from_a_custom_root_file() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &format!(
            "{}\n[lib]\npath = \"src/custom_root.rs\"\n",
            package_manifest("sample")
        ),
    );
    fixture.write(
        "src/custom_root.rs",
        "#[path = \"selected.rs\"] mod child;\n",
    );
    fixture.write("src/selected.rs", "fn selected_from_root_directory() {}\n");
    fixture.write(
        "src/custom_root/selected.rs",
        "fn legacy_root_directory() {}\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let child = snapshot
        .modules()
        .iter()
        .find(|module| module.namespace() == ["child"])
        .expect("自定义 crate root 的 path 模块");

    assert_eq!(child.file_path(), fixture.root.join("src/selected.rs"));
}

#[test]
fn resolves_cfg_attr_paths_from_the_source_file_directory() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nselected = []\n",
    );
    fixture.write("src/lib.rs", "#[path = \"outer.rs\"] mod outer;\n");
    fixture.write(
        "src/outer.rs",
        "#[cfg_attr(feature = \"selected\", path = \"children/selected.rs\" /* 忽略注释中的分隔符 / Delimiters in this comment are ignored, ) */)]\nmod logical;\n",
    );
    fixture.write("src/logical.rs", "pub fn default_path() {}\n");
    fixture.write("src/outer/logical.rs", "pub fn legacy_path() {}\n");
    fixture.write("src/children/selected.rs", "pub fn selected_path() {}\n");

    let default_path = fixture.run(&["--format", "json"]);
    let selected_path = fixture.run(&["--format", "json", "--features", "selected"]);
    assert_eq!(default_path.status, 1, "{}", default_path.stderr);
    assert!(default_path.stdout.contains("src/logical.rs"));
    assert!(!default_path.stdout.contains("src/outer/logical.rs"));
    assert!(default_path.stdout.contains("crate::outer::logical"));
    assert_eq!(
        selected_path.status, 1,
        "{} {}",
        selected_path.stderr, selected_path.stdout
    );
    assert!(selected_path.stdout.contains("src/children/selected.rs"));
    assert!(selected_path.stdout.contains("crate::outer::logical"));
    assert!(!selected_path.stdout.contains("missing_module"));
}

#[test]
fn resolves_inline_path_modules_from_the_declared_directory() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "#[path = \"thread_files\"] mod thread { #[path = \"tls.rs\"] mod local_data; mod child; }\n#[cfg_attr(all(), path = \"configured_files\")] mod configured { mod child; }\n",
    );
    fixture.write("src/thread_files/tls.rs", "fn selected_tls() {}\n");
    fixture.write("src/thread_files/child.rs", "fn selected_child() {}\n");
    fixture.write("src/thread/tls.rs", "fn legacy_tls() {}\n");
    fixture.write("src/thread/child.rs", "fn legacy_child() {}\n");
    fixture.write(
        "src/configured_files/child.rs",
        "fn selected_configured_child() {}\n",
    );
    fixture.write(
        "src/configured/child.rs",
        "fn legacy_configured_child() {}\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let local_data = snapshot
        .modules()
        .iter()
        .find(|module| module.namespace() == ["thread", "local_data"])
        .expect("inline path 中的显式外部模块");
    let child = snapshot
        .modules()
        .iter()
        .find(|module| module.namespace() == ["thread", "child"])
        .expect("inline path 中的默认外部模块");
    let configured_child = snapshot
        .modules()
        .iter()
        .find(|module| module.namespace() == ["configured", "child"])
        .expect("cfg_attr inline path 中的默认外部模块");

    assert_eq!(
        local_data.file_path(),
        fixture.root.join("src/thread_files/tls.rs")
    );
    assert_eq!(
        child.file_path(),
        fixture.root.join("src/thread_files/child.rs")
    );
    assert_eq!(
        configured_child.file_path(),
        fixture.root.join("src/configured_files/child.rs")
    );
}

#[test]
fn resolves_inline_block_path_from_a_regular_source_file_module_directory() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "mod regular;\n");
    fixture.write(
        "src/regular.rs",
        "mod inner { #[path = \"selected.rs\"] mod leaf; }\n",
    );
    fixture.write(
        "src/regular/inner/selected.rs",
        "fn selected_from_inline_module_directory() {}\n",
    );
    fixture.write(
        "src/regular/selected.rs",
        "fn legacy_source_file_directory() {}\n",
    );
    fixture.write(
        "src/regular/inner/leaf/selected.rs",
        "fn legacy_leaf_module_directory() {}\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let leaf = snapshot
        .modules()
        .iter()
        .find(|module| module.namespace() == ["regular", "inner", "leaf"])
        .expect("普通 .rs 文件中 inline 块内的显式 path 模块");

    assert_eq!(
        leaf.file_path(),
        fixture.root.join("src/regular/inner/selected.rs")
    );
}

#[test]
fn resolves_default_module_directories_from_each_module_source_kind() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "mod regular;\nmod grouped;\n#[path = \"named.rs\"] mod logical;\n#[path = \"same.rs\"] mod same;\n");
    fixture.write("src/regular.rs", "mod child;\nmod inline { mod nested; }\n");
    fixture.write("src/regular/child.rs", "fn regular_child() {}\n");
    fixture.write("src/regular/inline/nested.rs", "fn inline_child() {}\n");
    fixture.write("src/grouped/mod.rs", "mod child;\n");
    fixture.write("src/grouped/child.rs", "fn grouped_child() {}\n");
    fixture.write(
        "src/grouped/grouped/child.rs",
        "fn legacy_grouped_child() {}\n",
    );
    fixture.write("src/named.rs", "mod child;\n");
    fixture.write("src/same.rs", "mod child;\n");
    fixture.write("src/child.rs", "fn path_loaded_child() {}\n");
    fixture.write("src/logical/child.rs", "fn legacy_logical_child() {}\n");
    fixture.write("src/same/child.rs", "fn legacy_same_child() {}\n");

    let snapshot = analyze_fixture(&fixture);
    let expected = [
        ModulePathExpectation {
            parent: "regular",
            child: "child",
            path: "src/regular/child.rs",
        },
        ModulePathExpectation {
            parent: "regular",
            child: "inline::nested",
            path: "src/regular/inline/nested.rs",
        },
        ModulePathExpectation {
            parent: "grouped",
            child: "child",
            path: "src/grouped/child.rs",
        },
        ModulePathExpectation {
            parent: "logical",
            child: "child",
            path: "src/child.rs",
        },
        ModulePathExpectation {
            parent: "same",
            child: "child",
            path: "src/child.rs",
        },
    ];
    for expectation in expected {
        let namespace = format!("{}::{}", expectation.parent, expectation.child);
        let module = snapshot
            .modules()
            .iter()
            .find(|module| module.namespace().join("::") == namespace)
            .unwrap_or_else(|| panic!("模块 {namespace}"));
        assert_eq!(module.file_path(), fixture.root.join(expectation.path));
    }
}

#[test]
fn unknown_inline_path_does_not_guess_but_absolute_paths_restore_context() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let absolute_file = fixture.root.join("absolute/selected.rs");
    let absolute_file_literal = format!("{absolute_file:?}");
    fixture.write(
        "src/lib.rs",
        &format!(
            "#[cfg_attr(mystery_path, path = \"unknown_dir\")] mod dynamic {{ mod guessed; #[path = {absolute_file_literal}] mod recovered; }}\n"
        ),
    );
    fixture.write("src/unknown_dir/guessed.rs", "fn guessed_from_path() {}\n");
    fixture.write("src/dynamic/guessed.rs", "fn guessed_from_name() {}\n");
    fixture.write("absolute/selected.rs", "mod restored;\n");
    fixture.write(
        "absolute/restored.rs",
        "fn restored_from_absolute_path() {}\n",
    );

    let snapshot = analyze_fixture(&fixture);
    assert!(snapshot.status().is_partial());
    assert!(snapshot
        .modules()
        .iter()
        .any(|module| module.namespace() == ["dynamic"]));
    assert!(snapshot
        .modules()
        .iter()
        .any(|module| module.namespace() == ["dynamic", "recovered"]
            && module.file_path() == absolute_file));
    assert!(snapshot
        .modules()
        .iter()
        .any(|module| module.namespace() == ["dynamic", "recovered", "restored"]));
    assert!(!snapshot
        .modules()
        .iter()
        .any(|module| module.namespace() == ["dynamic", "guessed"]));
    assert!(!snapshot.diagnostics().iter().any(|diagnostic| matches!(
        diagnostic.kind(),
        DiagnosticKind::Analysis(AnalysisIssueKind::MissingModule)
    )));
    assert!(snapshot.diagnostics().iter().any(|diagnostic| matches!(
        diagnostic.kind(),
        DiagnosticKind::Analysis(AnalysisIssueKind::UnknownCfg)
    )));
}

#[test]
fn resolves_keyword_named_dependency_aliases_with_raw_identifiers() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\nmembers = [\"dep\"]\nresolver = \"2\"\n\n[dependencies]\ntype = { package = \"dep-package\", path = \"dep\" }\n",
    );
    fixture.write("src/lib.rs", "fn direct() { let _ = r#type::Thing; }\n");
    fixture.write(
        "dep/Cargo.toml",
        "[package]\nname = \"dep-package\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write("dep/src/lib.rs", "pub struct Thing;\n");

    let direct = fixture.run(&["--format", "json", "--package", "app"]);
    fixture.write(
        "src/lib.rs",
        "use r#type::Thing;\nfn imported() { let _ = Thing; }\n",
    );
    let imported = fixture.run(&["--format", "json", "--package", "app"]);
    assert_eq!(direct.status, 1, "{}", direct.stderr);
    assert!(direct.has_rule("no_inline_qualified_path"));
    assert_eq!(imported.status, 0, "{}", imported.stderr);
    assert!(!imported.has_rule("no_inline_qualified_path"));
}

#[test]
fn classifies_trait_impl_locality_by_resolved_trait_and_target_ownership() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\nmembers = [\"vendor\"]\nresolver = \"2\"\n\n[dependencies]\nvendor = { path = \"vendor\" }\n",
    );
    fixture.write(
        "src/lib.rs",
        "pub trait Local {}\npub struct LocalType;\nimpl Local for LocalType {}\nimpl Clone for LocalType {}\nimpl std::fmt::Debug for LocalType {}\n\npub mod sibling {\n    pub trait Shared {}\n    pub struct Remote;\n}\n\npub mod child {\n    use crate::sibling::Shared as SharedAlias;\n    use vendor::External as ExternalTraitAlias;\n    pub struct LocalChild;\n    impl SharedAlias for LocalChild {}\n    impl crate::Local for LocalChild {}\n    impl ExternalTraitAlias for LocalChild {}\n}\n\nmod inline { pub struct InlineType; }\nimpl Local for inline::InlineType {}\nimpl Local for sibling::Remote {}\n\ntype ExternalVec = std::vec::Vec<u8>;\nimpl Local for ExternalVec {}\ntype LocalAlias = LocalType;\nimpl Local for LocalAlias {}\ntype RemoteAliasLayer = sibling::Remote;\ntype RemoteAlias = RemoteAliasLayer;\nimpl Local for RemoteAlias {}\n\nimpl vendor::External for LocalType {}\nimpl Local for vendor::Thing {}\nimpl missing::Trait for LocalType {}\nimpl Local for missing::Target {}\n\npub mod prelude_types {\n    pub trait Local {}\n    impl Local for Vec<u8> {}\n    impl Local for String {}\n    impl Local for u32 {}\n    impl Local for () {}\n    impl Local for [u8; 4] {}\n}\n\n#[cfg(feature = \"enabled\")]\npub trait Conditional {}\n#[cfg(not(feature = \"enabled\"))]\nimpl Conditional for LocalType {}\n#[cfg(feature = \"enabled\")]\npub struct GatedType;\n#[cfg(not(feature = \"enabled\"))]\nimpl Local for GatedType {}\n",
    );
    fixture.write(
        "vendor/Cargo.toml",
        "[package]\nname = \"vendor\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "vendor/src/lib.rs",
        "pub trait External {}\npub struct Thing;\n",
    );

    let output = fixture.run(&["--format", "json", "--package", "app"]);
    assert_eq!(output.status, 1, "{}", output.stderr);
    let locality = rule_diagnostics(&output, "trait_impl_locality");
    assert_eq!(locality.len(), 3, "{}", output.stdout);
    assert!(rule_diagnostics(&output, "impl_locality").is_empty());
    assert_eq!(
        locality
            .iter()
            .filter(|diagnostic| {
                diagnostic_message(diagnostic).contains("outside the current module scope")
            })
            .count(),
        3
    );
    assert!(locality
        .iter()
        .all(|diagnostic| diagnostic_message(diagnostic).contains("target")));
    assert!(output
        .stdout
        .contains("Could not resolve the trait ownership"));
    assert!(output
        .stdout
        .contains("Could not resolve the type ownership"));
    assert!(output.stdout.contains("\"status\":\"partial\""));
    assert!(!output.stdout.contains("impl trait Conditional"));
    assert!(!output.stdout.contains("impl target GatedType"));
}

#[test]
fn preserves_standard_trait_identity_across_prelude_paths_and_aliases() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "src/lib.rs",
        "use core::convert::From as CoreFrom;\nuse std::convert::From as StdFrom;\npub struct Source;\npub struct Target;\nimpl From<Source> for Target {}\nimpl core::convert::From<Source> for Target {}\nimpl std::convert::From<Source> for Target {}\nimpl CoreFrom<Source> for Target {}\nimpl StdFrom<Source> for Target {}\n",
    );
    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo 元数据");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, true))
            .with_current_directory(fixture.root.clone()),
    )
    .expect("选择 package 与 target");
    let package = project.packages().first().expect("选中的 package");
    let snapshot = ProjectAnalyzer::analyze(AnalysisRequest::new(package)).expect("分析 target");
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate 根模块");
    let paths = [
        vec!["From".to_owned()],
        vec!["core".to_owned(), "convert".to_owned(), "From".to_owned()],
        vec!["std".to_owned(), "convert".to_owned(), "From".to_owned()],
        vec!["CoreFrom".to_owned()],
        vec!["StdFrom".to_owned()],
    ];
    let resolutions = paths
        .iter()
        .map(|path| snapshot.symbols().resolve_path(module, path))
        .collect::<Vec<_>>();
    let identities = resolutions
        .iter()
        .map(|resolution| {
            resolution
                .external_item_identity()
                .expect("catalog identity")
        })
        .collect::<Vec<_>>();

    assert!(identities
        .iter()
        .all(|identity| identity.canonical_path() == "core::convert::From"));
    assert!(identities
        .iter()
        .all(|identity| identity.kind() == ExternalItemKind::Trait));
    assert_eq!(
        resolutions[0].external_item_source(),
        Some(ExternalItemSource::ImplicitPrelude)
    );
    assert_eq!(
        resolutions[1].external_item_source(),
        Some(ExternalItemSource::ExplicitPath)
    );
    assert_eq!(
        resolutions[2].external_item_source(),
        Some(ExternalItemSource::ExplicitPath)
    );
    assert_eq!(
        resolutions[3].external_item_source(),
        Some(ExternalItemSource::UseAlias)
    );
    assert_eq!(
        resolutions[4].external_item_source(),
        Some(ExternalItemSource::UseAlias)
    );
}

#[test]
fn resolves_debug_and_hash_from_the_implicit_prelude() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "pub struct Target;\n\nimpl Debug for Target {}\n\nimpl Hash for Target {}\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let report = from_str::<Value>(&output.stdout).expect("JSON 报告");
    let diagnostics = report["diagnostics"].as_array().expect("诊断数组");

    assert!(
        diagnostics
            .iter()
            .all(|diagnostic| diagnostic["analysis_issue"] != "parser_coverage"),
        "{}",
        output.stdout
    );
}

#[test]
fn warns_when_known_standard_non_traits_appear_in_impl_trait_positions() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "use core::option::Option as Maybe;\npub struct Target;\nimpl Option for Target {}\nimpl Some for Target {}\nimpl std::option::Option for Target {}\nimpl Maybe for Target {}\npub mod local {\n    pub trait Option {}\n    pub struct Target;\n    impl Option for Target {}\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = from_str::<Value>(&output.stdout).expect("JSON 报告")["diagnostics"]
        .as_array()
        .expect("诊断数组")
        .iter()
        .filter(|diagnostic| {
            diagnostic["analysis_issue"] == "parser_coverage"
                && message_contains_either(
                    diagnostic,
                    "Could not resolve the trait ownership",
                    "无法解析 impl trait",
                )
        })
        .cloned()
        .collect::<Vec<_>>();

    assert_eq!(diagnostics.len(), 4, "{}", output.stdout);
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic["start"]["line"] == 3));
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic["start"]["line"] == 4));
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic["start"]["line"] == 5));
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic["start"]["line"] == 6));
}

#[test]
fn applies_no_implicit_prelude_to_modules_and_descendants_only() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "pub struct Root;\nimpl Clone for Root {}\nuse core::clone::Clone;\n#[no_implicit_prelude]\nmod blocked {\n    pub struct Target;\n    impl Clone for Target {}\n    impl core::clone::Clone for Target {}\n    impl std::fmt::Debug for Target {}\n    impl super::Clone for Target {}\n    impl Debug for Target {}\n    mod nested {\n        pub struct Target;\n        impl Clone for Target {}\n        impl Debug for Target {}\n    }\n}\nmod sibling {\n    pub struct Target;\n    impl Clone for Target {}\n}\n#[no_implicit_prelude]\nmod explicit {\n    extern crate core;\n    use core::clone::Clone;\n    pub struct Target;\n    impl Clone for Target {}\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = from_str::<Value>(&output.stdout).expect("JSON 报告")["diagnostics"]
        .as_array()
        .expect("诊断数组")
        .iter()
        .filter(|diagnostic| {
            diagnostic["analysis_issue"] == "parser_coverage"
                && message_contains_either(
                    diagnostic,
                    "Could not resolve the trait ownership",
                    "无法解析 impl trait",
                )
        })
        .cloned()
        .collect::<Vec<_>>();

    assert_eq!(diagnostics.len(), 4, "{}", output.stdout);
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic["start"]["line"] == 8));
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic["start"]["line"] == 11));
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic["start"]["line"] == 9));
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic["start"]["line"] == 15));
}

#[test]
fn applies_cfg_attr_no_std_and_edition_specific_preludes() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[features]\nno_std_mode = []\n",
    );
    fixture.write(
        "src/lib.rs",
        "#![cfg_attr(feature = \"no_std_mode\", no_std)]\npub struct Target;\nimpl From<Target> for Target {}\nimpl Future for Target {}\nimpl Vec for Target {}\n",
    );
    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo 元数据");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), true, false))
            .with_current_directory(fixture.root.clone()),
    )
    .expect("选择 package 与 target");
    let package = project.packages().first().expect("选中的 package");
    let snapshot = ProjectAnalyzer::analyze(AnalysisRequest::new(package)).expect("分析 target");
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate 根模块");
    let symbols = snapshot.symbols();
    let from = symbols.resolve_path(module, &["From".to_owned()]);
    let future = symbols.resolve_path(module, &["Future".to_owned()]);
    let vector = symbols.resolve_path(module, &["Vec".to_owned()]);

    assert_eq!(
        from.external_item_identity()
            .expect("core prelude From")
            .canonical_path(),
        "core::convert::From"
    );
    assert_eq!(
        future
            .external_item_identity()
            .expect("core 2024 prelude Future")
            .canonical_path(),
        "core::future::Future"
    );
    assert_eq!(vector.kind(), PathResolutionKind::Unresolved);

    for edition in ["2015", "2018", "2021", "2024"] {
        let edition_fixture = Fixture::new();
        edition_fixture.write(
            "Cargo.toml",
            &format!(
                "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n"
            ),
        );
        edition_fixture.write("src/lib.rs", "pub struct Target;\n");
        let discovery = CargoProjectLoader::discover(CargoDiscoveryRequest::new(
            edition_fixture.root.join("Cargo.toml"),
        ))
        .expect("Cargo 元数据");
        let project = TargetSelector::select(
            discovery,
            CargoSelection::new(FeatureSelection::new(Vec::new(), false, true))
                .with_current_directory(edition_fixture.root.clone()),
        )
        .expect("选择 package 与 target");
        let package = project.packages().first().expect("选中的 package");
        let snapshot =
            ProjectAnalyzer::analyze(AnalysisRequest::new(package)).expect("分析 target");
        let module = snapshot
            .modules()
            .iter()
            .find(|module| module.is_crate_root())
            .expect("crate 根模块");
        let future = snapshot
            .symbols()
            .resolve_path(module, &["Future".to_owned()]);
        let from_iterator = snapshot
            .symbols()
            .resolve_path(module, &["FromIterator".to_owned()]);
        let from = snapshot
            .symbols()
            .resolve_path(module, &["From".to_owned()]);
        let debug = snapshot
            .symbols()
            .resolve_path(module, &["Debug".to_owned()]);
        let hash = snapshot
            .symbols()
            .resolve_path(module, &["Hash".to_owned()]);
        let double_ended_iterator = snapshot
            .symbols()
            .resolve_path(module, &["DoubleEndedIterator".to_owned()]);

        assert_eq!(
            future.external_item_identity().is_some(),
            edition == "2024",
            "edition {edition}"
        );
        assert_eq!(
            from_iterator.external_item_identity().is_some(),
            matches!(edition, "2021" | "2024"),
            "edition {edition}"
        );
        assert!(from.external_item_identity().is_some(), "edition {edition}");
        assert_eq!(
            debug
                .external_item_identity()
                .expect("Debug prelude trait")
                .canonical_path(),
            "core::fmt::Debug",
            "edition {edition}"
        );
        assert_eq!(
            hash.external_item_identity()
                .expect("Hash prelude trait")
                .canonical_path(),
            "core::hash::Hash",
            "edition {edition}"
        );
        assert!(
            double_ended_iterator.external_item_identity().is_some(),
            "edition {edition}"
        );
    }
}

#[test]
fn checks_trait_impl_locality_by_repository_target_ownership() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "pub trait Local {}\npub mod child {\n    pub struct Target;\n    impl crate::Local for Target {}\n}\nimpl Local for child::Target {}\npub mod other {\n    pub struct Other;\n}\nimpl std::fmt::Debug for child::Target {}\nimpl std::fmt::Debug for other::Other {}\nimpl std::fmt::Debug for String {}\nimpl std::fmt::Debug for u8 {}\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 1, "{}", output.stdout);
    let locality = rule_diagnostics(&output, "trait_impl_locality");
    assert_eq!(locality.len(), 5, "{}", output.stdout);
    assert!(locality.iter().any(|diagnostic| {
        diagnostic_message(diagnostic).contains("Target")
            && diagnostic_message(diagnostic).contains("outside the current module scope")
    }));
    assert!(locality.iter().any(|diagnostic| {
        diagnostic_message(diagnostic).contains("Other")
            && diagnostic_message(diagnostic).contains("outside the current module scope")
    }));
    assert!(locality.iter().any(|diagnostic| {
        diagnostic_message(diagnostic).contains("String")
            && diagnostic_message(diagnostic).contains("outside the current module scope")
    }));
    assert!(locality
        .iter()
        .any(|diagnostic| diagnostic["start"]["line"] == 6 && diagnostic["start"]["column"] == 16));
    assert!(
        locality
            .iter()
            .any(|diagnostic| diagnostic["start"]["line"] == 10
                && diagnostic["start"]["column"] == 26)
    );
    assert!(
        locality
            .iter()
            .any(|diagnostic| diagnostic["start"]["line"] == 11
                && diagnostic["start"]["column"] == 26)
    );
    assert!(
        locality
            .iter()
            .any(|diagnostic| diagnostic["start"]["line"] == 12
                && diagnostic["start"]["column"] == 26)
    );
}

#[test]
fn resolves_blanket_impl_target_parameter_ownership() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("blanket_impl"));
    fixture.write(
        "src/lib.rs",
        "pub trait Allocate {}\npub trait Zeroed: Allocate {}\nimpl<T: Allocate + ?Sized> Zeroed for T {}\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let report = from_str::<Value>(&output.stdout).expect("JSON 报告");
    let diagnostics = report["diagnostics"].as_array().expect("诊断数组");
    assert!(!diagnostics.iter().any(|diagnostic| {
        diagnostic["analysis_issue"] == "parser_coverage"
            && diagnostic_message(diagnostic)
                == "Could not resolve the type ownership of impl target T"
    }));
    assert_ne!(report["status"], "partial");
}

#[test]
fn treats_known_generic_targets_as_nonlocal_and_keeps_unknown_types_unresolved() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("blanket_impl"));
    let source = "pub mod definitions { pub trait Local {} }\nmod implementations {\n    use crate::definitions::Local;\n    trait Bound {}\n    struct T;\n    type Identity<T> = T;\n    impl<T> Local for T {}\n    impl<T: Bound> Local for T {}\n    impl<T: Bound + ?Sized> Local for T {}\n    impl<T> Local for Box<T> {}\n    impl<T> Local for Identity<T> {}\n}\n";
    fixture.write("src/lib.rs", source);
    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[rules.child_module_line_count]\nenabled = false\n\n[rules.item_spacing]\nenabled = false\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let report = from_str::<Value>(&output.stdout).expect("JSON 报告");
    let locality = rule_diagnostics(&output, "trait_impl_locality");

    assert_eq!(locality.len(), 5, "{}", output.stdout);
    for line in 7..=11 {
        let diagnostic = locality
            .iter()
            .find(|diagnostic| diagnostic["start"]["line"] == line)
            .unwrap_or_else(|| panic!("缺少第 {line} 行的已知 target 诊断: {}", output.stdout));
        assert!(diagnostic_message(diagnostic).contains("trait definition"));
    }
    assert!(!report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|diagnostic| {
            diagnostic["analysis_issue"] == "parser_coverage"
                && diagnostic_message(diagnostic)
                    .contains("Could not resolve the type ownership of impl target")
        }));
    assert_ne!(report["status"], "partial");

    let unknown_fixture = Fixture::new();
    unknown_fixture.write("Cargo.toml", &package_manifest("unknown_impl"));
    unknown_fixture.write(
        "src/lib.rs",
        "trait Local {}\ntype Unexpandable<T> = Missing<T>;\ntrait Bound { type Assoc; }\nimpl<T> Local for Missing<T> {}\nimpl<T> Local for Unexpandable<T> {}\nimpl<T> Local for <T as Bound>::Assoc {}\nimpl<T> Local for unknown_type!() {}\n",
    );
    let unknown_output = unknown_fixture.run(&["--format", "json"]);
    let unknown_report = from_str::<Value>(&unknown_output.stdout).expect("JSON 报告");
    let unresolved_lines = unknown_report["diagnostics"]
        .as_array()
        .expect("诊断数组")
        .iter()
        .filter(|diagnostic| {
            diagnostic["analysis_issue"] == "parser_coverage"
                && diagnostic_message(diagnostic).contains("Could not resolve the type ownership")
        })
        .map(|diagnostic| diagnostic["start"]["line"].as_u64().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        unresolved_lines,
        vec![4, 5, 6, 7],
        "{}",
        unknown_output.stdout
    );
}

#[test]
fn preserves_uncovered_parameter_order_for_external_trait_impls() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\nmembers = [\"remote\"]\nresolver = \"2\"\n\n[dependencies]\nremote = { path = \"remote\" }\n",
    );
    fixture.write(
        "src/lib.rs",
        "mod implementations;\npub struct Local;\npub type Identity<T> = T;\n",
    );
    fixture.write(
        "src/implementations.rs",
        "use crate::{Identity, Local};\nuse remote::Foreign;\n\nimpl<T> Foreign<Local> for T {}\nimpl<T> Foreign<T, Local> for Vec<T> {}\nimpl<T> Foreign<Identity<T>, Local> for Vec<T> {}\n",
    );
    fixture.write(
        "remote/Cargo.toml",
        "[package]\nname = \"remote\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write("remote/src/lib.rs", "pub trait Foreign<T, U> {}\n");
    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[rules.child_module_line_count]\nenabled = false\n\n[rules.item_spacing]\nenabled = false\n",
    );

    let output = fixture.run(&["--format", "json", "--package", "app"]);
    let locality = rule_diagnostics(&output, "trait_impl_locality");

    assert_eq!(locality.len(), 3, "{}", output.stdout);
    for (line, target) in [(4, "T"), (5, "Vec<T>"), (6, "Vec<T>")] {
        let diagnostic = locality
            .iter()
            .find(|diagnostic| {
                diagnostic["path"] == "src/implementations.rs"
                    && diagnostic["start"]["line"] == line
            })
            .unwrap_or_else(|| panic!("缺少第 {line} 行的 orphan 顺序诊断: {}", output.stdout));
        assert!(diagnostic_message(diagnostic).contains(target));
    }
    assert!(!output
        .stdout
        .contains("Could not resolve the type ownership"));
}

#[test]
fn allows_only_private_inline_sealed_trait_scope_exceptions() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = r#"mod sealed { pub trait Sealed {} }
use sealed::Sealed as SealedAlias;
impl SealedAlias for String {}
mod remote_types { pub struct RemoteTarget; }
impl sealed::Sealed for remote_types::RemoteTarget {}
mod unrelated_impl {
    impl crate::sealed::Sealed for String {}
}
pub mod public_container { pub trait Sealed {} }
impl public_container::Sealed for String {}
pub(crate) mod restricted_container { pub trait Sealed {} }
impl restricted_container::Sealed for String {}
mod non_inline;
impl non_inline::Sealed for String {}
mod outer { pub mod nested { pub trait Sealed {} } }
impl outer::nested::Sealed for String {}
mod restricted_trait { pub(crate) trait Sealed {} }
impl restricted_trait::Sealed for String {}
mod other_trait { pub trait NotSealed {} }
impl other_trait::NotSealed for String {}
"#;
    fixture.write("src/lib.rs", source);
    fixture.write("src/non_inline.rs", "pub trait Sealed {}\n");
    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[rules.child_module_line_count]\nenabled = false\n\n[rules.imports_at_scope_start]\nenabled = false\n\n[rules.item_spacing]\nenabled = false\n\n[rules.no_inline_qualified_path]\nenabled = false\n\n[rules.out_of_line_modules_at_scope_start]\nenabled = false\n\n[rules.unnecessary_pub_crate]\nenabled = false\n",
    );

    let output = fixture.run(&["--format", "json"]);

    let locality = rule_diagnostics(&output, "trait_impl_locality");
    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(locality.len(), 8, "{}", output.stdout);
    let target_diagnostic = locality
        .iter()
        .find(|diagnostic| diagnostic["start"]["line"] == 5)
        .expect("sealed trait 不应隐藏本地 target 越界诊断");
    let target_path = "remote_types::RemoteTarget";
    assert!(diagnostic_message(target_diagnostic).contains("RemoteTarget"));
    assert!(diagnostic_message(target_diagnostic).contains("outside the current module scope"));
    assert_eq!(
        target_diagnostic["start"]["column"],
        source.lines().nth(4).unwrap().find(target_path).unwrap() + 1
    );
    for (line, path) in [
        (7, "crate::sealed::Sealed"),
        (10, "public_container::Sealed"),
        (12, "restricted_container::Sealed"),
        (14, "non_inline::Sealed"),
        (16, "outer::nested::Sealed"),
        (18, "restricted_trait::Sealed"),
        (20, "other_trait::NotSealed"),
    ] {
        let diagnostic = locality
            .iter()
            .find(|diagnostic| diagnostic["start"]["line"] == line)
            .unwrap_or_else(|| {
                panic!(
                    "missing locality diagnostic at line {line}: {}",
                    output.stdout
                )
            });
        let trait_name = path.rsplit("::").next().unwrap();
        assert!(diagnostic_message(diagnostic).contains("trait definition"));
        assert!(diagnostic_message(diagnostic).contains(trait_name));
        assert!(diagnostic_message(diagnostic).contains("outside the current module scope"));
        assert_eq!(
            diagnostic["start"]["column"],
            source.lines().nth(line - 1).unwrap().find(path).unwrap() + 1
        );
    }
    assert!(!locality
        .iter()
        .any(|diagnostic| diagnostic["start"]["line"] == 3));
}

struct TraitScopeCase {
    line: usize,
    column: usize,
    trait_name: &'static str,
    target_name: &'static str,
}

#[test]
fn reports_trait_scope_mismatch_for_standard_library_targets() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "#![no_std]\nextern crate alloc;\npub mod conversion {\n    pub trait EnvironmentScalar {}\n    pub trait EnvironmentSourcedValue {}\n\n    mod pipeline {\n        use alloc::string::String;\n\n        impl<T> crate::conversion::EnvironmentSourcedValue for Option<T> {}\n        impl crate::conversion::EnvironmentScalar for String {}\n        impl crate::conversion::EnvironmentScalar for bool {}\n        impl crate::conversion::EnvironmentScalar for f32 {}\n        impl crate::conversion::EnvironmentScalar for f64 {}\n    }\n}\n",
    );
    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[rules.item_spacing]\nenabled = false\n\n[rules.no_inline_qualified_path]\nenabled = false\n",
    );

    let output = fixture.run(&["--format", "json"]);

    let locality = rule_diagnostics(&output, "trait_impl_locality");
    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(locality.len(), 5, "{}", output.stdout);
    for case in [
        TraitScopeCase {
            line: 10,
            column: 17,
            trait_name: "EnvironmentSourcedValue",
            target_name: "Option<T>",
        },
        TraitScopeCase {
            line: 11,
            column: 14,
            trait_name: "EnvironmentScalar",
            target_name: "String",
        },
        TraitScopeCase {
            line: 12,
            column: 14,
            trait_name: "EnvironmentScalar",
            target_name: "bool",
        },
        TraitScopeCase {
            line: 13,
            column: 14,
            trait_name: "EnvironmentScalar",
            target_name: "f32",
        },
        TraitScopeCase {
            line: 14,
            column: 14,
            trait_name: "EnvironmentScalar",
            target_name: "f64",
        },
    ] {
        let diagnostic = locality
            .iter()
            .find(|diagnostic| diagnostic["start"]["line"] == case.line)
            .unwrap_or_else(|| {
                panic!(
                    "missing diagnostic on line {}: {}",
                    case.line, output.stdout
                )
            });
        assert!(
            diagnostic_message(diagnostic).contains(case.trait_name)
                && diagnostic_message(diagnostic).contains("trait definition")
                && diagnostic_message(diagnostic).contains(case.target_name),
            "expected the out-of-scope trait {} for target {}: {}",
            case.trait_name,
            case.target_name,
            output.stdout
        );
        assert_eq!(
            diagnostic["start"]["column"], case.column,
            "{}",
            output.stdout
        );
    }
}

#[test]
fn accepts_external_trait_impl_with_local_generic_argument() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\nmembers = [\"veloq_std\"]\nresolver = \"2\"\n\n[dependencies]\nveloq_std = { path = \"veloq_std\" }\n",
    );
    fixture.write(
        "src/lib.rs",
        "use veloq_std::result::Result as StdResult;\n\npub enum Outcome<T, E> {\n    Ok(T),\n    Err(E),\n}\n\nimpl<T, E> From<Outcome<T, E>> for StdResult<T, E> {\n    fn from(outcome: Outcome<T, E>) -> Self {\n        match outcome {\n            Outcome::Ok(value) => Self::Ok(value),\n            Outcome::Err(error) => Self::Err(error),\n        }\n    }\n}\n",
    );
    fixture.write(
        "veloq_std/Cargo.toml",
        "[package]\nname = \"veloq_std\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "veloq_std/src/lib.rs",
        "pub mod result {\n    pub type Result<T, E> = core::result::Result<T, E>;\n}\n",
    );

    let output = fixture.run(&["--format", "json", "--package", "app"]);

    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(rule_diagnostics(&output, "trait_impl_locality").is_empty());
}

#[test]
fn resolves_trait_impl_anchors_through_orphan_order_and_generic_aliases() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\nmembers = [\"remote\"]\nresolver = \"2\"\n\n[dependencies]\nremote = { path = \"remote\" }\n",
    );
    fixture.write("src/lib.rs", "mod implementations;\nmod types;\n");
    fixture.write(
        "src/types.rs",
        "pub struct Local<T>(T);\npub struct Marker;\npub type Identity<T> = T;\npub type Layer<T> = Identity<T>;\npub type Reordered<T, U> = Layer<Local<U>>;\npub type Unqualified<T> = Local<T>;\npub type Defaulted<T = Local<u8>> = Identity<T>;\npub type Unresolved<T> = Missing<T>;\npub type Cycle<T> = Cycle<T>;\npub type Pair<T> = (Local<T>, T);\npub type Generic<'a, const N: usize, T> = Local<(&'a [u8; N], T)>;\npub type AliasSelf<T> = Local<T>;\n",
    );
    let implementations = "use crate::types::{AliasSelf, Cycle, Defaulted, Generic, Identity, Layer, Local, Pair, Reordered, Unqualified, Unresolved};\nuse core::pin::Pin;\nuse remote::{Foreign, HasAssoc, NonType};\n\nimpl Foreign<Local<u8>> for Vec<u8> {}\nimpl Foreign<Vec<Local<u8>>> for Vec<u8> {}\nimpl Foreign<Box<Local<u8>>> for Vec<u8> {}\nimpl Foreign<&mut Local<u8>> for Vec<u8> {}\nimpl Foreign<()> for Box<Local<u8>> {}\nimpl Foreign<()> for Vec<Local<u8>> {}\nimpl<T> Foreign<Local<T>> for Vec<T> {}\nimpl<T> Foreign<Local<T>> for Box<T> {}\nimpl Foreign<Identity<Local<u8>>> for Vec<u8> {}\nimpl Foreign<Layer<Local<u8>>> for Vec<u8> {}\nimpl Foreign<Reordered<u8, Local<u16>>> for Vec<u8> {}\nimpl Foreign<Unqualified<Local<u8>>> for Vec<u8> {}\nimpl Foreign<Defaulted> for Vec<u8> {}\nimpl Foreign<Pin<Local<u8>>> for Vec<u8> {}\nimpl Foreign<Local<u8>> for Pin<Local<u8>> {}\nimpl<T> Foreign<Vec<T>, Local<T>> for Vec<T> {}\nimpl<T> Foreign<Box<T>, Local<T>> for Vec<T> {}\nimpl<T> Foreign<T, Local> for Vec<T> {}\nimpl Foreign<Unresolved<Local<u8>>> for Vec<u8> {}\nimpl Foreign<Identity<u8, Local<u8>>> for Vec<u8> {}\nimpl Foreign<Cycle<u8>> for Vec<u8> {}\nimpl NonType<'static, 3, Local<u8>> for Vec<u8> {}\nimpl NonType<'static, 3, Vec<Local<u8>>> for Vec<u8> {}\nimpl HasAssoc<Item = Local<u8>> for Vec<u8> {}\nimpl Foreign<(Local<u8>,)> for Vec<u8> {}\nimpl Foreign<Generic<'static, 3, u8>> for Vec<u8> {}\nimpl Foreign<Pair<u8>> for Vec<u8> {}\nimpl Foreign<()> for AliasSelf<u8> {}\nimpl Foreign<&Local<u8>> for Vec<u8> {}\n";
    fixture.write("src/implementations.rs", implementations);
    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[rules.child_module_line_count]\nenabled = false\n\n[rules.item_spacing]\nenabled = false\n",
    );
    fixture.write(
        "remote/Cargo.toml",
        "[package]\nname = \"remote\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "remote/src/lib.rs",
        "pub trait Foreign<T, U = ()> {}\npub trait NonType<'a, const N: usize, T> {}\npub trait HasAssoc { type Item; }\n",
    );

    let output = fixture.run(&["--format", "json", "--package", "app"]);

    assert_eq!(output.status, 1, "{}", output.stdout);
    let locality = rule_diagnostics(&output, "trait_impl_locality");
    assert_eq!(locality.len(), 26, "{}", output.stdout);
    for diagnostic in &locality {
        let message = diagnostic_message(diagnostic);
        assert!(
            message.contains("outside the current module scope"),
            "{message}"
        );
    }
    for line in [
        5, 7, 8, 9, 11, 13, 14, 15, 16, 17, 18, 19, 20, 26, 30, 32, 33,
    ] {
        assert!(
            locality
                .iter()
                .any(|diagnostic| diagnostic["path"] == "src/implementations.rs"
                    && diagnostic["start"]["line"] == line
                    && diagnostic_message(diagnostic).contains("Local")),
            "expected a type anchor at line {line}: {}",
            output.stdout
        );
    }
    let direct_anchor = locality
        .iter()
        .find(|diagnostic| diagnostic["start"]["line"] == 5)
        .expect("直接本地类型锚点");
    let direct_anchor_column = implementations
        .lines()
        .nth(4)
        .and_then(|line| line.find("Local"))
        .expect("impl 中的 Local")
        + 1;
    assert_eq!(
        direct_anchor["start"]["column"], direct_anchor_column,
        "{}",
        output.stdout
    );
    for (line, target) in [
        (6, "Vec"),
        (10, "Vec"),
        (12, "Box"),
        (21, "Vec"),
        (22, "Vec"),
        (27, "Vec"),
        (28, "Vec"),
        (29, "Vec"),
        (31, "Vec"),
    ] {
        assert!(
            locality
                .iter()
                .any(|diagnostic| diagnostic["path"] == "src/implementations.rs"
                    && diagnostic["start"]["line"] == line
                    && diagnostic_message(diagnostic).contains(target)),
            "expected a {target} fallback at line {line}: {}",
            output.stdout
        );
    }
    let report = from_str::<Value>(&output.stdout).expect("JSON 诊断");
    let unresolved = report["diagnostics"]
        .as_array()
        .expect("诊断数组")
        .iter()
        .filter(|diagnostic| {
            diagnostic["kind"] == "analysis"
                && diagnostic["path"] == "src/implementations.rs"
                && [23, 24, 25].contains(&diagnostic["start"]["line"].as_u64().unwrap_or(0))
        })
        .count();
    assert_eq!(unresolved, 3, "{}", output.stdout);
}

#[test]
fn skips_structural_targets_and_uses_local_trait_fallback_for_other_targets() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\nmembers = [\"vendor\"]\nresolver = \"2\"\n\n[dependencies]\nvendor = { path = \"vendor\" }\n",
    );
    fixture.write(
        "src/lib.rs",
        "type ExternalLayer = std::vec::Vec<u8>;\ntype ExternalAlias = ExternalLayer;\ntype PrimitiveLayer = u32;\ntype PrimitiveAlias = PrimitiveLayer;\npub mod traits {\n    pub trait Local {}\n    impl Local for vendor::Thing {}\n    impl Local for Vec<u8> {}\n    impl Local for String {}\n    impl Local for u32 {}\n    impl Local for &u8 {}\n    impl Local for *const u8 {}\n    impl Local for (u8, u8) {}\n    impl Local for [u8] {}\n    impl Local for [u8; 4] {}\n    impl Local for fn() {}\n    impl Local for ! {}\n}\npub mod elsewhere {\n    impl crate::traits::Local for vendor::Thing {}\n    impl crate::traits::Local for Vec<u8> {}\n    impl crate::traits::Local for String {}\n    impl crate::traits::Local for u32 {}\n    impl crate::traits::Local for &u8 {}\n    impl crate::traits::Local for *const u8 {}\n    impl crate::traits::Local for (u8, u8) {}\n    impl crate::traits::Local for [u8] {}\n    impl crate::traits::Local for [u8; 4] {}\n    impl crate::traits::Local for fn() {}\n    impl crate::traits::Local for ! {}\n    impl crate::traits::Local for crate::ExternalAlias {}\n    impl crate::traits::Local for crate::PrimitiveAlias {}\n}\n",
    );
    fixture.write(
        "vendor/Cargo.toml",
        "[package]\nname = \"vendor\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write("vendor/src/lib.rs", "pub struct Thing;\n");

    let output = fixture.run(&["--format", "json", "--package", "app"]);

    assert_eq!(output.status, 1, "{}", output.stderr);
    let locality = rule_diagnostics(&output, "trait_impl_locality");
    assert_eq!(locality.len(), 6, "{}", output.stdout);
    for target in [
        "vendor::Thing",
        "Vec<u8>",
        "String",
        "u32",
        "crate::ExternalAlias",
        "crate::PrimitiveAlias",
    ] {
        assert!(locality
            .iter()
            .any(|diagnostic| diagnostic_message(diagnostic).contains(target)));
    }
    for target in [
        "&u8",
        "*const u8",
        "(u8, u8)",
        "[u8]",
        "[u8; 4]",
        "fn()",
        "!",
    ] {
        assert!(!locality
            .iter()
            .any(|diagnostic| diagnostic_message(diagnostic).contains(target)));
    }
}

#[test]
fn configures_inherent_and_trait_impl_locality_independently() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "mod child;\nmod types;\n\npub trait Local {}\n\npub struct RootType;\n\nimpl types::Remote {}\n",
    );
    fixture.write(
        "src/child.rs",
        "use crate::Local;\npub struct Child;\n\nimpl Local for Child {}\n\nimpl Local for crate::RootType {}\n",
    );
    fixture.write("src/types.rs", "pub struct Remote;\n");
    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[rules.child_module_line_count]\nenabled = false\n\n[rules.no_inline_qualified_path]\nenabled = false\n",
    );

    let default = fixture.run(&["--format", "json"]);
    let inherent_disabled = fixture.run(&["--format", "json", "--disable-rule", "impl_locality"]);
    let trait_disabled =
        fixture.run(&["--format", "json", "--disable-rule", "trait_impl_locality"]);
    let inherent_warning =
        fixture.run(&["--format", "json", "--severity", "impl_locality=warning"]);
    let trait_warning = fixture.run(&[
        "--format",
        "json",
        "--severity",
        "trait_impl_locality=warning",
    ]);
    fixture.write(
        "cargo-cop.toml",
        "version = 4\n\n[rules.child_module_line_count]\nenabled = false\n\n[rules.no_inline_qualified_path]\nenabled = false\n\n[rules.impl_locality]\nenabled = false\n\n[rules.trait_impl_locality]\nseverity = \"warning\"\n",
    );
    let configured = fixture.run(&["--format", "json"]);

    assert_eq!(default.status, 1, "{}", default.stdout);
    assert_eq!(rule_diagnostics(&default, "impl_locality").len(), 1);
    assert_eq!(rule_diagnostics(&default, "trait_impl_locality").len(), 1);

    assert_eq!(inherent_disabled.status, 1, "{}", inherent_disabled.stdout);
    assert!(rule_diagnostics(&inherent_disabled, "impl_locality").is_empty());
    assert_eq!(
        rule_diagnostics(&inherent_disabled, "trait_impl_locality").len(),
        1
    );
    assert_eq!(trait_disabled.status, 1, "{}", trait_disabled.stdout);
    assert_eq!(rule_diagnostics(&trait_disabled, "impl_locality").len(), 1);
    assert!(rule_diagnostics(&trait_disabled, "trait_impl_locality").is_empty());

    assert_eq!(inherent_warning.status, 1, "{}", inherent_warning.stdout);
    assert_eq!(
        rule_diagnostics(&inherent_warning, "impl_locality")[0]["severity"],
        "warning"
    );
    assert_eq!(
        rule_diagnostics(&inherent_warning, "trait_impl_locality")[0]["severity"],
        "error"
    );
    assert_eq!(trait_warning.status, 1, "{}", trait_warning.stdout);
    assert_eq!(
        rule_diagnostics(&trait_warning, "impl_locality")[0]["severity"],
        "error"
    );
    assert_eq!(
        rule_diagnostics(&trait_warning, "trait_impl_locality")[0]["severity"],
        "warning"
    );
    assert_eq!(configured.status, 0, "{}", configured.stdout);
    assert!(rule_diagnostics(&configured, "impl_locality").is_empty());
    assert_eq!(
        rule_diagnostics(&configured, "trait_impl_locality")[0]["severity"],
        "warning"
    );
}

#[test]
fn resolves_local_types_named_like_prelude_types_before_the_prelude() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "trait Local {}\nstruct Vec<T>(T);\nstruct String;\nimpl Local for Vec<u8> {}\nimpl Local for String {}\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert!(
        rule_diagnostics(&output, "impl_locality").is_empty(),
        "{}",
        output.stdout
    );
    assert!(rule_diagnostics(&output, "trait_impl_locality").is_empty());
}

#[test]
fn isolates_test_cfg_contexts_and_deduplicates_shared_diagnostics() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "#[allow(dead_code)]\npub struct Value;\nimpl Value {}\n#[cfg(test)]\nmod tests {\n    struct TestValue;\n    impl TestValue {}\n}\n",
    );

    let output = fixture.run(&["--format", "json", "--all-targets"]);

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(
        output
            .stdout
            .matches("\"rule_id\":\"no_lint_relaxation\"")
            .count(),
        1,
        "{}",
        output.stdout
    );
    assert!(!output.stdout.contains("\"kind\":\"analysis\""));
    assert!(output.stdout.contains("\"status\":\"complete\""));
}

#[test]
fn keeps_same_named_binary_and_library_targets_separate() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "struct Shared;\n\nimpl Shared {}\n");
    fixture.write(
        "src/main.rs",
        "struct Shared;\n\nimpl Shared {}\n\nfn main() {}\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(output.stdout.contains("\"status\":\"complete\""));
    assert!(output.stdout.contains("\"diagnostics\":0"));
}

#[test]
fn marks_rule_phase_resolution_failures_as_partial() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "trait Local {}\n\nimpl Local for missing::Type {}\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(output.stdout.contains("\"status\":\"partial\""));
    assert!(output
        .stdout
        .contains("\"analysis_issue\":\"parser_coverage\""));
}

#[test]
fn counts_lines_inside_multiline_raw_string_tokens() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "mod threshold;\n");
    let mut source = (0..40)
        .map(|index| format!("fn item_{index}() {{}}\n"))
        .collect::<String>();
    source.push_str("\nconst DATA: &str = r#\"\n");
    for index in 0..29 {
        source.push_str(&format!("payload {index}\n"));
    }
    source.push_str("\"#;\n");
    fixture.write("src/threshold.rs", &source);

    let output = fixture.run(&["--format", "json", "--disable-rule", "item_spacing"]);

    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(!output.has_rule("child_module_line_count"));
}

#[test]
fn resolves_dependencies_by_build_script_target_kind() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\nbuild = \"build.rs\"\n\n[workspace]\nmembers = [\"build-dep\", \"runtime-dep\"]\nresolver = \"2\"\n\n[dependencies]\nruntime_dep = { path = \"runtime-dep\" }\n\n[build-dependencies]\nbuild_dep = { path = \"build-dep\" }\n",
    );
    fixture.write("src/lib.rs", "pub fn ready() {}\n");
    fixture.write(
        "build.rs",
        "fn main() { let _build = build_dep::Thing; let _runtime = runtime_dep::Thing; }\n",
    );
    fixture.write("build-dep/Cargo.toml", &package_manifest("build-dep"));
    fixture.write("build-dep/src/lib.rs", "pub struct Thing;\n");
    fixture.write("runtime-dep/Cargo.toml", &package_manifest("runtime-dep"));
    fixture.write("runtime-dep/src/lib.rs", "pub struct Thing;\n");

    let output = fixture.run(&["--format", "json", "--package", "app", "--all-targets"]);

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(
        output
            .stdout
            .matches("\"rule_id\":\"no_inline_qualified_path\"")
            .count(),
        1,
        "{}",
        output.stdout
    );
    assert!(output.stdout.contains("build_dep::Thing"));
    assert!(!output.stdout.contains("runtime_dep::Thing"));
}

#[test]
fn checks_spacing_inside_trait_and_impl_scopes() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "trait Contract {\n    fn first();\n    fn second();\n}\n\nstruct Service;\n\nimpl Service {\n    fn first(&self) {}\n    fn second(&self) {}\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert_eq!(
        output
            .stdout
            .matches("\"rule_id\":\"item_spacing\"")
            .count(),
        2,
        "{}",
        output.stdout
    );
}

#[test]
fn checks_public_fields_after_where_clauses() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "struct Data<T>\nwhere\n    T: Copy,\n{\n    pub value: T,\n}\nimpl<T> Data<T>\nwhere\n    T: Copy,\n{}\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(output.status, 1, "{}", output.stdout);
    assert!(output.has_rule("private_fields_for_behavior_types"));
}

#[test]
fn separates_cfg_import_groups_from_unconditional_imports() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nenabled = []\nother = []\n",
    );
    fixture.write(
        "src/lib.rs",
        "#[cfg(feature = \"enabled\")]\nuse std::fmt::Debug;\nuse std::fmt::Display;\n\n#[cfg(all(feature = \"other\"))]\nuse std::fmt::Write;\n",
    );

    let missing_separator = fixture.run(&["--format", "json", "--features", "enabled"]);
    assert_eq!(missing_separator.status, 1, "{}", missing_separator.stdout);
    assert_eq!(
        missing_separator
            .stdout
            .matches("\"rule_id\":\"use_group_spacing\"")
            .count(),
        1,
        "{}",
        missing_separator.stdout
    );

    fixture.write(
        "src/lib.rs",
        "#[cfg(feature = \"enabled\")]\nuse std::fmt::Debug;\n\nuse std::fmt::Display;\n\n#[cfg(all(feature = \"other\"))]\nuse std::fmt::Write;\n",
    );
    let separated = fixture.run(&["--format", "json", "--features", "enabled,other"]);
    assert_eq!(separated.status, 0, "{}", separated.stdout);
    assert!(!separated.has_rule("use_group_spacing"));
}

#[test]
fn treats_explicit_all_cfg_as_the_unconditional_use_group() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "use crate::Unconditional;\n#[cfg(all())]\nuse crate::ExplicitAll;\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert!(
        rule_diagnostics(&output, "use_group_spacing").is_empty(),
        "{}",
        output.stdout
    );
}

#[test]
fn ignores_comment_lines_when_counting_group_spacing() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nalpha = []\n",
    );
    fixture.write(
        "src/lib.rs",
        "#[cfg(feature = \"alpha\")]\nuse crate::Conditional;\n// This comment does not count as a blank line.\n\nuse crate::Unconditional;\n",
    );

    let output = fixture.run(&["--format", "json", "--features", "alpha"]);

    assert!(
        rule_diagnostics(&output, "use_group_spacing").is_empty(),
        "{}",
        output.stdout
    );
}

#[test]
fn skips_spacing_checks_across_target_disabled_import_groups() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "#[cfg(any(target_os = \"linux\", target_os = \"android\"))]\nuse std::fmt::Debug;\n\n#[cfg(target_os = \"windows\")]\nuse std::fmt::Display;\n\nuse std::fmt::Write;\n",
    );

    let output = fixture.run(&["--format", "json", "--target", "x86_64-unknown-linux-gnu"]);

    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(!output.has_rule("use_group_spacing"));
}

#[test]
fn skips_block_spacing_checks_across_target_disabled_import_groups() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "fn body() {\n    #[cfg(any(target_os = \"linux\", target_os = \"android\"))]\n    use std::fmt::Debug;\n\n    #[cfg(target_os = \"windows\")]\n    use std::fmt::Display;\n\n    use std::fmt::Write;\n}\n",
    );

    let output = fixture.run(&["--format", "json", "--target", "x86_64-unknown-linux-gnu"]);

    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(!output.has_rule("use_group_spacing"));
}

#[test]
fn checks_block_cfg_import_spacing_without_disabled_boundaries() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    for (separator, expected_count) in [("", 1), ("\n", 0), ("\n\n", 1)] {
        fixture.write(
            "src/lib.rs",
            &format!(
                "fn body() {{\n    #[cfg(target_os = \"linux\")]\n    use std::fmt::Debug;{separator}\n    use std::fmt::Display;\n}}\n"
            ),
        );

        let output = fixture.run(&["--format", "json", "--target", "x86_64-unknown-linux-gnu"]);
        let diagnostics = rule_diagnostics(&output, "use_group_spacing");

        assert_eq!(diagnostics.len(), expected_count, "{}", output.stdout);
        if separator == "\n\n" {
            assert!(diagnostic_message(&diagnostics[0]).contains("found 2 blank lines"));
        }
    }
}

#[test]
fn orders_module_use_groups_by_source_visibility_form() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "pub use public::A;\n\npub(crate) use restricted::B;\npub(in crate::inner) use restricted::C;\npub(in super) use restricted::D;\n\npub(super) use parent::E;\n\npub(self) use private::F;\nuse private::G;\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert!(output.status != 2, "{}", output.stdout);
    assert!(
        rule_diagnostics(&output, "use_group_spacing").is_empty(),
        "{}",
        output.stdout
    );
}

#[test]
fn classifies_spaced_and_commented_super_and_self_visibility_groups() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "mod spaced_super { pub( super ) use a::A; pub(crate) use b::B; }\nmod commented_super { pub( /* comment */ super ) use a::A; pub(crate) use b::B; }\nmod spaced_self { pub( self ) use a::A; pub(crate) use b::B; }\nmod commented_self { pub( /* comment */ self ) use a::A; pub(crate) use b::B; }\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "use_group_spacing");
    let order_errors = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic_message(diagnostic).contains("appears out of order"))
        .count();
    let spacing_errors = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic_message(diagnostic).contains("blank lines"))
        .count();

    assert!(output.status != 2, "{}", output.stdout);
    assert_eq!(order_errors, 4, "{}", output.stdout);
    assert_eq!(spacing_errors, 4, "{}", output.stdout);
}

#[test]
fn reports_visibility_inversions_and_repeated_categories_once_per_group() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "use private::First;\n\npub use public::Item;\n\npub(crate) use restricted::Item;\n\npub(super) use parent::Item;\n\nuse private::Second;\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "use_group_spacing")
        .into_iter()
        .filter(|diagnostic| diagnostic_message(diagnostic).contains("appears out of order"))
        .collect::<Vec<_>>();

    assert_eq!(diagnostics.len(), 2, "{}", output.stdout);
    assert_eq!(diagnostics[0]["start"]["line"], 3);
    assert_eq!(diagnostics[1]["start"]["line"], 9);
}

#[test]
fn non_use_nodes_break_module_use_group_runs() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "use private::Item;\nfn boundary() {}\npub use public::Item;\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert!(
        rule_diagnostics(&output, "use_group_spacing").is_empty(),
        "{}",
        output.stdout
    );
}

#[test]
fn checks_cfg_groups_in_const_and_static_initializer_blocks() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "const VALUE: () = {\n    #[cfg(target_os = \"linux\")]\n    use crate::LinuxConst;\n    use crate::AlwaysConst;\n};\n\nstatic OTHER: () = {\n    #[cfg(target_os = \"linux\")]\n    use crate::LinuxStatic;\n    use crate::AlwaysStatic;\n};\n",
    );

    let output = fixture.run(&["--format", "json", "--target", "x86_64-unknown-linux-gnu"]);
    let diagnostics = rule_diagnostics(&output, "use_group_spacing");

    assert_eq!(diagnostics.len(), 2, "{}", output.stdout);
    assert_eq!(diagnostics[0]["start"]["line"], 4);
    assert_eq!(diagnostics[1]["start"]["line"], 10);
}

#[test]
fn checks_late_block_uses_independently_of_import_position_results() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "fn body() {\n    let value = ();\n    #[cfg(unix)]\n    use crate::Unix;\n    use crate::Always;\n}\n",
    );

    let output = fixture.run(&["--format", "json", "--target", "x86_64-unknown-linux-gnu"]);

    assert_eq!(
        rule_diagnostics(&output, "use_group_spacing").len(),
        1,
        "{}",
        output.stdout
    );
    assert!(output.has_rule("imports_at_scope_start"));
}

#[test]
fn reports_repeated_available_cfg_import_groups() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nalpha = []\nbeta = []\n",
    );
    fixture.write(
        "src/lib.rs",
        "#[cfg(feature = \"alpha\")]\nuse std::fmt::Debug;\n\n#[cfg(feature = \"beta\")]\nuse std::fmt::Display;\n\n#[cfg(feature = \"alpha\")]\nuse std::fmt::Write;\n\nfn body() {\n    #[cfg(feature = \"alpha\")]\n    use std::path::Path;\n\n    #[cfg(feature = \"beta\")]\n    use std::path::PathBuf;\n\n    #[cfg(feature = \"alpha\")]\n    use std::path::Component;\n}\n",
    );

    let output = fixture.run(&["--format", "json", "--features", "alpha,beta"]);
    let split_diagnostics = rule_diagnostics(&output, "use_group_spacing")
        .into_iter()
        .filter(|diagnostic| {
            diagnostic_message(diagnostic).contains("is split by another use group")
        })
        .count();

    assert_eq!(split_diagnostics, 2, "{}", output.stdout);
}

#[test]
fn unknown_cfg_conditions_participate_in_use_grouping() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nalpha = []\n",
    );
    fixture.write(
        "src/lib.rs",
        "#[cfg(custom_flag = \"x\")]\nuse crate::First;\n\n#[cfg(feature = \"alpha\")]\nuse crate::Middle;\n\n#[cfg(custom_flag = \"x\")]\nuse crate::Last;\n",
    );

    let output = fixture.run(&["--format", "json", "--features", "alpha"]);
    let splits = rule_diagnostics(&output, "use_group_spacing")
        .into_iter()
        .filter(|diagnostic| {
            diagnostic_message(diagnostic).contains("is split by another use group")
        })
        .count();

    assert_eq!(splits, 1, "{}", output.stdout);
    assert!(output.stdout.contains("\"analysis_issue\":\"unknown_cfg\""));
}

#[test]
fn ignores_target_disabled_imports_when_checking_cfg_group_splits() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "#[cfg(target_os = \"linux\")]\nuse std::fmt::Debug;\n\n#[cfg(target_os = \"windows\")]\nuse std::fmt::Display;\n\n#[cfg(target_os = \"linux\")]\nuse core::cmp::Eq;\n\nfn body() {\n    #[cfg(target_os = \"linux\")]\n    use std::path::Path;\n\n    #[cfg(target_os = \"windows\")]\n    use std::path::PathBuf;\n\n    #[cfg(target_os = \"linux\")]\n    use core::marker::Copy;\n}\n",
    );

    let output = fixture.run(&["--format", "json", "--target", "x86_64-unknown-linux-gnu"]);

    assert_eq!(output.status, 0, "{}", output.stdout);
    assert!(!output.has_rule("use_group_spacing"));
}

#[test]
fn reports_missing_item_names_as_incomplete_syntax() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "impl {}\nstruct {}\ntrait {}\nfn () {}\n");

    let output = fixture.run(&["--format", "json", "--locale", "zh-CN"]);

    assert_eq!(output.status, 2, "{}", output.stdout);
    assert!(output.stdout.contains("\"status\":\"incomplete\""));
    assert!(output
        .stdout
        .contains("\"analysis_issue\":\"parser_coverage\""));
    assert!(has_diagnostic_message_fragment(&output, "需要名称"));
}

#[test]
fn resolves_all_features_with_optional_dependency_activation() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\nmembers = [\"dep\"]\nresolver = \"2\"\n\n[features]\ndefault = [\"base\"]\nbase = []\ninclude_dep = [\"dep:dep\", \"dep/extra\"]\n\n[dependencies]\ndep = { path = \"dep\", optional = true, default-features = false }\n",
    );
    fixture.write(
        "src/lib.rs",
        "#[cfg(feature = \"base\")]\nmod baseline;\n#[cfg(feature = \"include_dep\")]\nfn direct_dependency_path() { let _ = dep::Thing; }\n",
    );
    fixture.write("src/baseline.rs", "pub fn enabled_by_default() {}\n");
    fixture.write(
        "dep/Cargo.toml",
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nextra = []\n",
    );
    fixture.write("dep/src/lib.rs", "pub struct Thing;\n");

    let without_defaults = fixture.run(&[
        "--format",
        "json",
        "--package",
        "app",
        "--no-default-features",
    ]);
    let all_features = fixture.run(&[
        "--format",
        "json",
        "--package",
        "app",
        "--all-features",
        "--no-default-features",
    ]);

    assert_eq!(without_defaults.status, 0, "{}", without_defaults.stdout);
    assert!(!without_defaults.stdout.contains("baseline.rs"));
    assert!(!without_defaults.has_rule("no_inline_qualified_path"));
    assert_eq!(all_features.status, 1, "{}", all_features.stdout);
    assert!(all_features.stdout.contains("baseline.rs"));
    assert!(all_features.has_rule("no_inline_qualified_path"));
}

#[test]
fn reports_only_unnecessary_pub_crate_declarations() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "mod outer {\n    pub(crate) fn unused() {}\n    pub(crate) fn used_inside() {}\n    pub(crate) fn used_outside() {}\n    pub(crate) struct ApiType;\n    pub(crate) fn exposed(_: ApiType) {}\n    pub(crate) struct Owner;\n    impl Owner {\n        pub(crate) fn hidden_method() {}\n        pub(crate) fn child_method() {}\n        pub(crate) fn visible_method() {}\n    }\n    mod child { fn internal() { super::used_inside(); super::Owner::child_method(); } }\n}\nmod sibling {\n    fn call() {\n        crate::outer::used_outside();\n        let _ = crate::outer::exposed;\n        crate::outer::Owner::visible_method();\n    }\n}\nmod types { pub struct Public; }\nmod alias_scope { pub(crate) use crate::types::Public as Alias; }\nmod alias_sibling { fn parameter(_: crate::alias_scope::Alias) {} }\nmod local_alias {\n    pub(crate) use crate::types::Public as LocalAlias;\n    fn parameter(_: LocalAlias) {}\n}\n";
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "unnecessary_pub_crate");
    let names = diagnostics.iter().map(diagnostic_name).collect::<Vec<_>>();

    assert_eq!(
        names,
        [
            "unused",
            "used_inside",
            "hidden_method",
            "child_method",
            "LocalAlias"
        ],
        "{}\n{}",
        output.stdout,
        output.stderr
    );
    for diagnostic in diagnostics {
        let line = usize::try_from(diagnostic["start"]["line"].as_u64().expect("诊断起始行"))
            .expect("诊断起始行范围");
        let start = usize::try_from(diagnostic["start"]["column"].as_u64().expect("诊断起始列"))
            .expect("诊断起始列范围");
        let end = usize::try_from(diagnostic["end"]["column"].as_u64().expect("诊断结束列"))
            .expect("诊断结束列范围");
        let source_line = source.lines().nth(line - 1).expect("诊断对应源码行");
        assert_eq!(&source_line[start - 1..end - 1], "pub(crate)");
    }
    assert!(output.stdout.contains("\"status\":\"complete\""));
}

#[test]
fn keeps_candidate_visible_through_used_api_despite_unrelated_self() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &package_manifest("sample").replace("2021", "2024"),
    );
    fixture.write("src/lib.rs", "extern crate alloc;\nmod put;\n");
    fixture.write(
        "src/put.rs",
        include_str!("fixtures/put_candidate_caller.rs"),
    );
    fixture.write(
        "src/put/candidates.rs",
        include_str!("fixtures/candidates.rs"),
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "unnecessary_pub_crate");
    let reported_candidates = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic_name(diagnostic) == "Candidate")
        .collect::<Vec<_>>();

    assert!(
        reported_candidates.is_empty(),
        "Candidate was reported as unnecessary:\n{}\n{}",
        output.stdout,
        output.stderr
    );
    let reported_api = diagnostics
        .iter()
        .filter(|diagnostic| {
            matches!(
                diagnostic_name(diagnostic),
                "CandidateSelection" | "candidates"
            )
        })
        .collect::<Vec<_>>();

    assert!(
        reported_api.is_empty(),
        "The used API was not recognized:\n{}\n{}",
        output.stdout,
        output.stderr
    );
    assert!(output.stdout.contains("\"status\":\"complete\""));
}

#[test]
fn tracks_crate_visible_apis_in_control_flow_and_method_calls() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        r#"mod api {
    pub(crate) struct Runner;
    pub(crate) struct Payload;

    impl Runner {
        pub(crate) fn load(&self) -> Payload { Payload }
        pub(crate) fn create() -> Payload { Payload }
    }
}
mod client {
    use crate::api::Runner;

    fn run(runner: &Runner) {
        if true { let _ = runner.load(); }
        for _ in 0..1 { let _ = Runner::create(); }
    }
}
mod implementation_only {
    pub(crate) struct Helper;

    impl Helper {
        pub(crate) fn call(&self) {}
    }

    fn use_local(helper: &Helper) { helper.call(); }
}
"#,
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "unnecessary_pub_crate");
    let mut names = diagnostics.iter().map(diagnostic_name).collect::<Vec<_>>();
    names.sort_unstable();

    assert_eq!(names, ["Helper", "call"], "{}", output.stdout);
    assert!(output.stdout.contains("\"status\":\"complete\""));
}

#[test]
fn reports_pub_crate_constant_despite_cfg_test_macro_coverage() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &format!(
            "{}\n[[test]]\nname = \"process_regression\"\npath = \"tests/fixture_root.rs\"\n",
            package_manifest("sample")
        ),
    );
    fixture.write(
        "tests/fixture_root.rs",
        "extern crate alloc;\n#[path = \"fixtures/process_pub_crate_regression.rs\"]\nmod process;\npub struct LinuxSyscalls;\n",
    );
    fixture.write(
        "tests/fixtures/process_pub_crate_regression.rs",
        include_str!("fixtures/process_pub_crate_regression.rs"),
    );

    let output = fixture.run(&["--format", "json", "--all-targets"]);
    let diagnostics = rule_diagnostics(&output, "unnecessary_pub_crate");
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| { diagnostic_name(diagnostic) == "MAX_PROCESS_POINTERS" }),
        "{}\n{}",
        output.stdout,
        output.stderr
    );
}

#[test]
fn configures_unnecessary_pub_crate_through_config_and_cli() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write("src/lib.rs", "mod inner { pub(crate) fn unused() {} }\n");

    let default = fixture.run(&["--format", "json"]);
    let warning = fixture.run(&[
        "--format",
        "json",
        "--severity",
        "unnecessary_pub_crate=warning",
    ]);
    let disabled = fixture.run(&[
        "--format",
        "json",
        "--disable-rule",
        "unnecessary_pub_crate",
    ]);

    assert_eq!(rule_diagnostics(&default, "unnecessary_pub_crate").len(), 1);
    assert_eq!(
        rule_diagnostics(&warning, "unnecessary_pub_crate")[0]["severity"],
        "warning"
    );
    assert!(rule_diagnostics(&disabled, "unnecessary_pub_crate").is_empty());
}

#[test]
fn accounts_for_cfg_and_unknown_conditions_when_checking_pub_crate() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nenabled = []\n",
    );
    fixture.write(
        "src/lib.rs",
        "mod api {\n    #[cfg(feature = \"enabled\")]\n    pub(crate) fn inactive_outside_use() {}\n    #[cfg(mystery_cfg)]\n    pub(crate) fn uncertain() {}\n}\n#[cfg(not(feature = \"enabled\"))]\nmod inactive_user {\n    fn call() { crate::api::inactive_outside_use(); }\n}\n#[cfg(mystery_cfg)]\nmod uncertain_user {\n    fn call() { crate::api::uncertain(); }\n}\n",
    );

    let output = fixture.run(&["--format", "json", "--features", "enabled"]);
    let diagnostics = rule_diagnostics(&output, "unnecessary_pub_crate");
    let names = diagnostics.iter().map(diagnostic_name).collect::<Vec<_>>();

    assert_eq!(names, ["inactive_outside_use"], "{}", output.stdout);
}

#[test]
fn does_not_propagate_api_dependencies_across_incompatible_cfgs() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "mod api { #[cfg(custom_cfg)] pub(crate) fn expose() -> crate::types::Hidden { panic!() } }\nmod types { #[cfg(not(custom_cfg))] pub(crate) struct Hidden; }\n#[cfg(custom_cfg)] mod client { fn call() { let _ = crate::api::expose(); } }\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "unnecessary_pub_crate");
    let names = diagnostics.iter().map(diagnostic_name).collect::<Vec<_>>();

    assert_eq!(names, ["Hidden"], "{}\n{}", output.stdout, output.stderr);
    assert!(output.stdout.contains("\"status\":\"partial\""));
}

#[test]
fn skips_pub_crate_candidates_when_macro_expansion_is_unavailable() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "mod api { pub(crate) fn used_by_macro() {} }\nmacro_rules! call_api { () => { crate::api::used_by_macro() }; }\nfn invoke() { call_api!(); }\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert!(
        rule_diagnostics(&output, "unnecessary_pub_crate").is_empty(),
        "{}",
        output.stdout
    );
}

#[test]
fn local_value_binding_does_not_hide_an_imported_type_from_impl_targets() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "mod types { pub struct Target; }\nuse types::Target;\nfn build() {\n    let Target = 0;\n    impl Target {}\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert!(
        rule_diagnostics(&output, "impl_locality").is_empty(),
        "{}",
        output.stdout
    );
    assert!(
        rule_diagnostics(&output, "trait_impl_locality").is_empty(),
        "{}",
        output.stdout
    );
}

#[test]
fn expression_paths_resolve_to_value_bindings_when_a_type_has_the_same_name() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "struct Target;\nfn read() {\n    let Target = 0;\n    let _ = Target;\n}\n";
    fixture.write("src/lib.rs", source);
    let snapshot = analyze_fixture(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate 根模块");
    let start = source.find("let _ = Target").expect("表达式") + "let _ = ".len();
    let reference = snapshot
        .facts()
        .references_for_module(module)
        .find(|reference| reference.bounds() == (start..start + "Target".len()))
        .expect("表达式路径事实");

    assert_eq!(reference.namespace(), PathNamespace::Value);
    assert!(matches!(
        reference.resolution().target(),
        ResolutionTarget::LocalBinding(_)
    ));
}

#[test]
fn block_import_aliases_can_be_used_by_later_block_imports() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "mod types { pub struct Imported; }\nfn build() {\n    use crate::types as t;\n    use t::Imported;\n    impl Imported {}\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert!(
        rule_diagnostics(&output, "impl_locality").is_empty(),
        "{}",
        output.stdout
    );
    assert!(
        rule_diagnostics(&output, "trait_impl_locality").is_empty(),
        "{}",
        output.stdout
    );
}

#[test]
fn block_tuple_struct_constructor_paths_resolve_to_the_local_definition() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source =
        "fn build() {\n    struct Local(u8);\n    let _ = Local(1);\n    impl Local {}\n}\n";
    fixture.write("src/lib.rs", source);
    let snapshot = analyze_fixture(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate 根模块");
    let start = source.find("Local(1)").expect("构造器调用");
    let reference = snapshot
        .facts()
        .references_for_module(module)
        .find(|reference| reference.bounds() == (start..start + "Local".len()))
        .expect("构造器路径事实");
    let ResolutionTarget::Definition(definition) = reference.resolution().target() else {
        panic!("局部 tuple struct 应解析到定义");
    };

    assert!(snapshot
        .facts()
        .definition(*definition)
        .is_some_and(|record| {
            record
                .lexical_record()
                .is_some_and(|local| local.name() == "Local")
        }));
    assert!(snapshot.facts().has_impl_for(*definition, None));
}

#[test]
fn cfg_exclusive_block_types_each_receive_the_shared_impl_owner() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "fn build() {\n    #[cfg(custom_cfg)]\n    struct Local { pub enabled: u8 }\n    #[cfg(not(custom_cfg))]\n    struct Local { pub disabled: u8 }\n    impl Local {}\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(
        rule_diagnostics(&output, "private_fields_for_behavior_types").len(),
        2,
        "{}",
        output.stdout
    );
    assert!(
        rule_diagnostics(&output, "impl_locality").is_empty(),
        "{}",
        output.stdout
    );
}

#[test]
fn block_value_use_alias_does_not_hide_a_module_type_from_impl_targets() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "mod values { pub const Target: u8 = 0; }\nmod types { pub struct Target; }\nuse types::Target;\nfn build() {\n    use values::Target as Target;\n    impl Target {}\n}\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate 根模块");
    let implementation = snapshot
        .facts()
        .impls_for_module(module)
        .next()
        .expect("局部 impl");
    let owner = implementation.owner().expect("模块级类型 owner");
    assert!(snapshot
        .facts()
        .definition(owner)
        .is_some_and(|definition| {
            definition.kind() == SymbolKind::Struct
                && definition
                    .module_symbol()
                    .is_some_and(|symbol| symbol.namespace() == ["types"])
        }));

    let output = fixture.run(&["--format", "json"]);

    assert!(
        rule_diagnostics(&output, "impl_locality").is_empty(),
        "{}",
        output.stdout
    );
    assert!(
        rule_diagnostics(&output, "trait_impl_locality").is_empty(),
        "{}",
        output.stdout
    );
}

#[test]
fn trait_locality_checks_cfg_fallback_type_owners() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "mod remote { pub struct Target; }\nuse crate::remote::Target as Target;\nfn build() {\n    #[cfg(custom_cfg)]\n    struct Target;\n    impl core::fmt::Debug for Target {}\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(
        rule_diagnostics(&output, "trait_impl_locality").len(),
        1,
        "{}",
        output.stdout
    );
}

#[test]
fn trait_locality_checks_cfg_fallback_external_type_owners() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "use std::string::String as Target;\nfn build() {\n    #[cfg(custom_cfg)]\n    struct Target;\n    impl core::fmt::Debug for Target {}\n}\n",
    );

    let output = fixture.run(&["--format", "json"]);

    assert_eq!(
        rule_diagnostics(&output, "trait_impl_locality").len(),
        1,
        "{}",
        output.stdout
    );
}

#[test]
fn cfg_exclusive_module_types_each_receive_the_shared_impl_owner() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "#[cfg(custom_cfg)]\nstruct Foo { pub enabled: u8 }\n#[cfg(not(custom_cfg))]\nstruct Foo { pub disabled: u8 }\nimpl Foo {}\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let facts = snapshot.facts();
    let definitions = facts
        .symbols()
        .definitions()
        .iter()
        .filter(|definition| definition.name() == "Foo" && definition.kind() == SymbolKind::Struct)
        .collect::<Vec<_>>();
    assert_eq!(definitions.len(), 2);
    assert!(definitions
        .iter()
        .all(|definition| facts.has_impl_for(definition.definition_id(), None)));
    assert!(facts
        .impls_for_module(
            snapshot
                .modules()
                .iter()
                .find(|module| module.is_crate_root())
                .expect("crate 根模块"),
        )
        .all(|implementation| implementation.owner().is_none()));

    let output = fixture.run(&["--format", "json"]);
    assert_eq!(
        rule_diagnostics(&output, "private_fields_for_behavior_types").len(),
        2,
        "{}",
        output.stdout
    );
}

#[test]
fn local_enum_qualifiers_resolve_in_the_value_namespace() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "fn build() {\n    enum Local { Variant }\n    let _ = Local::Variant;\n}\n";
    fixture.write("src/lib.rs", source);

    let snapshot = analyze_fixture(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate 根模块");
    let start = source.find("Local::Variant").expect("局部 enum 值路径");
    let reference = snapshot
        .facts()
        .references_for_module(module)
        .find(|reference| reference.bounds().start == start)
        .expect("局部 enum 值路径事实");

    assert_eq!(reference.namespace(), PathNamespace::Value);
    let ResolutionTarget::Definition(definition) = reference.resolution().target() else {
        panic!("局部 enum 限定路径应解析到 enum 定义");
    };
    assert!(snapshot
        .facts()
        .definition(*definition)
        .is_some_and(|record| record.kind() == SymbolKind::Enum && record.name() == "Local"));
}

#[test]
fn local_non_type_impl_targets_resolve_as_not_applicable() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "fn build() {\n    fn Local() {}\n    impl Local {}\n}\n";
    fixture.write("src/lib.rs", source);

    let snapshot = analyze_fixture(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate 根模块");
    let start = source.rfind("Local").expect("impl 目标");
    let reference = snapshot
        .facts()
        .references_for_module(module)
        .find(|reference| {
            reference.namespace() == PathNamespace::Type && reference.bounds().start == start
        })
        .expect("impl 目标路径事实");

    assert!(matches!(
        reference.resolution().target(),
        ResolutionTarget::NonType
    ));
    let output = fixture.run(&["--format", "json"]);
    assert!(
        rule_diagnostics(&output, "impl_locality").is_empty(),
        "{}",
        output.stdout
    );
    assert!(
        rule_diagnostics(&output, "trait_impl_locality").is_empty(),
        "{}",
        output.stdout
    );
}

#[test]
fn cfg_exclusive_block_aliases_each_register_their_expanded_impl_owner() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        "pub struct First { pub first: u8 }\npub struct Second { pub second: u8 }\nfn build() {\n    #[cfg(custom_cfg)]\n    type Alias = First;\n    #[cfg(not(custom_cfg))]\n    type Alias = Second;\n    impl Alias {}\n}\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let facts = snapshot.facts();
    for (name, incompatible_condition) in [("First", "not(custom_cfg)"), ("Second", "custom_cfg")] {
        let definition = facts
            .symbols()
            .definitions()
            .iter()
            .find(|definition| definition.name() == name && definition.kind() == SymbolKind::Struct)
            .expect("模块级结构体定义");
        assert!(
            facts.has_impl_for(definition.definition_id(), None),
            "{name}"
        );
        assert!(!facts.has_impl_for(definition.definition_id(), Some(incompatible_condition)));
    }

    let output = fixture.run(&["--format", "json"]);
    assert!(
        rule_diagnostics(&output, "impl_locality").is_empty(),
        "{}",
        output.stdout
    );
    let diagnostics = rule_diagnostics(&output, "private_fields_for_behavior_types");
    assert_eq!(diagnostics.len(), 2, "{}", output.stdout);
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic["start"]["line"] == 1));
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic["start"]["line"] == 2));
}

#[test]
fn qualified_local_type_paths_do_not_resolve_to_the_first_segment() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "fn build() {\n    struct Local;\n    impl Local::Item {}\n}\n";
    fixture.write("src/lib.rs", source);

    let snapshot = analyze_fixture(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate 根模块");
    let reference = snapshot
        .facts()
        .references_for_module(module)
        .find(|reference| {
            reference.namespace() == PathNamespace::Type
                && reference
                    .segments()
                    .iter()
                    .map(String::as_str)
                    .eq(["Local", "Item"])
        })
        .expect("限定类型路径事实");

    assert_eq!(
        reference.resolution().kind(),
        PathResolutionKind::Unresolved
    );
    assert!(matches!(
        reference.resolution().target(),
        ResolutionTarget::Unresolved
    ));
    let implementation = snapshot
        .facts()
        .impls_for_module(module)
        .next()
        .expect("局部 impl 事实");
    assert!(implementation.direct_target().is_none());
    assert!(implementation.owner().is_none());

    let output = fixture.run(&["--format", "json"]);
    assert!(
        has_diagnostic_message_fragment(
            &output,
            "Could not resolve the type ownership of impl target Local::Item",
        ),
        "{}",
        output.stdout
    );
}

#[test]
fn selected_workspace_macro_exports_expand_with_provider_identity() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"base\"]\nresolver = \"2\"\n",
    );
    fixture.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nrenamed = { package = \"base\", path = \"../base\" }\n",
    );
    fixture.write(
        "app/src/lib.rs",
        "use renamed::check as imported;\nrenamed::check!(direct);\nimported!(aliased);\nimpl direct::ProviderTypeAlias {}\nimpl direct::ProviderGeneratedAlias {}\n",
    );
    fixture.write(
        "base/Cargo.toml",
        "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "base/src/lib.rs",
        "pub struct ProviderType;\nstruct ProviderPrivateType;\npub(crate) struct ProviderCrateType;\npub mod provider_scope { pub(in crate::provider_scope) struct ProviderScopedType; }\nmacro_rules! generated_type { () => { pub struct ProviderGeneratedType; }; }\ngenerated_type!();\n#[macro_export]\nmacro_rules! check { ($name:ident) => { pub mod $name { mod child; pub type ProviderTypeAlias = $crate::ProviderType; pub type ProviderGeneratedAlias = $crate::ProviderGeneratedType; pub type ProviderPrivateTypeAlias = $crate::ProviderPrivateType; pub type ProviderCrateTypeAlias = $crate::ProviderCrateType; pub type ProviderScopedTypeAlias = $crate::provider_scope::ProviderScopedType; } }; }\n",
    );
    fixture.write("app/src/direct/child.rs", "fn direct_item() {}\n");
    fixture.write("app/src/aliased/child.rs", "fn aliased_item() {}\n");

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), true, true))
            .with_workspace(true)
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select workspace packages");
    assert_eq!(project.resolver_version(), CargoResolverVersion::V2);
    assert_eq!(
        project.resolver_source(),
        CargoResolverSource::WorkspaceManifest
    );
    let plan = project.compilation_plan();
    let base_package_id = project
        .packages()
        .iter()
        .find(|package| package.name() == "base")
        .expect("base package")
        .id();
    let app_package_id = project
        .packages()
        .iter()
        .find(|package| package.name() == "app")
        .expect("app package")
        .id();
    let base_library = plan
        .units()
        .iter()
        .find(|unit| {
            unit.package_id() == base_package_id
                && unit.target_kind().iter().any(|kind| kind == "lib")
        })
        .expect("base library unit");
    let app_library = plan
        .units()
        .iter()
        .find(|unit| {
            unit.package_id() == app_package_id
                && unit.target_kind().iter().any(|kind| kind == "lib")
        })
        .expect("app library unit");
    assert!(base_library.is_provider_required());
    let topological_order = plan.topological_order().expect("acyclic unit graph");
    assert!(
        topological_order
            .iter()
            .position(|id| id == base_library.id())
            < topological_order
                .iter()
                .position(|id| id == app_library.id())
    );
    assert!(plan
        .dependency_edges()
        .iter()
        .any(|edge| edge.dependency_key() == "renamed" && edge.to().is_some()));

    let mut macro_catalog = WorkspaceMacroCatalog::default();
    for package in project.packages() {
        let provider =
            ProjectAnalyzer::analyze(AnalysisRequest::new(package).with_compilation_plan(plan))
                .expect("analyze workspace package");
        macro_catalog.merge(provider.workspace_macro_catalog());
    }
    let app = project
        .packages()
        .iter()
        .find(|package| package.name() == "app")
        .expect("app package");
    let snapshot = ProjectAnalyzer::analyze(
        AnalysisRequest::new(app)
            .with_workspace_macro_catalog(&macro_catalog)
            .with_compilation_plan(plan),
    )
    .expect("analyze app with workspace macro provider");
    let app_root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("app crate root");
    let statuses = app_root
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status().clone())
        .collect::<Vec<_>>();
    assert_eq!(statuses.len(), 2);
    assert!(
        statuses.iter().all(|status| matches!(
            status,
            MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                capture_coverage: MacroCaptureCoverage::Complete,
                ..
            })
        )),
        "{statuses:?}"
    );
    for namespace in ["direct", "aliased"] {
        let generated = snapshot
            .modules()
            .iter()
            .find(|module| {
                module
                    .namespace()
                    .first()
                    .is_some_and(|name| name == namespace)
                    && module
                        .namespace()
                        .last()
                        .is_some_and(|name| name == "child")
            })
            .unwrap_or_else(|| {
                panic!(
                    "workspace expansion loaded its real child module; diagnostics: {:?}",
                    snapshot.diagnostics()
                )
            });
        assert!(generated.expansion_origin().is_some());
        assert!(generated.declared_at().is_none());
    }
    for namespace in ["direct", "aliased"] {
        let alias_resolution = snapshot.symbols().resolve_path(
            app_root,
            &[namespace.to_owned(), "ProviderTypeAlias".to_owned()],
        );
        let ResolutionTarget::Definition(alias_id) = alias_resolution.target() else {
            panic!("workspace macro alias resolves: {alias_resolution:?}");
        };
        let alias_definition = snapshot
            .facts()
            .expansion_definition(*alias_id)
            .expect("generated alias is in the resolution overlay");
        let provider_path = alias_definition
            .module_symbol()
            .and_then(|symbol| symbol.target_path())
            .expect("generated alias retains its provider target path");
        let provider_resolution = snapshot.symbols().resolve_path(app_root, provider_path);
        let ResolutionTarget::Definition(provider_id) = provider_resolution.target() else {
            let provider_root = snapshot
                .symbols()
                .resolve_path(app_root, &provider_path[..1]);
            panic!(
                "$crate provider type resolves: path={provider_path:?}, root={provider_root:?}, resolution={provider_resolution:?}"
            );
        };
        let provider_definition = snapshot
            .facts()
            .expansion_definition(*provider_id)
            .expect("provider summary is isolated in the consumer resolution overlay");
        assert_eq!(provider_definition.name(), "ProviderType");
        assert!(provider_definition.is_resolution_overlay());
    }
    let generated_alias = snapshot.symbols().resolve_path(
        app_root,
        &["direct".to_owned(), "ProviderGeneratedAlias".to_owned()],
    );
    let ResolutionTarget::Definition(generated_alias_id) = generated_alias.target() else {
        panic!("generated provider alias resolves: {generated_alias:?}");
    };
    let generated_alias_definition = snapshot
        .facts()
        .expansion_definition(*generated_alias_id)
        .expect("generated provider alias stays in the resolution overlay");
    let generated_provider_path = generated_alias_definition
        .module_symbol()
        .and_then(|symbol| symbol.target_path())
        .expect("generated provider alias retains its $crate path");
    let generated_provider = snapshot
        .symbols()
        .resolve_path(app_root, generated_provider_path);
    let ResolutionTarget::Definition(generated_provider_id) = generated_provider.target() else {
        panic!("$crate resolves a provider generated type: {generated_provider:?}");
    };
    assert_eq!(
        snapshot
            .facts()
            .expansion_definition(*generated_provider_id)
            .expect("provider generated type is in the resolution overlay")
            .name(),
        "ProviderGeneratedType"
    );
    for namespace in ["direct", "aliased"] {
        for alias_name in [
            "ProviderPrivateTypeAlias",
            "ProviderCrateTypeAlias",
            "ProviderScopedTypeAlias",
        ] {
            let alias_path = [namespace.to_owned(), alias_name.to_owned()];
            let alias_resolution = snapshot.symbols().resolve_path(app_root, &alias_path);
            let ResolutionTarget::Definition(alias_id) = alias_resolution.target() else {
                panic!("workspace macro alias resolves: {alias_resolution:?}");
            };
            let alias_definition = snapshot
                .facts()
                .expansion_definition(*alias_id)
                .expect("generated visibility alias is in the resolution overlay");
            let provider_path = alias_definition
                .module_symbol()
                .and_then(|symbol| symbol.target_path())
                .expect("generated alias retains its provider target path");
            let provider_resolution = snapshot.symbols().resolve_path(app_root, provider_path);
            assert_eq!(
                provider_resolution.visibility(),
                VisibilityResult::Private,
                "$crate preserved provider visibility for {alias_name}: {provider_resolution:?}"
            );
        }
    }
    let provider_type = snapshot
        .facts()
        .impls_for_module(app_root)
        .find(|implementation| implementation.target().is_some())
        .and_then(|implementation| implementation.owner())
        .and_then(|definition| snapshot.facts().expansion_definition(definition))
        .expect("source impl owner resolves through the generated provider alias");
    assert_eq!(provider_type.name(), "ProviderType");
    let provider_context = app_root
        .configured_ast()
        .resolved_macros()
        .iter()
        .find_map(|resolved| resolved.binding().matcher_definition())
        .and_then(|binding| binding.provider_context())
        .expect("resolved export keeps its selected provider context");
    assert_eq!(provider_context.package_id(), base_package_id);
    assert_eq!(
        provider_context.compilation_unit_id(),
        base_library.id().as_str()
    );
    assert_eq!(provider_context.crate_root(), "base");
    assert!(provider_context.stable_identity().contains(base_package_id));

    let unselected_discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata for package selection");
    let app_only = TargetSelector::select(
        unselected_discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), true, true))
            .with_packages(vec!["app".to_owned()])
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select app package only");
    let app_snapshot = ProjectAnalyzer::analyze(
        AnalysisRequest::new(app_only.packages().first().expect("selected app"))
            .with_compilation_plan(app_only.compilation_plan()),
    )
    .expect("analyze app without selecting its provider");
    let app_root = app_snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("app crate root without provider");
    assert!(app_root
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .all(|invocation| matches!(
            invocation.input().status(),
            MacroInputParseResult::ExternalDefinitionUnavailable { dependency } if dependency == "base"
        )));
}

#[test]
fn workspace_macro_matchers_use_the_provider_edition() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"base-2021\", \"base-2024\"]\nresolver = \"2\"\n",
    );
    fixture.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nbase_2021 = { package = \"base-2021\", path = \"../base-2021\" }\nbase_2024 = { package = \"base-2024\", path = \"../base-2024\" }\n",
    );
    fixture.write(
        "app/src/lib.rs",
        "pub fn call() { base_2021::check!(_); base_2024::check!(_); }\n",
    );
    fixture.write(
        "base-2021/Cargo.toml",
        "[package]\nname = \"base-2021\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "base-2021/src/lib.rs",
        "#[macro_export]\nmacro_rules! check { ($value:expr) => {}; }\n",
    );
    fixture.write(
        "base-2024/Cargo.toml",
        "[package]\nname = \"base-2024\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    fixture.write(
        "base-2024/src/lib.rs",
        "#[macro_export]\nmacro_rules! check { ($value:expr) => {}; }\n",
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), true, true))
            .with_workspace(true)
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select workspace packages");
    let plan = project.compilation_plan();
    let mut macro_catalog = WorkspaceMacroCatalog::default();
    let mut app_snapshot = None;
    for unit_id in plan.topological_order().expect("acyclic compilation plan") {
        let unit = plan
            .units()
            .iter()
            .find(|unit| unit.id() == unit_id)
            .expect("planned unit");
        if !unit.is_scan_required() && !unit.is_provider_required() {
            continue;
        }
        let package = project
            .packages()
            .iter()
            .find(|package| package.id() == unit.package_id())
            .expect("planned package");
        let snapshot = ProjectAnalyzer::analyze(
            AnalysisRequest::new(package)
                .with_workspace_macro_catalog(&macro_catalog)
                .with_compilation_plan(plan)
                .with_compilation_unit_id(unit_id.as_str()),
        )
        .expect("analyze compilation unit");
        macro_catalog.merge(snapshot.workspace_macro_catalog());
        if package.name() == "app" && unit.is_scan_required() {
            app_snapshot = Some(snapshot);
        }
    }
    let snapshot = app_snapshot.expect("scan app unit");
    let invocations = snapshot
        .modules()
        .iter()
        .filter(|module| module.is_crate_root())
        .flat_map(|module| module.parse_output().syntax_nodes())
        .filter_map(|node| node.macro_invocation())
        .collect::<Vec<_>>();
    assert_eq!(invocations.len(), 2);
    assert!(matches!(
        invocations[0].input().status(),
        MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
            capture_coverage: MacroCaptureCoverage::Invalid,
            ..
        })
    ));
    assert!(matches!(
        invocations[1].input().status(),
        MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
            capture_coverage: MacroCaptureCoverage::Complete,
            ..
        })
    ));
}

#[test]
fn ambiguous_external_macro_imports_keep_their_identity_uncertain() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"base\", \"relay\"]\nresolver = \"2\"\n",
    );
    fixture.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nbase = { path = \"../base\" }\nrelay = { path = \"../relay\" }\n",
    );
    fixture.write(
        "app/src/lib.rs",
        "use base::check as format;\nuse relay::other as format;\npub fn call() { format!(_); }\n",
    );
    fixture.write(
        "base/Cargo.toml",
        "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "base/src/lib.rs",
        "#[macro_export]\nmacro_rules! check { ($value:expr) => {}; }\n",
    );
    fixture.write(
        "relay/Cargo.toml",
        "[package]\nname = \"relay\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "relay/src/lib.rs",
        "#[macro_export]\nmacro_rules! other { ($value:expr) => {}; }\n",
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, true))
            .with_packages(vec!["app".to_owned()])
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select app package only");
    let package = project.packages().first().expect("selected app package");
    let snapshot = ProjectAnalyzer::analyze(
        AnalysisRequest::new(package).with_compilation_plan(project.compilation_plan()),
    )
    .expect("analyze app with ambiguous macro imports");
    let invocation = snapshot
        .modules()
        .iter()
        .filter(|module| module.is_crate_root())
        .flat_map(|module| module.parse_output().syntax_nodes())
        .filter_map(|node| node.macro_invocation())
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|name| name.name() == "format")
        })
        .expect("ambiguous imported macro invocation");

    assert!(matches!(
        invocation.input().status(),
        MacroInputParseResult::ExternalIdentityUncertain { .. }
    ));
}

#[test]
fn selected_workspace_macro_use_import_binds_the_provider_matcher() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"base\"]\nresolver = \"2\"\n",
    );
    fixture.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nbase = { path = \"../base\" }\n",
    );
    fixture.write(
        "app/src/lib.rs",
        "#[macro_use]\nextern crate base;\npub fn call() { check!(fn captured() {}); }\n",
    );
    fixture.write(
        "base/Cargo.toml",
        "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "base/src/lib.rs",
        "#[macro_export]\nmacro_rules! check { ($item:item) => {}; }\n",
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), true, true))
            .with_workspace(true)
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select workspace packages");
    let plan = project.compilation_plan();
    let mut macro_catalog = WorkspaceMacroCatalog::default();
    let mut app_snapshot = None;
    for unit_id in plan.topological_order().expect("acyclic compilation plan") {
        let unit = plan
            .units()
            .iter()
            .find(|unit| unit.id() == unit_id)
            .expect("planned unit");
        if !unit.is_scan_required() && !unit.is_provider_required() {
            continue;
        }
        let package = project
            .packages()
            .iter()
            .find(|package| package.id() == unit.package_id())
            .expect("planned package");
        let snapshot = ProjectAnalyzer::analyze(
            AnalysisRequest::new(package)
                .with_workspace_macro_catalog(&macro_catalog)
                .with_compilation_plan(plan)
                .with_compilation_unit_id(unit_id.as_str()),
        )
        .expect("analyze compilation unit");
        macro_catalog.merge(snapshot.workspace_macro_catalog());
        if package.name() == "app" && unit.is_scan_required() {
            app_snapshot = Some(snapshot);
        }
    }
    let snapshot = app_snapshot.expect("scan app unit");
    let invocation = snapshot
        .modules()
        .iter()
        .filter(|module| module.is_crate_root())
        .flat_map(|module| module.parse_output().syntax_nodes())
        .filter_map(|node| node.macro_invocation())
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|name| name.name() == "check")
        })
        .expect("macro_use invocation");

    assert!(matches!(
        invocation.input().status(),
        MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
            capture_coverage: MacroCaptureCoverage::Complete,
            ..
        })
    ));
}

#[test]
fn unknown_workspace_target_dependency_keeps_provider_matcher_uncertain() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"base\"]\nresolver = \"2\"\n",
    );
    fixture.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nbase = { path = \"../base\" }\n\n[target.'cfg(cop_unknown_target)'.dependencies]\nbase_with_macro = { package = \"base\", path = \"../base\", features = [\"macro_enabled\"] }\n",
    );
    fixture.write(
        "app/src/lib.rs",
        "pub fn call() { base::check!(fn captured() {}); }\n",
    );
    fixture.write(
        "base/Cargo.toml",
        "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nmacro_enabled = []\n",
    );
    fixture.write(
        "base/src/lib.rs",
        "#[cfg(feature = \"macro_enabled\")]\n#[macro_export]\nmacro_rules! check { ($item:item) => { $item }; }\n",
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), false, true))
            .with_workspace(true)
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select workspace packages");
    let plan = project.compilation_plan();
    assert!(
        plan.dependency_edges().iter().any(|edge| {
            edge.dependency_key() == "base_with_macro"
                && edge.target_condition() == CfgDecision::Unknown
        }),
        "{:#?}",
        plan.dependency_edges()
    );
    let base = project
        .packages()
        .iter()
        .find(|package| package.name() == "base")
        .expect("base package");
    let base_unit = plan
        .units()
        .iter()
        .find(|unit| {
            unit.package_id() == base.id() && unit.target_kind().iter().any(|kind| kind == "lib")
        })
        .expect("base library unit");
    let base_context = base
        .targets()
        .iter()
        .find(|target| target.compilation_unit_id() == base_unit.id().as_str())
        .expect("base target context");
    assert!(!base_context.features().is_certain());

    let mut macro_catalog = WorkspaceMacroCatalog::default();
    for unit_id in plan.topological_order().expect("acyclic compilation plan") {
        let unit = plan
            .units()
            .iter()
            .find(|unit| unit.id() == unit_id)
            .expect("planned unit");
        let package = project
            .packages()
            .iter()
            .find(|package| package.id() == unit.package_id())
            .expect("planned package");
        let snapshot = ProjectAnalyzer::analyze(
            AnalysisRequest::new(package)
                .with_workspace_macro_catalog(&macro_catalog)
                .with_compilation_plan(plan)
                .with_compilation_unit_id(unit_id.as_str()),
        )
        .expect("analyze planned unit");
        macro_catalog.merge(snapshot.workspace_macro_catalog());
    }

    let app = project
        .packages()
        .iter()
        .find(|package| package.name() == "app")
        .expect("app package");
    let snapshot = ProjectAnalyzer::analyze(
        AnalysisRequest::new(app)
            .with_workspace_macro_catalog(&macro_catalog)
            .with_compilation_plan(plan),
    )
    .expect("analyze app with uncertain provider context");
    let invocation = snapshot
        .modules()
        .iter()
        .filter(|module| module.is_crate_root())
        .flat_map(|module| module.parse_output().syntax_nodes())
        .filter_map(|node| node.macro_invocation())
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|name| name.name() == "check")
        })
        .expect("external macro invocation");
    assert!(matches!(
        invocation.input().status(),
        MacroInputParseResult::ExternalIdentityUncertain { dependency } if dependency == "base"
    ));
}

#[test]
fn build_script_macro_dependencies_use_provider_host_units() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"base\"]\nresolver = \"2\"\n",
    );
    fixture.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\nbuild = \"build.rs\"\n\n[build-dependencies]\nbase = { path = \"../base\" }\n",
    );
    fixture.write(
        "app/build.rs",
        "fn main() { base::check!(const FROM_BUILD: u32 = 1;); }\n",
    );
    fixture.write("app/src/lib.rs", "pub fn app() {}\n");
    fixture.write(
        "base/Cargo.toml",
        "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "base/src/lib.rs",
        "#[macro_export]\nmacro_rules! check { ($item:item) => { $item }; }\n",
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), true, true))
            .with_workspace(true)
            .with_all_targets(true)
            .with_target_triples(Some(vec!["aarch64-unknown-linux-gnu".to_owned()]))
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select workspace packages");
    let plan = project.compilation_plan();
    let app = project
        .packages()
        .iter()
        .find(|package| package.name() == "app")
        .expect("app package");
    let base = project
        .packages()
        .iter()
        .find(|package| package.name() == "base")
        .expect("base package");
    let build_script = plan
        .units()
        .iter()
        .find(|unit| {
            unit.package_id() == app.id()
                && unit.target_kind().iter().any(|kind| kind == "custom-build")
        })
        .expect("build script unit");
    let base_host_library = plan
        .units()
        .iter()
        .find(|unit| {
            unit.package_id() == base.id()
                && unit.target_kind().iter().any(|kind| kind == "lib")
                && unit.uses_host_target()
        })
        .expect("host library provider unit");

    assert_eq!(
        build_script.target_triple(),
        base_host_library.target_triple()
    );
    assert_ne!(build_script.target_triple(), "aarch64-unknown-linux-gnu");
    assert!(base_host_library.is_provider_required());
    assert!(!base_host_library.is_scan_required());
    let edge = plan
        .dependency_edges()
        .iter()
        .find(|edge| edge.from() == build_script.id() && edge.dependency_key() == "base")
        .expect("build dependency edge");
    assert_eq!(edge.to(), Some(base_host_library.id()));
    let order = plan.topological_order().expect("acyclic compilation plan");
    assert!(
        order.iter().position(|unit| unit == base_host_library.id())
            < order.iter().position(|unit| unit == build_script.id())
    );

    let mut macro_catalog = WorkspaceMacroCatalog::default();
    let mut app_snapshots = Vec::new();
    for unit_id in order {
        let unit = plan
            .units()
            .iter()
            .find(|unit| unit.id() == unit_id)
            .expect("planned unit");
        if !unit.is_scan_required() && !unit.is_provider_required() {
            continue;
        }
        let package = project
            .packages()
            .iter()
            .find(|package| package.id() == unit.package_id())
            .expect("planned package");
        let snapshot = ProjectAnalyzer::analyze(
            AnalysisRequest::new(package)
                .with_workspace_macro_catalog(&macro_catalog)
                .with_compilation_plan(plan)
                .with_compilation_unit_id(unit_id.as_str()),
        )
        .expect("analyze planned unit");
        macro_catalog.merge(snapshot.workspace_macro_catalog());
        if unit.is_scan_required() && package.id() == app.id() {
            app_snapshots.push(snapshot);
        }
    }
    let snapshot = ProjectAnalyzer::aggregate(app, app_snapshots);
    let build_module = snapshot
        .modules()
        .iter()
        .find(|module| module.file_path() == fixture.root.join("app/build.rs"))
        .expect("build script module");
    let invocation = build_module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|name| name.name() == "check")
        })
        .expect("external macro invocation");
    assert!(matches!(
        invocation.input().status(),
        MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
            capture_coverage: MacroCaptureCoverage::Complete,
            ..
        })
    ));
}

#[test]
fn resolver_feature_domains_merge_host_requests_only_for_resolver_one() {
    for (resolver, target_receives_host_feature) in [("1", true), ("2", false), ("3", false)] {
        let fixture = Fixture::new();
        fixture.write(
            "Cargo.toml",
            &format!("[workspace]\nmembers = [\"app\", \"base\"]\nresolver = \"{resolver}\"\n"),
        );
        fixture.write(
            "app/Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\nbuild = \"build.rs\"\n\n[dependencies]\nbase = { path = \"../base\" }\n\n[build-dependencies]\nhost_base = { package = \"base\", path = \"../base\", features = [\"host_feature\"] }\n",
        );
        fixture.write("app/build.rs", "fn main() { host_base::check!(); }\n");
        fixture.write("app/src/lib.rs", "pub fn app() { base::check!(); }\n");
        fixture.write(
            "base/Cargo.toml",
            "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nhost_feature = []\n",
        );
        fixture.write(
            "base/src/lib.rs",
            "#[cfg(feature = \"host_feature\")]\n#[macro_export]\nmacro_rules! check { () => {}; }\n",
        );

        let discovery = CargoProjectLoader::discover(CargoDiscoveryRequest::new(
            fixture.root.join("Cargo.toml"),
        ))
        .expect("Cargo metadata");
        let project = TargetSelector::select(
            discovery,
            CargoSelection::new(FeatureSelection::new(Vec::new(), false, true))
                .with_workspace(true)
                .with_all_targets(true)
                .with_target_triples(Some(vec!["aarch64-unknown-linux-gnu".to_owned()]))
                .with_current_directory(fixture.root.clone()),
        )
        .expect("select workspace packages");
        let base = project
            .packages()
            .iter()
            .find(|package| package.name() == "base")
            .expect("base package");
        let host_unit = base
            .targets()
            .iter()
            .find(|target| {
                target.kind().iter().any(|kind| kind == "lib")
                    && target.uses_host_target()
                    && !target.cfg_test()
            })
            .expect("host provider unit");
        let target_unit = base
            .targets()
            .iter()
            .find(|target| {
                target.kind().iter().any(|kind| kind == "lib")
                    && !target.uses_host_target()
                    && target.target_triple() == "aarch64-unknown-linux-gnu"
                    && !target.cfg_test()
            })
            .expect("target library unit");

        assert!(host_unit.features().contains("host_feature"));
        assert_eq!(
            target_unit.features().contains("host_feature"),
            target_receives_host_feature,
            "resolver {resolver} feature domain",
        );
    }
}

#[test]
fn resolver_default_uses_root_package_edition_without_inferencing_virtual_members() {
    let package_fixture = Fixture::new();
    package_fixture.write(
        "Cargo.toml",
        "[package]\nname = \"root_package\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    package_fixture.write("src/lib.rs", "pub fn root() {}\n");
    let package_discovery = CargoProjectLoader::discover(CargoDiscoveryRequest::new(
        package_fixture.root.join("Cargo.toml"),
    ))
    .expect("root package metadata");
    assert_eq!(
        package_discovery.resolver_version(),
        CargoResolverVersion::V3
    );
    assert_eq!(
        package_discovery.resolver_source(),
        CargoResolverSource::RootPackageEdition
    );

    let virtual_fixture = Fixture::new();
    virtual_fixture.write("Cargo.toml", "[workspace]\nmembers = [\"member\"]\n");
    virtual_fixture.write(
        "member/Cargo.toml",
        "[package]\nname = \"member\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    virtual_fixture.write("member/src/lib.rs", "pub fn member() {}\n");
    let virtual_discovery = CargoProjectLoader::discover(CargoDiscoveryRequest::new(
        virtual_fixture.root.join("Cargo.toml"),
    ))
    .expect("virtual workspace metadata");
    assert_eq!(
        virtual_discovery.resolver_version(),
        CargoResolverVersion::V1
    );
    assert_eq!(
        virtual_discovery.resolver_source(),
        CargoResolverSource::CargoDefault
    );
}

#[test]
fn workspace_macro_reexports_resolve_through_compilation_unit_order() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"relay\", \"base\"]\nresolver = \"2\"\n",
    );
    fixture.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nrelay = { path = \"../relay\" }\n",
    );
    fixture.write(
        "app/src/lib.rs",
        "pub fn call() { relay::public_check!(fn generated() {}); }\n",
    );
    fixture.write(
        "relay/Cargo.toml",
        "[package]\nname = \"relay\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nbase = { path = \"../base\" }\n",
    );
    fixture.write("relay/src/lib.rs", "pub use base::check as public_check;\n");
    fixture.write(
        "base/Cargo.toml",
        "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "base/src/lib.rs",
        "#[macro_export]\nmacro_rules! check { ($item:item) => { struct Generated; }; }\n",
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), true, true))
            .with_workspace(true)
            .with_all_targets(true)
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select workspace packages");
    let plan = project.compilation_plan();
    let order = plan
        .topological_order()
        .expect("acyclic compilation unit graph");
    let mut macro_catalog = WorkspaceMacroCatalog::default();
    let mut unit_snapshots = BTreeMap::new();
    for unit_id in order {
        let unit = plan
            .units()
            .iter()
            .find(|unit| unit.id() == unit_id)
            .expect("planned unit");
        let package = project
            .packages()
            .iter()
            .find(|package| package.id() == unit.package_id())
            .expect("planned package");
        let snapshot = ProjectAnalyzer::analyze(
            AnalysisRequest::new(package)
                .with_workspace_macro_catalog(&macro_catalog)
                .with_compilation_plan(plan)
                .with_compilation_unit_id(unit_id.as_str()),
        )
        .expect("analyze compilation unit");
        macro_catalog.merge(snapshot.workspace_macro_catalog());
        if unit.is_scan_required() {
            unit_snapshots
                .entry(package.id().to_owned())
                .or_insert_with(Vec::new)
                .push(snapshot);
        }
    }
    let app = project
        .packages()
        .iter()
        .find(|package| package.name() == "app")
        .expect("app package");
    let snapshot =
        ProjectAnalyzer::aggregate(app, unit_snapshots.remove(app.id()).unwrap_or_default());
    let calls = snapshot
        .modules()
        .iter()
        .filter(|module| module.is_crate_root())
        .flat_map(|module| module.parse_output().syntax_nodes())
        .filter_map(|node| node.macro_invocation())
        .collect::<Vec<_>>();
    assert!(!calls.is_empty());
    assert!(calls.iter().all(|invocation| matches!(
        invocation.input().status(),
        MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
            capture_coverage: MacroCaptureCoverage::Complete,
            ..
        })
    )));
}

#[test]
fn workspace_catalog_keeps_direct_and_reexported_macro_collisions_uncertain() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"base\", \"relay\"]\nresolver = \"2\"\n",
    );
    fixture.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nbase = { path = \"../base\" }\n",
    );
    fixture.write("app/src/lib.rs", "pub fn call() { base::check!(); }\n");
    fixture.write(
        "base/Cargo.toml",
        "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nrelay = { path = \"../relay\" }\n",
    );
    fixture.write(
        "base/src/lib.rs",
        "#[macro_export]\nmacro_rules! check { () => {}; }\npub use relay::other as check;\n",
    );
    fixture.write(
        "relay/Cargo.toml",
        "[package]\nname = \"relay\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "relay/src/lib.rs",
        "#[macro_export]\nmacro_rules! other { () => {}; }\n",
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), true, true))
            .with_workspace(true)
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select workspace packages");
    let plan = project.compilation_plan();
    let mut macro_catalog = WorkspaceMacroCatalog::default();
    let mut app_snapshot = None;
    for unit_id in plan.topological_order().expect("acyclic compilation plan") {
        let unit = plan
            .units()
            .iter()
            .find(|unit| unit.id() == unit_id)
            .expect("planned unit");
        if !unit.is_scan_required() && !unit.is_provider_required() {
            continue;
        }
        let package = project
            .packages()
            .iter()
            .find(|package| package.id() == unit.package_id())
            .expect("planned package");
        let snapshot = ProjectAnalyzer::analyze(
            AnalysisRequest::new(package)
                .with_workspace_macro_catalog(&macro_catalog)
                .with_compilation_plan(plan)
                .with_compilation_unit_id(unit_id.as_str()),
        )
        .expect("analyze compilation unit");
        macro_catalog.merge(snapshot.workspace_macro_catalog());
        if package.name() == "app" && unit.is_scan_required() {
            app_snapshot = Some(snapshot);
        }
    }
    let snapshot = app_snapshot.expect("scan app unit");
    let invocation = snapshot
        .modules()
        .iter()
        .filter(|module| module.is_crate_root())
        .flat_map(|module| module.parse_output().syntax_nodes())
        .filter_map(|node| node.macro_invocation())
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|name| name.name() == "check")
        })
        .expect("external macro invocation");

    assert_eq!(
        invocation.input().status(),
        &MacroInputParseResult::ExternalIdentityUncertain {
            dependency: "base".to_owned(),
        }
    );
}

#[test]
fn reexport_from_an_unselected_workspace_package_stays_unavailable() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"relay\", \"base\"]\nresolver = \"2\"\n",
    );
    fixture.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nrelay = { path = \"../relay\" }\n",
    );
    fixture.write("app/src/lib.rs", "pub fn call() { relay::exposed!(); }\n");
    fixture.write(
        "relay/Cargo.toml",
        "[package]\nname = \"relay\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nbase = { path = \"../base\" }\n",
    );
    fixture.write("relay/src/lib.rs", "pub use base::check as exposed;\n");
    fixture.write(
        "base/Cargo.toml",
        "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "base/src/lib.rs",
        "#[macro_export]\nmacro_rules! check { () => {}; }\n",
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), true, true))
            .with_packages(vec!["app".to_owned(), "relay".to_owned()])
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select consumer and reexport package");
    let plan = project.compilation_plan();
    let mut macro_catalog = WorkspaceMacroCatalog::default();
    let mut app_snapshot = None;
    for unit_id in plan.topological_order().expect("acyclic compilation plan") {
        let unit = plan
            .units()
            .iter()
            .find(|unit| unit.id() == unit_id)
            .expect("planned unit");
        if !unit.is_scan_required() && !unit.is_provider_required() {
            continue;
        }
        let package = project
            .packages()
            .iter()
            .find(|package| package.id() == unit.package_id())
            .expect("planned package");
        let snapshot = ProjectAnalyzer::analyze(
            AnalysisRequest::new(package)
                .with_workspace_macro_catalog(&macro_catalog)
                .with_compilation_plan(plan)
                .with_compilation_unit_id(unit_id.as_str()),
        )
        .expect("analyze compilation unit");
        macro_catalog.merge(snapshot.workspace_macro_catalog());
        if package.name() == "app" && unit.is_scan_required() {
            app_snapshot = Some(snapshot);
        }
    }
    let snapshot = app_snapshot.expect("scan app unit");
    let invocation = snapshot
        .modules()
        .iter()
        .filter(|module| module.is_crate_root())
        .flat_map(|module| module.parse_output().syntax_nodes())
        .filter_map(|node| node.macro_invocation())
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|name| name.name() == "exposed")
        })
        .expect("reexported macro invocation");

    assert!(matches!(
        invocation.input().status(),
        MacroInputParseResult::ExternalDefinitionUnavailable { dependency } if dependency == "relay"
    ));
}

#[test]
fn block_macro_import_aliases_resolve_in_the_macro_namespace() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\nmembers = [\"macro_dep\"]\nresolver = \"2\"\n\n[dependencies]\nmacro_dep = { path = \"macro_dep\" }\n",
    );
    fixture.write(
        "src/lib.rs",
        "fn invoke() {\n    use macro_dep::exported as alias;\n    alias!();\n}\n",
    );
    fixture.write(
        "macro_dep/Cargo.toml",
        "[package]\nname = \"macro_dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    fixture.write(
        "macro_dep/src/lib.rs",
        "#[macro_export]\nmacro_rules! exported { () => {} }\n",
    );

    let discovery =
        CargoProjectLoader::discover(CargoDiscoveryRequest::new(fixture.root.join("Cargo.toml")))
            .expect("Cargo metadata");
    let project = TargetSelector::select(
        discovery,
        CargoSelection::new(FeatureSelection::new(Vec::new(), true, true))
            .with_current_directory(fixture.root.clone()),
    )
    .expect("select package and target");
    let package = project
        .packages()
        .iter()
        .find(|package| package.name() == "sample")
        .expect("sample package");
    let snapshot = ProjectAnalyzer::analyze(AnalysisRequest::new(package)).expect("analyze sample");
    let module = snapshot
        .modules()
        .iter()
        .find(|module| {
            module.is_crate_root() && module.file_path() == fixture.root.join("src/lib.rs")
        })
        .expect("crate 根模块");
    let source = "fn invoke() {\n    use macro_dep::exported as alias;\n    alias!();\n}\n";
    let start = source.find("alias!()").expect("宏调用");
    let reference = snapshot
        .facts()
        .references_for_module(module)
        .find(|reference| {
            reference.kind() == ReferenceKind::Macro
                && reference.bounds().start == start
                && reference
                    .segments()
                    .iter()
                    .map(String::as_str)
                    .eq(["alias"])
        })
        .unwrap_or_else(|| {
            let references = snapshot
                .facts()
                .references_for_module(module)
                .map(|reference| {
                    format!(
                        "{:?} {:?} {:?} {:?}",
                        reference.kind(),
                        reference.namespace(),
                        reference.segments(),
                        reference.bounds()
                    )
                })
                .collect::<Vec<_>>();
            panic!("宏路径事实: {references:?}")
        });

    assert_eq!(reference.namespace(), PathNamespace::Macro);
    assert!(matches!(
        reference.resolution().target(),
        ResolutionTarget::External
    ));
    assert_eq!(reference.resolution().external_crate(), Some("macro_dep"));
    assert_eq!(reference.resolution().root().kind(), PathRootKind::UseAlias);
}

#[test]
fn isolates_pub_crate_references_between_target_contexts() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[[bin]]\nname = \"sample-bin\"\npath = \"src/main.rs\"\n",
    );
    fixture.write("src/lib.rs", "mod inner { pub(crate) fn candidate() {} }\n");
    fixture.write(
        "src/main.rs",
        "mod inner { pub(crate) fn candidate() {} }\nmod outside { fn call() { crate::inner::candidate(); } }\nfn main() {}\n",
    );

    let output = fixture.run(&["--format", "json", "--all-targets"]);
    let diagnostics = rule_diagnostics(&output, "unnecessary_pub_crate");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(diagnostics[0]["target"], "sample");
}

#[test]
fn respects_restricted_field_visibility_when_propagating_pub_crate() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "mod api {\n    pub(crate) struct Container {\n        pub(in crate::api) local: LocalType,\n        pub exposed: crate::types::ExposedType,\n        private: PrivateType,\n    }\n    pub(crate) struct LocalType;\n    pub(crate) struct PrivateType;\n    pub(crate) struct BodyOnly;\n    pub(crate) fn retained() { let _ = crate::api::BodyOnly; }\n}\nmod types { pub(crate) struct ExposedType; }\nmod consumer { fn use_api(_: crate::api::Container) {} fn call() { crate::api::retained(); } }\n";
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "unnecessary_pub_crate");
    let names = diagnostics.iter().map(diagnostic_name).collect::<Vec<_>>();

    assert_eq!(
        names,
        ["LocalType", "PrivateType", "BodyOnly"],
        "{}",
        output.stdout
    );
    for diagnostic in diagnostics {
        let line = usize::try_from(diagnostic["start"]["line"].as_u64().expect("诊断起始行"))
            .expect("诊断起始行范围");
        let start = usize::try_from(diagnostic["start"]["column"].as_u64().expect("诊断起始列"))
            .expect("诊断起始列范围");
        let end = usize::try_from(diagnostic["end"]["column"].as_u64().expect("诊断结束列"))
            .expect("诊断结束列范围");
        let source_line = source.lines().nth(line - 1).expect("诊断对应源码行");
        assert_eq!(&source_line[start - 1..end - 1], "pub(crate)");
    }
    assert!(output.stdout.contains("\"status\":\"complete\""));
}

#[test]
fn propagates_pub_crate_through_signature_enum_and_trait_api_types() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        r#"mod api {
    pub(crate) fn build() -> Option<crate::types::Alias> { None }
    pub(crate) fn constrained<T: crate::types::Bound>() {}
    pub(crate) fn where_bound<T>() where T: crate::types::WhereBound {}
    pub(crate) enum State { Tuple(crate::types::Payload), Named { value: crate::types::Payload } }
    pub(crate) union Shared { pub payload: crate::types::UnionPayload }
    pub(crate) trait Contract: crate::types::Super {
        type Item: crate::types::Payload;
        fn value(&self) -> Option<Self::Item>;
        const DEFAULT: crate::types::Payload;
    }
    pub(crate) struct Carrier;
    impl Carrier {
        pub(crate) fn load() -> crate::types::MethodResult { panic!("unreachable") }
    }
}
mod types {
    pub(crate) struct Deep;
    pub(crate) type Alias = Deep;
    pub(crate) struct Payload;
    pub(crate) struct UnionPayload;
    pub(crate) struct MethodResult;
    pub(crate) trait Bound {}
    pub(crate) trait WhereBound {}
    pub(crate) trait Super {}
}
mod client {
    fn call() {
        let _ = crate::api::build();
        crate::api::constrained::<()>();
        crate::api::where_bound::<()>();
        let _ = crate::api::Carrier::load();
    }
    fn state(_: crate::api::State) {}
    fn shared(_: crate::api::Shared) {}
    fn contract(_: &dyn crate::api::Contract) {}
}
"#,
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "unnecessary_pub_crate");

    assert!(
        diagnostics.is_empty(),
        "{}\n{}",
        output.stdout,
        output.stderr
    );
    assert!(
        output.stdout.contains("\"status\":\"complete\""),
        "{}\n{}",
        output.stdout,
        output.stderr
    );
}

#[test]
fn propagates_pub_crate_through_supported_foreign_item_types() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    fixture.write(
        "src/lib.rs",
        r#"mod ffi {
    extern "C" {
        pub(crate) fn send(value: crate::types::ForeignInput) -> crate::types::ForeignOutput;
        pub(crate) static VALUE: crate::types::ForeignStatic;
    }
}
mod types {
    pub(crate) struct ForeignInput;
    pub(crate) struct ForeignOutput;
    pub(crate) struct ForeignStatic;
}
mod client {
    fn call() {
        let _ = crate::ffi::send;
        let _ = crate::ffi::VALUE;
    }
}
"#,
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "unnecessary_pub_crate");

    assert!(
        diagnostics.is_empty(),
        "{}\n{}",
        output.stdout,
        output.stderr
    );
    assert!(output.stdout.contains("\"status\":\"complete\""));
}

#[test]
fn propagates_pub_crate_dependency_chains_and_ignores_unretained_apis() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "mod graph {\n    pub(crate) struct A(pub(crate) B);\n    pub(crate) struct B(pub(crate) C);\n    pub(crate) struct C(pub(crate) A);\n    pub(crate) struct D(pub(crate) E);\n    pub(crate) struct E;\n}\nmod client { fn root(_: crate::graph::A) {} }\nmod orphan_api { pub(crate) fn unused(_: crate::orphan_types::NeverUsed) {} }\nmod orphan_types { pub(crate) struct NeverUsed; }\n";
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "unnecessary_pub_crate");
    let names = diagnostics.iter().map(diagnostic_name).collect::<Vec<_>>();

    assert_eq!(
        names,
        ["D", "E", "unused", "NeverUsed"],
        "{}\n{}",
        output.stdout,
        output.stderr
    );
    for diagnostic in diagnostics {
        let line = usize::try_from(diagnostic["start"]["line"].as_u64().expect("诊断起始行"))
            .expect("诊断起始行范围");
        let start = usize::try_from(diagnostic["start"]["column"].as_u64().expect("诊断起始列"))
            .expect("诊断起始列范围");
        let end = usize::try_from(diagnostic["end"]["column"].as_u64().expect("诊断结束列"))
            .expect("诊断结束列范围");
        let source_line = source.lines().nth(line - 1).expect("诊断对应源码行");
        assert_eq!(&source_line[start - 1..end - 1], "pub(crate)");
    }
    assert!(output.stdout.contains("\"status\":\"complete\""));
}

#[test]
fn tracks_api_dependencies_by_definition_identity_with_raw_identifiers() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("sample"));
    let source = "mod source_types { pub(crate) struct Shared; }\nmod shadow_types { pub(crate) struct Shared; }\nmod raw_types { pub(crate) struct r#type; }\nmod api { pub(crate) fn input(_: crate::source_types::Shared) {} pub(crate) fn raw(_: crate::raw_types::r#type) {} }\nmod client { fn call() { crate::api::input(loop {}); crate::api::raw(loop {}); } }\n";
    fixture.write("src/lib.rs", source);

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "unnecessary_pub_crate");
    let names = diagnostics.iter().map(diagnostic_name).collect::<Vec<_>>();

    assert_eq!(names, ["Shared"], "{}\n{}", output.stdout, output.stderr);
    let diagnostic = &diagnostics[0];
    assert_eq!(diagnostic["path"], "src/lib.rs");
    assert_eq!(diagnostic["start"]["line"], 2);
    let line = source.lines().nth(1).expect("同名但无依赖的声明行");
    let start = usize::try_from(diagnostic["start"]["column"].as_u64().expect("诊断起始列"))
        .expect("诊断起始列范围");
    let end = usize::try_from(diagnostic["end"]["column"].as_u64().expect("诊断结束列"))
        .expect("诊断结束列范围");
    assert_eq!(&line[start - 1..end - 1], "pub(crate)");
    assert!(output.stdout.contains("\"status\":\"complete\""));
}

#[test]
fn cfg_macros_reject_attribute_wrappers_inside_predicate_grammar() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &package_manifest("invalid_cfg_macro_wrappers"),
    );
    fixture.write(
        "src/lib.rs",
        "pub fn inspect() { let _ = core::cfg!(cfg(unix)); let _ = core::cfg_select! { cfg(unix) => { 1 } }; }\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module");
    let statuses = module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| invocation.input().status().clone())
        .collect::<Vec<_>>();

    assert_eq!(statuses.len(), 2);
    assert!(matches!(
        &statuses[0],
        MacroInputParseResult::CfgCandidate(candidate)
            if candidate.predicate().is_none() && candidate.error_offset().is_some()
    ));
    assert_eq!(statuses[1], MacroInputParseResult::InvalidGrammar);
    assert!(snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::InvalidMacroGrammar)
    }));
    assert!(snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::ParserCoverage)
    }));
}

#[test]
fn projects_standard_macro_branches_and_resolves_their_imports_and_modules() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("standard_macro_branches"));
    fixture.write(
        "src/lib.rs",
        r#"
use core::cfg as enabled;
use std::prelude::rust_2024::cfg as edition_cfg;
use std::cfg_select as select;
use std::include as source;

select! {
    false => { mod absent; }
    true => { mod selected; }
    _ => { mod skipped; }
}

select! {
    unresolved_platform => {
        mod conditional;
        use core::cfg as branch_cfg;
        fn yes() { let _ = branch_cfg!(true); }
    }
    unresolved_platform => { mod unreachable_branch; }
    _ => {
        mod fallback;
        use std::cfg as branch_cfg;
        fn no() { let _ = branch_cfg!(false); }
    }
}

select! { false => { mod no_match; } }

std::thread_local! {
    #[cfg(false)]
    static DISABLED: usize = custom::unknown!(0);
    pub static ENABLED: usize = const { 2 }
}

fn run() {
    let _ = enabled!(true,);
    let _ = edition_cfg!(false);
    let _ = core::cfg!(false);
    let _ = std::cfg!(true);
    let _ = selected::test_cfg!(true);
    let _ = select! { false => custom::unknown!(0), _ => { 1 } };
    let _ = writeln!(destination);
    let _ = dbg!(|a, b| a + b,);
    let _ = concat!(false, -1, "a");
    let _ = concat!(invalid_concat_argument);
    let _ = stringify!(TOKEN_ONLY);
    let _ = source!("missing.inc");
}
"#,
    );
    fixture.write("src/selected.rs", "pub use core::cfg as test_cfg;\n");
    fixture.write("src/conditional.rs", "pub struct Conditional;\n");
    fixture.write("src/fallback.rs", "pub struct Fallback;\n");

    let snapshot = analyze_fixture(&fixture);
    let module_names = snapshot
        .modules()
        .iter()
        .filter_map(|module| module.namespace().last().map(String::as_str))
        .collect::<BTreeSet<_>>();
    assert_eq!(
        module_names,
        BTreeSet::from(["conditional", "fallback", "selected"])
    );
    let decisions = snapshot
        .facts()
        .cfg_macros()
        .iter()
        .map(|fact| fact.decision())
        .collect::<Vec<_>>();
    assert_eq!(
        decisions,
        [
            CfgDecision::True,
            CfgDecision::False,
            CfgDecision::True,
            CfgDecision::False,
            CfgDecision::False,
            CfgDecision::True,
            CfgDecision::True,
        ]
    );
    let configured = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .unwrap()
        .configured_ast();
    assert!(configured.resolved_macros().iter().any(|resolved| {
        resolved.canonical_path() == "core::cfg"
            && resolved.public_path() == Some("std::prelude::rust_2024::cfg")
            && resolved.stable_since() == Some([1, 85, 0])
    }));

    let issues = snapshot
        .diagnostics()
        .iter()
        .map(|diagnostic| diagnostic.kind())
        .collect::<Vec<_>>();
    for kind in [
        AnalysisIssueKind::InvalidMacroGrammar,
        AnalysisIssueKind::DynamicInput,
        AnalysisIssueKind::CfgSelectNoMatch,
    ] {
        assert_eq!(
            issues
                .iter()
                .filter(|issue| **issue == DiagnosticKind::Analysis(kind))
                .count(),
            1,
            "{:?}",
            snapshot.diagnostics()
        );
    }
    assert!(
        !issues.contains(&DiagnosticKind::Analysis(AnalysisIssueKind::MissingModule)),
        "{:?}",
        snapshot.diagnostics()
    );
    assert!(
        issues.contains(&DiagnosticKind::Analysis(
            AnalysisIssueKind::MacroExpansionLimited
        )),
        "thread_local! exposes written declarations but does not add generated symbols: {:?}",
        snapshot.diagnostics()
    );
}

#[test]
fn stringify_macro_tokens_do_not_become_symbol_references() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("stringify_tokens"));
    fixture.write(
        "src/lib.rs",
        "pub fn inspect() { stringify!(macro_only::TokenName); }\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module");
    assert!(!snapshot
        .facts()
        .references_for_module(module)
        .any(|reference| {
            reference
                .segments()
                .iter()
                .map(String::as_str)
                .eq(["macro_only", "TokenName"])
        }));
    let invocation = module
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|segment| segment.name() == "stringify")
        })
        .expect("stringify! invocation");
    assert_eq!(
        invocation.input().status(),
        &MacroInputParseResult::Parsed(MacroParserProfile::Tokens)
    );
}

#[test]
fn resolves_raw_try_macro_paths_as_the_deprecated_core_macro() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("raw_try_macro"));
    fixture.write(
        "src/lib.rs",
        "mod local_scope { macro_rules! r#try { ($value:expr) => { $value }; } pub fn inspect(value: ()) { let _ = r#try!(value); } }\npub fn inspect(result: Result<(), ()>) { let _ = core::r#try!(result); let _ = r#try!(result,); }\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module");
    let invocations = root
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .filter(|invocation| {
            invocation.path().segments().last().is_some_and(|segment| {
                segment.name().strip_prefix("r#").unwrap_or(segment.name()) == "try"
            })
        })
        .collect::<Vec<_>>();
    let calls = invocations
        .iter()
        .map(|invocation| {
            (
                root.parse_output()
                    .source()
                    .slice(invocation.start(), invocation.end())
                    .expect("macro source range"),
                invocation.input().status(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 3);
    for call in ["core::r#try!(result)", "r#try!(result,)"] {
        assert!(calls.iter().any(|(actual, status)| {
            *actual == call
                && *status == &MacroInputParseResult::Parsed(MacroParserProfile::SingleTrailing)
        }));
    }
    assert!(calls.iter().any(|(call, status)| {
        *call == "r#try!(value)"
            && matches!(
                status,
                MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                    capture_coverage: MacroCaptureCoverage::Complete,
                    ..
                })
            )
    }));
    assert_eq!(
        root.configured_ast()
            .resolved_macros()
            .iter()
            .filter(|resolved| resolved.canonical_path() == "core::try")
            .count(),
        2
    );
}

#[test]
fn local_item_macro_expands_modules_and_checks_generated_items() {
    let fixture = Fixture::new();
    fixture.enable_declarative_macro_expansion_scan();
    fixture.write("Cargo.toml", &package_manifest("local_macro_effects"));
    fixture.write(
        "src/lib.rs",
        "macro_rules! emit_module { ($name:ident) => { mod $name {} }; }\n\
         macro_rules! item_capture { ($item:item) => { $item }; }\n\
         macro_rules! no_match { (expected) => { mod impossible {} }; }\n\
         macro_rules! emit_file_module { ($name:ident) => { mod $name; }; }\n\
         macro_rules! emit_type { () => { pub struct VirtualType { pub field: (u8, u8, u8) } }; }\n\
         emit_module!(generated);\n\
         item_capture!(mod CapturedModule {});\n\
         emit_file_module!(real_child);\n\
         emit_type!();\n\
         impl VirtualType { fn make() -> Self { Self { field: (0, 0, 0) } } }\n\
         struct SourceRecord { pub field: (u8, u8, u8) }\n\
         impl SourceRecord {}\n\
         no_match!(different);\n",
    );
    fixture.write(
        "src/real_child.rs",
        "pub fn first() {}\npub fn second() {}\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let virtual_type = snapshot
        .symbols()
        .resolve_path(root, &["VirtualType".to_owned()]);
    let ResolutionTarget::Definition(virtual_type_id) = virtual_type.target() else {
        panic!("source impl target resolves to the generated type: {virtual_type:?}");
    };
    let virtual_definition = snapshot
        .facts()
        .expansion_definition(*virtual_type_id)
        .expect("generated type is available through the resolution overlay");
    assert!(virtual_definition.is_resolution_overlay());
    assert!(snapshot.facts().definition(*virtual_type_id).is_none());
    assert!(!snapshot
        .symbols()
        .symbols()
        .iter()
        .any(|symbol| symbol.name() == "VirtualType"));
    assert!(snapshot
        .facts()
        .impls_for_module(root)
        .any(|implementation| implementation.owner() == Some(*virtual_type_id)));
    let invocations = root
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| {
            (
                invocation
                    .path()
                    .segments()
                    .last()
                    .expect("macro name")
                    .name()
                    .to_owned(),
                invocation.input().status().clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(invocations.iter().any(|(name, status)| {
        name == "emit_module"
            && matches!(
                status,
                MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                    capture_coverage: MacroCaptureCoverage::Complete,
                    ..
                })
            )
    }));
    assert!(invocations.iter().any(|(name, status)| {
        name == "item_capture"
            && matches!(
                status,
                MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                    capture_coverage: MacroCaptureCoverage::Complete,
                    ..
                })
            )
    }));
    assert!(invocations.iter().any(|(name, status)| {
        name == "no_match" && status == &MacroInputParseResult::Matcher(MacroMatcherOutcome::NoArm)
    }));
    assert_eq!(
        snapshot
            .diagnostics()
            .iter()
            .filter(|diagnostic| {
                diagnostic.kind()
                    == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
            })
            .count(),
        0
    );
    assert!(snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroMatcherNoArm)
    }));
    assert!(!root.parse_output().syntax_nodes().iter().any(|node| {
        matches!(
            node.item_syntax().map(|item| item.kind()),
            Some(ItemSyntaxKind::Module { name, .. })
                if name == "generated" || name == "impossible"
        )
    }));
    let generated_child = snapshot
        .modules()
        .iter()
        .find(|module| {
            module
                .namespace()
                .last()
                .is_some_and(|name| name == "real_child")
        })
        .expect("generated external module is loaded as source");
    assert_eq!(
        generated_child.file_path(),
        fixture.root.join("src/real_child.rs")
    );
    assert!(generated_child.declared_at().is_none());
    assert!(generated_child.expansion_origin().is_some());
    let output = fixture.run(&["--format", "json"]);
    assert_eq!(
        rule_diagnostics(&output, "private_fields_for_behavior_types").len(),
        2,
        "{}",
        output.stdout
    );
    assert_eq!(
        rule_diagnostics(&output, "tuple_arity").len(),
        2,
        "{}",
        output.stdout
    );
    assert!(
        rule_diagnostics(&output, "private_fields_for_behavior_types")
            .iter()
            .any(|diagnostic| diagnostic["start"]["line"] == 5)
    );
    assert!(rule_diagnostics(&output, "tuple_arity")
        .iter()
        .any(|diagnostic| diagnostic["start"]["line"] == 5));
    let generated_module_rules = rule_diagnostics(&output, "child_public_free_functions");
    assert_eq!(generated_module_rules.len(), 2, "{}", output.stdout);
    assert!(generated_module_rules.iter().all(|diagnostic| {
        diagnostic["path"]
            .as_str()
            .is_some_and(|path| path.ends_with("src/real_child.rs"))
    }));
    assert!(!snapshot.modules().iter().any(|module| {
        module
            .namespace()
            .last()
            .is_some_and(|name| name == "generated" || name == "CapturedModule")
    }));
}

#[test]
fn generated_path_attributes_inside_inline_modules_use_the_inline_directory() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("inline_macro_path_base"));
    fixture.write(
        "src/lib.rs",
        "macro_rules! emit_child { () => { #[path = \"picked.rs\"] mod selected; }; }\nmod inline_parent { emit_child!(); }\n",
    );
    fixture.write(
        "src/inline_parent/picked.rs",
        "pub struct ChosenFromInlineDirectory;\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let selected = snapshot
        .modules()
        .iter()
        .find(|module| module.namespace() == ["inline_parent", "selected"])
        .expect("generated module resolves relative to its inline module directory");
    assert_eq!(
        selected.file_path(),
        fixture.root.join("src/inline_parent/picked.rs")
    );
    assert!(selected.expansion_origin().is_some());
    assert!(selected.declared_at().is_none());
}

#[test]
fn target_expansion_token_budget_limits_cumulative_virtual_output() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("macro_target_token_budget"));
    let fields = (0..4_900)
        .map(|index| format!("field_{index}"))
        .collect::<Vec<_>>()
        .join(",");
    let calls = (0..9)
        .map(|_| format!("bulk!({fields});\n"))
        .collect::<String>();
    fixture.write(
        "src/lib.rs",
        &format!(
            "macro_rules! bulk {{ ($($field:ident),*) => {{ struct Generated {{ $($field: u8),* }} }}; }}\n{calls}"
        ),
    );

    let snapshot = analyze_fixture(&fixture);
    let limited = snapshot
        .diagnostics()
        .iter()
        .filter(|diagnostic| {
            diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
        })
        .collect::<Vec<_>>();
    assert_eq!(limited.len(), 1, "{:?}", snapshot.diagnostics());
    assert_eq!(limited[0].span().map(|span| span.start().line()), Some(10));
}

#[test]
fn target_expansion_byte_budget_limits_cumulative_virtual_output() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("macro_target_byte_budget"));
    let large_literal = "x".repeat(900_000);
    let calls = (0..9).map(|_| "emit!();\n").collect::<String>();
    fixture.write(
        "src/lib.rs",
        &format!(
            "macro_rules! emit {{ () => {{ const EMITTED: &str = \"{large_literal}\"; }}; }}\n{calls}"
        ),
    );

    let snapshot = analyze_fixture(&fixture);
    let limited = snapshot
        .diagnostics()
        .iter()
        .filter(|diagnostic| {
            diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
        })
        .collect::<Vec<_>>();
    assert_eq!(limited.len(), 1, "{:?}", snapshot.diagnostics());
    assert_eq!(limited[0].span().map(|span| span.start().line()), Some(10));
}

#[test]
fn generated_nested_macro_definitions_expand_items_and_modules_recursively() {
    let fixture = Fixture::new();
    fixture.enable_declarative_macro_expansion_scan();
    fixture.write("Cargo.toml", &package_manifest("nested_generated_macros"));
    fixture.write(
        "src/lib.rs",
        "macro_rules! outer { () => {\n\
             macro_rules! first { () => {\n\
                 macro_rules! second { () => { mod nested_child; pub struct NestedType { pub field: (u8, u8, u8) } }; }\n\
                 second!();\n\
             }; }\n\
             first!();\n\
         }; }\n\
         outer!();\n\
         impl NestedType {}\n",
    );
    fixture.write("src/nested_child.rs", "pub fn first() {}\n");

    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    assert!(snapshot.modules().iter().any(|module| {
        module
            .namespace()
            .last()
            .is_some_and(|name| name == "nested_child")
    }));
    let nested_type = snapshot
        .symbols()
        .resolve_path(root, &["NestedType".to_owned()]);
    assert!(matches!(
        nested_type.target(),
        ResolutionTarget::Definition(_)
    ));
    assert!(
        snapshot.status().is_complete(),
        "{:?}",
        snapshot.diagnostics()
    );
    assert!(!snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
    }));

    let output = fixture.run(&["--format", "json"]);
    assert_eq!(
        rule_diagnostics(&output, "private_fields_for_behavior_types").len(),
        1,
        "{}",
        output.stdout
    );
    assert_eq!(
        rule_diagnostics(&output, "tuple_arity").len(),
        1,
        "{}",
        output.stdout
    );
    let child_function_diagnostics = rule_diagnostics(&output, "child_public_free_functions");
    assert_eq!(child_function_diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(child_function_diagnostics[0]["path"], "src/nested_child.rs");
}

#[test]
fn expression_macros_in_generated_function_bodies_do_not_limit_item_expansion() {
    let fixture = Fixture::new();
    fixture.enable_declarative_macro_expansion_scan();
    fixture.write(
        "Cargo.toml",
        &package_manifest("generated_function_expression_macro"),
    );
    fixture.write(
        "src/lib.rs",
        "macro_rules! emit { () => { pub(crate) struct Unused; fn generated() { println!(\"ok\"); } }; }\n\
         emit!();\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    assert_eq!(snapshot.expansions().len(), 1);
    assert!(matches!(
        snapshot
            .symbols()
            .resolve_path(root, &["generated".to_owned()])
            .target(),
        ResolutionTarget::Definition(_)
    ));
    assert!(!snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
    }));
    let output = fixture.run(&["--format", "json"]);
    assert_eq!(
        rule_diagnostics(&output, "unnecessary_pub_crate").len(),
        1,
        "{}",
        output.stdout
    );
}

#[test]
fn generated_block_modules_resolve_in_their_lexical_namespace() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &package_manifest("generated_block_module_namespace"),
    );
    let source = "macro_rules! emit { () => { mod local { pub struct Type; } }; }\n\
                  fn inside() { emit!{} let _: local::Type; }\n\
                  fn outside() { let _: local::Type; }\n";
    fixture.write("src/lib.rs", source);

    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let references = snapshot
        .facts()
        .references_for_module(root)
        .filter(|reference| reference.segments() == ["local", "Type"])
        .collect::<Vec<_>>();
    assert_eq!(references.len(), 2);
    let inside = references
        .iter()
        .find(|reference| {
            reference.bounds().start == source.find("local::Type").expect("inside path")
        })
        .expect("inside local module reference");
    let outside = references
        .iter()
        .find(|reference| {
            reference.bounds().start == source.rfind("local::Type").expect("outside path")
        })
        .expect("outside local module reference");
    assert!(
        matches!(
            inside.resolution().target(),
            ResolutionTarget::Definition(_)
        ),
        "{inside:?}"
    );
    assert!(
        matches!(outside.resolution().target(), ResolutionTarget::Unresolved),
        "{outside:?}"
    );
    assert!(!snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
    }));
}

#[test]
fn generated_generic_type_alias_facts_drive_trait_impl_locality() {
    let fixture = Fixture::new();
    fixture.enable_declarative_macro_expansion_scan();
    fixture.write(
        "Cargo.toml",
        &package_manifest("generated_generic_alias_locality"),
    );
    fixture.write(
        "src/lib.rs",
        "struct Local;\n\
         macro_rules! emit { () => {\n\
             type Alias<T> = T;\n\
             impl std::fmt::Display for Alias<Local> {\n\
                 fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { todo!() }\n\
             }\n\
         }; }\n\
         emit!();\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let alias = snapshot.symbols().resolve_path(root, &["Alias".to_owned()]);
    let ResolutionTarget::Definition(alias_id) = alias.target() else {
        panic!("generated alias resolves: {alias:?}");
    };
    let alias_fact = snapshot
        .facts()
        .type_alias(*alias_id)
        .expect("generated alias has its syntax fact");
    assert!(alias_fact.expansion_id().is_some());
    assert_eq!(alias_fact.parameters().len(), 1);
    assert!(
        rule_diagnostics(&fixture.run(&["--format", "json"]), "trait_impl_locality").is_empty()
    );
}

#[test]
fn generated_external_modules_are_committed_as_one_expansion() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("atomic_generated_modules"));
    fixture.write(
        "src/lib.rs",
        "macro_rules! emit { () => { mod loaded; mod missing; pub struct Generated; }; }\n\
         emit!();\n",
    );
    fixture.write("src/loaded.rs", "pub struct Loaded;\n");

    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");

    assert!(snapshot.expansions().is_empty());
    assert!(!snapshot
        .modules()
        .iter()
        .any(|module| module.namespace() == ["loaded"]));
    assert!(matches!(
        snapshot
            .symbols()
            .resolve_path(root, &["Generated".to_owned()])
            .target(),
        ResolutionTarget::Unresolved
    ));
    assert!(snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MissingModule)
    }));
    assert!(snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
    }));
}

#[test]
fn nested_macro_diagnostics_map_to_the_nested_definition_source() {
    let fixture = Fixture::new();
    fixture.enable_declarative_macro_expansion_scan();
    fixture.write(
        "Cargo.toml",
        &package_manifest("nested_macro_definition_source"),
    );
    fixture.write(
        "src/lib.rs",
        "#[macro_use]\nmod provider;\n\
         macro_rules! outer { () => { inner!(); }; }\n\
         outer!();\n",
    );
    fixture.write(
        "src/provider.rs",
        "macro_rules! inner { () => { pub(crate) struct Generated; }; }\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "unnecessary_pub_crate");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert!(diagnostics[0]["path"]
        .as_str()
        .is_some_and(|path| path.ends_with("src/provider.rs")));
    assert_eq!(diagnostics[0]["start"]["line"], 1);
    assert!(!diagnostics[0]["path"]
        .as_str()
        .is_some_and(|path| path.contains("macro-expansion")));
}

#[test]
fn declaration_before_use_checks_generated_item_order() {
    let fixture = Fixture::new();
    fixture.enable_declarative_macro_expansion_scan();
    fixture.write(
        "Cargo.toml",
        &package_manifest("generated_declaration_order"),
    );
    fixture.write(
        "src/lib.rs",
        "macro_rules! emit {\n\
             () => {\n\
                 struct Before { later: Later }\n\
\n\
                 struct Later;\n\
             };\n\
         }\n\
         emit!();\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "declaration_before_use");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert!(diagnostics[0]["path"]
        .as_str()
        .is_some_and(|path| path.ends_with("src/lib.rs")));
    assert_eq!(diagnostics[0]["start"]["line"], 3);
}

#[test]
fn block_expansion_import_and_extern_aliases_resolve_later_items() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("block_expansion_aliases"));
    fixture.write(
        "src/lib.rs",
        "mod support { pub struct Type; pub fn make() {} }\n\
         macro_rules! emit { () => {\n\
             use crate::support as support_alias;\n\
             extern crate std as runtime_alias;\n\
             fn generated() {\n\
                 let _: support_alias::Type;\n\
                 support_alias::make();\n\
                 let _: runtime_alias::fmt::Error;\n\
             }\n\
         }; }\n\
         fn scope() { emit!{} }\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let generated_references = snapshot
        .facts()
        .references_for_module(module)
        .filter(|reference| reference.expansion_id().is_some())
        .collect::<Vec<_>>();
    let type_reference = generated_references
        .iter()
        .find(|reference| reference.segments() == ["support_alias", "Type"])
        .unwrap_or_else(|| panic!("generated type reference: {generated_references:?}"));
    let value_reference = generated_references
        .iter()
        .find(|reference| reference.segments() == ["support_alias", "make"])
        .unwrap_or_else(|| panic!("generated value reference: {generated_references:?}"));
    let extern_reference = generated_references
        .iter()
        .find(|reference| reference.segments() == ["runtime_alias", "fmt", "Error"])
        .unwrap_or_else(|| panic!("generated extern crate reference: {generated_references:?}"));

    assert!(matches!(
        type_reference.resolution().target(),
        ResolutionTarget::Definition(_)
    ));
    assert!(matches!(
        value_reference.resolution().target(),
        ResolutionTarget::Definition(_)
    ));
    assert!(matches!(
        extern_reference.resolution().target(),
        ResolutionTarget::External
    ));
}

#[test]
fn generated_pub_crate_items_used_only_inside_their_module_tree_are_reported() {
    let fixture = Fixture::new();
    fixture.enable_declarative_macro_expansion_scan();
    fixture.write(
        "Cargo.toml",
        &package_manifest("generated_unnecessary_pub_crate"),
    );
    fixture.write(
        "src/lib.rs",
        "macro_rules! emit { () => {\n\
             pub(crate) struct Hidden;\n\
             mod child { fn use_it() { let _: super::Hidden; } }\n\
         }; }\n\
         emit!();\n",
    );

    let output = fixture.run(&["--format", "json"]);
    let diagnostics = rule_diagnostics(&output, "unnecessary_pub_crate");

    assert_eq!(diagnostics.len(), 1, "{}", output.stdout);
    assert!(diagnostics[0]["path"]
        .as_str()
        .is_some_and(|path| path.ends_with("src/lib.rs")));
    assert_eq!(diagnostics[0]["start"]["line"], 2);
}

#[test]
fn exported_expression_repetition_matches_before_definition_crate_expansion() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &package_manifest("exported_expression_repetition"),
    );
    fixture.write(
        "src/lib.rs",
        "#[macro_export]\n\
         macro_rules! try_vec {\n\
             (in $allocator:expr; $($item:expr),+ $(,)?) => {\n\
                 $crate::try_vec!(@unit $allocator; $($item),+)\n\
             };\n\
             (@unit $allocator:expr; $($item:expr),+ $(,)?) => { const _: () = (); };\n\
         }\n\
         try_vec![in &(); item(2), item(3)];\n\
         try_vec![in &(); item(2), item(3),];\n\
         crate::try_vec!(@unit &(); item(2), item(3),);\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module");
    let calls = root
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 3);
    let call_statuses = calls
        .iter()
        .map(|invocation| {
            (
                root.parse_output()
                    .source()
                    .slice(invocation.start(), invocation.end())
                    .expect("macro invocation source"),
                invocation.input().status(),
            )
        })
        .collect::<Vec<_>>();
    for call in [
        "try_vec![in &(); item(2), item(3)];",
        "try_vec![in &(); item(2), item(3),];",
    ] {
        assert!(
            call_statuses.iter().any(|(source, status)| {
                *source == call
                    && matches!(
                        status,
                        MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched {
                            arm_index: 0,
                            ..
                        })
                    )
            }),
            "{call_statuses:?}"
        );
    }
    assert!(call_statuses.iter().any(|(source, status)| {
        *source == "crate::try_vec!(@unit &(); item(2), item(3),);"
            && matches!(
                status,
                MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched { arm_index: 1, .. })
            )
    }));
    assert!(!snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroMatcherNoArm)
            || diagnostic.kind()
                == DiagnosticKind::Analysis(AnalysisIssueKind::MacroMatcherAmbiguous)
    }));
    assert_eq!(
        snapshot
            .diagnostics()
            .iter()
            .filter(|diagnostic| {
                diagnostic.kind()
                    == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
            })
            .count(),
        0
    );
}

#[test]
fn generated_macro_definition_keeps_its_source_scope_for_later_calls() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("unscoped_generated_macro"));
    fixture.write(
        "src/lib.rs",
        "macro_rules! outer { () => { macro_rules! inner { () => { struct Hidden; }; } }; }\n\
         outer!();\n\
         inner!();\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let resolution = snapshot
        .symbols()
        .resolve_path(root, &["Hidden".to_owned()]);
    let ResolutionTarget::Definition(definition) = resolution.target() else {
        panic!("generated macro definition should expand its later call: {resolution:?}");
    };
    assert!(snapshot.facts().expansion_definition(*definition).is_some());
    assert!(
        snapshot.status().is_complete(),
        "{:?}",
        snapshot.diagnostics()
    );
    assert!(!snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
    }));
}

#[test]
fn generated_macro_definition_preserves_dollar_crate_from_its_invocation() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &package_manifest("generated_inner_macro_crate_root"),
    );
    fixture.write(
        "src/lib.rs",
        "struct Hidden;\n\
         macro_rules! outer { ($definition:item) => { $definition }; }\n\
         outer!(macro_rules! inner { () => { type Alias = $crate::Hidden; }; });\n\
         inner!();\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let alias = snapshot.symbols().resolve_path(root, &["Alias".to_owned()]);
    assert!(
        matches!(alias.target(), ResolutionTarget::Definition(_)),
        "{alias:?}; {:?}",
        snapshot.diagnostics()
    );
    assert!(
        snapshot.status().is_complete(),
        "{:?}",
        snapshot.diagnostics()
    );
    assert!(!snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
    }));
}

#[test]
fn nested_generated_macro_definition_preserves_dollar_crate_from_its_invocation() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &package_manifest("nested_generated_macro_crate_root"),
    );
    fixture.write(
        "src/lib.rs",
        "struct Hidden;\n\
         macro_rules! outer { ($definition:item) => { $definition inner!(); }; }\n\
         outer!(macro_rules! inner { () => { type Alias = $crate::Hidden; }; });\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let alias = snapshot.symbols().resolve_path(root, &["Alias".to_owned()]);
    assert!(
        matches!(alias.target(), ResolutionTarget::Definition(_)),
        "{alias:?}; {:?}",
        snapshot.diagnostics()
    );
    assert!(
        snapshot.status().is_complete(),
        "{:?}",
        snapshot.diagnostics()
    );
    assert!(!snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
    }));
}

#[test]
fn recursive_generated_macro_calls_stop_at_the_expansion_chain_budget() {
    let fixture = Fixture::new();
    fixture.write(
        "Cargo.toml",
        &package_manifest("recursive_generated_macros"),
    );
    fixture.write(
        "src/lib.rs",
        "macro_rules! outer { () => {\n\
             macro_rules! repeat { () => { repeat!(); }; }\n\
             repeat!();\n\
         }; }\n\
         outer!();\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let limited = snapshot
        .diagnostics()
        .iter()
        .filter(|diagnostic| {
            diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
        })
        .collect::<Vec<_>>();
    assert_eq!(limited.len(), 1);
    assert_eq!(limited[0].span().map(|span| span.start().line()), Some(5));
}

#[test]
fn generated_cfg_items_commit_only_when_their_conditions_are_known() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("macro_cfg_overlay"));
    fixture.write(
        "src/lib.rs",
        "macro_rules! known_cfg { () => {\n\
             #[cfg(any())] struct Disabled;\n\
             #[cfg(all())] struct Enabled;\n\
             #[cfg_attr(all(), cfg(all()))] struct EnabledByCfgAttr;\n\
             #[cfg_attr(all(), cfg(any()))] struct DisabledByCfgAttr;\n\
         }; }\n\
         macro_rules! unknown_cfg { () => { #[cfg(custom_macro_cfg)] struct UnknownType; }; }\n\
         known_cfg!();\n\
         unknown_cfg!();\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    for name in ["Enabled", "EnabledByCfgAttr"] {
        let resolution = snapshot.symbols().resolve_path(root, &[name.to_owned()]);
        let ResolutionTarget::Definition(definition_id) = resolution.target() else {
            panic!("known generated type {name} should resolve: {resolution:?}");
        };
        assert!(snapshot
            .facts()
            .expansion_definition(*definition_id)
            .is_some());
        assert!(snapshot.facts().definition(*definition_id).is_none());
    }
    for name in ["Disabled", "DisabledByCfgAttr", "UnknownType"] {
        let resolution = snapshot.symbols().resolve_path(root, &[name.to_owned()]);
        assert_eq!(resolution.kind(), PathResolutionKind::Unresolved, "{name}");
    }
    assert_eq!(
        snapshot
            .diagnostics()
            .iter()
            .filter(|diagnostic| {
                diagnostic.kind()
                    == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
            })
            .count(),
        1
    );
}

#[test]
fn block_item_macro_types_keep_their_lexical_scope_in_the_resolution_overlay() {
    let fixture = Fixture::new();
    fixture.enable_declarative_macro_expansion_scan();
    fixture.write("Cargo.toml", &package_manifest("block_macro_scope"));
    fixture.write(
        "src/lib.rs",
        "macro_rules! emit_local { {} => { struct LocalType { pub field: u8 } }; }\n\
         fn build() {\n\
             emit_local!{}\n\
             impl LocalType {}\n\
         }\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let implementation = snapshot
        .facts()
        .impls_for_module(root)
        .find(|implementation| implementation.target().is_some())
        .expect("source block impl");
    let owner = implementation
        .owner()
        .expect("source impl owner should resolve to the generated block type");
    let definition = snapshot
        .facts()
        .expansion_definition(owner)
        .expect("block expansion type belongs to the resolution overlay");

    assert_eq!(definition.name(), "LocalType");
    assert!(definition.is_resolution_overlay());
    assert!(snapshot.facts().definition(owner).is_none());
    assert!(!snapshot
        .symbols()
        .symbols()
        .iter()
        .any(|symbol| symbol.name() == "LocalType"));
    assert!(!snapshot.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind() == DiagnosticKind::Analysis(AnalysisIssueKind::MacroExpansionLimited)
    }));
    let output = fixture.run(&["--format", "json"]);
    let generated_field_diagnostics =
        rule_diagnostics(&output, "private_fields_for_behavior_types");
    assert_eq!(generated_field_diagnostics.len(), 1, "{}", output.stdout);
    assert_eq!(generated_field_diagnostics[0]["start"]["line"], 1);
    assert_eq!(generated_field_diagnostics[0]["path"], "src/lib.rs");
}

#[test]
fn local_macro_textual_scope_uses_the_latest_prior_definition() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", &package_manifest("local_macro_textual_order"));
    fixture.write(
        "src/lib.rs",
        "pub fn before_definition() { let _ = format!(\"before\"); }\n\
         macro_rules! format { (local $value:ident) => {}; }\n\
         pub fn after_first_definition() { format!(local first); }\n\
         macro_rules! format { (later $value:ident) => {}; }\n\
         pub fn after_second_definition() { format!(local shadowed); format!(later second); }\n\
         pub fn nested_scope() {\n\
             format!(later inherited);\n\
             macro_rules! format { (inner $value:ident) => {}; }\n\
             format!(inner nested);\n\
         }\n\
         pub fn outside_nested_scope() { format!(later outer); let _ = std::format!(\"qualified\"); }\n",
    );

    let snapshot = analyze_fixture(&fixture);
    let root = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root");
    let calls = root
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .map(|invocation| {
            (
                root.parse_output()
                    .source()
                    .slice(invocation.start(), invocation.end())
                    .expect("macro source range")
                    .to_owned(),
                invocation.input().status().clone(),
            )
        })
        .collect::<Vec<_>>();

    let status_for = |prefix: &str| {
        calls
            .iter()
            .find(|(call, _)| call.starts_with(prefix))
            .map(|(_, status)| status)
            .unwrap_or_else(|| panic!("missing macro call {prefix}: {calls:?}"))
    };
    assert_eq!(
        status_for("format!(\"before\")"),
        &MacroInputParseResult::Parsed(MacroParserProfile::Format)
    );
    for prefix in [
        "format!(local first)",
        "format!(later second)",
        "format!(later inherited)",
        "format!(inner nested)",
        "format!(later outer)",
    ] {
        assert!(matches!(
            status_for(prefix),
            MacroInputParseResult::Matcher(MacroMatcherOutcome::Matched { .. })
        ));
    }
    assert_eq!(
        status_for("format!(local shadowed)"),
        &MacroInputParseResult::Matcher(MacroMatcherOutcome::NoArm)
    );
    assert_eq!(
        status_for("std::format!(\"qualified\")"),
        &MacroInputParseResult::Parsed(MacroParserProfile::Format)
    );
}

#[test]
fn macro_use_module_and_textual_macros_follow_source_order() {
    let scenarios = [
        (
            "macro_use_shadows_earlier_textual_macro",
            "macro_rules! m { (textual) => {}; }\n\
             #[macro_use]\n\
             mod imported { macro_rules! m { (imported) => {}; } }\n\
             pub fn inspect() { m!(imported); }\n",
        ),
        (
            "later_textual_macro_shadows_macro_use_module",
            "#[macro_use]\n\
             mod imported { macro_rules! m { (imported) => {}; } }\n\
             macro_rules! m { (textual) => {}; }\n\
             pub fn inspect() { m!(textual); }\n",
        ),
    ];

    for (package, source) in scenarios {
        let fixture = Fixture::new();
        fixture.write("Cargo.toml", &package_manifest(package));
        fixture.write("src/lib.rs", source);

        let snapshot = analyze_fixture(&fixture);
        let status = snapshot
            .modules()
            .iter()
            .find(|module| module.is_crate_root())
            .expect("crate root")
            .parse_output()
            .syntax_nodes()
            .iter()
            .find_map(|node| node.macro_invocation())
            .map(|invocation| invocation.input().status());

        assert!(
            matches!(
                status,
                Some(MacroInputParseResult::Matcher(
                    MacroMatcherOutcome::Matched { arm_index: 0, .. }
                ))
            ),
            "{package}: {status:?}"
        );
    }
}

fn tokio_macro_fixture(manifest: &str, source: &str) -> Fixture {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", manifest);
    fixture.write(
        "Cargo.lock",
        include_str!("fixtures/tokio-macros/Cargo.lock"),
    );
    fixture.write("lib.rs", source);
    fixture.write("cargo-cop.toml", "version = 4\nallow_warnings = false\n");
    fixture
}

fn scanned_analysis(output: &RunOutput) -> (String, Vec<Value>) {
    let report = from_str::<Value>(&output.stdout).expect("scan JSON");
    (
        report["status"].as_str().expect("scan status").to_owned(),
        report["diagnostics"]
            .as_array()
            .expect("diagnostics")
            .iter()
            .filter(|item| item["analysis_issue"].is_string())
            .cloned()
            .collect(),
    )
}

#[test]
fn tokio_module_grammar_and_scope_survive_through_the_cli() {
    let manifest = include_str!("fixtures/tokio-macros/Cargo.toml")
        .replace("features = [\"rt\"]", "features = [\"rt\", \"macros\"]");
    let source = r#"
use runtime::{join, pin, select};
pub const TEXT: &str = include_str!("lib.rs");
pub const BYTES: &[u8] = include_bytes!("lib.rs");

pub async fn inspect() {
    let pending = async {};
    pin!(pending);
    let biased = async {};
    let _ = join!(biased, pending);
    let _ = select! {
        shadow = async { Some(shadow) }, if guard(shadow) => { handle(shadow); }
        _ = async {} => { later(shadow); }
        else => { fallback(shadow); }
    };
    let _ = shadow;
}
"#;
    let fixture = tokio_macro_fixture(&manifest, source);
    for (locale, (binding, control_flow)) in [
        (
            "en-US",
            ("introduced by expansion", "expanded control flow"),
        ),
        ("zh-CN", ("展开引入的绑定", "展开后的控制流")),
    ] {
        let output =
            fixture.run_cargo_subcommand(&["--format", "json", "--offline", "--locale", locale]);
        let (status, issues) = scanned_analysis(&output);
        assert_eq!(status, "partial", "{}", output.stdout);
        assert_eq!(issues.len(), 2, "{}", output.stdout);
        assert!(issues
            .iter()
            .all(|issue| issue["analysis_issue"] == "macro_expansion_limited"));
        assert!(issues[0]["message"].as_str().unwrap().contains(binding));
        assert!(issues[1]["message"]
            .as_str()
            .unwrap()
            .contains(control_flow));
    }

    let snapshot = analyze_fixture_offline(&fixture);
    let module = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .unwrap();
    for (marker, is_local) in [
        ("Some(shadow", false),
        ("guard(shadow", false),
        ("handle(shadow", true),
        ("later(shadow", false),
        ("fallback(shadow", false),
        ("let _ = shadow", false),
    ] {
        let start = source.find(marker).unwrap() + marker.len() - "shadow".len();
        let reference = snapshot
            .facts()
            .references_for_module(module)
            .find(|reference| reference.bounds() == (start..start + "shadow".len()))
            .unwrap_or_else(|| panic!("missing reference {marker}"));
        assert_eq!(
            matches!(
                reference.resolution().target(),
                ResolutionTarget::LocalBinding(_)
            ),
            is_local,
            "{marker}"
        );
    }
}

#[test]
fn tokio_155_select_cfg_arms_bind_the_segmented_parser_profile() {
    let manifest = include_str!("fixtures/tokio-macros/Cargo.toml")
        .replace("features = [\"rt\"]", "features = [\"rt\", \"macros\"]");
    let fixture = tokio_macro_fixture(
        &manifest,
        r#"
use runtime::select;

pub async fn inspect() {
    let _ = select! {
        #[cfg(any())]
        _ = unavailable_future() => unavailable_handler(),
        #[cfg(all())]
        value = async { 1 } => value,
        else => 0,
    };
}
"#,
    );
    let snapshot = analyze_fixture_offline(&fixture);
    let status = snapshot
        .modules()
        .iter()
        .find(|module| module.is_crate_root())
        .expect("crate root module")
        .parse_output()
        .syntax_nodes()
        .iter()
        .filter_map(|node| node.macro_invocation())
        .find(|invocation| {
            invocation
                .path()
                .segments()
                .last()
                .is_some_and(|segment| segment.name() == "select")
        })
        .map(|invocation| invocation.input().status().clone())
        .expect("select invocation");

    assert_eq!(
        status,
        MacroInputParseResult::Parsed(MacroParserProfile::Tokio(TokioMacroProfile::SelectCfg))
    );
}

#[test]
fn tokio_feature_gates_do_not_use_the_workspace_union_as_unit_proof() {
    let manifest = include_str!("fixtures/tokio-macros/Cargo.toml");
    let fixture = tokio_macro_fixture(
        manifest,
        r#"
use runtime::{join, pin};

pub async fn probe() {
    let future = async {};
    pin!(future);
    let _ = join!(future);
}
"#,
    );
    let args = ["--format", "json", "--locale", "en-US", "--offline"];
    let output = fixture.run(&args);
    let (status, issues) = scanned_analysis(&output);
    assert_eq!(status, "partial", "{}", output.stdout);
    assert_eq!(issues.len(), 2, "{}", output.stdout);
    assert_eq!(issues[0]["analysis_issue"], "macro_expansion_limited");
    assert_eq!(issues[1]["analysis_issue"], "unsupported_macro_input");
    assert!(issues[1]["message"]
        .as_str()
        .unwrap()
        .contains("missing a feature"));

    // Activating an indirect feature enlarges the global union. It is not an
    // explicit request on the active declaration that this profile knows how to prove.
    let output = fixture.run(&[&args[..], &["--features", "fixture-macros"]].concat());
    let (_, issues) = scanned_analysis(&output);
    assert_eq!(issues.len(), 2, "{}", output.stdout);
    assert_eq!(issues[1]["analysis_issue"], "macro_expansion_limited");
    assert!(issues[1]["message"]
        .as_str()
        .unwrap()
        .contains("is unconfirmed"));
}

#[test]
fn tokio_parser_and_builtin_file_values_preserve_negative_diagnostics() {
    let manifest = include_str!("fixtures/tokio-macros/Cargo.toml")
        .replace("features = [\"rt\"]", "features = [\"rt\", \"macros\"]");
    let fixture = tokio_macro_fixture(
        &manifest,
        r#"
use runtime::select;

pub const FILE: &str = include_str!(external_path!(hidden));
pub async fn rejected() {
    let _ = select! { _ = async {} if true => {} };
    let _ = select! { _ = async {} => () _ = async {} => () };
    #[cfg(any())]
    let _ = select! { _ = => {} };
}
"#,
    );
    let output = fixture.run(&["--format", "json", "--locale", "en-US", "--offline"]);
    let (_, issues) = scanned_analysis(&output);
    assert_eq!(issues.len(), 3, "{}", output.stdout);
    assert_eq!(issues[0]["analysis_issue"], "parser_coverage");
    assert_eq!(issues[1]["analysis_issue"], "invalid_macro_grammar");
    assert_eq!(issues[2]["analysis_issue"], "invalid_macro_grammar");
}

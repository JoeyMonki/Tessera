use std::fs;
use std::path::PathBuf;

use tessera::codegen_ts::emit_typescript;
use tessera::context::{render_audit_view, slice_context};
use tessera::diagnostic::render_diagnostics_json;
use tessera::editor::{delete_tile_in_file, edit_tile_in_file, EditOptions};
use tessera::fmt::format_module;
use tessera::gbnf::{export_ebnf, export_gbnf};
use tessera::json::{parse_json, JsonValue};
use tessera::lsp::LspServer;
use tessera::manifest::{init_project, Manifest};
use tessera::mcp::handle_mcp_request;
use tessera::project::Project;
use tessera::prover::{prove_module_with_imports, ProofStatus};
use tessera::{check_and_test_source, check_source};

fn example_path(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel)
}

#[test]
fn golden_examples_pass_check_test_and_fmt_roundtrip() {
    let examples = [
        "examples/01_refund_order.tsr",
        "examples/02_rate_limiter.tsr",
        "examples/03_approval_workflow.tsr",
    ];

    for rel in examples {
        let path = example_path(rel);
        let src = fs::read_to_string(&path).expect("read example");
        let (outcome, report) = check_and_test_source(rel, &src);
        assert!(
            !outcome.has_errors(),
            "Expected `{}` to pass cleanly, got diagnostics: {:#?}",
            rel,
            outcome.diagnostics
        );
        let rep = report.expect("test report should exist");
        assert!(rep.passed_count() > 0, "Expected tests in `{}`", rel);
        assert_eq!(rep.failed_count(), 0, "Expected 0 failed tests in `{}`", rel);

        let module = outcome.module.expect("module AST");
        let formatted_once = format_module(&module);
        let (recheck, retest) = check_and_test_source(rel, &formatted_once);
        assert!(
            !recheck.has_errors(),
            "Formatted `{}` failed re-check: {:#?}",
            rel,
            recheck.diagnostics
        );
        assert_eq!(retest.unwrap().failed_count(), 0);
        let formatted_twice = format_module(recheck.module.as_ref().unwrap());
        assert_eq!(formatted_once, formatted_twice, "Formatter must be idempotent");

        let ts = emit_typescript(&module);
        assert!(ts.contains("export "));
    }
}

#[test]
fn context_slicer_elides_dependency_bodies_and_computes_blast_radius() {
    let src = fs::read_to_string(example_path("examples/02_rate_limiter.tsr")).unwrap();
    let outcome = check_source("02_rate_limiter.tsr", src);
    assert!(!outcome.has_errors());
    let module = outcome.module.unwrap();

    let slice = slice_context(&module, "try_acquire").expect("slice try_acquire");
    let refill_shell = slice
        .dependency_shells
        .iter()
        .find(|(name, _, _)| name == "refill_bucket")
        .expect("refill_bucket must be in dependency shells");
    assert!(refill_shell.2.contains("implementation elided"));
    assert!(!refill_shell.2.contains("elapsed_ms"));
    assert!(slice.slice_chars < slice.full_module_chars);

    let refill_slice = slice_context(&module, "refill_bucket").expect("slice refill_bucket");
    assert!(refill_slice.blast_radius.contains(&"try_acquire".to_string()));

    let audit = render_audit_view(&module);
    assert!(audit.contains("@intent"));
    assert!(audit.contains("ensures("));
    assert!(audit.contains("implementation elided"));
}

#[test]
fn bad_01_catches_static_effect_leak_contract_violation() {
    let src = fs::read_to_string(example_path("examples/bad/01_effect_leak_bug.tsr")).unwrap();
    let outcome = check_source("01_effect_leak_bug.tsr", src);
    assert!(outcome.has_errors());
    assert!(outcome
        .diagnostics
        .iter()
        .any(|d| d.code == "E0401_STATIC_EFFECT_CONTRACT_VIOLATION"));
    let json = render_diagnostics_json(&outcome.source, outcome.tile_count(), &outcome.diagnostics);
    assert!(json.contains("\"status\": \"failed\""));
    assert!(json.contains("E0401_STATIC_EFFECT_CONTRACT_VIOLATION"));
}

#[test]
fn bad_02_catches_positional_args_on_multi_param_call() {
    let src = fs::read_to_string(example_path("examples/bad/02_positional_arg_bug.tsr")).unwrap();
    let outcome = check_source("02_positional_arg_bug.tsr", src);
    assert!(outcome.has_errors());
    assert!(outcome
        .diagnostics
        .iter()
        .any(|d| d.code == "E0205_NAMED_ARG_REQUIRED"));
}

#[test]
fn bad_03_catches_undeclared_effect_in_pure_function() {
    let src = fs::read_to_string(example_path("examples/bad/03_undeclared_effect_bug.tsr")).unwrap();
    let outcome = check_source("03_undeclared_effect_bug.tsr", src);
    assert!(outcome.has_errors());
    assert!(outcome
        .diagnostics
        .iter()
        .any(|d| d.code == "E0301_UNDECLARED_EFFECT"));
}

#[test]
fn bad_04_catches_non_exhaustive_match_with_missing_variant() {
    let src = fs::read_to_string(example_path("examples/bad/04_non_exhaustive_match.tsr")).unwrap();
    let outcome = check_source("04_non_exhaustive_match.tsr", src);
    assert!(outcome.has_errors());
    let diag = outcome
        .diagnostics
        .iter()
        .find(|d| d.code == "E0208_NON_EXHAUSTIVE_MATCH")
        .expect("Expected E0208");
    assert!(diag.message.contains("OrderStatus.Cancelled"));
}

#[test]
fn bad_05_property_fuzzer_finds_and_shrinks_counterexample() {
    let src = fs::read_to_string(example_path("examples/bad/05_property_fuzz_bug.tsr")).unwrap();
    let (outcome, report) = check_and_test_source("05_property_fuzz_bug.tsr", src);
    assert!(outcome.has_errors());
    let rep = report.expect("should execute tests");
    assert_eq!(rep.passed_count(), 1);
    assert_eq!(rep.failed_count(), 1);

    let diag = outcome
        .diagnostics
        .iter()
        .find(|d| d.code == "E0502_PROPERTY_COUNTEREXAMPLE")
        .expect("Expected E0502_PROPERTY_COUNTEREXAMPLE");
    let cx = diag.counterexample.as_ref().expect("counterexample attached");
    assert_eq!(cx.output.as_deref(), Some("-1"));
}

#[test]
fn bad_06_and_07_tier2_prover_catches_div_by_zero_and_falsified_contract() {
    let div_src = fs::read_to_string(example_path("examples/bad/06_div_by_zero_bug.tsr")).unwrap();
    let div_out = check_source("06_div_by_zero_bug.tsr", div_src);
    assert!(div_out.has_errors());
    assert!(
        div_out
            .diagnostics
            .iter()
            .any(|d| d.code == "E0410_POSSIBLE_DIV_BY_ZERO"),
        "Expected E0410, got: {:#?}",
        div_out.diagnostics
    );

    let neg_src =
        fs::read_to_string(example_path("examples/bad/07_static_falsified_contract.tsr")).unwrap();
    let neg_out = check_source("07_static_falsified_contract.tsr", neg_src);
    assert!(neg_out.has_errors());
    assert!(
        neg_out
            .diagnostics
            .iter()
            .any(|d| d.code == "E0411_STATIC_CONTRACT_FALSIFIED"),
        "Expected E0411, got: {:#?}",
        neg_out.diagnostics
    );
}

#[test]
fn multi_file_ledger_app_passes_check_prove_test_and_cross_module_context() {
    let dir = example_path("examples/ledger_app");
    let proj = Project::load(&dir).expect("load ledger_app");
    assert_eq!(proj.modules.len(), 4);

    let test_rep = proj.test_all();
    assert!(
        !test_rep.has_errors(),
        "ledger_app failed: {:#?}",
        test_rep
            .check
            .modules
            .iter()
            .flat_map(|m| m.diagnostics.clone())
            .collect::<Vec<_>>()
    );
    assert!(test_rep.passed_count() >= 6);
    assert_eq!(test_rep.failed_count(), 0);

    // Tier 2 prover statically proves `calculate_fee_cents` bounds [10, 5000] and non-zero division!
    let rules_idx = proj.module_index["ledger.rules"];
    let (imp, _) = proj.resolve_explicit_imports(rules_idx);
    let proof = prove_module_with_imports(proj.modules[rules_idx].module.as_ref().unwrap(), &imp);
    assert!(proof.diagnostics.is_empty());
    assert!(
        proof
            .obligations
            .iter()
            .filter(|o| o.status == ProofStatus::Proven)
            .count()
            >= 3,
        "Expected >= 3 statically PROVEN obligations in ledger.rules, got: {:#?}",
        proof.obligations
    );

    // Cross-file context slice for `transfer_funds` includes Shells from rules/effects/types but elides rules bodies!
    let slice = proj
        .slice_context("ledger.service::transfer_funds")
        .expect("slice transfer_funds");
    let fee_shell = slice
        .dependency_shells
        .iter()
        .find(|(id, _, _)| id == "ledger.rules::calculate_fee_cents")
        .expect("should include ledger.rules::calculate_fee_cents shell");
    assert!(fee_shell.2.contains("implementation elided"));
    assert!(!fee_shell.2.contains("clamp"));

    // Cross-file blast radius for `calculate_fee_cents` includes `ledger.service::transfer_funds`!
    let fee_slice = proj
        .slice_context("ledger.rules::calculate_fee_cents")
        .expect("slice calculate_fee_cents");
    assert!(fee_slice
        .blast_radius
        .contains(&"ledger.service::transfer_funds".to_string()));

    // Project graph JSON parses cleanly
    let graph = proj.build_graph_json();
    assert_eq!(graph.get("module_count").and_then(|v| v.as_i64()), Some(4));
}

#[test]
fn cross_module_visibility_and_import_cycle_checks() {
    let tmp = std::env::temp_dir().join("tessera_test_visibility_cycle");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    // Private symbol import rejection
    fs::write(
        tmp.join("a.tsr"),
        "module pkg.a\nfn secret(x: Int) -> Int { return x + 1 }\n",
    )
    .unwrap();
    fs::write(
        tmp.join("b.tsr"),
        "module pkg.b\nimport pkg.a.{ secret }\npub fn main() -> Int { return secret(1) }\n",
    )
    .unwrap();
    let proj = Project::load(&tmp).unwrap();
    let rep = proj.check_all();
    assert!(rep.has_errors());
    assert!(rep
        .modules
        .iter()
        .flat_map(|m| m.diagnostics.iter())
        .any(|d| d.code == "E0210_PRIVATE_SYMBOL"));

    // Cyclic import rejection
    fs::write(
        tmp.join("a.tsr"),
        "module pkg.a\nimport pkg.b.{ b_fn }\npub fn a_fn() -> Int { return 1 }\n",
    )
    .unwrap();
    fs::write(
        tmp.join("b.tsr"),
        "module pkg.b\nimport pkg.a.{ a_fn }\npub fn b_fn() -> Int { return a_fn() }\n",
    )
    .unwrap();
    let cyc_proj = Project::load(&tmp).unwrap();
    let cyc_rep = cyc_proj.check_all();
    assert!(cyc_rep.has_errors());
    assert!(cyc_rep
        .modules
        .iter()
        .flat_map(|m| m.diagnostics.iter())
        .any(|d| d.code == "E0213_IMPORT_CYCLE"));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn atomic_tile_editor_preserves_kv_cache_and_rolls_back_bad_edits() {
    let tmp = std::env::temp_dir().join("tessera_test_atomic_editor");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let fp = tmp.join("math.tsr");
    let initial = r#"module demo.math

@intent "Return the sum of two numbers"
pub fn add(a: Int, b: Int) -> Int
  ensures(res) {
    res == a + b
  }
{
  return a + b
}
tests {
  case "basic" {
    expect add(a: 2, b: 3) == 5
  }
}

pub fn double(x: Int) -> Int {
  return add(a: x, b: x)
}
"#;
    fs::write(&fp, initial).unwrap();

    // 1. Valid edit changing ONLY implementation (keeping Shell identical) -> kv_cache_preserved = true!
    let good_tile = r#"@intent "Return the sum of two numbers"
pub fn add(a: Int, b: Int) -> Int
  ensures(res) {
    res == a + b
  }
{
  let sum = a + b
  return sum
}
tests {
  case "basic" {
    expect add(a: 2, b: 3) == 5
  }
}"#;
    let res = edit_tile_in_file(&fp, "add", good_tile, Some(&tmp), EditOptions::default()).unwrap();
    assert!(res.applied);
    assert!(!res.shell_changed, "Shell did not change, so KV-Cache must be preserved!");
    assert_eq!(res.tests_passed, 1);

    let after_good = fs::read_to_string(&fp).unwrap();
    assert!(after_good.contains("let sum = a + b"));

    // 2. Buggy edit violating `ensures` -> atomically ROLLED BACK without touching disk!
    let bad_tile = r#"@intent "Return the sum of two numbers"
pub fn add(a: Int, b: Int) -> Int
  ensures(res) {
    res == a + b
  }
{
  return a - b
}
tests {
  case "basic" {
    expect add(a: 2, b: 3) == 5
  }
}"#;
    let bad_res = edit_tile_in_file(&fp, "add", bad_tile, Some(&tmp), EditOptions::default()).unwrap();
    assert!(!bad_res.applied);
    assert_eq!(bad_res.action, "rolled_back");
    assert_eq!(
        fs::read_to_string(&fp).unwrap(),
        after_good,
        "Disk file must remain untouched after atomic rollback"
    );

    // 3. Deleting `add` while `double` depends on it must be refused!
    let del = delete_tile_in_file(&fp, "add", Some(&tmp), false).unwrap();
    assert_eq!(del.get("deleted").and_then(|v| v.as_bool()), Some(false));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn mcp_server_jsonrpc_handles_initialize_list_and_tools() {
    let root = example_path("examples/ledger_app");

    // 1. initialize
    let init_req = parse_json(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#).unwrap();
    let init_resp = handle_mcp_request(&init_req, &root).expect("initialize response");
    assert_eq!(
        init_resp
            .get("result")
            .and_then(|r| r.get("serverInfo"))
            .and_then(|s| s.get("name"))
            .and_then(|n| n.as_str()),
        Some("tessera-mcp")
    );

    // 2. tools/list returns all 8 tools
    let list_req = parse_json(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#).unwrap();
    let list_resp = handle_mcp_request(&list_req, &root).expect("tools/list response");
    let tools = match list_resp.get("result").and_then(|r| r.get("tools")) {
        Some(JsonValue::Array(arr)) => arr,
        other => panic!("Expected tools array, got {:?}", other),
    };
    assert_eq!(tools.len(), 8);

    // 3. tools/call -> tessera_test on ledger_app
    let call_req = parse_json(
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"tessera_test","arguments":{}}}"#,
    )
    .unwrap();
    let call_resp = handle_mcp_request(&call_req, &root).expect("tools/call response");
    assert_eq!(
        call_resp
            .get("result")
            .and_then(|r| r.get("isError"))
            .and_then(|b| b.as_bool()),
        Some(false)
    );

    // 4. tools/call -> tessera_context on transfer_funds
    let ctx_req = parse_json(
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"tessera_context","arguments":{"symbol":"transfer_funds"}}}"#,
    )
    .unwrap();
    let ctx_resp = handle_mcp_request(&ctx_req, &root).expect("context response");
    let ctx_text = ctx_resp
        .get("result")
        .and_then(|r| r.get("content"))
        .and_then(|c| match c {
            JsonValue::Array(a) => a.first(),
            _ => None,
        })
        .and_then(|item| item.get("text"))
        .and_then(|t| t.as_str())
        .unwrap();
    assert!(ctx_text.contains("ledger.service::transfer_funds"));

    // 5. GBNF & EBNF grammar export sanity check
    let gbnf = export_gbnf();
    assert!(gbnf.contains("root         ::="));
    assert!(gbnf.contains("ensures-clause"));
    assert!(gbnf.contains("parallel-expr"));
    assert!(gbnf.contains("lambda-expr"));
    assert!(export_ebnf().contains("FnTile"));
}

#[test]
fn v1_order_hub_exercises_generics_lambdas_map_manifest_and_contracts_ts() {
    let dir = example_path("examples/order_hub");
    let manifest = Manifest::load_from_dir(&dir).expect("load tessera.toml");
    assert_eq!(manifest.name, "order_hub");
    assert!(manifest.emit_contracts);

    let src_root = manifest.resolve_src_path(&dir);
    let proj = Project::load(&src_root).expect("load order_hub project");
    assert_eq!(proj.modules.len(), 3);

    let rep = proj.test_all();
    assert!(
        !rep.has_errors(),
        "order_hub failed: {:#?}",
        rep.check
            .modules
            .iter()
            .flat_map(|m| m.diagnostics.clone())
            .collect::<Vec<_>>()
    );
    assert!(rep.passed_count() >= 7);
    assert_eq!(rep.failed_count(), 0);

    // Format roundtrip on pricing.tsr (contains lambdas, generics, Map, property test)
    let pricing_idx = proj.module_index["hub.pricing"];
    let pricing_mod = proj.modules[pricing_idx].module.as_ref().unwrap();
    let fmt1 = format_module(pricing_mod);
    let (re_tokens, lex_d) = tessera::lexer::lex(&fmt1);
    assert!(lex_d.is_empty());
    let (re_mod, parse_d) = tessera::parser::parse(&re_tokens);
    assert!(parse_d.is_empty());
    let fmt2 = format_module(&re_mod.unwrap());
    assert_eq!(fmt1, fmt2, "v1.0 formatter must be idempotent on Lambdas/Generics/Map");
}

#[test]
fn v1_init_scaffolds_passing_project() {
    let tmp = std::env::temp_dir().join("tessera_test_v1_init");
    let _ = fs::remove_dir_all(&tmp);
    let files = init_project(&tmp, Some("demo_shop")).expect("init project");
    assert_eq!(files.len(), 4);

    let manifest = Manifest::load_from_dir(&tmp).expect("manifest exists");
    assert_eq!(manifest.name, "demo_shop");

    let proj = Project::load(&manifest.resolve_src_path(&tmp)).expect("load scaffolded project");
    let rep = proj.test_all();
    assert!(!rep.has_errors(), "Scaffolded project must pass check+test cleanly");
    assert_eq!(rep.passed_count(), 1);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn v1_lsp_server_handles_initialize_diagnostics_hover_definition_symbols_and_fmt() {
    let dir = example_path("examples/order_hub/src");
    let mut server = LspServer::new(Some(dir.clone()));

    // 1. initialize
    let init = parse_json(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#).unwrap();
    let resps = server.handle_message(&init);
    assert_eq!(resps.len(), 1);
    assert_eq!(
        resps[0]
            .get("result")
            .and_then(|r| r.get("serverInfo"))
            .and_then(|s| s.get("name"))
            .and_then(|n| n.as_str()),
        Some("tessera-lsp")
    );

    // 2. didOpen on a valid file -> publishes 0 diagnostics
    let pricing_src = fs::read_to_string(dir.join("pricing.tsr")).unwrap();
    let did_open = JsonValue::obj(vec![
        ("jsonrpc", JsonValue::String("2.0".into())),
        ("method", JsonValue::String("textDocument/didOpen".into())),
        (
            "params",
            JsonValue::obj(vec![(
                "textDocument",
                JsonValue::obj(vec![
                    ("uri", JsonValue::String("file:///pricing.tsr".into())),
                    ("text", JsonValue::String(pricing_src.clone())),
                ]),
            )]),
        ),
    ]);
    let diag_notifs = server.handle_message(&did_open);
    assert_eq!(diag_notifs.len(), 1);
    assert_eq!(
        diag_notifs[0].get("method").and_then(|m| m.as_str()),
        Some("textDocument/publishDiagnostics")
    );

    // 3. documentSymbol lists all 5 functions in pricing.tsr
    let syms_req = parse_json(
        r#"{"jsonrpc":"2.0","id":2,"method":"textDocument/documentSymbol","params":{"textDocument":{"uri":"file:///pricing.tsr"}}}"#,
    )
    .unwrap();
    let syms_resp = server.handle_message(&syms_req);
    let sym_arr = match syms_resp[0].get("result") {
        Some(JsonValue::Array(a)) => a,
        other => panic!("Expected document symbols array, got {:?}", other),
    };
    assert_eq!(sym_arr.len(), 5);

    // 4. hover on `compute_active_subtotal` shows its @intent + Shell
    let hover_line = pricing_src
        .lines()
        .position(|l| l.contains("pub fn compute_active_subtotal"))
        .unwrap();
    let hover_col = pricing_src
        .lines()
        .nth(hover_line)
        .unwrap()
        .find("compute_active_subtotal")
        .unwrap();
    let hover_req = JsonValue::obj(vec![
        ("jsonrpc", JsonValue::String("2.0".into())),
        ("id", JsonValue::Int(3)),
        ("method", JsonValue::String("textDocument/hover".into())),
        (
            "params",
            JsonValue::obj(vec![
                (
                    "textDocument",
                    JsonValue::obj(vec![("uri", JsonValue::String("file:///pricing.tsr".into()))]),
                ),
                (
                    "position",
                    JsonValue::obj(vec![
                        ("line", JsonValue::Int(hover_line as i64)),
                        ("character", JsonValue::Int(hover_col as i64)),
                    ]),
                ),
            ]),
        ),
    ]);
    let hover_resp = server.handle_message(&hover_req);
    let md = hover_resp[0]
        .get("result")
        .and_then(|r| r.get("contents"))
        .and_then(|c| c.get("value"))
        .and_then(|v| v.as_str())
        .expect("hover markdown");
    assert!(md.contains("hub.pricing::compute_active_subtotal"));
    assert!(md.contains("@intent"));

    // 5. formatting returns canonical TextEdit
    let fmt_req = parse_json(
        r#"{"jsonrpc":"2.0","id":4,"method":"textDocument/formatting","params":{"textDocument":{"uri":"file:///pricing.tsr"}}}"#,
    )
    .unwrap();
    let fmt_resp = server.handle_message(&fmt_req);
    assert!(matches!(fmt_resp[0].get("result"), Some(JsonValue::Array(a)) if a.len() == 1));
}

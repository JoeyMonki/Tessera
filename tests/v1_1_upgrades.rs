use std::fs;
use std::path::PathBuf;
use std::process::Command;

use tessera::checker::ImportedSymbols;
use tessera::codegen_rust::{
    emit_rust_with_concurrency, ConcurrencyMode, RustEmitOptions,
};
use tessera::context::compute_tile_hashes;
use tessera::editor::{
    add_test_to_tile_in_file, delete_tile_in_file, edit_tile_in_file, rename_symbol_in_project,
    replace_tile_core_in_file, EditOptions,
};
use tessera::gbnf::export_gbnf;
use tessera::json::{parse_json, JsonValue};
use tessera::mcp::McpServer;
use tessera::project::Project;
use tessera::prover::{prove_module, ProofStatus};
use tessera::{check_and_test_source, check_source};

fn example_path(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel)
}

fn mcp_text(resp: &JsonValue) -> &str {
    resp.get("result")
        .and_then(|r| r.get("content"))
        .and_then(|c| match c {
            JsonValue::Array(a) => a.first(),
            _ => None,
        })
        .and_then(|item| item.get("text"))
        .and_then(|t| t.as_str())
        .unwrap_or("")
}

fn mcp_is_err(resp: &JsonValue) -> Option<bool> {
    resp.get("result")
        .and_then(|r| r.get("isError"))
        .and_then(|b| b.as_bool())
}

fn fresh_temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

// =========================================================================
// 1. AST Symbol Graph: Zero Text-Heuristic False Positives + Shadowing Safety
// =========================================================================

#[test]
fn ast_symbol_graph_eliminates_text_false_positives_and_respects_shadowing() {
    let tmp = fresh_temp_dir("tessera_v11_ast_symbol_graph");

    fs::write(
        tmp.join("base.tsr"),
        r#"module pkg.base

pub type Money = newtype Int where self >= 0

pub fn secret_calc(x: Int) -> Int {
  return x * 2
}
"#,
    )
    .unwrap();

    fs::write(
        tmp.join("mid.tsr"),
        r#"module pkg.mid

import pkg.base.{ Money }

pub type Invoice = record {
  id: Int,
  total: Money,
}
"#,
    )
    .unwrap();

    fs::write(
        tmp.join("app.tsr"),
        r#"module pkg.app

import pkg.base.{ secret_calc }
import pkg.mid.{ Invoice }

pub type Holder = record {
  secret_calc: Int,
}

// Mentions `secret_calc` ONLY in comment, string literal, field access, and shadowed local!
pub fn deceptive_user(h: Holder) -> String {
  let label = "secret_calc"
  let secret_calc = h.secret_calc + 1
  return label + Int.to_string(secret_calc)
}

// Genuinely calls `pkg.base::secret_calc` and uses transitive type `Invoice -> Money`
pub fn real_caller(inv: Invoice) -> Int {
  return secret_calc(inv.id)
}
"#,
    )
    .unwrap();

    let proj = Project::load(&tmp).unwrap();
    let check = proj.check_all();
    assert!(
        !check.has_errors(),
        "Project should check cleanly: {:#?}",
        check
            .modules
            .iter()
            .flat_map(|m| m.diagnostics.clone())
            .collect::<Vec<_>>()
    );

    let graph = proj.build_symbol_graph();
    let deceptive_deps = &graph.deps["pkg.app::deceptive_user"];
    assert!(
        !deceptive_deps.contains("pkg.base::secret_calc"),
        "Shadowed local/comment/string/field `secret_calc` must NOT create a false dependency! Got: {:?}",
        deceptive_deps
    );
    let real_deps = &graph.deps["pkg.app::real_caller"];
    assert!(real_deps.contains("pkg.base::secret_calc"));
    assert!(real_deps.contains("pkg.mid::Invoice"));

    let calc_blast = &graph.rev_deps["pkg.base::secret_calc"];
    assert!(calc_blast.contains("pkg.app::real_caller"));
    assert!(!calc_blast.contains("pkg.app::deceptive_user"));

    // Cross-module transitive non-fn BFS: slicing `real_caller` must include BOTH `pkg.mid::Invoice` AND transitive `pkg.base::Money`, sorted canonically!
    let slice = proj.slice_context("pkg.app::real_caller").unwrap();
    let shell_ids: Vec<&str> = slice
        .dependency_shells
        .iter()
        .map(|(id, _, _)| id.as_str())
        .collect();
    assert_eq!(
        shell_ids,
        vec!["pkg.base::Money", "pkg.base::secret_calc", "pkg.mid::Invoice"],
        "Dependency shells must include multi-hop transitive types in deterministic sorted order"
    );

    let _ = fs::remove_dir_all(&tmp);
}

// =========================================================================
// 2. Triple Hashes (shell / body / tests) + Cross-Module Incremental Rollback
// =========================================================================

#[test]
fn triple_hashes_decouple_shell_body_tests_and_cross_module_edit_rolls_back() {
    let tmp = fresh_temp_dir("tessera_v11_cross_mod_rollback");

    let rules_fp = tmp.join("rules.tsr");
    let svc_fp = tmp.join("service.tsr");

    fs::write(
        &rules_fp,
        r#"module shop.rules

@intent "Compute fee"
pub fn fee(amount: Int) -> Int {
  return amount / 10
}
tests {
  case "basic" {
    expect fee(100) == 10
  }
}
"#,
    )
    .unwrap();

    fs::write(
        &svc_fp,
        r#"module shop.service

import shop.rules.{ fee }

pub fn total(amount: Int) -> Int {
  return amount + fee(amount)
}
tests {
  case "total includes fee" {
    expect total(100) == 110
  }
}
"#,
    )
    .unwrap();

    // 1. Capture initial triple hashes
    let proj0 = Project::load(&tmp).unwrap();
    let (_, orig_tile) = proj0.find_tile("shop.rules::fee").unwrap();
    let h0 = compute_tile_hashes(orig_tile);

    // 2. Add a test case via `add_test_to_tile_in_file`:
    //    shell_hash & body_hash MUST stay identical; ONLY tests_hash changes; downstream SKIPPED!
    let add_test = add_test_to_tile_in_file(
        &rules_fp,
        "fee",
        r#"case "zero" { expect fee(0) == 0 }"#,
        Some(&tmp),
        EditOptions::default(),
    )
    .unwrap();
    assert!(add_test.applied);
    assert_eq!(add_test.action, "test_added");
    assert!(!add_test.shell_changed, "Adding a test must NOT change shell_hash!");
    assert!(!add_test.body_changed, "Adding a test must NOT change body_hash!");
    assert!(add_test.tests_changed, "Adding a test MUST change tests_hash!");
    assert_eq!(add_test.new_shell_hash.as_deref(), Some(h0.shell_hash.as_str()));
    assert_eq!(add_test.new_body_hash.as_deref(), Some(h0.body_hash.as_str()));
    assert_eq!(add_test.skipped_downstream_modules, vec!["shop.service"]);
    assert_eq!(add_test.rechecked_modules, vec!["shop.rules"]);

    // 3. Replace ONLY body via `replace_tile_core_in_file` with valid optimistic lock:
    //    shell_hash & tests_hash MUST stay identical; ONLY body_hash changes; downstream SKIPPED!
    let mut lock_opts = EditOptions::default();
    lock_opts.expected_shell_hash = Some(h0.shell_hash.clone());
    let core_edit = replace_tile_core_in_file(
        &rules_fp,
        "fee",
        "{\n  let tenth = amount / 10\n  return tenth\n}",
        Some(&tmp),
        lock_opts,
    )
    .unwrap();
    assert!(core_edit.applied);
    assert_eq!(core_edit.action, "core_replaced");
    assert!(!core_edit.shell_changed);
    assert!(core_edit.body_changed);
    assert!(!core_edit.tests_changed);
    assert_eq!(core_edit.skipped_downstream_modules, vec!["shop.service"]);
    assert_eq!(core_edit.tests_passed, 2);

    // 4. Stale optimistic lock (`expected_core_hash` from before edits) MUST reject cleanly!
    let mut stale_opts = EditOptions::default();
    stale_opts.expected_core_hash = Some(h0.core_hash.clone());
    let stale_res = replace_tile_core_in_file(
        &rules_fp,
        "fee",
        "{ return amount / 10 }",
        Some(&tmp),
        stale_opts,
    )
    .unwrap();
    assert!(!stale_res.applied);
    assert_eq!(stale_res.action, "rejected_stale_hash");
    assert!(stale_res
        .diagnostics
        .iter()
        .any(|d| d.code == "E0601_HASH_MISMATCH"));

    // 5. Breaking Shell edit to `shop.rules::fee` (adds a 2nd required param `rate: Int`):
    //    `rules.tsr` itself passes with its updated test, BUT `shop.service::total` breaks!
    //    MUST detect downstream failure, roll back `rules.tsr` untouched, and report downstream diagnostics!
    let before_breaking = fs::read_to_string(&rules_fp).unwrap();
    let breaking = edit_tile_in_file(
        &rules_fp,
        "fee",
        r#"@intent "Compute fee with rate"
pub fn fee(amount: Int, rate: Int) -> Int {
  return amount * rate / 100
}
tests {
  case "basic" {
    expect fee(amount: 100, rate: 10) == 10
  }
}"#,
        Some(&tmp),
        EditOptions::default(),
    )
    .unwrap();
    assert!(
        !breaking.applied,
        "Breaking downstream callers MUST cause atomic rollback!"
    );
    assert_eq!(breaking.action, "rolled_back");
    assert!(breaking.shell_changed);
    assert!(breaking
        .rechecked_modules
        .contains(&"shop.service".to_string()));
    assert!(
        !breaking.downstream_diagnostics.is_empty(),
        "Expected downstream diagnostics pointing to shop.service"
    );
    assert_eq!(
        fs::read_to_string(&rules_fp).unwrap(),
        before_breaking,
        "Disk file must remain untouched after cross-module rollback!"
    );

    // 6. Compatible Shell edit (updating `@intent` only): rechecks downstream AND commits!
    let compat = edit_tile_in_file(
        &rules_fp,
        "fee",
        r#"@intent "Compute 10% platform fee"
pub fn fee(amount: Int) -> Int {
  return amount / 10
}
tests {
  case "basic" {
    expect fee(100) == 10
  }
}"#,
        Some(&tmp),
        EditOptions::default(),
    )
    .unwrap();
    assert!(compat.applied);
    assert!(compat.shell_changed);
    assert!(compat.rechecked_modules.contains(&"shop.service".to_string()));
    assert!(compat.tests_passed >= 2);

    let _ = fs::remove_dir_all(&tmp);
}

// =========================================================================
// 3. Cross-Module Scope-Aware AST Rename (`rename_symbol_in_project`)
// =========================================================================

#[test]
fn ast_rename_updates_all_importing_modules_and_preserves_shadowed_locals() {
    let tmp = fresh_temp_dir("tessera_v11_ast_rename");

    fs::write(
        tmp.join("math.tsr"),
        r#"module calc.math

pub fn old_add(a: Int, b: Int) -> Int {
  return a + b
}
tests {
  case "works" {
    expect old_add(a: 2, b: 3) == 5
  }
}
"#,
    )
    .unwrap();

    fs::write(
        tmp.join("use_math.tsr"),
        r#"module calc.app

import calc.math.{ old_add }

pub fn run(x: Int) -> Int {
  let shadowed = {
    let old_add = 10
    old_add + 1
  }
  return old_add(a: x, b: shadowed)
}
tests {
  case "run" {
    expect run(4) == 15
  }
}
"#,
    )
    .unwrap();

    let res = rename_symbol_in_project(&tmp, "calc.math::old_add", "sum_pair", true, true).unwrap();
    assert!(res.applied, "Rename should succeed: {:#?}", res.diagnostics);
    assert_eq!(res.action, "renamed");
    assert_eq!(res.modified_files.len(), 2);
    assert_eq!(res.tests_passed, 2);

    let app_src = fs::read_to_string(tmp.join("use_math.tsr")).unwrap();
    assert!(app_src.contains("import calc.math.{ sum_pair }"));
    assert!(app_src.contains("return sum_pair(a: x, b: shadowed)"));
    assert!(
        app_src.contains("let old_add = 10"),
        "Shadowed local variable `old_add` must NOT be renamed!"
    );

    // Reject renaming to a reserved keyword (`todo`) or invalid casing (`BadName`)
    assert!(rename_symbol_in_project(&tmp, "sum_pair", "todo", true, true).is_err());
    assert!(rename_symbol_in_project(&tmp, "sum_pair", "BadName", true, true).is_err());

    let _ = fs::remove_dir_all(&tmp);
}

// =========================================================================
// 4. `todo` Skeleton Mode (Spec-First -> Audit -> Parallel Core Fill -> Build)
// =========================================================================

#[test]
fn todo_skeleton_mode_enables_spec_first_workflow_and_blocks_production_build() {
    let tmp = fresh_temp_dir("tessera_v11_todo_workflow");

    let pay_fp = tmp.join("pay.tsr");
    fs::write(
        &pay_fp,
        r#"module pay.core

pub effect Gateway {
  charge(amount: Int) -> Result<String, String>
}

@intent "Charge positive amount through gateway"
pub fn process_payment(amount: Int where amount > 0) -> Result<String, String>
  uses [Gateway.charge]
{
  todo("call Gateway.charge and validate receipt")
}
tests {
  case "charges gateway" {
    mock Gateway.charge => Ok("tx_1")
    expect process_payment(100) == Ok("tx_1")
  }
}

pub fn positive_stub(x: Int) -> Int
  ensures(res) {
    res >= 0
  }
{
  todo("implement positive_stub")
}
"#,
    )
    .unwrap();

    // 1. Tier 1 + Tier 2 check PASSES with 0 errors and W0701_TODO_STUB warnings!
    let src = fs::read_to_string(&pay_fp).unwrap();
    let out = check_source("pay.tsr", &src);
    assert!(
        !out.has_errors(),
        "Skeleton with `todo` must pass Tier 1+2 check with 0 errors, got: {:#?}",
        out.diagnostics
    );
    assert!(out.diagnostics.iter().any(|d| d.code == "W0701_TODO_STUB"));

    // 2. Prover must NEVER falsely mark `positive_stub`'s `ensures` as PROVEN
    let proof = prove_module(out.module.as_ref().unwrap());
    assert!(proof
        .obligations
        .iter()
        .all(|o| o.status != ProofStatus::Proven));

    // 3. Tier 3 sandbox cleanly reports E0503_TODO_UNIMPLEMENTED when executing a stub
    let (test_out, test_rep) = check_and_test_source("pay.tsr", &src);
    assert_eq!(test_rep.unwrap().failed_count(), 1);
    assert!(test_out
        .diagnostics
        .iter()
        .any(|d| d.code == "E0503_TODO_UNIMPLEMENTED"));

    // 4. MCP Server: `tessera_index` flags stub_count == 2, `tessera_build_rust` refuses build!
    let mut mcp = McpServer::new(tmp.clone());
    let idx_req = parse_json(
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"tessera_index","arguments":{"write":true}}}"#,
    )
    .unwrap();
    let idx_resp = mcp.handle_request(&idx_req).unwrap();
    let idx_txt = mcp_text(&idx_resp);
    let idx_json = parse_json(idx_txt).unwrap();
    assert_eq!(idx_json.get("stub_count").and_then(|v| v.as_i64()), Some(2));

    let build_req = parse_json(
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"tessera_build_rust","arguments":{}}}"#,
    )
    .unwrap();
    let build_resp = mcp.handle_request(&build_req).unwrap();
    assert_eq!(
        build_resp
            .get("result")
            .and_then(|r| r.get("isError"))
            .and_then(|b| b.as_bool()),
        Some(true),
        "Production Rust build must refuse remaining `todo` stubs"
    );

    // 5. Worker Agent fills BOTH stubs via `tessera_replace_core` with locked Shell!
    let fill1 = parse_json(
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"tessera_replace_core","arguments":{"file":"pay.tsr","tile_name":"process_payment","body":"{ return Gateway.charge(amount) }"}}}"#,
    )
    .unwrap();
    let fill1_resp = mcp.handle_request(&fill1).unwrap();
    assert_eq!(
        fill1_resp
            .get("result")
            .and_then(|r| r.get("isError"))
            .and_then(|b| b.as_bool()),
        Some(false)
    );

    let fill2 = parse_json(
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"tessera_replace_core","arguments":{"file":"pay.tsr","tile_name":"positive_stub","body":"{ return Int.abs(x) }"}}}"#,
    )
    .unwrap();
    let fill2_resp = mcp.handle_request(&fill2).unwrap();
    assert_eq!(
        fill2_resp
            .get("result")
            .and_then(|r| r.get("isError"))
            .and_then(|b| b.as_bool()),
        Some(false)
    );

    // 6. Now `tessera_build_rust` succeeds with 0 stubs!
    let build2 = mcp.handle_request(&build_req).unwrap();
    assert_eq!(
        build2
            .get("result")
            .and_then(|r| r.get("isError"))
            .and_then(|b| b.as_bool()),
        Some(false)
    );

    // 7. GBNF grammar exports `todo-expr`
    assert!(export_gbnf().contains("todo-expr"));

    let _ = fs::remove_dir_all(&tmp);
}

// =========================================================================
// 5. Stateful MCP Incremental ProjectCache + Fresh `.tessera/graph.json` Reuse
// =========================================================================

#[test]
fn mcp_server_incremental_cache_skips_unchanged_files_and_modules() {
    let tmp = fresh_temp_dir("tessera_v11_mcp_cache");

    let a_fp = tmp.join("a.tsr");
    let b_fp = tmp.join("b.tsr");
    fs::write(&a_fp, "module inc.a\n\npub fn base(x: Int) -> Int {\n  return x + 1\n}\n").unwrap();
    fs::write(
        &b_fp,
        "module inc.b\n\nimport inc.a.{ base }\n\npub fn top(x: Int) -> Int {\n  return base(x) * 2\n}\n",
    )
    .unwrap();

    let mut server = McpServer::new(tmp.clone());
    let check_req = parse_json(
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"tessera_check","arguments":{}}}"#,
    )
    .unwrap();

    // 1st call: cold cache -> parses 2, checks 2
    let r1 = server.handle_request(&check_req).unwrap();
    assert_eq!(mcp_is_err(&r1), Some(false));
    assert_eq!(server.last_cache_stats.files_reparsed, 2);
    assert_eq!(server.last_cache_stats.modules_rechecked, 2);

    // 2nd call: warm cache -> reuses BOTH files & BOTH check results (0 reparsed, 0 rechecked!)
    let r2 = server.handle_request(&check_req).unwrap();
    assert_eq!(mcp_is_err(&r2), Some(false));
    assert_eq!(server.last_cache_stats.files_reused, 2);
    assert_eq!(server.last_cache_stats.files_reparsed, 0);
    assert_eq!(server.last_cache_stats.modules_check_cached, 2);
    assert_eq!(server.last_cache_stats.modules_rechecked, 0);

    // Write graph.json and verify `load_fresh_graph_index()` succeeds
    let proj = Project::load(&tmp).unwrap();
    proj.write_graph_index().unwrap();
    assert!(proj.load_fresh_graph_index().is_some());

    // Edit ONLY `inc.a::base` body via `tessera_replace_core` (Shell unchanged!):
    // Next `tessera_check` reparses ONLY `a.tsr` (1 file) and rechecks ONLY `inc.a` (1 module);
    // downstream `inc.b` stays cached because `inc.a`'s shell_hash did NOT change!
    let edit_req = parse_json(
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"tessera_replace_core","arguments":{"file":"a.tsr","tile_name":"base","body":"{ let y = x + 1\n return y }"}}}"#,
    )
    .unwrap();
    let er = server.handle_request(&edit_req).unwrap();
    assert_eq!(mcp_is_err(&er), Some(false));

    // Stale graph.json must now be detected via source_fingerprint mismatch!
    let proj_after = Project::load(&tmp).unwrap();
    assert!(proj_after.load_fresh_graph_index().is_none());

    let r3 = server.handle_request(&check_req).unwrap();
    assert_eq!(mcp_is_err(&r3), Some(false));
    assert_eq!(server.last_cache_stats.files_reused, 1);
    assert_eq!(server.last_cache_stats.files_reparsed, 1);
    assert_eq!(server.last_cache_stats.modules_check_cached, 1);
    assert_eq!(server.last_cache_stats.modules_rechecked, 1);

    let _ = fs::remove_dir_all(&tmp);
}

// =========================================================================
// 6. COW `Arc<BTreeMap>` `TsrMap` + True Concurrent `ConcurrencyMode::Async`
// =========================================================================

#[test]
fn cow_tsr_map_scale_and_async_concurrency_lowering_compile_and_interleave() {
    // Part A: Build multi-module flagship `examples/order_hub` with `ConcurrencyMode::Async` + `--contracts`
    //         and execute its `parallel` block through `tsr_block_on` with true async future interleaving!
    let order_hub_proj = Project::load(&example_path("examples/order_hub/src")).unwrap();
    let crate_dir = fresh_temp_dir("tessera_v11_async_order_hub");
    order_hub_proj
        .build_rust_dir_with_concurrency(
            &crate_dir,
            RustEmitOptions {
                emit_contracts: true,
                standalone: false,
            },
            ConcurrencyMode::Async,
        )
        .expect("build async order_hub crate");

    // Also emit a standalone async module testing true concurrent polling in `parallel`:
    // Branch `first` returns `Poll::Pending` until branch `second` runs and sets an `AtomicBool`!
    // Sequential execution would DEADLOCK; true concurrent `tsr_poll_fn` finishes immediately!
    let async_tsr = r#"module async_demo

pub effect Latch {
  wait_for_peer() -> Int
  signal_peer() -> Int
}

pub fn run_concurrent() -> Int
  uses [Latch.wait_for_peer, Latch.signal_peer]
  ensures(res) {
    res == 42
  }
{
  let pair = parallel {
    first: Latch.wait_for_peer(),
    second: Latch.signal_peer(),
  }
  return pair.first + pair.second
}
"#;
    let async_out = check_source("async_demo.tsr", async_tsr);
    assert!(!async_out.has_errors(), "{:#?}", async_out.diagnostics);
    let async_rs = emit_rust_with_concurrency(
        async_out.module.as_ref().unwrap(),
        &ImportedSymbols::default(),
        RustEmitOptions {
            emit_contracts: true,
            standalone: false,
        },
        ConcurrencyMode::Async,
    );
    fs::write(crate_dir.join("async_demo.rs"), async_rs).unwrap();

    fs::write(
        crate_dir.join("main.rs"),
        r#"#![allow(unused_variables, dead_code, unused_parens, non_snake_case, unused_imports)]
mod tessera_rt;
mod hub_models;
mod hub_pricing;
mod hub_checkout;
mod async_demo;

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};

use hub_checkout::{checkout_cart, ClockEffect, CouponStoreEffect, InventoryStoreEffect};
use hub_models::{CartLine, CheckoutReceipt, Envelope, Sku};
use tessera_rt::{tsr_block_on, tsr_ready, TsrFuture, TsrMap};

struct AsyncInv;
impl InventoryStoreEffect for AsyncInv {
    fn snapshot<'a>(&'a self) -> TsrFuture<'a, Result<TsrMap<Sku, i64>, String>> {
        tsr_ready(Ok(TsrMap::empty().set(Sku(String::from("GPU-1")), 10)))
    }
    fn reserve<'a>(&'a self, _sku_summary: String, _amount_cents: i64) -> TsrFuture<'a, Result<(), String>> {
        tsr_ready(Ok(()))
    }
}
struct AsyncCoupon;
impl CouponStoreEffect for AsyncCoupon {
    fn lookup_percent<'a>(&'a self, _code: String) -> TsrFuture<'a, Option<i64>> {
        tsr_ready(Some(20))
    }
}
struct AsyncClock;
impl ClockEffect for AsyncClock {
    fn now_ms<'a>(&'a self) -> TsrFuture<'a, i64> {
        tsr_ready(1750000000)
    }
}

struct WaitUntilReady(Arc<AtomicBool>);
impl Future for WaitUntilReady {
    type Output = i64;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<i64> {
        if self.0.load(Ordering::SeqCst) {
            Poll::Ready(30)
        } else {
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }
}

struct InterleaveLatch {
    flag: Arc<AtomicBool>,
}
impl async_demo::LatchEffect for InterleaveLatch {
    fn wait_for_peer<'a>(&'a self) -> TsrFuture<'a, i64> {
        Box::pin(WaitUntilReady(Arc::clone(&self.flag)))
    }
    fn signal_peer<'a>(&'a self) -> TsrFuture<'a, i64> {
        let f = Arc::clone(&self.flag);
        Box::pin(async move {
            f.store(true, Ordering::SeqCst);
            12
        })
    }
}

fn main() {
    // 1. Verify O(log n) COW TsrMap at scale (2,000 inserts + sorted keys + immutability)
    let mut m = TsrMap::empty();
    for i in 0..2000i64 {
        m = m.into_set(format!("k{:04}", 1999 - i), i);
    }
    assert_eq!(m.len(), 2000);
    let keys = m.keys();
    assert_eq!(keys[0], "k0000");
    assert_eq!(keys[1999], "k1999");
    let snap = m.clone();
    let m2 = m.into_set(String::from("k0000"), 99999);
    assert_eq!(snap.get(&String::from("k0000")), Some(1999));
    assert_eq!(m2.get(&String::from("k0000")), Some(99999));

    // 2. Verify async `order_hub::checkout_cart` with runtime contracts!
    let cart = vec![CartLine {
        sku: Sku(String::from("GPU-1")),
        unit_price_cents: 50000,
        qty: 2,
        active: true,
    }
    .__check()];
    let res = tsr_block_on(checkout_cart(
        cart,
        Some(String::from("VIP20")),
        &AsyncClock,
        &AsyncCoupon,
        &AsyncInv,
    ));
    assert_eq!(
        res,
        Envelope::Success {
            data: CheckoutReceipt {
                sku_summary: String::from("GPU-1"),
                subtotal_cents: 100000,
                discount_cents: 20000,
                payable_cents: 80000,
            },
            timestamp_ms: 1750000000,
        }
    );

    // 3. Prove true concurrent interleaving inside async `parallel`!
    let latch = InterleaveLatch {
        flag: Arc::new(AtomicBool::new(false)),
    };
    let sum = tsr_block_on(async_demo::run_concurrent(&latch));
    assert_eq!(sum, 42);
    println!("V11_ASYNC_AND_COW_MAP_OK");
}
"#,
    )
    .unwrap();

    let bin = crate_dir.join(if cfg!(windows) {
        "async_test.exe"
    } else {
        "async_test"
    });
    let comp = Command::new("rustc")
        .args(["--edition", "2021", "-D", "warnings"])
        .arg(crate_dir.join("main.rs"))
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("invoke rustc");
    assert!(
        comp.status.success(),
        "rustc -D warnings failed on async crate!\nSTDERR:\n{}",
        String::from_utf8_lossy(&comp.stderr)
    );
    let run = Command::new(&bin).output().expect("run async binary");
    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    let _ = fs::remove_dir_all(&crate_dir);
    assert!(
        run.status.success() && stdout.contains("V11_ASYNC_AND_COW_MAP_OK"),
        "Async binary failed!\nSTDOUT:\n{}\nSTDERR:\n{}",
        stdout,
        stderr
    );
}

// =========================================================================
// 7. Edge-Case Regressions (BOM, Same-Length Cache Edit, Multi-Stmt Core,
//    Wrapped `tests { ... }`, Duplicate Tile Name Delete, Generic Async Ensures)
// =========================================================================

#[test]
fn redteam_edge_cases_bom_same_len_cache_braces_wrapped_tests_and_dup_delete() {
    let tmp = fresh_temp_dir("tessera_v11_redteam_edges");

    // 1. UTF-8 BOM prefix parses cleanly (Windows editors / PowerShell)
    let bom_src = "\u{feff}module demo.bom\n\npub fn f(x: Int) -> Int {\n  return x + 1\n}\n";
    let bom_out = check_source("bom.tsr", bom_src);
    assert!(!bom_out.has_errors(), "BOM file failed: {:#?}", bom_out.diagnostics);

    // 2. Rapid same-length external file edit invalidates ProjectCache immediately (Windows mtime safety)
    let f1 = tmp.join("a.tsr");
    let f2 = tmp.join("b.tsr");
    fs::write(&f1, "module m.a\n\npub fn helper(x: Int) -> Int {\n  return x + 1\n}\npub fn use_h() -> Int {\n  return helper(1)\n}\n").unwrap();
    fs::write(&f2, "module m.b\n\npub fn helper(x: Int) -> Int {\n  return x + 1\n}\n").unwrap();

    let mut mcp = McpServer::new(tmp.clone());
    let check_req = parse_json(
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"tessera_check","arguments":{}}}"#,
    )
    .unwrap();
    assert_eq!(mcp_is_err(&mcp.handle_request(&check_req).unwrap()), Some(false));
    // Overwrite `b.tsr` with SAME BYTE LENGTH breaking syntax/types (`x + 1` -> `x + "a"` wait same len: `return x + 1` -> `return "bad"` same len = 12 bytes!)
    fs::write(&f2, "module m.b\n\npub fn helper(x: Int) -> Int {\n  return \"bad\"\n}\n").unwrap();
    let r_err = mcp.handle_request(&check_req).unwrap();
    assert_eq!(
        mcp_is_err(&r_err),
        Some(true),
        "Same-length rapid external edit MUST be detected by ProjectCache!"
    );
    // Restore valid `b.tsr`
    fs::write(&f2, "module m.b\n\npub fn helper(x: Int) -> Int {\n  return x + 1\n}\n").unwrap();

    // 3. `replace_tile_core_in_file` with trailing comment AND multi-statement `{ ... }\nif ... { ... }`
    let c1 = replace_tile_core_in_file(
        &f2,
        "helper",
        "{\n  return x + 2\n} // trailing comment",
        Some(&tmp),
        EditOptions::default(),
    )
    .unwrap();
    assert!(c1.applied, "Trailing comment core edit failed: {:#?}", c1.diagnostics);

    let c2 = replace_tile_core_in_file(
        &f2,
        "helper",
        "let _ = { 1 }\nif x > 0 { return x + 2 } else { return 0 }",
        Some(&tmp),
        EditOptions::default(),
    )
    .unwrap();
    assert!(c2.applied, "Multi-stmt brace core edit failed: {:#?}", c2.diagnostics);

    let c3 = replace_tile_core_in_file(
        &f2,
        "helper",
        "{ let _ = 1 }\nif x > 0 { return x + 3 } else { return 0 }",
        Some(&tmp),
        EditOptions::default(),
    )
    .unwrap();
    assert!(c3.applied, "Block-then-if core edit failed: {:#?}", c3.diagnostics);

    // 4. `add_test_to_tile_in_file` accepts BOTH bare `case` AND `tests { case ... }` wrapper
    let t1 = add_test_to_tile_in_file(
        &f2,
        "helper",
        "tests {\n  case \"wrapped\" {\n    expect helper(2) == 5\n  }\n}",
        Some(&tmp),
        EditOptions::default(),
    )
    .unwrap();
    assert!(t1.applied, "Wrapped `tests {{ ... }}` add_test failed: {:#?}", t1.diagnostics);

    // 5. Ambiguous bare rename refuses until qualified, and `delete_tile_in_file` distinguishes duplicate tile names:
    let ambig = rename_symbol_in_project(&tmp, "helper", "helper_v2", true, true);
    assert!(
        ambig
            .as_ref()
            .is_err_and(|msg| msg.contains("Ambiguous symbol `helper`")),
        "Bare rename across duplicate symbols must fail with ambiguity error, got: {:?}",
        ambig
    );
    //    `m.a::helper` has dependent `m.a::use_h` (refused), while `m.b::helper` has NO dependents (allowed)!
    let del_a = delete_tile_in_file(&f1, "helper", Some(&tmp), false).unwrap();
    assert_eq!(del_a.get("deleted").and_then(|v| v.as_bool()), Some(false));
    let del_b = delete_tile_in_file(&f2, "helper", Some(&tmp), false).unwrap();
    assert_eq!(
        del_b.get("deleted").and_then(|v| v.as_bool()),
        Some(true),
        "Deleting unused `m.b::helper` must NOT be blocked by `m.a::helper`'s blast_radius!"
    );

    // 6. Generic async fn with `ensures` compiles zero-warnings under `rustc -D warnings`
    let gen_async_tsr = r#"module gen.async_mod

pub effect Log {
  write_entry(tag: String) -> Unit
}

pub fn echo_checked<T>(x: T) -> T
  uses [Log.write_entry]
  ensures(res) {
    res == x
  }
{
  Log.write_entry("echo")
  return x
}
"#;
    let ga_out = check_source("gen_async.tsr", gen_async_tsr);
    assert!(!ga_out.has_errors(), "{:#?}", ga_out.diagnostics);
    let ga_rs = emit_rust_with_concurrency(
        ga_out.module.as_ref().unwrap(),
        &ImportedSymbols::default(),
        RustEmitOptions {
            emit_contracts: true,
            standalone: true,
        },
        ConcurrencyMode::Async,
    );
    let rs_path = tmp.join("gen_async.rs");
    fs::write(&rs_path, ga_rs).unwrap();
    let comp = Command::new("rustc")
        .args(["--edition", "2021", "--crate-type", "lib", "-D", "warnings"])
        .arg(&rs_path)
        .arg("-o")
        .arg(tmp.join("libgen_async.rlib"))
        .output()
        .expect("rustc generic async");
    assert!(
        comp.status.success(),
        "Generic async ensures failed rustc -D warnings:\n{}",
        String::from_utf8_lossy(&comp.stderr)
    );

    let _ = fs::remove_dir_all(&tmp);
}


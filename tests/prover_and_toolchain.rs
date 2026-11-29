use std::fs;
use std::path::PathBuf;
use std::process::Command;

use tessera::checker::ImportedSymbols;
use tessera::codegen_rust::{emit_rust_with_options, RustEmitOptions};
use tessera::editor::{delete_tile_in_file, edit_tile_in_file, EditOptions};
use tessera::json::{parse_json, JsonValue};
use tessera::lsp::LspServer;
use tessera::mcp::handle_mcp_request;
use tessera::project::Project;
use tessera::prover::{prove_module, ProofStatus};
use tessera::check_source;

fn example_path(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel)
}

// =========================================================================
// 1. Tier 2 Static Prover Stress Tests
// =========================================================================

#[test]
fn prover_handles_all_guard_patterns_for_division_and_subtraction() {
    let safe_src = r#"module t.prove_safe

pub fn div_with_if_ne_zero(x: Int, d: Int) -> Int {
  if d != 0 {
    return x / d
  } else {
    return 0
  }
}

pub fn div_with_early_return_guard(x: Int, d: Int) -> Int {
  if d == 0 {
    return 0
  }
  return x / d
}

pub fn div_with_negative_refinement(x: Int, d: Int where d < 0) -> Int {
  return x / d
}

pub fn guarded_sub(a: Int, b: Int) -> Int
  ensures(res) {
    res >= 0
  }
{
  if a < b {
    return 0
  }
  let diff = a - b
  return diff
}
"#;
    let out = check_source("prove_safe.tsr", safe_src);
    assert!(
        !out.has_errors(),
        "Expected all guarded divisions/subtractions to pass prover, got: {:#?}",
        out.diagnostics
    );
    let rep = prove_module(out.module.as_ref().unwrap());
    assert!(rep.diagnostics.is_empty());
    // 3 proven divisions + 1 proven ensures `res >= 0`!
    assert_eq!(
        rep.obligations
            .iter()
            .filter(|o| o.status == ProofStatus::Proven)
            .count(),
        4,
        "Expected 4 PROVEN obligations, got: {:#?}",
        rep.obligations
    );
}

#[test]
fn prover_rejects_division_when_interval_straddles_zero() {
    let bad = r#"module t.prove_bad
pub fn f(x: Int, d: Int where d >= -5 and d <= 5) -> Int {
  return x / d
}
"#;
    let out = check_source("prove_bad.tsr", bad);
    assert!(out
        .diagnostics
        .iter()
        .any(|d| d.code == "E0410_POSSIBLE_DIV_BY_ZERO"));
}

// =========================================================================
// 2. Multi-File Error Modes & Atomic Tile Editor Edge Cases
// =========================================================================

#[test]
fn multi_file_unknown_module_and_unknown_symbol_diagnostics() {
    let tmp = std::env::temp_dir().join("tessera_test_bad_imports");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    fs::write(
        tmp.join("a.tsr"),
        "module pkg.a\npub fn ok() -> Int { return 1 }\n",
    )
    .unwrap();
    fs::write(
        tmp.join("b.tsr"),
        "module pkg.b\nimport pkg.ghost.{ x }\nimport pkg.a.{ missing }\npub fn main() -> Int { return 0 }\n",
    )
    .unwrap();

    let proj = Project::load(&tmp).unwrap();
    let rep = proj.check_all();
    assert!(rep.has_errors());
    let codes: Vec<&str> = rep
        .modules
        .iter()
        .flat_map(|m| m.diagnostics.iter().map(|d| d.code.as_str()))
        .collect();
    assert!(codes.contains(&"E0211_UNKNOWN_MODULE"));
    assert!(codes.contains(&"E0212_UNKNOWN_IMPORT_SYMBOL"));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn atomic_editor_add_shell_change_syntax_reject_and_safe_delete() {
    let tmp = std::env::temp_dir().join("tessera_test_editor_full");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let fp = tmp.join("mod.tsr");
    fs::write(
        &fp,
        "module demo.ed\n\npub fn one() -> Int {\n  return 1\n}\n",
    )
    .unwrap();

    // 1. Add a brand new tile
    let added = edit_tile_in_file(
        &fp,
        "two",
        "pub fn two() -> Int { return 2 }",
        Some(&tmp),
        EditOptions::default(),
    )
    .unwrap();
    assert!(added.applied);
    assert_eq!(added.action, "added");
    assert!(added.shell_changed);

    // 2. Reject broken syntax without touching disk
    let before = fs::read_to_string(&fp).unwrap();
    let bad_syn = edit_tile_in_file(
        &fp,
        "two",
        "pub fn two( -> Int {{{",
        Some(&tmp),
        EditOptions::default(),
    )
    .unwrap();
    assert!(!bad_syn.applied);
    assert_eq!(bad_syn.action, "rejected_syntax");
    assert_eq!(fs::read_to_string(&fp).unwrap(), before);

    // 3. Edit signature (Shell changes!) -> shell_changed == true
    let sig_change = edit_tile_in_file(
        &fp,
        "two",
        "@intent \"Return constant 2\"\npub fn two() -> Int { return 2 }",
        Some(&tmp),
        EditOptions::default(),
    )
    .unwrap();
    assert!(sig_change.applied);
    assert!(sig_change.shell_changed);

    // 4. Delete unused tile `two` succeeds!
    let del = delete_tile_in_file(&fp, "two", Some(&tmp), false).unwrap();
    assert_eq!(del.get("deleted").and_then(|v| v.as_bool()), Some(true));
    assert!(!fs::read_to_string(&fp).unwrap().contains("fn two"));

    let _ = fs::remove_dir_all(&tmp);
}

// =========================================================================
// 3. Zero-Dependency JSON Parser Stress Tests
// =========================================================================

#[test]
fn json_parser_handles_escapes_unicode_nesting_and_errors() {
    let raw = r#"{"msg":"hello \"world\"\n\t\u0041","nums":[-42, 3.14, 0],"flags":[true,false,null],"nested":{"k":"中文🚀"}}"#;
    let parsed = parse_json(raw).expect("parse complex JSON");
    assert_eq!(
        parsed.get("msg").and_then(|v| v.as_str()),
        Some("hello \"world\"\n\tA")
    );
    assert_eq!(
        parsed
            .get("nested")
            .and_then(|n| n.get("k"))
            .and_then(|v| v.as_str()),
        Some("中文🚀")
    );
    // Roundtrip compact -> parse
    let roundtrip = parse_json(&parsed.to_compact_string()).expect("roundtrip");
    assert_eq!(parsed, roundtrip);

    // Reject invalid JSON cleanly
    assert!(parse_json("{bad}").is_err());
    assert!(parse_json("[1, 2").is_err());
    assert!(parse_json("\"unterminated").is_err());
}

// =========================================================================
// 4. LSP Live Editing & Cross-File Definition + MCP Tool Coverage
// =========================================================================

#[test]
fn lsp_did_change_publishes_and_clears_diagnostics_and_jumps_cross_file() {
    let src_dir = example_path("examples/order_hub/src");
    let mut server = LspServer::new(Some(src_dir.clone()));

    let checkout_src = fs::read_to_string(src_dir.join("checkout.tsr")).unwrap();
    let uri = "file:///checkout.tsr";

    // Open valid checkout.tsr
    let open = JsonValue::obj(vec![
        ("jsonrpc", JsonValue::String("2.0".into())),
        ("method", JsonValue::String("textDocument/didOpen".into())),
        (
            "params",
            JsonValue::obj(vec![(
                "textDocument",
                JsonValue::obj(vec![
                    ("uri", JsonValue::String(uri.into())),
                    ("text", JsonValue::String(checkout_src.clone())),
                ]),
            )]),
        ),
    ]);
    let notifs = server.handle_message(&open);
    let diag_count = match notifs[0]
        .get("params")
        .and_then(|p| p.get("diagnostics"))
    {
        Some(JsonValue::Array(a)) => a.len(),
        _ => 999,
    };
    assert_eq!(diag_count, 0);

    // Cross-file go-to-definition: cursor on `compute_active_subtotal` inside checkout.tsr -> pricing.tsr!
    let line = checkout_src
        .lines()
        .position(|l| l.contains("compute_active_subtotal(active)"))
        .unwrap();
    let col = checkout_src
        .lines()
        .nth(line)
        .unwrap()
        .find("compute_active_subtotal")
        .unwrap();
    let def_req = JsonValue::obj(vec![
        ("jsonrpc", JsonValue::String("2.0".into())),
        ("id", JsonValue::Int(10)),
        ("method", JsonValue::String("textDocument/definition".into())),
        (
            "params",
            JsonValue::obj(vec![
                (
                    "textDocument",
                    JsonValue::obj(vec![("uri", JsonValue::String(uri.into()))]),
                ),
                (
                    "position",
                    JsonValue::obj(vec![
                        ("line", JsonValue::Int(line as i64)),
                        ("character", JsonValue::Int(col as i64)),
                    ]),
                ),
            ]),
        ),
    ]);
    let def_resp = server.handle_message(&def_req);
    let target_uri = def_resp[0]
        .get("result")
        .and_then(|r| r.get("uri"))
        .and_then(|u| u.as_str())
        .expect("cross-file definition URI");
    assert!(
        target_uri.ends_with("pricing.tsr"),
        "Expected jump to pricing.tsr, got {}",
        target_uri
    );

    // Introduce an error via didChange -> diagnostic emitted!
    let broken = "module broken\npub fn add(a: Int, b: Int) -> Int { return a + b }\npub fn bad() -> Int { return add(1, 2) }\n";
    let change = JsonValue::obj(vec![
        ("jsonrpc", JsonValue::String("2.0".into())),
        ("method", JsonValue::String("textDocument/didChange".into())),
        (
            "params",
            JsonValue::obj(vec![
                (
                    "textDocument",
                    JsonValue::obj(vec![("uri", JsonValue::String(uri.into()))]),
                ),
                (
                    "contentChanges",
                    JsonValue::Array(vec![JsonValue::obj(vec![(
                        "text",
                        JsonValue::String(broken.into()),
                    )])]),
                ),
            ]),
        ),
    ]);
    let bad_notifs = server.handle_message(&change);
    let bad_diags = match bad_notifs[0]
        .get("params")
        .and_then(|p| p.get("diagnostics"))
    {
        Some(JsonValue::Array(a)) => a,
        _ => panic!("expected diagnostics"),
    };
    assert!(!bad_diags.is_empty());
    assert_eq!(
        bad_diags[0].get("code").and_then(|c| c.as_str()),
        Some("E0205_NAMED_ARG_REQUIRED")
    );
}

#[test]
fn mcp_all_remaining_tools_spec_gbnf_audit_index_build_and_notifications() {
    let root = example_path("examples/order_hub/src");

    // Notification (no `id`) must produce None
    let notif = parse_json(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).unwrap();
    assert!(handle_mcp_request(&notif, &root).is_none());

    // Unknown method returns JSON-RPC -32601
    let unk = parse_json(r#"{"jsonrpc":"2.0","id":99,"method":"foo/bar"}"#).unwrap();
    let unk_resp = handle_mcp_request(&unk, &root).unwrap();
    assert_eq!(
        unk_resp
            .get("error")
            .and_then(|e| e.get("code"))
            .and_then(|c| c.as_i64()),
        Some(-32601)
    );

    // tessera_spec with GBNF
    let spec_req = parse_json(
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"tessera_spec","arguments":{"include_gbnf":true}}}"#,
    )
    .unwrap();
    let spec_resp = handle_mcp_request(&spec_req, &root).unwrap();
    let spec_txt = spec_resp
        .get("result")
        .and_then(|r| r.get("content"))
        .and_then(|c| match c {
            JsonValue::Array(a) => a.first(),
            _ => None,
        })
        .and_then(|item| item.get("text"))
        .and_then(|t| t.as_str())
        .unwrap_or("");
    assert!(spec_txt.contains("Tessera v1.0") && spec_txt.contains("lambda-expr"));

    // tessera_audit
    let audit_req = parse_json(
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"tessera_audit","arguments":{}}}"#,
    )
    .unwrap();
    let audit_resp = handle_mcp_request(&audit_req, &root).unwrap();
    assert_eq!(
        audit_resp
            .get("result")
            .and_then(|r| r.get("isError"))
            .and_then(|b| b.as_bool()),
        Some(false)
    );

    // tessera_index
    let idx_req = parse_json(
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"tessera_index","arguments":{}}}"#,
    )
    .unwrap();
    let idx_resp = handle_mcp_request(&idx_req, &root).unwrap();
    assert_eq!(
        idx_resp
            .get("result")
            .and_then(|r| r.get("isError"))
            .and_then(|b| b.as_bool()),
        Some(false)
    );
}

// =========================================================================
// 5. Full Sandbox-to-Rust Execution Parity Test (Live `rustc` Compilation!)
// =========================================================================

#[test]
fn sandbox_and_compiled_rust_produce_identical_results_and_order_hub_builds() {
    let tsr = r#"module parity.mega

pub type TagId = newtype String where len(self) > 0

pub type Metric<T> = record {
  key: TagId,
  value: T,
}

pub type Tier = enum {
  Free,
  Pro(seats: Int),
}

pub fn run_parity_suite(factor: Int where factor > 0) -> Int
  ensures(res) {
    res >= 0
  }
{
  let scale = fn(x: Int) => x * factor
  let base = [1, 2, 3, 4]
  let mapped = List.map(items: base, f: fn(n) => scale(n))
  let filtered = List.filter(items: mapped, pred: fn(n) => n >= 6)
  let sum = List.fold(items: filtered, init: 0, f: fn(a, b) => a + b)

  let m0 = Map.empty()
  let m1 = Map.set(map: m0, key: TagId("alpha"), value: sum)
  let m2 = Map.set(map: m1, key: TagId("beta"), value: 10)
  let got = Option.unwrap_or(opt: Map.get(map: m2, key: TagId("alpha")), default: 0)

  let tier = Tier.Pro(5)
  let bonus = match tier {
    Tier.Free => 0,
    Tier.Pro(seats) => seats * 2,
  }

  let m = Metric { key: TagId("final"), value: got + bonus }
  let r: Result<Int, String> = Ok(m.value)
  let r2 = Result.map(res: r, f: fn(v) => v + List.len(Map.keys(m2)))
  let joined = List.join(items: String.split(text: "a,b,c", sep: ","), sep: ":")
  let extra = if String.contains(text: joined, sub: "b:c") { 1 } else { 0 }

  return Result.unwrap_or(res: r2, default: 0) + extra
}
tests {
  case "sandbox computes exact expected total" {
    // factor=3 -> mapped=[3,6,9,12] -> filtered=[6,9,12] -> sum=27 -> bonus=10 -> keys=2 -> extra=1 => 40
    expect run_parity_suite(3) == 40
  }
}
"#;

    let (outcome, rep) = tessera::check_and_test_source("mega.tsr", tsr);
    assert!(!outcome.has_errors(), "Diagnostics: {:#?}", outcome.diagnostics);
    assert_eq!(rep.unwrap().passed_count(), 1);

    let rs_code = emit_rust_with_options(
        outcome.module.as_ref().unwrap(),
        &ImportedSymbols::default(),
        RustEmitOptions {
            emit_contracts: true,
            standalone: true,
        },
    );

    let tmp = std::env::temp_dir().join("tessera_parity_rust_test");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    fs::write(tmp.join("mega.rs"), rs_code).unwrap();
    fs::write(
        tmp.join("main.rs"),
        "mod mega;\n\
         fn main() {\n\
           let v = mega::run_parity_suite(3);\n\
           assert_eq!(v, 40, \"Parity mismatch: expected 40, got {}\", v);\n\
           println!(\"PARITY_OK: {}\", v);\n\
         }\n",
    )
    .unwrap();

    let bin = tmp.join(if cfg!(windows) { "mega_bin.exe" } else { "mega_bin" });
    let comp = Command::new("rustc")
        .args(["--edition", "2021"])
        .arg(tmp.join("main.rs"))
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("run rustc");
    assert!(
        comp.status.success(),
        "rustc compilation failed!\nSTDERR:\n{}",
        String::from_utf8_lossy(&comp.stderr)
    );
    let run = Command::new(&bin).output().expect("run compiled binary");
    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    let _ = fs::remove_dir_all(&tmp);
    assert!(
        run.status.success() && stdout.contains("PARITY_OK: 40"),
        "Compiled Rust execution failed!\nSTDOUT:\n{}\nSTDERR:\n{}",
        stdout,
        stderr
    );

    // Multi-file flagship project `order_hub` -> build full Rust crate + compile & execute via rustc!
    let order_hub_proj = Project::load(&example_path("examples/order_hub/src")).unwrap();
    let crate_dir = std::env::temp_dir().join("tessera_order_hub_rust_crate");
    let _ = fs::remove_dir_all(&crate_dir);
    order_hub_proj
        .build_rust_dir_with_options(
            &crate_dir,
            RustEmitOptions {
                emit_contracts: true,
                standalone: false,
            },
        )
        .expect("build order_hub rust crate");
    fs::write(
        crate_dir.join("main.rs"),
        r#"#![allow(unused_variables, dead_code, unused_parens, non_snake_case, unused_imports)]
mod tessera_rt;
mod hub_models;
mod hub_pricing;
mod hub_checkout;

use hub_checkout::{checkout_cart, ClockEffect, CouponStoreEffect, InventoryStoreEffect};
use hub_models::{CartLine, CheckoutReceipt, Envelope, Sku};
use tessera_rt::TsrMap;

struct FakeInv;
impl InventoryStoreEffect for FakeInv {
    fn snapshot(&self) -> Result<TsrMap<Sku, i64>, String> {
        Ok(TsrMap::empty().set(Sku(String::from("GPU-1")), 10))
    }
    fn reserve(&self, _sku_summary: String, _amount_cents: i64) -> Result<(), String> {
        Ok(())
    }
}
struct FakeCoupon;
impl CouponStoreEffect for FakeCoupon {
    fn lookup_percent(&self, _code: String) -> Option<i64> {
        Some(20)
    }
}
struct FakeClock;
impl ClockEffect for FakeClock {
    fn now_ms(&self) -> i64 {
        1750000000
    }
}

fn main() {
    let cart = vec![CartLine {
        sku: Sku(String::from("GPU-1")),
        unit_price_cents: 50000,
        qty: 2,
        active: true,
    }
    .__check()];
    let res = checkout_cart(
        cart,
        Some(String::from("VIP20")),
        &FakeClock,
        &FakeCoupon,
        &FakeInv,
    );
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
    println!("ORDER_HUB_RUST_NATIVE_OK");
}
"#,
    )
    .unwrap();
    let hub_bin = crate_dir.join(if cfg!(windows) { "hub.exe" } else { "hub" });
    let hub_comp = Command::new("rustc")
        .args(["--edition", "2021"])
        .arg(crate_dir.join("main.rs"))
        .arg("-o")
        .arg(&hub_bin)
        .output()
        .expect("rustc order_hub");
    assert!(
        hub_comp.status.success(),
        "rustc failed on multi-file order_hub crate!\nSTDERR:\n{}",
        String::from_utf8_lossy(&hub_comp.stderr)
    );
    let hub_run = Command::new(&hub_bin).output().expect("run hub bin");
    let hub_out = String::from_utf8_lossy(&hub_run.stdout);
    let _ = fs::remove_dir_all(&crate_dir);
    assert!(
        hub_run.status.success() && hub_out.contains("ORDER_HUB_RUST_NATIVE_OK"),
        "order_hub compiled binary failed!\nSTDOUT:\n{}\nSTDERR:\n{}",
        hub_out,
        String::from_utf8_lossy(&hub_run.stderr)
    );
}

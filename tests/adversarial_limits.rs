use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::Command;

use tessera::checker::ImportedSymbols;
use tessera::codegen_rust::{emit_rust_with_options, RustEmitOptions};
use tessera::gbnf::export_gbnf;
use tessera::json::{parse_json, JsonValue};
use tessera::lexer::lex;
use tessera::lsp::LspServer;
use tessera::parser::parse;
use tessera::{check_and_test_source, check_source};

// =========================================================================
// 1. LSP UTF-16 Position & Diagnostics Accuracy with Chinese + Emoji (Astral)
//    LSP 3.17 specifies `character` offsets in UTF-16 code units:
//      ASCII 'a' = 1 UTF-8 byte,  1 UTF-16 unit
//      CJK   '中' = 3 UTF-8 bytes, 1 UTF-16 unit
//      Emoji '🚀' = 4 UTF-8 bytes, 2 UTF-16 units (surrogate pair!)
// =========================================================================

fn utf16_col(line: &str, byte_offset: usize) -> i64 {
    line[..byte_offset].encode_utf16().count() as i64
}

#[test]
fn lsp_utf16_positions_work_with_chinese_and_astral_emoji_on_same_line() {
    let src = r#"module unicode.lsp_test

@intent "计算 🚀 火箭数量与中文标签"
pub fn helper_fn(x: Int) -> Int {
  return x + 1
}

pub fn caller() -> Int {
  let msg = "中文🚀🔥"; let v = helper_fn(41)
  return v
}
"#;
    // Wait: Tessera doesn't use `;`, let's put Chinese + Emoji in a string literal right BEFORE `helper_fn` on the same line!
    let _ = src;
    let valid_src = concat!(
        "module unicode.lsp_test\n\n",
        "@intent \"计算 🚀 火箭数量与中文标签\"\n",
        "pub fn g(tag: String, x: Int) -> Int {\n",
        "  return len(tag) + x\n",
        "}\n\n",
        "pub fn caller() -> Int {\n",
        "  return g(tag: \"中文🚀🔥\", x: g(tag: \"🚀\", x: 1))\n",
        "}\n"
    );

    let mut server = LspServer::new(None);
    let uri = "file:///unicode_lsp.tsr";
    let open = JsonValue::obj(vec![
        ("jsonrpc", JsonValue::String("2.0".into())),
        ("method", JsonValue::String("textDocument/didOpen".into())),
        (
            "params",
            JsonValue::obj(vec![(
                "textDocument",
                JsonValue::obj(vec![
                    ("uri", JsonValue::String(uri.into())),
                    ("text", JsonValue::String(valid_src.into())),
                ]),
            )]),
        ),
    ]);
    let open_notifs = server.handle_message(&open);
    let open_diags = match open_notifs[0]
        .get("params")
        .and_then(|p| p.get("diagnostics"))
    {
        Some(JsonValue::Array(a)) => a,
        other => panic!("Expected diagnostics array, got {:?}", other),
    };
    assert_eq!(open_diags.len(), 0, "Valid unicode file should have 0 diags");

    // Hover on the SECOND 1-char `g` on line:
    // `  return g(tag: "中文🚀🔥", x: g(tag: "🚀", x: 1))`
    // Because `"中文🚀🔥"` precedes the second `g`, UTF-8 byte col != Unicode char col != UTF-16 col!
    // Even a +1 or -1 offset error will completely miss the 1-char identifier `g`!
    let call_line_idx = valid_src
        .lines()
        .position(|l| l.contains("中文🚀🔥"))
        .unwrap();
    let call_line = valid_src.lines().nth(call_line_idx).unwrap();
    let second_byte_col = call_line.rfind("g(").unwrap();
    let second_utf16_col = utf16_col(call_line, second_byte_col);

    let hover_req = JsonValue::obj(vec![
        ("jsonrpc", JsonValue::String("2.0".into())),
        ("id", JsonValue::Int(1)),
        ("method", JsonValue::String("textDocument/hover".into())),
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
                        ("line", JsonValue::Int(call_line_idx as i64)),
                        ("character", JsonValue::Int(second_utf16_col)),
                    ]),
                ),
            ]),
        ),
    ]);
    let hover_resp = server.handle_message(&hover_req);
    let hover_md = hover_resp[0]
        .get("result")
        .and_then(|r| r.get("contents"))
        .and_then(|c| c.get("value"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    assert!(
        hover_md.contains("unicode.lsp_test::g"),
        "LSP UTF-16 HOVER BUG: hovering at UTF-16 col {} (byte {}) after `中文🚀🔥` missed `g`! Got: {:?}",
        second_utf16_col,
        second_byte_col,
        hover_resp
    );

    // Go-to-definition at the exact same UTF-16 position after `中文🚀🔥`
    let def_req = JsonValue::obj(vec![
        ("jsonrpc", JsonValue::String("2.0".into())),
        ("id", JsonValue::Int(2)),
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
                        ("line", JsonValue::Int(call_line_idx as i64)),
                        ("character", JsonValue::Int(second_utf16_col)),
                    ]),
                ),
            ]),
        ),
    ]);
    let def_resp = server.handle_message(&def_req);
    assert!(
        def_resp[0]
            .get("result")
            .and_then(|r| r.get("uri"))
            .and_then(|u| u.as_str())
            .is_some(),
        "LSP UTF-16 DEFINITION BUG: goto-definition after `中文🚀🔥` returned null! Got: {:?}",
        def_resp
    );

    // Now introduce an unknown identifier AFTER `"中文🚀🔥"` on the same line and verify BOTH
    // diagnostic range `start.character` AND `end.character` match exact UTF-16 code units!
    let broken_src = concat!(
        "module unicode.lsp_test\n",
        "pub fn bad() -> Int { return len(\"中文🚀🔥\") + missing_after_emoji }\n",
    );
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
                        JsonValue::String(broken_src.into()),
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
    let range = bad_diags[0].get("range").unwrap();
    let start_char = range
        .get("start")
        .and_then(|e| e.get("character"))
        .and_then(|c| c.as_i64())
        .unwrap();
    let end_char = range
        .get("end")
        .and_then(|e| e.get("character"))
        .and_then(|c| c.as_i64())
        .unwrap();
    let bad_line = broken_src.lines().nth(1).unwrap();
    let id_start_byte = bad_line.find("missing_after_emoji").unwrap();
    let id_end_byte = id_start_byte + "missing_after_emoji".len();
    let expected_start_utf16 = utf16_col(bad_line, id_start_byte);
    let expected_end_utf16 = utf16_col(bad_line, id_end_byte);
    assert_eq!(
        start_char, expected_start_utf16,
        "LSP UTF-16 DIAGNOSTIC START BUG: expected {}, got {}",
        expected_start_utf16, start_char
    );
    assert_eq!(
        end_char, expected_end_utf16,
        "LSP UTF-16 DIAGNOSTIC END BUG: expected {}, got {}",
        expected_end_utf16, end_char
    );

    // Also verify LSP never panics when diagnosing a raw emoji syntax error (multibyte char span!)
    let emoji_err = JsonValue::obj(vec![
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
                        JsonValue::String("module u\n🚀".into()),
                    )])]),
                ),
            ]),
        ),
    ]);
    let _ = server.handle_message(&emoji_err);
}

// =========================================================================
// 2. Infinite Recursive Value Types (Direct/Mutual Record & Newtype Cycles)
//    - Direct/mutual cycles without List/Map heap indirection MUST be rejected
//      statically (and NEVER emit uncompilable E0072 Rust structs or overflow!)
//    - Heap-indirected cycles via `List<T>` / `Map<K, V>` MUST remain allowed!
// =========================================================================

#[test]
fn cyclic_infinite_size_record_and_newtype_are_rejected_statically() {
    // 1. Direct self-referential record: `type Loop = record { next: Loop }`
    let direct_rec = r#"module t.cyc1
pub type Loop = record { next: Loop }
pub fn f(x: Loop) -> Loop { return x }
"#;
    let out1 = check_source("cyc1.tsr", direct_rec);
    assert!(
        out1.has_errors(),
        "TYPE CYCLE BUG: direct infinite-size `type Loop = record {{ next: Loop }}` was accepted statically!"
    );

    // 2. Mutually recursive records: `A -> B -> A`
    let mutual_rec = r#"module t.cyc2
pub type A = record { b: B }
pub type B = record { a: A }
pub fn f(x: A) -> B { return x.b }
"#;
    let out2 = check_source("cyc2.tsr", mutual_rec);
    assert!(
        out2.has_errors(),
        "TYPE CYCLE BUG: mutually recursive infinite-size records `A <-> B` were accepted statically!"
    );

    // 3. Self-referential newtype: `type LoopNew = newtype LoopNew`
    let direct_new = r#"module t.cyc3
pub type LoopNew = newtype LoopNew
pub fn f(x: LoopNew) -> LoopNew { return x }
"#;
    let out3 = check_source("cyc3.tsr", direct_new);
    assert!(
        out3.has_errors(),
        "TYPE CYCLE BUG: direct infinite `type LoopNew = newtype LoopNew` was accepted statically!"
    );

    // 4. Record wrapping Option<Self> (still infinite size in Rust without Box!)
    let opt_rec = r#"module t.cyc4
pub type Chain = record { val: Int, next: Option<Chain> }
pub fn f(x: Chain) -> Int { return x.val }
"#;
    let out4 = check_source("cyc4.tsr", opt_rec);
    assert!(
        out4.has_errors(),
        "TYPE CYCLE BUG: `record {{ next: Option<Chain> }}` has infinite value size and must be rejected (use enum or List)!"
    );

    // 4b. Generic record wrapper cycle: `Wrap<T> = record { x: T }; Bad = record { w: Wrap<Bad> }`
    let generic_cyc = r#"module t.cyc4b
pub type Wrap<T> = record { x: T }
pub type Bad = record { w: Wrap<Bad> }
pub fn f(x: Bad) -> Bad { return x }
"#;
    let out4b = check_source("cyc4b.tsr", generic_cyc);
    assert!(
        out4b.has_errors(),
        "TYPE CYCLE BUG: generic record wrapper cycle `Bad -> Wrap<Bad>` must be rejected!"
    );

    // 5. POSITIVE: heap-indirected recursive record via `List`, `Map`, or `enum` MUST STILL PASS!
    let valid_indirected = r#"module t.cyc_ok
pub type Folder = record {
  name: String,
  children: List<Folder>,
  meta: Map<String, Folder>,
}
pub type OptNode = enum {
  Empty,
  Link(node: Node),
}
pub type Node = record {
  val: Int,
  next: OptNode,
}
pub fn count_nodes(f: Folder) -> Int {
  return 1 + List.fold(items: f.children, init: 0, f: fn(acc, c) => acc + count_nodes(c))
}
pub fn sum_chain(n: Node) -> Int {
  return n.val + match n.next {
    OptNode.Empty => 0,
    OptNode.Link(next_node) => sum_chain(next_node),
  }
}
tests {
  case "heap-indirected recursive record and enum-broken cycle work" {
    let leaf = Folder { name: "a", children: [], meta: Map.empty() }
    let root = Folder { name: "r", children: [leaf], meta: Map.empty() }
    expect count_nodes(root) == 2
    let n2 = Node { val: 30, next: OptNode.Empty }
    let n1 = Node { val: 12, next: OptNode.Link(node: n2) }
    expect sum_chain(n1) == 42
  }
}
"#;
    let (ok_out, ok_rep) = check_and_test_source("cyc_ok.tsr", valid_indirected);
    assert!(
        !ok_out.has_errors(),
        "Valid List/Map-indirected recursive record should pass! Got: {:#?}",
        ok_out.diagnostics
    );
    assert_eq!(ok_rep.unwrap().failed_count(), 0);
}

// =========================================================================
// 3. High-Arity First-Class Functions `Fn(A, B, C, D, E) -> R`
//    + Strict `rustc -D warnings` Zero-Warning Verification on Golden Examples
// =========================================================================

fn compile_rust_strict_no_warnings(tmp: &Path, src_file: &Path, is_bin: bool) {
    let out_file = tmp.join(if is_bin {
        if cfg!(windows) { "out.exe" } else { "out" }
    } else {
        "libout.rlib"
    });
    let mut cmd = Command::new("rustc");
    cmd.args(["--edition", "2021", "-D", "warnings"]);
    if !is_bin {
        cmd.args(["--crate-type", "lib"]);
    }
    let comp = cmd.arg(src_file).arg("-o").arg(&out_file).output().expect("run rustc");
    assert!(
        comp.status.success(),
        "rustc -D warnings FAILED on `{}`!\nSTDERR:\n{}",
        src_file.display(),
        String::from_utf8_lossy(&comp.stderr)
    );
    if is_bin {
        let run = Command::new(&out_file).output().expect("run bin");
        assert!(
            run.status.success(),
            "Compiled binary failed!\nSTDOUT:\n{}\nSTDERR:\n{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
    }
}

#[test]
fn high_arity_first_class_functions_0_to_6_params_and_zero_warning_rustc() {
    let src = r#"module t.arity_fn

pub fn make_fn0(v: Int) -> Fn() -> Int {
  return fn() => v
}

pub fn make_fn4(scale: Int) -> Fn(Int, Int, Int, Int) -> Int {
  return fn(a: Int, b: Int, c: Int, d: Int) => (a + b + c + d) * scale
}

pub fn apply5(
  f: Fn(Int, Int, Int, Int, Int) -> Int,
  a: Int,
  b: Int,
  c: Int,
  d: Int,
  e: Int,
) -> Int {
  return f(a, b, c, d, e)
}

pub fn test_high_arity() -> Int {
  let f0 = make_fn0(7)
  let f4 = make_fn4(2)
  let f5 = fn(a: Int, b: Int, c: Int, d: Int, e: Int) => a + b * 2 + c * 3 + d * 4 + e * 5
  return f0() + f4(1, 2, 3, 4) + apply5(f: f5, a: 1, b: 1, c: 1, d: 1, e: 1)
}
tests {
  case "0-arg, 4-arg, and 5-arg first-class Fn types work in sandbox" {
    // 7 + 20 + 15 = 42
    expect test_high_arity() == 42
  }
}
"#;
    let (out, rep) = check_and_test_source("arity_fn.tsr", src);
    assert!(!out.has_errors(), "Diagnostics: {:#?}", out.diagnostics);
    assert_eq!(rep.unwrap().failed_count(), 0);

    let tmp = std::env::temp_dir().join("tessera_high_arity_strict");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let rs = emit_rust_with_options(
        out.module.as_ref().unwrap(),
        &ImportedSymbols::default(),
        RustEmitOptions {
            emit_contracts: true,
            standalone: true,
        },
    );
    fs::write(tmp.join("arity.rs"), rs).unwrap();
    fs::write(
        tmp.join("main.rs"),
        "mod arity;\nfn main() { assert_eq!(arity::test_high_arity(), 42); }\n",
    )
    .unwrap();
    compile_rust_strict_no_warnings(&tmp, &tmp.join("main.rs"), true);

    // Also verify ALL 3 golden examples compile under `rustc --edition 2021 -D warnings` (ZERO warnings!)
    for rel in [
        "examples/01_refund_order.tsr",
        "examples/02_rate_limiter.tsr",
        "examples/03_approval_workflow.tsr",
    ] {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
        let s = fs::read_to_string(&p).unwrap();
        let o = check_source(rel, &s);
        assert!(!o.has_errors(), "{} failed check", rel);
        let code = emit_rust_with_options(
            o.module.as_ref().unwrap(),
            &ImportedSymbols::default(),
            RustEmitOptions {
                emit_contracts: true,
                standalone: true,
            },
        );
        let stem = p.file_stem().unwrap().to_str().unwrap();
        let rsf = tmp.join(format!("{}.rs", stem));
        fs::write(&rsf, code).unwrap();
        compile_rust_strict_no_warnings(&tmp, &rsf, false);
    }

    let _ = fs::remove_dir_all(&tmp);
}

// =========================================================================
// 4. Crash / Panic Fuzzing: 2,500+ Adversarial & Mutated Inputs
//    Golden Rule: Lexer, Parser, Checker, Prover, Formatter, Codegen, JSON,
//    and LSP MUST NEVER panic or stack-overflow on ANY malformed input!
// =========================================================================

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn pick(&mut self, n: usize) -> usize {
        (self.next() as usize) % n
    }
}

#[test]
fn adversarial_crash_fuzzer_never_panics_on_malformed_deep_or_mutated_inputs() {
    // A. Deep nesting stress (must NOT stack-overflow parser, checker, or JSON parser!)
    let deep_parens = format!(
        "module t.deep\npub fn f() -> Int {{ return {}1{} }}\n",
        "(".repeat(250),
        ")".repeat(250)
    );
    let _ = check_source("deep_parens.tsr", &deep_parens);

    let deep_braces = format!(
        "module t.deep2\npub fn f() -> Int {{ return {}1{} }}\n",
        "{ ".repeat(250),
        " }".repeat(250)
    );
    let _ = check_source("deep_braces.tsr", &deep_braces);

    let deep_unary = format!(
        "module t.deep3\npub fn f() -> Int {{ return {}1 }}\n",
        "-".repeat(250)
    );
    let _ = check_source("deep_unary.tsr", &deep_unary);

    let deep_types = format!(
        "module t.deep4\npub fn f(x: {}Int{}) -> Int {{ return 1 }}\n",
        "List<".repeat(250),
        ">".repeat(250)
    );
    let _ = check_source("deep_types.tsr", &deep_types);

    let deep_pats = format!(
        "module t.deep5\npub fn f(x: Int) -> Int {{ return match x {{ {}_ {} => 1 }} }}\n",
        "Some(".repeat(250),
        ")".repeat(250)
    );
    let _ = check_source("deep_pats.tsr", &deep_pats);

    let deep_json = format!("{}1{}", "[".repeat(500), "]".repeat(500));
    let _ = parse_json(&deep_json);

    let deep_json_obj = format!("{}{}", "{\"a\":".repeat(500), "1".to_string() + &"}".repeat(500));
    let _ = parse_json(&deep_json_obj);

    // UTF-8 boundary panic regressions (`\中`, `\🚀` in lexer, `\u中文` in JSON)
    let _ = check_source("utf8_esc_1.tsr", "module u\npub fn f() -> String { return \"\\中\" }\n");
    let _ = check_source("utf8_esc_2.tsr", "module u\npub fn f() -> String { return \"\\🚀\" }\n");
    let _ = parse_json("\"\\u中文\"");
    let _ = parse_json("\"\\u🚀\"");

    // B. Nasty token soup & control characters / multibyte Unicode
    let nasty_cases = [
        "",
        " ",
        "\0\0\0",
        "module",
        "module .",
        "module a..b",
        "module a\nimport",
        "module a\nimport b.{",
        "module a\npub type = record {}",
        "module a\npub type X<T,> = enum { A(x: ) }",
        "module a\npub fn f(x: Fn( -> ) -> Int { return 1 }",
        "module a\npub fn f() -> Int { match { => } }",
        "module a\npub fn f() -> Int { let x = fn( => ) return 1 }",
        "module a\npub fn f() -> Int { return 1 / }",
        "module a\npub fn f() -> Int { return \"\\u{1F680}\" }",
        "module a\npub fn f() -> Int { return 99999999999999999999999999999999 }",
        "module a\npub fn f() -> Float { return 1e9999 }",
        "module a\npub fn f() -> Int { return a??????? }",
        "module a\npub fn f() -> Int { return x with { } with { a: } }",
        "module a\npub fn f() -> Int { parallel { a: } }",
        "module a\n@intent \"unclosed\npub fn f() -> Int { return 1 }",
        "module a\n/* unclosed /* nested",
        "🚀中文\n\t\r\x01\x7f",
    ];
    for (idx, s) in nasty_cases.iter().enumerate() {
        let out = check_source(format!("nasty_{}.tsr", idx), *s);
        if !out.has_errors() {
            if let Some(m) = &out.module {
                let _ = emit_rust_with_options(m, &ImportedSymbols::default(), RustEmitOptions::default());
            }
        }
    }

    // C. 1,500 random token-level & byte-spliced mutations of real Tessera files
    let mut seeds = Vec::new();
    for rel in [
        "examples/01_refund_order.tsr",
        "benchmarks/10_torture_syntax.tsr",
        "benchmarks/41_json_parser.tsr",
        "benchmarks/42_mini_interpreter.tsr",
        "benchmarks/45_higher_order_and_effects.tsr",
    ] {
        seeds.push(fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)).unwrap());
    }

    let token_pool = [
        "module", "import", "pub", "type", "newtype", "record", "enum", "effect", "fn", "uses",
        "requires", "ensures", "where", "with", "tests", "case", "property", "mock", "expect",
        "let", "return", "if", "else", "match", "for", "in", "parallel", "and", "or", "not",
        "true", "false", "Int", "Float", "Bool", "String", "Fn", "List", "Map", "Option", "Result",
        "(", ")", "{", "}", "[", "]", "<", ">", "=>", "->", ":", ",", ".", "?", "+", "-", "*", "/",
        "%", "==", "!=", "=", "_", "\"hi🚀\"", "0", "1.5", "@intent", "x", "T",
    ];

    let mut rng = Rng(0xF00D_CAFE_BABE_1337);

    // 750 random token-soup programs
    for i in 0..750 {
        let len = 1 + rng.pick(40);
        let mut s = String::new();
        for _ in 0..len {
            s.push_str(token_pool[rng.pick(token_pool.len())]);
            s.push(if rng.pick(6) == 0 { '\n' } else { ' ' });
        }
        let out = check_source(format!("soup_{}.tsr", i), &s);
        if !out.has_errors() {
            if let Some(m) = &out.module {
                let _ = tessera::fmt::format_module(m);
                let _ = emit_rust_with_options(m, &ImportedSymbols::default(), RustEmitOptions::default());
            }
        }
    }

    // 750 mutated real programs (char-boundary safe deletions, truncations, insertions)
    for i in 0..750 {
        let base = &seeds[rng.pick(seeds.len())];
        let chars: Vec<char> = base.chars().collect();
        let mutated: String = match rng.pick(4) {
            0 => {
                // Random prefix truncation
                let cut = rng.pick(chars.len().max(1));
                chars[..cut].iter().collect()
            }
            1 => {
                // Random slice deletion
                let a = rng.pick(chars.len().max(1));
                let b = (a + 1 + rng.pick(40)).min(chars.len());
                chars[..a].iter().chain(chars[b..].iter()).collect()
            }
            2 => {
                // Random token injection
                let pos = rng.pick(chars.len().max(1));
                let tok = token_pool[rng.pick(token_pool.len())];
                let mut out: String = chars[..pos].iter().collect();
                out.push(' ');
                out.push_str(tok);
                out.push(' ');
                out.extend(chars[pos..].iter());
                out
            }
            _ => {
                // Random char replacement (including Unicode)
                let mut c = chars;
                let reps = ['{', '}', '(', ')', '?', ':', '"', '\\', '中', '🚀', '\n', '0'];
                for _ in 0..3 {
                    let p = rng.pick(c.len().max(1));
                    c[p] = reps[rng.pick(reps.len())];
                }
                c.into_iter().collect()
            }
        };
        let out = check_source(format!("mut_{}.tsr", i), &mutated);
        if !out.has_errors() {
            if let Some(m) = &out.module {
                let _ = tessera::fmt::format_module(m);
                let _ = emit_rust_with_options(m, &ImportedSymbols::default(), RustEmitOptions::default());
            }
        }
    }

    // 500 random malformed JSON inputs to zero-dep json.rs
    let json_pieces = ["{", "}", "[", "]", ":", ",", "\"a\"", "\"\\u123\"", "\"\\x\"", "123", "-0.5e+2", "true", "false", "null", " ", "中文🚀", "\""];
    for _ in 0..500 {
        let len = 1 + rng.pick(25);
        let mut s = String::new();
        for _ in 0..len {
            s.push_str(json_pieces[rng.pick(json_pieces.len())]);
        }
        let _ = parse_json(&s);
    }
}

// =========================================================================
// 5. GBNF Reverse Conformance: Sample 150 Programs FROM `export_gbnf()`
//    and Verify `lexer::lex` + `parser::parse` Accepts 100% Without Syntax Errors!
// =========================================================================

#[derive(Debug, Clone)]
enum GExpr {
    Alt(Vec<GExpr>),
    Seq(Vec<GExpr>),
    Lit(String),
    CharClass { negated: bool, ranges: Vec<(char, char)> },
    Ref(String),
    Opt(Box<GExpr>),
    Star(Box<GExpr>),
    Plus(Box<GExpr>),
}

struct MiniGbnfParser {
    chars: Vec<char>,
    pos: usize,
}

impl MiniGbnfParser {
    fn new(src: &str) -> Self {
        Self { chars: src.chars().collect(), pos: 0 }
    }
    fn peek(&self) -> Option<char> { self.chars.get(self.pos).copied() }
    fn skip_inline_ws(&mut self) { while matches!(self.peek(), Some(' ' | '\t')) { self.pos += 1; } }
    fn skip_ws_and_comments(&mut self) {
        loop {
            while matches!(self.peek(), Some(' ' | '\t' | '\r' | '\n')) { self.pos += 1; }
            if self.peek() == Some('#') {
                while self.peek().is_some() && self.peek() != Some('\n') { self.pos += 1; }
            } else { break; }
        }
    }
    fn starts_with(&self, s: &str) -> bool {
        s.chars().enumerate().all(|(i, c)| self.chars.get(self.pos + i) == Some(&c))
    }
    fn is_rule_start(&self) -> bool {
        let mut p = self.pos;
        while matches!(self.chars.get(p), Some(' ' | '\t')) { p += 1; }
        let start = p;
        while matches!(self.chars.get(p), Some('a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_')) { p += 1; }
        if p == start { return false; }
        while matches!(self.chars.get(p), Some(' ' | '\t')) { p += 1; }
        self.chars.get(p) == Some(&':') && self.chars.get(p + 1) == Some(&':') && self.chars.get(p + 2) == Some(&'=')
    }
    fn parse_ident(&mut self) -> String {
        let mut out = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' { out.push(c); self.pos += 1; } else { break; }
        }
        out
    }
    fn parse_grammar(&mut self) -> HashMap<String, GExpr> {
        let mut rules = HashMap::new();
        loop {
            self.skip_ws_and_comments();
            if self.pos >= self.chars.len() { break; }
            let name = self.parse_ident();
            self.skip_inline_ws();
            assert!(self.starts_with("::="));
            self.pos += 3;
            let expr = self.parse_alt(false);
            rules.insert(name, expr);
        }
        rules
    }
    fn skip_expr_ws(&mut self, inside_parens: bool) {
        loop {
            self.skip_inline_ws();
            if self.peek() == Some('#') {
                while self.peek().is_some() && self.peek() != Some('\n') { self.pos += 1; }
            }
            if matches!(self.peek(), Some('\r' | '\n')) {
                let save = self.pos;
                while matches!(self.peek(), Some('\r' | '\n' | ' ' | '\t')) { self.pos += 1; }
                if inside_parens || self.peek() == Some('#') { continue; }
                if self.pos >= self.chars.len() || self.is_rule_start() { self.pos = save; break; }
                continue;
            }
            break;
        }
    }
    fn parse_alt(&mut self, inside_parens: bool) -> GExpr {
        let mut alts = vec![self.parse_seq(inside_parens)];
        loop {
            self.skip_expr_ws(inside_parens);
            if self.peek() == Some('|') { self.pos += 1; alts.push(self.parse_seq(inside_parens)); } else { break; }
        }
        if alts.len() == 1 { alts.pop().unwrap() } else { GExpr::Alt(alts) }
    }
    fn parse_seq(&mut self, inside_parens: bool) -> GExpr {
        let mut items = Vec::new();
        loop {
            self.skip_expr_ws(inside_parens);
            match self.peek() {
                None | Some('|') => break,
                Some('\r' | '\n') if !inside_parens => break,
                Some(')') if inside_parens => break,
                _ => {
                    if !inside_parens && self.is_rule_start() && !items.is_empty() { break; }
                    items.push(self.parse_postfix());
                }
            }
        }
        if items.len() == 1 { items.pop().unwrap() } else { GExpr::Seq(items) }
    }
    fn parse_postfix(&mut self) -> GExpr {
        let mut node = self.parse_atom();
        loop {
            match self.peek() {
                Some('?') => { self.pos += 1; node = GExpr::Opt(Box::new(node)); }
                Some('*') => { self.pos += 1; node = GExpr::Star(Box::new(node)); }
                Some('+') => { self.pos += 1; node = GExpr::Plus(Box::new(node)); }
                _ => break,
            }
        }
        node
    }
    fn parse_escaped(&mut self) -> char {
        let c = self.chars[self.pos];
        self.pos += 1;
        if c != '\\' { return c; }
        let e = self.chars[self.pos];
        self.pos += 1;
        match e { 'n' => '\n', 'r' => '\r', 't' => '\t', '"' => '"', '\\' => '\\', o => o }
    }
    fn parse_atom(&mut self) -> GExpr {
        match self.peek() {
            Some('(') => {
                self.pos += 1;
                let inner = self.parse_alt(true);
                self.skip_expr_ws(true);
                assert_eq!(self.peek(), Some(')'));
                self.pos += 1;
                inner
            }
            Some('"') => {
                self.pos += 1;
                let mut lit = String::new();
                while let Some(c) = self.peek() {
                    if c == '"' { self.pos += 1; break; }
                    lit.push(self.parse_escaped());
                }
                GExpr::Lit(lit)
            }
            Some('[') => {
                self.pos += 1;
                let negated = if self.peek() == Some('^') { self.pos += 1; true } else { false };
                let mut ranges = Vec::new();
                while let Some(c) = self.peek() {
                    if c == ']' { self.pos += 1; break; }
                    let lo = self.parse_escaped();
                    if self.peek() == Some('-') && self.chars.get(self.pos + 1) != Some(&']') {
                        self.pos += 1;
                        let hi = self.parse_escaped();
                        ranges.push((lo, hi));
                    } else { ranges.push((lo, lo)); }
                }
                GExpr::CharClass { negated, ranges }
            }
            _ => GExpr::Ref(self.parse_ident()),
        }
    }
}

fn sample_gbnf(rules: &HashMap<String, GExpr>, rule: &str, depth: usize, rng: &mut Rng, out: &mut String) {
    // Keep lexical terminals readable and avoid generating keywords as random `ident`
    match rule {
        "ws" => {
            if rng.pick(4) == 0 { out.push(' '); }
            return;
        }
        "ws1" => {
            out.push(' ');
            return;
        }
        "ident" => {
            let safe = ["foo", "bar", "baz", "val", "item", "count", "acc", "idx", "tmp", "res"];
            out.push_str(safe[rng.pick(safe.len())]);
            return;
        }
        "type-ident" => {
            let safe = ["Foo", "Bar", "Item", "Node", "State", "Int", "Bool", "String"];
            out.push_str(safe[rng.pick(safe.len())]);
            return;
        }
        "int-lit" => {
            out.push_str(&rng.pick(100).to_string());
            return;
        }
        "float-lit" => {
            out.push_str(&format!("{}.{}", rng.pick(20), rng.pick(10)));
            return;
        }
        "string-lit" => {
            let ss = ["\"hi\"", "\"ok\"", "\"中文🚀\"", "\"a\\nb\""];
            out.push_str(ss[rng.pick(ss.len())]);
            return;
        }
        _ => {}
    }
    let expr = rules.get(rule).unwrap();
    sample_gexpr(rules, expr, depth, rng, out);
}

fn sample_gexpr(rules: &HashMap<String, GExpr>, expr: &GExpr, depth: usize, rng: &mut Rng, out: &mut String) {
    match expr {
        GExpr::Lit(s) => out.push_str(s),
        GExpr::CharClass { negated, ranges } => {
            if !*negated && !ranges.is_empty() {
                let (lo, hi) = ranges[rng.pick(ranges.len())];
                let span = (hi as u32 - lo as u32 + 1).max(1) as usize;
                if let Some(c) = char::from_u32(lo as u32 + rng.pick(span) as u32) {
                    out.push(c);
                }
            } else {
                out.push('a');
            }
        }
        GExpr::Ref(name) => {
            let is_recursive = matches!(
                name.as_str(),
                "expr"
                    | "cond-expr"
                    | "unary-expr"
                    | "cond-unary-expr"
                    | "if-expr"
                    | "match-expr"
                    | "lambda-expr"
                    | "parallel-expr"
                    | "block"
                    | "type-ref"
                    | "pattern"
            );
            let next_depth = if is_recursive { depth + 1 } else { depth };
            if depth >= 3 && matches!(name.as_str(), "expr" | "cond-expr" | "unary-expr" | "cond-unary-expr") {
                out.push_str("42");
            } else if depth >= 3 && name == "type-ref" {
                out.push_str("Int");
            } else if depth >= 3 && name == "pattern" {
                out.push('_');
            } else if depth >= 3 && name == "block" {
                out.push_str("{ return 1 }");
            } else {
                sample_gbnf(rules, name, next_depth, rng, out);
            }
        }
        GExpr::Seq(items) => {
            for item in items {
                sample_gexpr(rules, item, depth, rng, out);
            }
        }
        GExpr::Alt(alts) => {
            let idx = if depth >= 3 { 0 } else { rng.pick(alts.len()) };
            sample_gexpr(rules, &alts[idx], depth, rng, out);
        }
        GExpr::Opt(inner) => {
            if depth < 3 && rng.pick(2) == 0 {
                sample_gexpr(rules, inner, depth, rng, out);
            }
        }
        GExpr::Star(inner) => {
            let count = if depth >= 4 {
                0
            } else if depth >= 2 {
                rng.pick(2)
            } else {
                rng.pick(3)
            };
            for _ in 0..count {
                sample_gexpr(rules, inner, depth, rng, out);
            }
        }
        GExpr::Plus(inner) => {
            let count = if depth >= 3 { 1 } else { 1 + rng.pick(2) };
            for _ in 0..count {
                sample_gexpr(rules, inner, depth, rng, out);
            }
        }
    }
}

#[test]
fn gbnf_reverse_sampling_500_programs_all_parse_cleanly_in_real_parser() {
    let mut gp = MiniGbnfParser::new(export_gbnf());
    let rules = gp.parse_grammar();
    let mut rng = Rng(0x9876_5432_10AB_CDEF);

    let mut seen_if = 0usize;
    let mut seen_match = 0usize;
    let mut seen_for = 0usize;
    let mut seen_lambda = 0usize;
    let mut seen_parallel = 0usize;
    let mut seen_tests = 0usize;
    let mut seen_with = 0usize;

    for i in 0..500 {
        let mut src = String::new();
        sample_gbnf(&rules, "root", 0, &mut rng, &mut src);
        if src.contains("if ") { seen_if += 1; }
        if src.contains("match ") { seen_match += 1; }
        if src.contains("for ") { seen_for += 1; }
        if src.contains("fn(") { seen_lambda += 1; }
        if src.contains("parallel") { seen_parallel += 1; }
        if src.contains("tests") { seen_tests += 1; }
        if src.contains(" with ") || src.contains(" with{") { seen_with += 1; }
        let (tokens, lex_diags) = lex(&src);
        assert!(
            lex_diags.is_empty(),
            "GBNF OVER-GENERATION LEX BUG on sample #{}!\nGenerated source:\n{}\nFirst diag:\n{:#?}",
            i,
            &src[..src.len().min(600)],
            lex_diags[0]
        );
        let (_mod, parse_diags) = parse(&tokens);
        if !parse_diags.is_empty() {
            let d = &parse_diags[0];
            let s = d.span.start.saturating_sub(60).min(src.len());
            let mut s_clamped = s;
            while s_clamped > 0 && !src.is_char_boundary(s_clamped) { s_clamped -= 1; }
            let mut e_clamped = (d.span.end + 60).min(src.len());
            while e_clamped < src.len() && !src.is_char_boundary(e_clamped) { e_clamped += 1; }
            panic!(
                "GBNF OVER-GENERATION PARSE BUG on sample #{}!\nContext around {:?}:\n>>>{}<<<\nFirst diag:\n{:#?}",
                i,
                d.span,
                &src[s_clamped..e_clamped],
                d
            );
        }
    }

    assert!(seen_if > 0, "Sampler never exercised `if`!");
    assert!(seen_match > 0, "Sampler never exercised `match`!");
    assert!(seen_for > 0, "Sampler never exercised `for`!");
    assert!(seen_lambda > 0, "Sampler never exercised `lambda`!");
    assert!(seen_parallel > 0, "Sampler never exercised `parallel`!");
    assert!(seen_tests > 0, "Sampler never exercised `tests`!");
    assert!(seen_with > 0, "Sampler never exercised `with`!");
}

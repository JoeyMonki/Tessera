use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use tessera::checker::ImportedSymbols;
use tessera::codegen_ts::{emit_typescript_with_options, TsEmitOptions};
use tessera::fmt::format_module;
use tessera::gbnf::export_gbnf;
use tessera::prover::{prove_module, ProofStatus};
use tessera::{check_and_test_source, check_source};

fn repo_path(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel)
}

// =========================================================================
// 1. Heavy Stress Benchmarks (11..=15):
//    Check + Inline Tests + Formatter Idempotence + Bun Differential Parity
// =========================================================================

#[test]
fn heavy_stress_benchmarks_41_to_45_pass_check_fmt_and_bun_parity() {
    let files = [
        "41_json_parser.tsr",
        "42_mini_interpreter.tsr",
        "43_nbody_float.tsr",
        "44_exercism_canonical.tsr",
        "45_higher_order_and_effects.tsr",
    ];

    let tmp = std::env::temp_dir().join("tessera_heavy_benchmarks_41_45");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    for f in &files {
        let src = fs::read_to_string(repo_path(&format!("benchmarks/{}", f)))
            .expect("read heavy benchmark");
        let (outcome, report) = check_and_test_source(*f, &src);
        assert!(
            !outcome.has_errors(),
            "Heavy benchmark `{}` failed check/test:\n{:#?}",
            f,
            outcome.diagnostics
        );
        let rep = report.expect("test report");
        assert!(rep.passed_count() > 0, "Expected tests in `{}`", f);
        assert_eq!(rep.failed_count(), 0, "Failed tests in `{}`", f);

        // Formatter idempotence + re-test verification
        let module = outcome.module.as_ref().unwrap();
        let fmt1 = format_module(module);
        let (re_out, re_rep) = check_and_test_source(*f, &fmt1);
        assert!(
            !re_out.has_errors(),
            "Formatted `{}` failed re-check:\n{}\nDiagnostics:\n{:#?}",
            f,
            fmt1,
            re_out.diagnostics
        );
        assert_eq!(re_rep.unwrap().failed_count(), 0);
        let fmt2 = format_module(re_out.module.as_ref().unwrap());
        assert_eq!(fmt1, fmt2, "Formatter not idempotent on `{}`", f);

        // Emit TypeScript with runtime contracts enabled
        let ts = emit_typescript_with_options(
            module,
            &ImportedSymbols::default(),
            TsEmitOptions {
                emit_contracts: true,
            },
        );
        let stem = f.trim_end_matches(".tsr");
        fs::write(tmp.join(format!("{}.ts", stem)), ts).unwrap();
    }

    if Command::new("bun").arg("--version").output().is_err() {
        let _ = fs::remove_dir_all(&tmp);
        return;
    }

    let driver = r#"
import { parse_json_doc, json_semantic_eq } from "./41_json_parser.ts";
import { run_lexical_closure_demo, run_curried_if_demo, eval_expr, Expr, BinOp } from "./42_mini_interpreter.ts";
import { float_div_check, sqrt_approx, simulate_energy_drift } from "./43_nbody_float.ts";
import { is_leap_year, brackets_paired, find_anagrams, luhn_valid, unicode_char_len } from "./44_exercism_canonical.ts";
import { make_linear, compose, apply_pipeline, js_reserved_torture, quoted_total } from "./45_higher_order_and_effects.ts";

function eq(a: unknown, b: unknown, label: string) {
  const sa = JSON.stringify(a);
  const sb = JSON.stringify(b);
  if (sa !== sb) throw new Error(`DIFF MISMATCH [${label}]: got ${sa}, expected ${sb}`);
}

function approx(a: number, b: number, eps: number, label: string) {
  if (!Number.isFinite(a) || Math.abs(a - b) > eps) {
    throw new Error(`FLOAT MISMATCH [${label}]: got ${a}, expected ${b} +/- ${eps}`);
  }
}

// 11 JSON Parser (recursive ADT, escapes, Unicode, Map structural ==)
eq(json_semantic_eq({ a: "{\"a\": 1, \"b\": [2, 3]}", b: "{\"b\": [2, 3], \"a\": 1}" }), { ok: true, value: true }, "json eq reordered");
eq(json_semantic_eq({ a: "{\"a\": 1}", b: "{\"a\": 2}" }), { ok: true, value: false }, "json neq value");
eq(json_semantic_eq({ a: "{\"a\": 1}", b: "{\"b\": 1}" }), { ok: true, value: false }, "json neq key");
eq(parse_json_doc({ input: "01" }), { ok: false, error: { _tag: "InvalidNumber", raw: "01", pos: 0 } }, "json leading zero");
eq(parse_json_doc({ input: "[1, 2,]" }), { ok: false, error: { _tag: "UnexpectedChar", ch: "]", pos: 6 } }, "json trailing comma");
eq(parse_json_doc({ input: "\"中文🚀\\n\\t\\\"ok\\\"\"" }), { ok: true, value: { _tag: "JStr", v: "中文🚀\n\t\"ok\"" } }, "json unicode escapes");

// 12 Mini Interpreter (recursive ADT + Map closures + lexical scope + currying)
eq(run_lexical_closure_demo(), { ok: true, value: { _tag: "VInt", n: 42 } }, "interp lexical closure");
eq(run_curried_if_demo(), { ok: true, value: { _tag: "VInt", n: 13 } }, "interp curried if");
eq(
  eval_expr({
    expr: Expr.EBin({ op: BinOp.Div, left: Expr.ELit({ n: 10 }), right: Expr.ELit({ n: 0 }) }),
    env: { __entries: new Map() },
  }),
  { ok: false, error: { _tag: "DivisionByZero" } },
  "interp div0"
);

// 13 n-body Float (Float division MUST NOT be truncated!)
approx(float_div_check(), 1.75, 1e-9, "float_div_check");
approx(sqrt_approx({ x: 2.0 }), Math.SQRT2, 1e-6, "sqrt_approx(2.0)");
approx(sqrt_approx({ x: 0.25 }), 0.5, 1e-6, "sqrt_approx(0.25)");
const drift = simulate_energy_drift();
if (!Number.isFinite(drift) || drift >= 0.0001) {
  throw new Error(`NBODY DRIFT FAILED: got ${drift}`);
}

// 14 Exercism Canonical (Leap, Brackets + Unicode, Anagrams Map == Map, Luhn, Unicode len)
eq(is_leap_year({ year: 1900 }), false, "leap 1900");
eq(is_leap_year({ year: 2000 }), true, "leap 2000");
eq(brackets_paired({ input: "λ(x) = [x + 🚀] + {中文}" }), true, "brackets unicode");
eq(brackets_paired({ input: "[{]}" }), false, "brackets mismatch");
eq(find_anagrams({ target: "listen", candidates: ["enlists", "google", "inlets", "banana", "Listen"] }), ["inlets"], "anagrams map eq");
eq(find_anagrams({ target: "BANANA", candidates: ["BANANA", "Banana", "banana"] }), [], "anagrams exclude self");
eq(luhn_valid({ code: "055 444 285" }), true, "luhn valid");
eq(luhn_valid({ code: "055 444 286" }), false, "luhn invalid");
eq(luhn_valid({ code: "0" }), false, "luhn single zero");
eq(unicode_char_len({ text: "中文🚀🔥" }), 4, "unicode char len");

// 15 Higher-Order Closures, Reserved Words, & Structured Parallel Concurrency
const f = make_linear({ a: 3, b: 1 });
const g = make_linear({ a: 2, b: -5 });
const fg = compose({ f, g });
eq(fg(4), 21, "higher-order compose");
eq(apply_pipeline({ start: 4, ops: [f, g, (n: number) => n + 9] }), 30, "apply_pipeline");
eq(js_reserved_torture({ class: 10, default: 5, switch: true }), 30, "js_reserved true");
eq(js_reserved_torture({ class: 10, default: 5, switch: false }), 16, "js_reserved false");

const quoted = await quoted_total(
  { symbol: "TSR", region: "US" },
  {
    PriceFeed: { fetch: async () => ({ ok: true as const, value: 20000 }) },
    TaxFeed: { rate_bps: async () => 825 },
  }
);
eq(quoted, { ok: true, value: 21650 }, "parallel quoted_total");

console.log("HEAVY_BENCHMARKS_11_15_BUN_DIFF_OK");
"#;

    fs::write(tmp.join("driver.ts"), driver).unwrap();
    let out = Command::new("bun")
        .arg("run")
        .arg(tmp.join("driver.ts"))
        .output()
        .expect("run bun");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let _ = fs::remove_dir_all(&tmp);

    assert!(
        out.status.success(),
        "Heavy benchmarks 11..15 Bun differential verification FAILED!\nSTDOUT:\n{}\nSTDERR:\n{}",
        stdout,
        stderr
    );
    assert!(stdout.contains("HEAVY_BENCHMARKS_11_15_BUN_DIFF_OK"));
}

// =========================================================================
// 2. Tessera-Smith v2: Multi-Type Differential Fuzzer
//    Covers Float (incl. division & negation), Unicode Strings, Map == Map,
//    Records + `with`, Enums + `?`, Closures + Shadowing across Rust vs Bun!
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
    fn int(&mut self, lo: i64, hi: i64) -> i64 {
        let span = (hi - lo + 1) as u64;
        lo + (self.next() % span) as i64
    }
}

fn gen_float_expr(rng: &mut Rng, depth: usize) -> String {
    if depth == 0 {
        let vals = ["-3.5", "-1.25", "-0.5", "0.25", "0.5", "1.5", "2.5", "4.0"];
        return vals[rng.pick(vals.len())].to_string();
    }
    match rng.pick(5) {
        0 => format!(
            "({} + {})",
            gen_float_expr(rng, depth - 1),
            gen_float_expr(rng, depth - 1)
        ),
        1 => format!(
            "({} - {})",
            gen_float_expr(rng, depth - 1),
            gen_float_expr(rng, depth - 1)
        ),
        2 => format!(
            "({} * {})",
            gen_float_expr(rng, depth - 1),
            gen_float_expr(rng, depth - 1)
        ),
        3 => {
            // Non-zero float divisor!
            let divs = ["-4.0", "-2.0", "-0.5", "0.5", "2.0", "4.0"];
            let d = divs[rng.pick(divs.len())];
            format!("({} / {})", gen_float_expr(rng, depth - 1), d)
        }
        _ => format!("(-({}))", gen_float_expr(rng, depth - 1)),
    }
}

fn gen_smith_v2_program(seed: u64) -> String {
    let mut rng = Rng(seed);

    // 1. Float arithmetic & comparison score (quantized by comparing against exact thresholds)
    let f1 = gen_float_expr(&mut rng, 2);
    let f2 = gen_float_expr(&mut rng, 2);
    let f_div = format!("({} / 2.0)", gen_float_expr(&mut rng, 1));

    // 2. Unicode string pool
    let strs = [
        "\"hello\"",
        "\"中文\"",
        "\"🚀\"",
        "\"a🚀b中文\"",
        "\"  hi  \"",
        "\"line\\nbreak\"",
        "\"\"",
    ];
    let s1 = strs[rng.pick(strs.len())];
    let s2 = strs[rng.pick(strs.len())];

    // 3. Map structural equality torture (two maps that may or may not match!)
    let k1 = ["\"k1\"", "\"k2\"", "\"🚀\""][rng.pick(3)];
    let k2 = ["\"k1\"", "\"k2\"", "\"🚀\""][rng.pick(3)];
    let v1 = rng.int(-5, 5);
    let v2 = rng.int(-5, 5);
    let v3 = rng.int(-5, 5);

    // 4. Record + `with` + Enum + Option `?`
    let r_a = rng.int(-10, 10);
    let r_b = rng.int(-10, 10);
    let opt_flag = if rng.pick(2) == 0 { "true" } else { "false" };

    // 5. Higher-order returning closure + shadowing
    let mul = rng.int(-4, 4);
    let add = rng.int(-9, 9);
    let inp = rng.int(-6, 6);

    format!(
        r#"module smith2.p_{seed}

pub type BoxRec = record {{
  x: Int,
  tag: String,
}}

pub type Shape = enum {{
  Zero,
  One(v: Int),
  Two(a: Int, b: Int),
}}

fn mk_affine(m: Int, b: Int) -> Fn(Int) -> Int {{
  return fn(x: Int) => x * m + b
}}

fn opt_pipeline(flag: Bool, v: Int) -> Option<Int> {{
  let first = if flag {{ Some(v) }} else {{ None }}
  let unwrapped = first?
  return Some(unwrapped * 3 + 1)
}}

pub fn entry() -> String {{
  // Float score
  let fa = {f1}
  let fb = {f2}
  let fc = {f_div}
  let f_bits = (if fa > fb {{ 1 }} else {{ 0 }})
    + (if fc >= 0.0 {{ 2 }} else {{ 0 }})
    + (if (fa + fc) < 1.25 {{ 4 }} else {{ 0 }})
    + (if (1.0 / 2.0) > 0.4 {{ 8 }} else {{ 0 }})

  // Unicode string length & chars parity
  let u1 = {s1}
  let u2 = {s2}
  let u_sum = len(u1) + String.len(u2) + List.len(String.chars(u1 + u2)) + String.len(String.trim(u2))

  // Map equality parity (MUST distinguish different keys and values!)
  let m1 = Map.set(map: Map.set(map: Map.empty(), key: {k1}, value: {v1}), key: {k2}, value: {v2})
  let m2 = Map.set(map: Map.set(map: Map.empty(), key: {k2}, value: {v2}), key: {k1}, value: {v3})
  let m_eq = if m1 == m2 {{ 1 }} else {{ 0 }}
  let m_neq = if m1 != m2 {{ 1 }} else {{ 0 }}
  let m_self = if m1 == m1 {{ 1 }} else {{ 0 }}

  // Record `with` + structural equality + Enum match
  let rec0 = BoxRec {{ x: {r_a}, tag: u1 }}
  let rec1 = rec0 with {{ x: {r_b} }}
  let rec_eq = if rec0 == rec1 {{ 1 }} else {{ 0 }}
  let shp = if {r_a} > 0 {{ Shape.Two(a: {r_a}, b: {r_b}) }} else {{ Shape.One({r_b}) }}
  let shp_v = match shp {{
    Shape.Zero => 0,
    Shape.One(v) => v * 2,
    Shape.Two(a, b) => a - b,
  }}

  // Option `?` + returning closure + shadowing
  let opt_v = Option.unwrap_or(opt: opt_pipeline(flag: {opt_flag}, v: {r_a}), default: -77)
  let fn1 = mk_affine(m: {mul}, b: {add})
  let mul = 999
  let clo_v = fn1({inp}) + (mul - 999)

  return Int.to_string(f_bits)
    + "|" + Int.to_string(u_sum)
    + "|" + Int.to_string(m_eq) + ":" + Int.to_string(m_neq) + ":" + Int.to_string(m_self)
    + "|" + Int.to_string(rec_eq) + ":" + Int.to_string(shp_v)
    + "|" + Int.to_string(opt_v) + ":" + Int.to_string(clo_v)
}}
"#,
        seed = seed,
        f1 = f1,
        f2 = f2,
        f_div = f_div,
        s1 = s1,
        s2 = s2,
        k1 = k1,
        k2 = k2,
        v1 = v1,
        v2 = v2,
        v3 = v3,
        r_a = r_a,
        r_b = r_b,
        opt_flag = opt_flag,
        mul = mul,
        add = add,
        inp = inp,
    )
}

fn eval_string_entry_in_sandbox(src: &str) -> String {
    let probe = format!(
        "{}\ntests {{\n  case \"probe\" {{\n    expect entry() == \"__NEVER_MATCH_SENTINEL__\"\n  }}\n}}\n",
        src
    );
    let (out, _rep) = check_and_test_source("smith2.tsr", &probe);
    for d in &out.diagnostics {
        if d.code == "E0501_TEST_FAILED" {
            if let Some(found) = &d.found {
                return found.trim_matches('"').to_string();
            }
        }
    }
    panic!(
        "Failed to probe sandbox string result! Diagnostics:\n{:#?}\nSource:\n{}",
        out.diagnostics, src
    );
}

#[test]
fn tessera_smith_v2_120_multitype_programs_differential_fuzz() {
    if Command::new("bun").arg("--version").output().is_err() {
        return;
    }

    const COUNT: usize = 120;
    let tmp = std::env::temp_dir().join("tessera_smith_v2_120");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let mut runner_imports = String::new();
    let mut runner_checks = String::new();

    for i in 0..COUNT {
        let seed = 0xD1B5_4A32_D192_ED03u64.wrapping_add(i as u64 * 104729);
        let src = gen_smith_v2_program(seed);

        let check = check_source(format!("s2_{}.tsr", i), &src);
        assert!(
            !check.has_errors(),
            "Smith v2 program #{} failed static check!\nSource:\n{}\nDiagnostics:\n{:#?}",
            i,
            src,
            check.diagnostics
        );

        let module = check.module.as_ref().unwrap();
        let fmt1 = format_module(module);
        let re = check_source(format!("s2_{}_fmt.tsr", i), &fmt1);
        assert!(
            !re.has_errors(),
            "Smith v2 formatted #{} failed re-check!\nFormatted:\n{}\nDiagnostics:\n{:#?}",
            i,
            fmt1,
            re.diagnostics
        );
        let fmt2 = format_module(re.module.as_ref().unwrap());
        assert_eq!(fmt1, fmt2, "Formatter not idempotent on Smith v2 #{}", i);

        let sandbox_val = eval_string_entry_in_sandbox(&src);

        let ts = emit_typescript_with_options(
            module,
            &ImportedSymbols::default(),
            TsEmitOptions {
                emit_contracts: false,
            },
        );
        fs::write(tmp.join(format!("p_{}.ts", i)), ts).unwrap();
        runner_imports.push_str(&format!(
            "import {{ entry as e_{} }} from \"./p_{}.ts\";\n",
            i, i
        ));
        runner_checks.push_str(&format!(
            "{{ const got = e_{}(); if (got !== {:?}) {{ console.error(`SMITH_V2 MISMATCH #{}: bun=${{got}} sandbox={}`); process.exit(1); }} }}\n",
            i, sandbox_val, i, sandbox_val
        ));
    }

    let driver = format!(
        "{}\n{}\nconsole.log(\"SMITH_V2_120_OF_120_EXACT_MATCH\");\n",
        runner_imports, runner_checks
    );
    fs::write(tmp.join("run_smith2.ts"), driver).unwrap();

    let out = Command::new("bun")
        .arg("run")
        .arg(tmp.join("run_smith2.ts"))
        .output()
        .expect("run bun smith v2");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let _ = fs::remove_dir_all(&tmp);

    assert!(
        out.status.success(),
        "Tessera-Smith v2 caught a Rust-vs-TS miscompilation!\nSTDOUT:\n{}\nSTDERR:\n{}",
        stdout,
        stderr
    );
    assert!(stdout.contains("SMITH_V2_120_OF_120_EXACT_MATCH"));
}

// =========================================================================
// 3. Real GBNF Grammar-vs-Parser Conformance Validator
//    Parses `export_gbnf()` into an actual PEG/Packrat interpreter and checks
//    that EVERY benchmark (01..15) and golden example is accepted by the
//    exported GBNF grammar (zero drift between `gbnf.rs` and `parser.rs`)!
// =========================================================================

#[derive(Debug, Clone)]
enum GbnfExpr {
    Alt(Vec<GbnfExpr>),
    Seq(Vec<GbnfExpr>),
    Lit(String),
    CharClass { negated: bool, ranges: Vec<(char, char)> },
    Ref(String),
    Opt(Box<GbnfExpr>),
    Star(Box<GbnfExpr>),
    Plus(Box<GbnfExpr>),
}

struct GbnfParser<'a> {
    chars: Vec<char>,
    pos: usize,
    _marker: std::marker::PhantomData<&'a str>,
}

impl<'a> GbnfParser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            chars: src.chars().collect(),
            pos: 0,
            _marker: std::marker::PhantomData,
        }
    }
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }
    fn skip_inline_ws(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.pos += 1;
        }
    }
    fn skip_ws_and_comments(&mut self) {
        loop {
            while matches!(self.peek(), Some(' ' | '\t' | '\r' | '\n')) {
                self.pos += 1;
            }
            if self.peek() == Some('#') {
                while self.peek().is_some() && self.peek() != Some('\n') {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }
    fn starts_with(&self, s: &str) -> bool {
        let mut p = self.pos;
        for c in s.chars() {
            if self.chars.get(p) != Some(&c) {
                return false;
            }
            p += 1;
        }
        true
    }
    fn is_rule_start(&self) -> bool {
        let mut p = self.pos;
        while matches!(self.chars.get(p), Some(' ' | '\t')) {
            p += 1;
        }
        let start = p;
        while matches!(self.chars.get(p), Some('a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_')) {
            p += 1;
        }
        if p == start {
            return false;
        }
        while matches!(self.chars.get(p), Some(' ' | '\t')) {
            p += 1;
        }
        self.chars.get(p) == Some(&':')
            && self.chars.get(p + 1) == Some(&':')
            && self.chars.get(p + 2) == Some(&'=')
    }
    fn parse_ident(&mut self) -> String {
        let mut out = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                out.push(c);
                self.pos += 1;
            } else {
                break;
            }
        }
        out
    }
    fn parse_grammar(&mut self) -> HashMap<String, GbnfExpr> {
        let mut rules = HashMap::new();
        loop {
            self.skip_ws_and_comments();
            if self.pos >= self.chars.len() {
                break;
            }
            let name = self.parse_ident();
            assert!(!name.is_empty(), "Expected GBNF rule name at pos {}", self.pos);
            self.skip_inline_ws();
            assert!(self.starts_with("::="), "Expected ::= after rule `{}`", name);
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
                while self.peek().is_some() && self.peek() != Some('\n') {
                    self.pos += 1;
                }
            }
            if matches!(self.peek(), Some('\r' | '\n')) {
                let save = self.pos;
                while matches!(self.peek(), Some('\r' | '\n' | ' ' | '\t')) {
                    self.pos += 1;
                }
                if inside_parens {
                    continue;
                }
                if self.peek() == Some('#') {
                    continue;
                }
                if self.pos >= self.chars.len() || self.is_rule_start() {
                    self.pos = save;
                    break;
                }
                continue;
            }
            break;
        }
    }
    fn parse_alt(&mut self, inside_parens: bool) -> GbnfExpr {
        let mut alts = vec![self.parse_seq(inside_parens)];
        loop {
            self.skip_expr_ws(inside_parens);
            if self.peek() == Some('|') {
                self.pos += 1;
                alts.push(self.parse_seq(inside_parens));
            } else {
                break;
            }
        }
        if alts.len() == 1 {
            alts.pop().unwrap()
        } else {
            GbnfExpr::Alt(alts)
        }
    }
    fn parse_seq(&mut self, inside_parens: bool) -> GbnfExpr {
        let mut items = Vec::new();
        loop {
            self.skip_expr_ws(inside_parens);
            match self.peek() {
                None | Some('|') => break,
                Some('\r' | '\n') if !inside_parens => break,
                Some(')') if inside_parens => break,
                _ => {
                    if !inside_parens && self.is_rule_start() && !items.is_empty() {
                        break;
                    }
                    items.push(self.parse_postfix());
                }
            }
        }
        if items.len() == 1 {
            items.pop().unwrap()
        } else {
            GbnfExpr::Seq(items)
        }
    }
    fn parse_postfix(&mut self) -> GbnfExpr {
        let mut node = self.parse_atom();
        loop {
            match self.peek() {
                Some('?') => {
                    self.pos += 1;
                    node = GbnfExpr::Opt(Box::new(node));
                }
                Some('*') => {
                    self.pos += 1;
                    node = GbnfExpr::Star(Box::new(node));
                }
                Some('+') => {
                    self.pos += 1;
                    node = GbnfExpr::Plus(Box::new(node));
                }
                _ => break,
            }
        }
        node
    }
    fn parse_escaped_char(&mut self) -> char {
        let c = self.chars[self.pos];
        self.pos += 1;
        if c != '\\' {
            return c;
        }
        let esc = self.chars[self.pos];
        self.pos += 1;
        match esc {
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            '"' => '"',
            '\\' => '\\',
            other => other,
        }
    }
    fn parse_atom(&mut self) -> GbnfExpr {
        match self.peek() {
            Some('(') => {
                self.pos += 1;
                let inner = self.parse_alt(true);
                self.skip_expr_ws(true);
                assert_eq!(self.peek(), Some(')'), "Unclosed `(` in GBNF");
                self.pos += 1;
                inner
            }
            Some('"') => {
                self.pos += 1;
                let mut lit = String::new();
                while let Some(c) = self.peek() {
                    if c == '"' {
                        self.pos += 1;
                        break;
                    }
                    lit.push(self.parse_escaped_char());
                }
                GbnfExpr::Lit(lit)
            }
            Some('[') => {
                self.pos += 1;
                let negated = if self.peek() == Some('^') {
                    self.pos += 1;
                    true
                } else {
                    false
                };
                let mut ranges = Vec::new();
                while let Some(c) = self.peek() {
                    if c == ']' {
                        self.pos += 1;
                        break;
                    }
                    let lo = self.parse_escaped_char();
                    if self.peek() == Some('-') && self.chars.get(self.pos + 1) != Some(&']') {
                        self.pos += 1;
                        let hi = self.parse_escaped_char();
                        ranges.push((lo, hi));
                    } else {
                        ranges.push((lo, lo));
                    }
                }
                GbnfExpr::CharClass { negated, ranges }
            }
            Some(_) => {
                let name = self.parse_ident();
                assert!(!name.is_empty(), "Unexpected char `{:?}` in GBNF", self.peek());
                GbnfExpr::Ref(name)
            }
            None => panic!("Unexpected EOF in GBNF"),
        }
    }
}

struct GbnfMatcher<'a> {
    rules: &'a HashMap<String, GbnfExpr>,
    input: Vec<char>,
    memo: HashMap<(String, usize), Option<usize>>,
    furthest: usize,
}

impl<'a> GbnfMatcher<'a> {
    fn new(rules: &'a HashMap<String, GbnfExpr>, src: &str) -> Self {
        Self {
            rules,
            input: src.chars().collect(),
            memo: HashMap::new(),
            furthest: 0,
        }
    }

    fn match_rule(&mut self, name: &str, pos: usize) -> Option<usize> {
        let key = (name.to_string(), pos);
        if let Some(&cached) = self.memo.get(&key) {
            return cached;
        }
        // Guard against direct left recursion
        self.memo.insert(key.clone(), None);
        let expr = self
            .rules
            .get(name)
            .unwrap_or_else(|| panic!("GBNF references undefined rule `{}`", name))
            .clone();
        let res = self.match_expr(&expr, pos);
        if let Some(end) = res {
            if end > self.furthest {
                self.furthest = end;
            }
        }
        self.memo.insert(key, res);
        res
    }

    fn match_expr(&mut self, expr: &GbnfExpr, pos: usize) -> Option<usize> {
        match expr {
            GbnfExpr::Lit(s) => {
                let mut p = pos;
                for c in s.chars() {
                    if self.input.get(p) != Some(&c) {
                        return None;
                    }
                    p += 1;
                }
                if p > self.furthest {
                    self.furthest = p;
                }
                Some(p)
            }
            GbnfExpr::CharClass { negated, ranges } => {
                let c = *self.input.get(pos)?;
                let matched = ranges.iter().any(|&(lo, hi)| c >= lo && c <= hi);
                if matched != *negated {
                    let next = pos + 1;
                    if next > self.furthest {
                        self.furthest = next;
                    }
                    Some(next)
                } else {
                    None
                }
            }
            GbnfExpr::Ref(name) => self.match_rule(name, pos),
            GbnfExpr::Seq(items) => {
                let mut p = pos;
                for item in items {
                    p = self.match_expr(item, p)?;
                }
                Some(p)
            }
            GbnfExpr::Alt(alts) => {
                // Longest-match / ordered backtracking over alternatives for clean grammar validation
                for alt in alts {
                    if let Some(end) = self.match_expr(alt, pos) {
                        return Some(end);
                    }
                }
                None
            }
            GbnfExpr::Opt(inner) => Some(self.match_expr(inner, pos).unwrap_or(pos)),
            GbnfExpr::Star(inner) => {
                let mut p = pos;
                while let Some(next) = self.match_expr(inner, p) {
                    if next == p {
                        break;
                    }
                    p = next;
                }
                Some(p)
            }
            GbnfExpr::Plus(inner) => {
                let mut p = self.match_expr(inner, pos)?;
                while let Some(next) = self.match_expr(inner, p) {
                    if next == p {
                        break;
                    }
                    p = next;
                }
                Some(p)
            }
        }
    }
}

#[test]
fn gbnf_grammar_conforms_to_all_benchmarks_and_examples() {
    let gbnf_src = export_gbnf();
    let mut gp = GbnfParser::new(gbnf_src);
    let rules = gp.parse_grammar();
    assert!(rules.contains_key("root"), "GBNF must define `root`");

    let mut targets = Vec::new();
    for entry in fs::read_dir(repo_path("benchmarks")).unwrap() {
        let p = entry.unwrap().path();
        if p.extension().and_then(|e| e.to_str()) == Some("tsr") {
            targets.push(p);
        }
    }
    for rel in [
        "examples/01_refund_order.tsr",
        "examples/02_rate_limiter.tsr",
        "examples/03_approval_workflow.tsr",
        "examples/order_hub/src/models.tsr",
        "examples/order_hub/src/pricing.tsr",
        "examples/order_hub/src/checkout.tsr",
    ] {
        targets.push(repo_path(rel));
    }
    targets.sort();

    for path in targets {
        let src = fs::read_to_string(&path).unwrap();
        let mut matcher = GbnfMatcher::new(&rules, &src);
        let matched = matcher.match_rule("root", 0);
        let full_len = matcher.input.len();
        if matched != Some(full_len) {
            let far = matcher.furthest.min(full_len);
            let ctx_start = far.saturating_sub(40);
            let ctx_end = (far + 60).min(full_len);
            let snippet: String = matcher.input[ctx_start..ctx_end].iter().collect();
            let line = matcher.input[..far].iter().filter(|&&c| c == '\n').count() + 1;
            panic!(
                "GBNF grammar DRIFT detected on `{}`! Matched {:?} / {} chars.\nFurthest reached around line {}:\n---SNIPPET---\n{}\n-------------",
                path.display(),
                matched,
                full_len,
                line,
                snippet
            );
        }
    }
}

// =========================================================================
// 4. Tier 2 Static Prover Soundness Traps & Randomized Soundness Fuzzer
//    Golden Rule: `prover.rs` may return `RuntimeGuarded`, but MUST NEVER
//    mark an obligation `PROVEN` if a runtime counterexample exists!
// =========================================================================

#[test]
fn prover_soundness_rejects_shadowed_divisor_inside_nonzero_guard() {
    // Classic soundness trap: `if d != 0 { let d = 0; return x / d }`
    // If prover doesn't update env on shadowed `let d = 0`, it would falsely PROVE `x / d` safe!
    let trap = r#"module t.prover_shadow_trap
pub fn boom(x: Int, d: Int) -> Int {
  if d != 0 {
    let d = 0
    return x / d
  }
  return 0
}
"#;
    let out = check_source("shadow_trap.tsr", trap);
    assert!(
        out.diagnostics
            .iter()
            .any(|d| d.code == "E0410_POSSIBLE_DIV_BY_ZERO"),
        "PROVER SOUNDNESS BUG: failed to catch `let d = 0` shadowing inside `if d != 0` guard!\nDiagnostics: {:#?}",
        out.diagnostics
    );
}

#[test]
fn prover_soundness_rejects_if_or_guard_on_div_by_zero() {
    // `if d != 0 or flag { return x / d }` -> `d` CAN still be 0 when `flag == true`!
    let trap = r#"module t.prover_or_trap
pub fn boom(x: Int, d: Int, flag: Bool) -> Int {
  if d != 0 or flag {
    return x / d
  }
  return 0
}
"#;
    let out = check_source("or_trap.tsr", trap);
    assert!(
        out.diagnostics
            .iter()
            .any(|d| d.code == "E0410_POSSIBLE_DIV_BY_ZERO"),
        "PROVER SOUNDNESS BUG: `d != 0 or flag` must NOT prove `d != 0`!\nDiagnostics: {:#?}",
        out.diagnostics
    );
}

#[test]
fn prover_soundness_fuzzer_150_random_functions_zero_false_proofs() {
    let mut rng = Rng(0xA11C_E500_1234_5678);
    let mut proven_obligations_checked = 0usize;

    for i in 0..150 {
        let lo_a = rng.int(-20, 10);
        let hi_a = lo_a + rng.int(0, 30);
        let lo_b = rng.int(-15, 10);
        let hi_b = lo_b + rng.int(0, 25);
        let c1 = rng.int(-5, 5);
        let c2 = rng.int(-5, 5);
        let threshold = rng.int(-30, 30);

        let guard_kind = rng.pick(5);
        let body = match guard_kind {
            0 => format!(
                "  let v = a - b + ({})\n  if a >= b {{\n    return a - b\n  }}\n  return v\n",
                c1
            ),
            1 => format!(
                "  let d = b + ({})\n  if d != 0 {{\n    return a / d\n  }}\n  return 0\n",
                c1
            ),
            2 => format!(
                "  let x = a + ({})\n  let x = b + ({})\n  return x + a\n",
                c1, c2
            ),
            3 => format!(
                "  let m = min(a: a, b: b)\n  let k = max(a: m, b: {})\n  return k\n",
                c1
            ),
            _ => format!(
                "  if b == 0 {{\n    return {}\n  }}\n  return (a + ({})) / b\n",
                c1, c2
            ),
        };

        let cmp_op = [">=", "<=", ">", "<"][rng.pick(4)];
        let src = format!(
            "module pf.m_{i}\n\
             pub fn target(a: Int where a >= {lo_a} and a <= {hi_a}, b: Int where b >= {lo_b} and b <= {hi_b}) -> Int\n\
               ensures(res) {{\n\
                 res {cmp_op} {threshold}\n\
               }}\n\
             {{\n\
             {body}\
             }}\n\
             tests {{\n\
               property \"soundness check\" (a: Int where a >= {lo_a} and a <= {hi_a}, b: Int where b >= {lo_b} and b <= {hi_b}) {{\n\
                 let _ = target(a: a, b: b)\n\
               }}\n\
             }}\n",
            i = i,
            lo_a = lo_a,
            hi_a = hi_a,
            lo_b = lo_b,
            hi_b = hi_b,
            cmp_op = cmp_op,
            threshold = threshold,
            body = body,
        );

        let check = check_source(format!("pf_{}.tsr", i), &src);
        if check.has_errors() {
            // Correctly rejected by static prover/checker
            continue;
        }
        let module = check.module.as_ref().unwrap();
        let proof = prove_module(module);
        let all_proven = !proof.obligations.is_empty()
            && proof
                .obligations
                .iter()
                .all(|o| o.status == ProofStatus::Proven);
        if all_proven {
            proven_obligations_checked += proof.obligations.len();
            // Every PROVEN function MUST pass Tier 3 property fuzzing AND boundary corners!
            let corner_cases = format!(
                "{}\ntests {{\n  case \"corners\" {{\n\
                 let _ = target(a: {lo_a}, b: {lo_b})\n\
                 let _ = target(a: {lo_a}, b: {hi_b})\n\
                 let _ = target(a: {hi_a}, b: {lo_b})\n\
                 let _ = target(a: {hi_a}, b: {hi_b})\n\
                 }}\n}}\n",
                src.split("tests {").next().unwrap(),
                lo_a = lo_a,
                hi_a = hi_a,
                lo_b = lo_b,
                hi_b = hi_b
            );
            let (run_out, run_rep) = check_and_test_source(format!("pf_{}_run.tsr", i), &src);
            assert!(
                !run_out.has_errors() && run_rep.unwrap().failed_count() == 0,
                "PROVER SOUNDNESS VIOLATION on program #{}! Prover marked ALL obligations PROVEN, but Tier 3 fuzzer broke it!\nSource:\n{}\nProof:\n{:#?}\nDiagnostics:\n{:#?}",
                i,
                src,
                proof.obligations,
                run_out.diagnostics
            );
            let (c_out, c_rep) = check_and_test_source(format!("pf_{}_c.tsr", i), &corner_cases);
            assert!(
                !c_out.has_errors() && c_rep.unwrap().failed_count() == 0,
                "PROVER SOUNDNESS VIOLATION on corners #{}!\nSource:\n{}\nProof:\n{:#?}\nDiagnostics:\n{:#?}",
                i,
                corner_cases,
                proof.obligations,
                c_out.diagnostics
            );
        }
    }

    assert!(
        proven_obligations_checked > 0,
        "Soundness fuzzer should have exercised at least some PROVEN obligations"
    );
}

// =========================================================================
// 5. Negative Soundness, Float NaN/Inf, Int::MIN Overflow & Edge Torture
// =========================================================================

#[test]
fn negative_soundness_float_div_zero_int_min_and_higher_order_checks() {
    // 1. Float division by 0.0 must NEVER silently produce Infinity/NaN (SPEC §3.1 forbids NaN/Inf!)
    let float_div0 = r#"module t.fdiv0
pub fn bad(x: Float) -> Float { return x / 0.0 }
tests { case "div0 float" { let _ = bad(1.0) } }
"#;
    let (out_f0, _) = check_and_test_source("fdiv0.tsr", float_div0);
    assert!(
        out_f0.has_errors(),
        "Float division by 0.0 must fail cleanly instead of producing Infinity/NaN!"
    );

    // 2. i64::MIN / -1 overflow must fail cleanly without Rust panic!
    let int_min_div = r#"module t.imin
pub fn bad() -> Int {
  let m = -9223372036854775807 - 1
  return m / -1
}
tests { case "i64::MIN / -1" { let _ = bad() } }
"#;
    let (out_imin, _) = check_and_test_source("imin.tsr", int_min_div);
    assert!(
        out_imin
            .diagnostics
            .iter()
            .any(|d| d.code == "E0405_ARITHMETIC_OVERFLOW"),
        "Expected clean E0405_ARITHMETIC_OVERFLOW for i64::MIN / -1, got: {:#?}",
        out_imin.diagnostics
    );

    // 3. Returning a lambda that calls an effect must be rejected statically (E0301)!
    let eff_escape = r#"module t.eff_esc
pub effect Net { ping() -> Int }
pub fn leaky() -> Fn(Int) -> Int uses [Net.ping] {
  return fn(x: Int) => x + Net.ping()
}
"#;
    let out_esc = check_source("eff_esc.tsr", eff_escape);
    assert!(
        out_esc
            .diagnostics
            .iter()
            .any(|d| d.code == "E0301_UNDECLARED_EFFECT"),
        "Returning an effectful lambda must be caught by E0301, got: {:#?}",
        out_esc.diagnostics
    );

    // 4. Passing wrong argument type to a `Fn(Int) -> Int` parameter must fail statically!
    let bad_hof = r#"module t.bad_hof
pub fn run(f: Fn(Int) -> Int) -> Int { return f(1) }
pub fn bad() -> Int {
  let g = fn(s: String) => String.len(s)
  return run(g)
}
"#;
    let out_hof = check_source("bad_hof.tsr", bad_hof);
    assert!(
        out_hof
            .diagnostics
            .iter()
            .any(|d| d.code == "E0201_TYPE_MISMATCH"),
        "Mismatched Fn(String)->Int passed to Fn(Int)->Int must fail E0201, got: {:#?}",
        out_hof.diagnostics
    );

    // 5. Prover soundness: match pattern, for-loop var, and lambda param shadowing `d != 0`
    for (label, src) in [
        (
            "match pattern shadow",
            "module t.ps1\npub fn f(x: Int, d: Int, o: Option<Int>) -> Int {\n  if d != 0 {\n    return match o { Some(d) => x / d, None => 0 }\n  }\n  return 0\n}\n",
        ),
        (
            "for loop var shadow",
            "module t.ps2\npub fn f(x: Int, d: Int, xs: List<Int>) -> Int {\n  if d != 0 {\n    for d in xs { let _ = x / d }\n  }\n  return 0\n}\n",
        ),
        (
            "lambda param shadow",
            "module t.ps3\npub fn f(x: Int, d: Int, xs: List<Int>) -> List<Int> {\n  if d != 0 {\n    return List.map(items: xs, f: fn(d) => x / d)\n  }\n  return []\n}\n",
        ),
    ] {
        let out = check_source("ps.tsr", src);
        assert!(
            out.diagnostics
                .iter()
                .any(|d| d.code == "E0410_POSSIBLE_DIV_BY_ZERO"),
            "PROVER SOUNDNESS BUG ({}): failed to catch shadowed divisor!\nDiagnostics: {:#?}",
            label,
            out.diagnostics
        );
    }

    // 6. Prover soundness: `ensures` must NOT be proven using a shadowed local instead of input param
    let shadow_ensures = r#"module t.ps4
pub fn f(a: Int) -> Int
  ensures(res) { res >= a }
{
  let a = 0
  return 1
}
"#;
    let out_se = check_source("ps4.tsr", shadow_ensures);
    assert!(!out_se.has_errors());
    let rep_se = prove_module(out_se.module.as_ref().unwrap());
    assert!(
        rep_se
            .obligations
            .iter()
            .all(|o| o.status != ProofStatus::Proven),
        "PROVER SOUNDNESS BUG: `ensures(res) {{ res >= a }}` was falsely PROVEN using shadowed `let a = 0`!\nObligations: {:#?}",
        rep_se.obligations
    );
}

#[test]
fn nested_try_operator_positions_match_between_sandbox_and_bun() {
    let src = r#"module t.nested_try

pub type Pair = record { a: Int, b: Int }

fn get_val(x: Int) -> Result<Int, String> {
  if x < 0 {
    return Err("neg")
  }
  return Ok(x)
}

pub fn nested_sum(x: Int, y: Int) -> Result<Int, String> {
  let p = Pair { a: get_val(x)?, b: get_val(y)? }
  let doubled = match get_val(p.a + p.b)? {
    0 => 0,
    n => n * 2,
  }
  if get_val(x)? > 10 {
    return Ok(doubled + get_val(y)?)
  }
  return Ok(doubled)
}
tests {
  case "nested ? in record, match scrutinee, if cond, and binary ops" {
    expect nested_sum(x: 3, y: 4) == Ok(14)
    expect nested_sum(x: 12, y: 5) == Ok(39)
    expect nested_sum(x: -1, y: 4) == Err("neg")
    expect nested_sum(x: 3, y: -2) == Err("neg")
  }
}
"#;
    let (out, rep) = check_and_test_source("nested_try.tsr", src);
    assert!(!out.has_errors(), "Diagnostics: {:#?}", out.diagnostics);
    assert_eq!(rep.unwrap().failed_count(), 0);

    if Command::new("bun").arg("--version").output().is_err() {
        return;
    }

    let ts = emit_typescript_with_options(
        out.module.as_ref().unwrap(),
        &ImportedSymbols::default(),
        TsEmitOptions {
            emit_contracts: true,
        },
    );
    let tmp = std::env::temp_dir().join("tessera_nested_try_bun");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    fs::write(tmp.join("nested_try.ts"), ts).unwrap();
    fs::write(
        tmp.join("run.ts"),
        r#"import { nested_sum } from "./nested_try.ts";
function eq(a: unknown, b: unknown, l: string) {
  if (JSON.stringify(a) !== JSON.stringify(b)) throw new Error(`${l}: ${JSON.stringify(a)} != ${JSON.stringify(b)}`);
}
eq(nested_sum({ x: 3, y: 4 }), { ok: true, value: 14 }, "ok1");
eq(nested_sum({ x: 12, y: 5 }), { ok: true, value: 39 }, "ok2");
eq(nested_sum({ x: -1, y: 4 }), { ok: false, error: "neg" }, "err1");
eq(nested_sum({ x: 3, y: -2 }), { ok: false, error: "neg" }, "err2");
console.log("NESTED_TRY_BUN_OK");
"#,
    )
    .unwrap();

    let run = Command::new("bun")
        .arg("run")
        .arg(tmp.join("run.ts"))
        .output()
        .expect("run bun");
    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    let _ = fs::remove_dir_all(&tmp);
    assert!(
        run.status.success() && stdout.contains("NESTED_TRY_BUN_OK"),
        "Nested `?` Bun test failed!\nSTDOUT:\n{}\nSTDERR:\n{}",
        stdout,
        stderr
    );
}

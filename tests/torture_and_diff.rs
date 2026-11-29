use std::fs;
use std::path::PathBuf;
use std::process::Command;

use tessera::checker::ImportedSymbols;
use tessera::codegen_ts::{emit_typescript_with_options, TsEmitOptions};
use tessera::fmt::format_module;
use tessera::{check_and_test_source, check_source};

fn bench_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("benchmarks")
        .join(name)
}

#[test]
fn all_10_classic_benchmarks_pass_check_test_fmt_and_bun_differential_parity() {
    let files = [
        "01_math_recursion.tsr",
        "02_quicksort.tsr",
        "03_binary_search.tsr",
        "04_word_count.tsr",
        "05_rpn_calculator.tsr",
        "06_roman_numerals.tsr",
        "07_run_length_encoding.tsr",
        "08_gilded_rose.tsr",
        "09_lru_cache.tsr",
        "10_torture_syntax.tsr",
    ];

    let tmp = std::env::temp_dir().join("tessera_10_benchmarks_bun");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let mut total_cases = 0usize;
    for f in &files {
        let src = fs::read_to_string(bench_path(f)).expect("read benchmark");
        let (outcome, report) = check_and_test_source(*f, &src);
        assert!(
            !outcome.has_errors(),
            "Benchmark `{}` failed check/test:\n{:#?}",
            f,
            outcome.diagnostics
        );
        let rep = report.expect("test report");
        assert!(rep.passed_count() > 0, "Expected tests in `{}`", f);
        assert_eq!(rep.failed_count(), 0, "Failed tests in `{}`", f);
        total_cases += rep.passed_count();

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

        // Emit TypeScript with `--contracts` enabled!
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
    assert!(total_cases >= 18);

    // Cross-backend differential verification in Bun for ALL 10 compiled benchmarks!
    if Command::new("bun").arg("--version").output().is_err() {
        let _ = fs::remove_dir_all(&tmp);
        return;
    }

    let driver = r#"
import { collatz_steps, gcd, fast_pow, is_even, is_odd } from "./01_math_recursion.ts";
import { quicksort } from "./02_quicksort.ts";
import { binary_search } from "./03_binary_search.ts";
import { word_count } from "./04_word_count.ts";
import { eval_rpn } from "./05_rpn_calculator.ts";
import { to_roman } from "./06_roman_numerals.ts";
import { rle_encode, rle_decode } from "./07_run_length_encoding.ts";
import { ItemKind, tick_day } from "./08_gilded_rose.ts";
import { lru_new, lru_put, lru_get } from "./09_lru_cache.ts";
import { Node, shadowing_and_closures, negative_div_mod, nested_control_torture } from "./10_torture_syntax.ts";

function eq(a: unknown, b: unknown, label: string) {
  const sa = JSON.stringify(a);
  const sb = JSON.stringify(b);
  if (sa !== sb) throw new Error(`DIFF MISMATCH [${label}]: got ${sa}, expected ${sb}`);
}

// 01 Math & Mutual Recursion
eq(collatz_steps({ n: 1000000 }), 152, "collatz(1e6)");
eq(gcd({ a: 48, b: 18 }), 6, "gcd(48,18)");
eq(fast_pow({ base: -2, exp: 3 }), -8, "fast_pow(-2,3)");
eq(is_even({ n: 42 }), true, "is_even(42)");
eq(is_odd({ n: 43 }), true, "is_odd(43)");

// 02 Quicksort
eq(quicksort({ xs: [3, -1, 4, 1, 5, -9, 2, 6, 5, 3] }), [-9, -1, 1, 2, 3, 3, 4, 5, 5, 6], "quicksort");

// 03 Binary Search
eq(binary_search({ xs: [1, 3, 4, 6, 8, 9, 11], target: 6 }), { some: true, value: 3 }, "bsearch hit");
eq(binary_search({ xs: [1, 3, 4, 6, 8, 9, 11], target: 7 }), { some: false }, "bsearch miss");

// 04 Word Count
const wc = word_count({ sentence: "Go  go STOP   Stop stop  go" });
eq(wc.__entries.size, 2, "word_count size");

// 05 RPN Calculator
eq(eval_rpn({ expr: "15 7 1 1 + - / 3 * 2 1 1 + + -" }), { ok: true, value: 5 }, "rpn complex");
eq(eval_rpn({ expr: "10 0 /" }), { ok: false, error: { _tag: "DivisionByZero" } }, "rpn div0");
eq(eval_rpn({ expr: "2 foo +" }), { ok: false, error: { _tag: "InvalidToken", token: "foo" } }, "rpn bad token");

// 06 Roman Numerals
eq(to_roman({ n: 1999 }), "MCMXCIX", "roman 1999");
eq(to_roman({ n: 2026 }), "MMXXVI", "roman 2026");

// 07 RLE
eq(rle_decode({ encoded: rle_encode({ input: "zzz  AAABBBBB  q" }) }), "zzz  AAABBBBB  q", "rle roundtrip");

// 08 Gilded Rose
eq(tick_day({ item: { name: "TAFKAL", kind: ItemKind.BackstagePass, sell_in: 5, quality: 20 } }).quality, 23, "gilded pass");
eq(tick_day({ item: { name: "Sulfuras", kind: ItemKind.Sulfuras, sell_in: 0, quality: 80 } }).quality, 80, "gilded sulfuras");
eq(tick_day({ item: { name: "Mana", kind: ItemKind.Conjured, sell_in: 0, quality: 10 } }).quality, 6, "gilded conjured expired");

// 09 LRU Cache
let c = lru_new({ capacity: 2 });
c = lru_put({ cache: c, key: "a", value: 1 });
c = lru_put({ cache: c, key: "b", value: 2 });
const g1 = lru_get({ cache: c, key: "a" });
eq(g1.value, { some: true, value: 1 }, "lru get a");
c = lru_put({ cache: g1.cache, key: "c", value: 3 });
eq(lru_get({ cache: c, key: "b" }).value, { some: false }, "lru evicted b");
eq(lru_get({ cache: c, key: "c" }).value, { some: true, value: 3 }, "lru has c");

// 10 Torture Syntax (shadowing + negative div/mod + nested block match)
eq(shadowing_and_closures(), 113, "shadowing_and_closures");
eq(negative_div_mod(), [-3, -3, 3, -1, 1, -1], "negative_div_mod");
eq(nested_control_torture({ node: Node.Leaf({ v: 4 }), flag: false }), 130, "nested Leaf(4)");
eq(nested_control_torture({ node: Node.Leaf({ v: 8 }), flag: false }), 110, "nested Leaf(8)");
eq(nested_control_torture({ node: Node.Pair({ a: 3, b: 9 }), flag: true }), 60, "nested Pair(3,9)");

console.log("ALL_10_BENCHMARKS_BUN_DIFF_OK");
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
        "Bun differential verification FAILED!\nSTDOUT:\n{}\nSTDERR:\n{}",
        stdout,
        stderr
    );
    assert!(stdout.contains("ALL_10_BENCHMARKS_BUN_DIFF_OK"));
}

#[test]
fn all_30_diverse_benchmarks_pass_check_test_fmt_and_bun_differential_parity() {
    let files = [
        "11_mergesort.tsr",
        "12_bst.tsr",
        "13_graph_bfs.tsr",
        "14_topological_sort.tsr",
        "15_dp_knapsack_lcs.tsr",
        "16_interval_merge.tsr",
        "17_trie_autocomplete.tsr",
        "18_expr_evaluator.tsr",
        "19_regex_glob.tsr",
        "20_json_mini_parser.tsr",
        "21_state_machine_vending.tsr",
        "22_semver_parser.tsr",
        "23_sieve_primes.tsr",
        "24_caesar_vigenere.tsr",
        "25_balanced_brackets.tsr",
        "26_matrix_ops.tsr",
        "27_levenshtein_hamming.tsr",
        "28_rate_limiter.tsr",
        "29_circuit_breaker.tsr",
        "30_saga_orchestrator.tsr",
        "31_rbac_policy.tsr",
        "32_double_entry_accounting.tsr",
        "33_shopping_cart_promotions.tsr",
        "34_higher_order_combinators.tsr",
        "35_generic_containers.tsr",
        "36_pattern_matching_torture.tsr",
        "37_float_and_math_edge.tsr",
        "38_for_loop_and_control_flow.tsr",
        "39_prover_boundary_torture.tsr",
        "40_unicode_strings_and_maps.tsr",
    ];

    let tmp = std::env::temp_dir().join("tessera_30_diverse_benchmarks_bun");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let mut total_cases = 0usize;
    for f in &files {
        let src = fs::read_to_string(bench_path(f)).expect("read benchmark");
        let (outcome, report) = check_and_test_source(*f, &src);
        assert!(
            !outcome.has_errors(),
            "Benchmark `{}` failed check/test:\n{:#?}",
            f,
            outcome.diagnostics
        );
        let rep = report.expect("test report");
        assert!(rep.passed_count() > 0, "Expected tests in `{}`", f);
        assert_eq!(rep.failed_count(), 0, "Failed tests in `{}`", f);
        total_cases += rep.passed_count();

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
        assert_eq!(
            re_rep.unwrap().failed_count(),
            0,
            "Formatted `{}` failed re-test",
            f
        );
        let fmt2 = format_module(re_out.module.as_ref().unwrap());
        assert_eq!(fmt1, fmt2, "Formatter not idempotent on `{}`", f);

        // Emit TypeScript with `--contracts` enabled!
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
    assert!(total_cases >= 30);

    if Command::new("bun").arg("--version").output().is_err() {
        let _ = fs::remove_dir_all(&tmp);
        return;
    }

    let driver = r#"
import { mergesort } from "./11_mergesort.ts";
import { bst_from_list, bst_inorder, bst_contains, bst_height } from "./12_bst.ts";
import { shortest_path } from "./13_graph_bfs.ts";
import { topo_sort } from "./14_topological_sort.ts";
import { knapsack, min_coins } from "./15_dp_knapsack_lcs.ts";
import { merge_intervals } from "./16_interval_merge.ts";
import { trie_empty, trie_insert, trie_contains, trie_starts_with } from "./17_trie_autocomplete.ts";
import { eval_expr_str } from "./18_expr_evaluator.ts";
import { glob_match } from "./19_regex_glob.ts";
import { parse_mini_json, jval_sum_ints } from "./20_json_mini_parser.ts";
import { VendingMode, VendingEvent, step_vending } from "./21_state_machine_vending.ts";
import { parse_semver, compare_semver } from "./22_semver_parser.ts";
import { primes_up_to, prime_factors } from "./23_sieve_primes.ts";
import { caesar_shift } from "./24_caesar_vigenere.ts";
import { is_balanced } from "./25_balanced_brackets.ts";
import { transpose, mat_mul } from "./26_matrix_ops.ts";
import { levenshtein, hamming } from "./27_levenshtein_hamming.ts";
import { try_consume } from "./28_rate_limiter.ts";
import { BreakerMode, execute_guarded } from "./29_circuit_breaker.ts";
import { run_checkout_saga } from "./30_saga_orchestrator.ts";
import { Role, Action, authorize } from "./31_rbac_policy.ts";
import { Side, post_entry, net_trial_balance } from "./32_double_entry_accounting.ts";
import { Promo, checkout_total } from "./33_shopping_cart_promotions.ts";
import { pipeline_demo, make_curried_linear } from "./34_higher_order_combinators.ts";
import { exercise_generics } from "./35_generic_containers.ts";
import { Packet, classify_int, decode_packet, bool_pair_score } from "./36_pattern_matching_torture.ts";
import { newton_sqrt, horner, lerp, float_abs } from "./37_float_and_math_edge.ts";
import { find_first_negative, emit_positives } from "./38_for_loop_and_control_flow.ts";
import { div_else_guard, div_early_return_guard, div_ne_guard, div_negative_guard, div_relational_diff, div_compound_and } from "./39_prover_boundary_torture.ts";
import { unicode_metrics, unicode_map_lookup, reverse_unicode } from "./40_unicode_strings_and_maps.ts";

const failures: string[] = [];
function eq(a: unknown, b: unknown, label: string) {
  const sa = JSON.stringify(a);
  const sb = JSON.stringify(b);
  if (sa !== sb) failures.push(`DIFF MISMATCH [${label}]: got ${sa}, expected ${sb}`);
}

function makeTsrMap<K, V>(pairs: [K, V][]): any {
  const m = new Map<string, [K, V]>();
  for (const [k, v] of pairs) {
    const key = typeof k === "object" && k !== null ? JSON.stringify(k) : `${typeof k}:${String(k)}`;
    m.set(key, [k, v]);
  }
  return { __entries: m };
}

// 11 Mergesort
eq(mergesort({ xs: [9, -3, 0, 5, -3, 2, 9, 1] }), [-3, -3, 0, 1, 2, 5, 9, 9], "11 mergesort");

// 12 BST
const tree = bst_from_list({ xs: [5, 3, 7, 1, 4, 7, 9, 3] });
eq(bst_inorder({ tree }), [1, 3, 4, 5, 7, 9], "12 bst inorder");
eq(bst_contains({ tree, target: 4 }), true, "12 bst contains");
eq(bst_height({ tree }), 3, "12 bst height");

// 13 Graph BFS
const g = makeTsrMap([
  ["A", ["B", "C"]],
  ["B", ["D", "A"]],
  ["C", ["E"]],
  ["D", ["E"]],
  ["E", ["F"]],
]);
eq(shortest_path({ graph: g, start: "A", goal: "F" }), { some: true, value: 3 }, "13 bfs hit");
eq(shortest_path({ graph: g, start: "F", goal: "A" }), { some: false }, "13 bfs miss");

// 14 Topological Sort
eq(
  topo_sort({
    nodes: ["A", "B", "C", "D"],
    edges: [
      { from: "A", to: "B" },
      { from: "A", to: "C" },
      { from: "B", to: "D" },
      { from: "C", to: "D" },
    ],
  }),
  { ok: true, value: ["A", "B", "C", "D"] },
  "14 topo dag"
);
eq(
  topo_sort({
    nodes: ["X", "Y", "Z"],
    edges: [
      { from: "X", to: "Y" },
      { from: "Y", to: "Z" },
      { from: "Z", to: "Y" },
    ],
  }),
  { ok: false, error: { _tag: "CycleDetected", remaining: 2 } },
  "14 topo cycle"
);

// 15 DP Knapsack & Coin Change
eq(
  knapsack({
    items: [
      { weight: 2, value: 3 },
      { weight: 3, value: 4 },
      { weight: 4, value: 5 },
      { weight: 5, value: 8 },
    ],
    capacity: 7,
  }),
  11,
  "15 knapsack"
);
eq(min_coins({ coins: [1, 3, 4], amount: 6 }), { some: true, value: 2 }, "15 min_coins");
eq(min_coins({ coins: [2, 5], amount: 3 }), { some: false }, "15 min_coins impossible");

// 16 Interval Merge
eq(
  merge_intervals({
    xs: [
      { start: 8, end: 10 },
      { start: 1, end: 3 },
      { start: 2, end: 6 },
      { start: 15, end: 18 },
      { start: 6, end: 7 },
    ],
  }),
  [
    { start: 1, end: 7 },
    { start: 8, end: 10 },
    { start: 15, end: 18 },
  ],
  "16 intervals"
);

// 17 Trie
let tr = trie_empty();
tr = trie_insert({ root: tr, word: "apple" });
tr = trie_insert({ root: tr, word: "app" });
eq(trie_contains({ root: tr, word: "app" }), true, "17 trie exact");
eq(trie_contains({ root: tr, word: "appl" }), false, "17 trie non-word");
eq(trie_starts_with({ root: tr, prefix: "appl" }), true, "17 trie prefix");

// 18 Expr Evaluator
eq(eval_expr_str({ src: "( 2 + 3 ) * ( 10 - 4 ) / 3" }), { ok: true, value: 10 }, "18 expr");
eq(eval_expr_str({ src: "- 5 + ( - 2 * - 3 )" }), { ok: true, value: 1 }, "18 expr unary");
eq(eval_expr_str({ src: "10 / ( 3 - 3 )" }), { ok: false, error: { _tag: "DivByZero" } }, "18 expr div0");

// 19 Glob Match
eq(glob_match({ pattern: "foo*bar*baz", text: "foo123bar456bar789baz" }), true, "19 glob true");
eq(glob_match({ pattern: "a*b?d", text: "axxxbd" }), false, "19 glob false");

// 20 Mini JSON
const pj = parse_mini_json({ src: '[ 1 , [ 2 , true , "hi" , [ -10 , 20 ] ] , null ]' });
if (!pj.ok) throw new Error("20 json failed");
eq(jval_sum_ints({ v: pj.value }), 13, "20 json sum");
eq(parse_mini_json({ src: "[ 1 , ]" }), { ok: false, error: "invalid token: ]" }, "20 json trailing comma");

// 21 Vending FSM
const vs0 = {
  mode: VendingMode.Idle,
  balance: 0,
  stock: makeTsrMap([["cola", 1]]),
  prices: makeTsrMap([["cola", 150]]),
};
const vt1 = step_vending({ state: vs0, event: VendingEvent.InsertCoin({ cents: 200 }) });
if (!vt1.ok) throw new Error("21 t1");
const vt2 = step_vending({ state: vt1.value.state, event: VendingEvent.Select({ sku: "cola" }) });
if (!vt2.ok) throw new Error("21 t2");
eq(vt2.value.refunded, 50, "21 change");
const vt3 = step_vending({ state: vt2.value.state, event: VendingEvent.CompleteDispense });
if (!vt3.ok) throw new Error("21 t3");
eq(vt3.value.dispensed, { some: true, value: "cola" }, "21 dispensed");

// 22 SemVer
const sv1 = parse_semver({ raw: "1.10.2" });
const sv2 = parse_semver({ raw: "1.2.99" });
if (!sv1.ok || !sv2.ok) throw new Error("22 semver");
eq(compare_semver({ a: sv1.value, b: sv2.value }), { _tag: "Greater" }, "22 semver cmp");

// 23 Primes
eq(primes_up_to({ limit: 30 }), [2, 3, 5, 7, 11, 13, 17, 19, 23, 29], "23 sieve");
eq(prime_factors({ n: 360 }), [2, 2, 2, 3, 3, 5], "23 factors");

// 24 Caesar
eq(caesar_shift({ text: "Hello, World! xyz", shift: 3 }), "khoor, zruog! abc", "24 caesar enc");
eq(caesar_shift({ text: "abc", shift: -29 }), "xyz", "24 caesar neg");

// 25 Brackets
eq(is_balanced({ src: 'fn(a: [1, {2: "([{"}])' }), true, "25 brackets ok");
eq(is_balanced({ src: "([)]" }), false, "25 brackets bad");

// 26 Matrix
const ma = [[1, 2, 3], [4, 5, 6]];
const mb = [[7, 8], [9, 10], [11, 12]];
eq(transpose({ m: ma }), [[1, 4], [2, 5], [3, 6]], "26 transpose");
eq(mat_mul({ a: ma, b: mb }), [[58, 64], [139, 154]], "26 mat_mul");

// 27 Edit Distance
eq(levenshtein({ a: "kitten", b: "sitting" }), 3, "27 levenshtein");
eq(hamming({ a: "GAGCCTACTAACGGGAT", b: "CATCGTAATGACGGCCT" }), { ok: true, value: 7 }, "27 hamming");

// 28 Rate Limiter (async effect!)
let now = 1000;
const clockEff = { Clock: { now_ms: async () => now } };
const d1 = await try_consume({ bucket: { capacity: 10, tokens: 3, refill_per_sec: 2, last_ms: 1000 }, cost: 3 }, clockEff);
eq(d1.allowed, true, "28 d1");
now = 3500;
const d2 = await try_consume({ bucket: d1.bucket, cost: 4 }, clockEff);
eq(d2.allowed, true, "28 d2");
eq(d2.bucket.tokens, 1, "28 d2 tokens");

// 29 Circuit Breaker (async multi-effect!)
let cbNow = 1000;
let upCalls = 0;
let upResp: any = { ok: false, error: "timeout" };
const cbEff = {
  Clock: { now_ms: async () => cbNow },
  Upstream: { call: async () => { upCalls++; return upResp; } },
};
let br = { mode: BreakerMode.Closed({ failures: 0 }), failure_threshold: 2, cooldown_ms: 5000 };
br = (await execute_guarded({ breaker: br, endpoint: "/pay" }, cbEff)).breaker;
br = (await execute_guarded({ breaker: br, endpoint: "/pay" }, cbEff)).breaker;
cbNow = 3000;
const brShort = await execute_guarded({ breaker: br, endpoint: "/pay" }, cbEff);
eq(brShort.response, { ok: false, error: "circuit_open" }, "29 open short-circuit");
eq(upCalls, 2, "29 upstream not called while open");

// 30 Saga Orchestrator (parallel + compensation!)
let released: string[] = [];
const sagaRes = await run_checkout_saga(
  { req: { user_id: "u1", sku: "book", qty: 2, cents: 4000 } },
  {
    Inventory: {
      check_stock: async () => true,
      reserve: async () => ({ ok: true, value: "res_99" }),
      release: async ({ reservation_id }: any) => { released.push(reservation_id); },
    },
    Payment: {
      check_limit: async () => true,
      charge: async () => ({ ok: false, error: "card_declined" }),
    },
  }
);
eq(sagaRes, { ok: false, error: { _tag: "PaymentFailedRolledBack", reason: "card_declined" } }, "30 saga rollback");
eq(released, ["res_99"], "30 saga released");

// 31 RBAC Policy
let audits = 0;
const rbacEff = { AuditLog: { write: async () => { audits++; } } };
const doc = { owner_id: "alice", is_public: false };
eq(await authorize({ p: { id: "alice", role: Role.Member, suspended: false }, action: Action.EditOwn, res: doc }, rbacEff), true, "31 rbac edit");
eq(audits, 0, "31 no audit on EditOwn");
eq(await authorize({ p: { id: "bob", role: Role.Moderator, suspended: false }, action: Action.DeleteAny, res: doc }, rbacEff), true, "31 rbac delete");
eq(audits, 1, "31 audit on DeleteAny");

// 32 Double-Entry Accounting
const accRes = post_entry({
  balances: makeTsrMap([]),
  entry: {
    id: "je_1",
    lines: [
      { account: "1000-CASH", side: Side.Debit, amount: 1100 },
      { account: "4000-REV", side: Side.Credit, amount: 1000 },
      { account: "2100-TAX", side: Side.Credit, amount: 100 },
    ],
  },
});
if (!accRes.ok) throw new Error("32 acc failed");
eq(net_trial_balance({ balances: accRes.value }), 0, "32 trial balance 0");

// 33 Shopping Cart
const lines = [
  { sku: "mug", unit_cents: 1000, qty: 3 },
  { sku: "tea", unit_cents: 500, qty: 2 },
];
eq(checkout_total({ lines, promo: Promo.PercentOff({ pct: 25, max_discount: 800 }), tax_bps: 1000 }), 3520, "33 pricing");

// 34 Higher-Order Combinators
eq(pipeline_demo({ n: 4 }), 63, "34 pipeline_demo");
eq(make_curried_linear({ slope: 3 })(5)(4), 17, "34 direct curried call");

// 35 Generic Containers
eq(exercise_generics(), { first: 70, second: "ccc" }, "35 generics");

// 36 Pattern Matching Torture
eq(classify_int({ n: -1 }), "minus_one", "36 -1");
eq(decode_packet({ p: Packet.Data({ code: 10, payload: { some: true, value: "abc" } }) }), 13, "36 nested Some");
eq(decode_packet({ p: Packet.Wrapped({ inner: { ok: true, value: { some: true, value: 7 } } }) }), 70, "36 Ok(Some(7))");
eq(decode_packet({ p: Packet.Wrapped({ inner: { ok: false, error: "boom" } }) }), -99, "36 Err(_)");
eq(bool_pair_score({ a: true, b: false }), 2, "36 bool pair");

// 37 Float & Math
if (float_abs({ x: newton_sqrt({ x: 9.0 }) - 3.0 }) >= 0.000001) throw new Error("37 sqrt");
eq(horner({ coeffs: [2.0, -3.0, 5.0], x: 4.0 }), 25, "37 horner");
eq(lerp({ a: 10.0, b: 20.0, t: 0.25 }), 12.5, "37 lerp");

// 38 For Loop & Control Flow
eq(find_first_negative({ grid: [[1, 2], [3, -7, -9], [-1]] }), { some: true, value: -7 }, "38 nested for return");
let emitted: number[] = [];
const emitRes = await emit_positives(
  { xs: [1, 99, 3, 4] },
  {
    Sink: {
      emit: async ({ val }: any) => {
        emitted.push(val);
        return val === 99 ? { ok: false, error: "bad_99" } : { ok: true, value: undefined };
      },
    },
  }
);
eq(emitRes, { ok: false, error: "bad_99" }, "38 for ? early err");
eq(emitted, [1, 99], "38 stopped emitting after error");

// 39 Prover Boundary Torture
eq(div_else_guard({ x: -4 }), -25, "39 else");
eq(div_early_return_guard({ x: 5 }), 20, "39 early");
eq(div_ne_guard({ x: -5 }), -20, "39 ne");
eq(div_negative_guard({ x: -2 }), -50, "39 neg");
eq(div_relational_diff({ a: 15, b: 5 }), 10, "39 rel");
eq(div_compound_and({ x: 2, y: 3 }), 20, "39 compound");

// 40 Unicode Strings & Maps (CJK + astral-plane Emoji!)
eq(unicode_metrics({ s: "你好🚀" }), [3, 3, 3], "40 unicode metrics CJK+emoji");
eq(unicode_metrics({ s: "🚀" }), [1, 1, 1], "40 unicode metrics emoji");
eq(reverse_unicode({ s: "A🚀中!" }), "!中🚀A", "40 reverse unicode");
eq(unicode_map_lookup({ key: "🚀" }), { some: true, value: 99 }, "40 unicode map");
eq(unicode_map_lookup({ key: 'a"b\\c' }), { some: true, value: 7 }, "40 escaped key");

if (failures.length > 0) {
  throw new Error(`Found ${failures.length} differential failure(s):\n` + failures.join("\n"));
}
console.log("ALL_30_DIVERSE_BENCHMARKS_BUN_DIFF_OK");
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
        "Bun 30-benchmark differential verification FAILED!\nSTDOUT:\n{}\nSTDERR:\n{}",
        stdout,
        stderr
    );
    assert!(stdout.contains("ALL_30_DIVERSE_BENCHMARKS_BUN_DIFF_OK"));
}

// =========================================================================
// Tessera-Smith: 100-Program Randomized Differential Fuzzer
// Generates 100 valid random Tessera programs, evaluates them in BOTH:
//   (1) Tessera Rust Sandbox Interpreter
//   (2) Compiled TypeScript running in Bun
// and asserts 100/100 exact value parity + formatter idempotence!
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

fn gen_int_expr(rng: &mut Rng, depth: usize, vars: &[String]) -> String {
    if depth == 0 {
        if !vars.is_empty() && rng.pick(3) != 0 {
            return vars[rng.pick(vars.len())].clone();
        }
        return rng.int(-25, 25).to_string();
    }
    match rng.pick(8) {
        0 => {
            let l = gen_int_expr(rng, depth - 1, vars);
            let r = gen_int_expr(rng, depth - 1, vars);
            let op = ["+", "-", "*"][rng.pick(3)];
            format!("({} {} {})", l, op, r)
        }
        1 => {
            // Safe non-zero division/modulo with positive or negative non-zero constant divisor!
            let l = gen_int_expr(rng, depth - 1, vars);
            let divisors = [-7, -5, -3, -2, 2, 3, 5, 7];
            let d = divisors[rng.pick(divisors.len())];
            let op = if rng.pick(2) == 0 { "/" } else { "%" };
            format!("({} {} ({}))", l, op, d)
        }
        2 => {
            let cond = gen_bool_expr(rng, depth - 1, vars);
            let t = gen_int_expr(rng, depth - 1, vars);
            let e = gen_int_expr(rng, depth - 1, vars);
            format!("(if {} {{ {} }} else {{ {} }})", cond, t, e)
        }
        3 => {
            let a = gen_int_expr(rng, depth - 1, vars);
            let b = gen_int_expr(rng, depth - 1, vars);
            let f = if rng.pick(2) == 0 { "min" } else { "max" };
            format!("{}(a: {}, b: {})", f, a, b)
        }
        4 => {
            let inner = gen_int_expr(rng, depth - 1, vars);
            format!("(-({}))", inner)
        }
        5 => {
            let scr = gen_int_expr(rng, depth - 1, vars);
            let a0 = gen_int_expr(rng, depth - 1, vars);
            let a1 = gen_int_expr(rng, depth - 1, vars);
            let ad = gen_int_expr(rng, depth - 1, vars);
            format!(
                "match ({} % 3) {{ 0 => {}, 1 => {}, _ => {} }}",
                scr, a0, a1, ad
            )
        }
        6 => {
            let x = rng.int(-5, 5);
            let y = rng.int(-5, 5);
            let z = rng.int(-5, 5);
            let k = rng.int(-4, 4);
            format!(
                "List.fold(items: List.map(items: [{}, {}, {}], f: fn(v) => v + ({})), init: 0, f: fn(acc, v) => acc + v)",
                x, y, z, k
            )
        }
        _ => {
            let v1 = gen_int_expr(rng, depth - 1, vars);
            let v2 = gen_int_expr(rng, depth - 1, vars);
            let key = if rng.pick(2) == 0 { "\"a\"" } else { "\"b\"" };
            format!(
                "Option.unwrap_or(opt: Map.get(map: Map.set(map: Map.set(map: Map.empty(), key: \"a\", value: {}), key: \"b\", value: {}), key: {}), default: 0)",
                v1, v2, key
            )
        }
    }
}

fn gen_bool_expr(rng: &mut Rng, depth: usize, vars: &[String]) -> String {
    if depth == 0 {
        let l = gen_int_expr(rng, 0, vars);
        let r = gen_int_expr(rng, 0, vars);
        let op = ["==", "!=", "<", "<=", ">", ">="][rng.pick(6)];
        return format!("({} {} {})", l, op, r);
    }
    match rng.pick(4) {
        0 => {
            let l = gen_bool_expr(rng, depth - 1, vars);
            let r = gen_bool_expr(rng, depth - 1, vars);
            let op = if rng.pick(2) == 0 { "and" } else { "or" };
            format!("({} {} {})", l, op, r)
        }
        1 => format!("(not ({}))", gen_bool_expr(rng, depth - 1, vars)),
        _ => {
            let l = gen_int_expr(rng, depth - 1, vars);
            let r = gen_int_expr(rng, depth - 1, vars);
            let op = ["==", "!=", "<", "<=", ">", ">="][rng.pick(6)];
            format!("({} {} {})", l, op, r)
        }
    }
}

fn generate_random_program(seed: u64) -> String {
    let mut rng = Rng(seed);
    let mut vars = Vec::new();
    let mut stmts = String::new();

    // Generate 4 let bindings including intentional variable shadowing & closure capture!
    let a0 = gen_int_expr(&mut rng, 2, &vars);
    stmts.push_str(&format!("  let a = {}\n", a0));
    vars.push("a".into());

    let b0 = gen_int_expr(&mut rng, 2, &vars);
    stmts.push_str(&format!("  let b = {}\n", b0));
    vars.push("b".into());

    // Capture `a` in a closure, then intentionally SHADOW `a`!
    stmts.push_str("  let snap = fn(k: Int) => k + a\n");
    let a1 = gen_int_expr(&mut rng, 2, &vars);
    stmts.push_str(&format!("  let a = {}\n", a1));

    let c0 = gen_int_expr(&mut rng, 2, &vars);
    stmts.push_str(&format!("  let c = {}\n", c0));
    vars.push("c".into());

    let ret = gen_int_expr(&mut rng, 2, &vars);
    format!(
        "module smith.prog_{}\n\n\
         pub fn entry() -> Int {{\n\
         {}\
         \x20 return snap(b) + ({})\n\
         }}\n",
        seed, stmts, ret
    )
}

/// Evaluate a zero-arg `pub fn entry() -> Int` via Tessera's Rust sandbox using a tiny probe test.
fn eval_entry_in_sandbox(src: &str) -> i64 {
    // Run `entry()` inside a single self-checking probe by capturing its value via binary search?
    // Even simpler: directly use Tessera's evaluator by appending a test that checks `entry() == entry()`
    // Wait: we can run `entry()` directly by calling our public sandbox!
    // Let's extract the exact runtime output cleanly via a failing-expect-style or direct AST eval:
    // Actually, we can parse and read `entry()` result via `expect entry() == -999999999999`?
    // Even cleaner: check `found` in the diagnostic! That uses 100% public API without exposing internals!
    let probe = format!(
        "{}\npub fn __probe() -> Int {{\n  return entry()\n}}\ntests {{\n  case \"probe\" {{\n    expect entry() == -9223372036854775807\n  }}\n}}\n",
        src
    );
    let (out, _rep) = check_and_test_source("smith.tsr", &probe);
    for d in &out.diagnostics {
        if d.code == "E0501_TEST_FAILED" {
            if let Some(found) = &d.found {
                return found.parse::<i64>().expect("parse sandbox int result");
            }
        }
    }
    -9223372036854775807
}

#[test]
fn tessera_smith_100_random_programs_differential_fuzz() {
    if Command::new("bun").arg("--version").output().is_err() {
        return;
    }

    const COUNT: usize = 100;
    let tmp = std::env::temp_dir().join("tessera_smith_100");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let mut expected_results: Vec<(usize, i64)> = Vec::with_capacity(COUNT);
    let mut runner_imports = String::new();
    let mut runner_checks = String::new();

    for i in 0..COUNT {
        let seed = 0x517C_C1B7_2722_0A95u64.wrapping_add(i as u64 * 7919);
        let src = generate_random_program(seed);

        // 1. Static check must pass with 0 errors
        let check = check_source(format!("prog_{}.tsr", i), &src);
        assert!(
            !check.has_errors(),
            "Tessera-Smith program #{} failed static check!\nSource:\n{}\nDiagnostics:\n{:#?}",
            i,
            src,
            check.diagnostics
        );

        // 2. Formatter must be strictly idempotent
        let module = check.module.as_ref().unwrap();
        let fmt1 = format_module(module);
        let re = check_source(format!("prog_{}_fmt.tsr", i), &fmt1);
        assert!(
            !re.has_errors(),
            "Tessera-Smith formatted program #{} failed re-check!\nFormatted:\n{}\nDiagnostics:\n{:#?}",
            i,
            fmt1,
            re.diagnostics
        );
        let fmt2 = format_module(re.module.as_ref().unwrap());
        assert_eq!(fmt1, fmt2, "Formatter not idempotent on Smith #{}", i);

        // 3. Evaluate in Rust sandbox
        let sandbox_val = eval_entry_in_sandbox(&src);
        expected_results.push((i, sandbox_val));

        // 4. Emit TypeScript
        let ts = emit_typescript_with_options(
            module,
            &ImportedSymbols::default(),
            TsEmitOptions {
                emit_contracts: false,
            },
        );
        fs::write(tmp.join(format!("p_{}.ts", i)), ts).unwrap();
        runner_imports.push_str(&format!("import {{ entry as e_{} }} from \"./p_{}.ts\";\n", i, i));
        runner_checks.push_str(&format!(
            "{{ const got = e_{}(); if (got !== {}) {{ console.error(`SMITH MISMATCH #${{{}}}: bun=${{got}} sandbox={}`); process.exit(1); }} }}\n",
            i, sandbox_val, i, sandbox_val
        ));
    }

    let driver = format!(
        "{}\n{}\nconsole.log(\"TESSERA_SMITH_100_OF_100_EXACT_MATCH\");\n",
        runner_imports, runner_checks
    );
    fs::write(tmp.join("run_smith.ts"), driver).unwrap();

    let out = Command::new("bun")
        .arg("run")
        .arg(tmp.join("run_smith.ts"))
        .output()
        .expect("run bun smith");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let _ = fs::remove_dir_all(&tmp);

    assert!(
        out.status.success(),
        "Tessera-Smith differential fuzzer caught a Rust-vs-TS miscompilation!\nSTDOUT:\n{}\nSTDERR:\n{}",
        stdout,
        stderr
    );
    assert!(stdout.contains("TESSERA_SMITH_100_OF_100_EXACT_MATCH"));
}

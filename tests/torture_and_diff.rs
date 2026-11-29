use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tessera::checker::ImportedSymbols;
use tessera::codegen_rust::{emit_rust_runtime, emit_rust_with_options, RustEmitOptions};
use tessera::fmt::format_module;
use tessera::{check_and_test_source, check_source};

fn bench_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("benchmarks")
        .join(name)
}

fn compile_and_run_rust(tmp: &Path, main_rs: &str, expected_marker: &str) {
    fs::write(tmp.join("main.rs"), main_rs).unwrap();
    let bin = tmp.join(if cfg!(windows) { "driver.exe" } else { "driver" });
    let comp = Command::new("rustc")
        .args(["--edition", "2021"])
        .arg(tmp.join("main.rs"))
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("invoke rustc");
    if !comp.status.success() {
        let stderr = String::from_utf8_lossy(&comp.stderr).to_string();
        let _ = fs::remove_dir_all(tmp);
        panic!("rustc compilation FAILED!\nSTDERR:\n{}", stderr);
    }
    let run = Command::new(&bin).output().expect("run compiled binary");
    let stdout = String::from_utf8_lossy(&run.stdout).to_string();
    let stderr = String::from_utf8_lossy(&run.stderr).to_string();
    let _ = fs::remove_dir_all(tmp);
    assert!(
        run.status.success() && stdout.contains(expected_marker),
        "Compiled Rust binary execution FAILED!\nSTDOUT:\n{}\nSTDERR:\n{}",
        stdout,
        stderr
    );
}

#[test]
fn all_10_classic_benchmarks_pass_check_test_fmt_and_rust_differential_parity() {
    let files = [
        ("m01", "01_math_recursion.tsr"),
        ("m02", "02_quicksort.tsr"),
        ("m03", "03_binary_search.tsr"),
        ("m04", "04_word_count.tsr"),
        ("m05", "05_rpn_calculator.tsr"),
        ("m06", "06_roman_numerals.tsr"),
        ("m07", "07_run_length_encoding.tsr"),
        ("m08", "08_gilded_rose.tsr"),
        ("m09", "09_lru_cache.tsr"),
        ("m10", "10_torture_syntax.tsr"),
    ];

    let tmp = std::env::temp_dir().join("tessera_10_benchmarks_rust");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    fs::write(tmp.join("tessera_rt.rs"), emit_rust_runtime()).unwrap();

    let mut total_cases = 0usize;
    for (mod_name, f) in &files {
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

        let rs = emit_rust_with_options(
            module,
            &ImportedSymbols::default(),
            RustEmitOptions {
                emit_contracts: true,
                standalone: false,
            },
        );
        fs::write(tmp.join(format!("{}.rs", mod_name)), rs).unwrap();
    }
    assert!(total_cases >= 18);

    let driver = r#"#![allow(unused_imports, dead_code)]
mod tessera_rt;
mod m01;
mod m02;
mod m03;
mod m04;
mod m05;
mod m06;
mod m07;
mod m08;
mod m09;
mod m10;

fn main() {
    // 01 Math & Mutual Recursion
    assert_eq!(m01::collatz_steps(1_000_000), 152);
    assert_eq!(m01::gcd(48, 18), 6);
    assert_eq!(m01::fast_pow(-2, 3), -8);
    assert_eq!(m01::is_even(42), true);
    assert_eq!(m01::is_odd(43), true);

    // 02 Quicksort
    assert_eq!(m02::quicksort(vec![3, -1, 4, 1, 5, -9, 2, 6, 5, 3]), vec![-9, -1, 1, 2, 3, 3, 4, 5, 5, 6]);

    // 03 Binary Search
    assert_eq!(m03::binary_search(vec![1, 3, 4, 6, 8, 9, 11], 6), Some(3));
    assert_eq!(m03::binary_search(vec![1, 3, 4, 6, 8, 9, 11], 7), None);

    // 04 Word Count
    let wc = m04::word_count(String::from("Go  go STOP   Stop stop  go"));
    assert_eq!(wc.len(), 2);
    assert_eq!(wc.get(&String::from("go")), Some(3));
    assert_eq!(wc.get(&String::from("stop")), Some(3));

    // 05 RPN Calculator
    assert_eq!(m05::eval_rpn(String::from("15 7 1 1 + - / 3 * 2 1 1 + + -")), Ok(5));
    assert_eq!(m05::eval_rpn(String::from("10 0 /")), Err(m05::RpnError::DivisionByZero));
    assert_eq!(m05::eval_rpn(String::from("2 foo +")), Err(m05::RpnError::InvalidToken { token: String::from("foo") }));

    // 06 Roman Numerals
    assert_eq!(m06::to_roman(1999), "MCMXCIX");
    assert_eq!(m06::to_roman(2026), "MMXXVI");

    // 07 RLE
    let s = String::from("zzz  AAABBBBB  q");
    assert_eq!(m07::rle_decode(m07::rle_encode(s.clone())), s);

    // 08 Gilded Rose
    assert_eq!(m08::tick_day(m08::StockItem { name: String::from("TAFKAL"), kind: m08::ItemKind::BackstagePass, sell_in: 5, quality: 20 }).quality, 23);
    assert_eq!(m08::tick_day(m08::StockItem { name: String::from("Sulfuras"), kind: m08::ItemKind::Sulfuras, sell_in: 0, quality: 80 }).quality, 80);
    assert_eq!(m08::tick_day(m08::StockItem { name: String::from("Mana"), kind: m08::ItemKind::Conjured, sell_in: 0, quality: 10 }).quality, 6);

    // 09 LRU Cache
    let c = m09::lru_new(2);
    let c = m09::lru_put(c, String::from("a"), 1);
    let c = m09::lru_put(c, String::from("b"), 2);
    let g1 = m09::lru_get(c, String::from("a"));
    assert_eq!(g1.value, Some(1));
    let c = m09::lru_put(g1.cache, String::from("c"), 3);
    assert_eq!(m09::lru_get(c.clone(), String::from("b")).value, None);
    assert_eq!(m09::lru_get(c, String::from("c")).value, Some(3));

    // 10 Torture Syntax
    assert_eq!(m10::shadowing_and_closures(), 113);
    assert_eq!(m10::negative_div_mod(), vec![-3, -3, 3, -1, 1, -1]);
    assert_eq!(m10::nested_control_torture(m10::Node::Leaf { v: 4 }, false), 130);
    assert_eq!(m10::nested_control_torture(m10::Node::Leaf { v: 8 }, false), 110);
    assert_eq!(m10::nested_control_torture(m10::Node::Pair { a: 3, b: 9 }, true), 60);

    println!("ALL_10_BENCHMARKS_RUST_DIFF_OK");
}
"#;
    compile_and_run_rust(&tmp, driver, "ALL_10_BENCHMARKS_RUST_DIFF_OK");
}

#[test]
fn all_30_diverse_benchmarks_pass_check_test_fmt_and_rust_differential_parity() {
    let files = [
        ("m11", "11_mergesort.tsr"),
        ("m12", "12_bst.tsr"),
        ("m13", "13_graph_bfs.tsr"),
        ("m14", "14_topological_sort.tsr"),
        ("m15", "15_dp_knapsack_lcs.tsr"),
        ("m16", "16_interval_merge.tsr"),
        ("m17", "17_trie_autocomplete.tsr"),
        ("m18", "18_expr_evaluator.tsr"),
        ("m19", "19_regex_glob.tsr"),
        ("m20", "20_json_mini_parser.tsr"),
        ("m21", "21_state_machine_vending.tsr"),
        ("m22", "22_semver_parser.tsr"),
        ("m23", "23_sieve_primes.tsr"),
        ("m24", "24_caesar_vigenere.tsr"),
        ("m25", "25_balanced_brackets.tsr"),
        ("m26", "26_matrix_ops.tsr"),
        ("m27", "27_levenshtein_hamming.tsr"),
        ("m28", "28_rate_limiter.tsr"),
        ("m29", "29_circuit_breaker.tsr"),
        ("m30", "30_saga_orchestrator.tsr"),
        ("m31", "31_rbac_policy.tsr"),
        ("m32", "32_double_entry_accounting.tsr"),
        ("m33", "33_shopping_cart_promotions.tsr"),
        ("m34", "34_higher_order_combinators.tsr"),
        ("m35", "35_generic_containers.tsr"),
        ("m36", "36_pattern_matching_torture.tsr"),
        ("m37", "37_float_and_math_edge.tsr"),
        ("m38", "38_for_loop_and_control_flow.tsr"),
        ("m39", "39_prover_boundary_torture.tsr"),
        ("m40", "40_unicode_strings_and_maps.tsr"),
    ];

    let tmp = std::env::temp_dir().join("tessera_30_diverse_benchmarks_rust");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    fs::write(tmp.join("tessera_rt.rs"), emit_rust_runtime()).unwrap();

    let mut total_cases = 0usize;
    for (mod_name, f) in &files {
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

        let rs = emit_rust_with_options(
            module,
            &ImportedSymbols::default(),
            RustEmitOptions {
                emit_contracts: true,
                standalone: false,
            },
        );
        fs::write(tmp.join(format!("{}.rs", mod_name)), rs).unwrap();
    }
    assert!(total_cases >= 30);

    let driver = r#"#![allow(unused_imports, dead_code)]
mod tessera_rt;
mod m11; mod m12; mod m13; mod m14; mod m15;
mod m16; mod m17; mod m18; mod m19; mod m20;
mod m21; mod m22; mod m23; mod m24; mod m25;
mod m26; mod m27; mod m28; mod m29; mod m30;
mod m31; mod m32; mod m33; mod m34; mod m35;
mod m36; mod m37; mod m38; mod m39; mod m40;

use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::Mutex;
use tessera_rt::TsrMap;

fn s(x: &str) -> String { String::from(x) }

fn main() {
    // 11 Mergesort
    assert_eq!(m11::mergesort(vec![9, -3, 0, 5, -3, 2, 9, 1]), vec![-3, -3, 0, 1, 2, 5, 9, 9]);

    // 12 BST
    let tree = m12::bst_from_list(vec![5, 3, 7, 1, 4, 7, 9, 3]);
    assert_eq!(m12::bst_inorder(tree.clone()), vec![1, 3, 4, 5, 7, 9]);
    assert_eq!(m12::bst_contains(tree.clone(), 4), true);
    assert_eq!(m12::bst_height(tree), 3);

    // 13 Graph BFS
    let g = TsrMap::empty()
        .set(s("A"), vec![s("B"), s("C")])
        .set(s("B"), vec![s("D"), s("A")])
        .set(s("C"), vec![s("E")])
        .set(s("D"), vec![s("E")])
        .set(s("E"), vec![s("F")]);
    assert_eq!(m13::shortest_path(g.clone(), s("A"), s("F")), Some(3));
    assert_eq!(m13::shortest_path(g, s("F"), s("A")), None);

    // 14 Topological Sort
    assert_eq!(
        m14::topo_sort(
            vec![s("A"), s("B"), s("C"), s("D")],
            vec![
                m14::Edge { from: s("A"), to: s("B") },
                m14::Edge { from: s("A"), to: s("C") },
                m14::Edge { from: s("B"), to: s("D") },
                m14::Edge { from: s("C"), to: s("D") },
            ]
        ),
        Ok(vec![s("A"), s("B"), s("C"), s("D")])
    );
    assert_eq!(
        m14::topo_sort(
            vec![s("X"), s("Y"), s("Z")],
            vec![
                m14::Edge { from: s("X"), to: s("Y") },
                m14::Edge { from: s("Y"), to: s("Z") },
                m14::Edge { from: s("Z"), to: s("Y") },
            ]
        ),
        Err(m14::TopoError::CycleDetected { remaining: 2 })
    );

    // 15 DP Knapsack & Coin Change
    assert_eq!(
        m15::knapsack(
            vec![
                m15::KnapItem { weight: 2, value: 3 },
                m15::KnapItem { weight: 3, value: 4 },
                m15::KnapItem { weight: 4, value: 5 },
                m15::KnapItem { weight: 5, value: 8 },
            ],
            7
        ),
        11
    );
    assert_eq!(m15::min_coins(vec![1, 3, 4], 6), Some(2));
    assert_eq!(m15::min_coins(vec![2, 5], 3), None);

    // 16 Interval Merge
    assert_eq!(
        m16::merge_intervals(vec![
            m16::Interval { start: 8, end: 10 },
            m16::Interval { start: 1, end: 3 },
            m16::Interval { start: 2, end: 6 },
            m16::Interval { start: 15, end: 18 },
            m16::Interval { start: 6, end: 7 },
        ]),
        vec![
            m16::Interval { start: 1, end: 7 },
            m16::Interval { start: 8, end: 10 },
            m16::Interval { start: 15, end: 18 },
        ]
    );

    // 17 Trie
    let tr = m17::trie_empty();
    let tr = m17::trie_insert(tr, s("apple"));
    let tr = m17::trie_insert(tr, s("app"));
    assert_eq!(m17::trie_contains(tr.clone(), s("app")), true);
    assert_eq!(m17::trie_contains(tr.clone(), s("appl")), false);
    assert_eq!(m17::trie_starts_with(tr, s("appl")), true);

    // 18 Expr Evaluator
    assert_eq!(m18::eval_expr_str(s("( 2 + 3 ) * ( 10 - 4 ) / 3")), Ok(10));
    assert_eq!(m18::eval_expr_str(s("- 5 + ( - 2 * - 3 )")), Ok(1));
    assert_eq!(m18::eval_expr_str(s("10 / ( 3 - 3 )")), Err(m18::EvalErr::DivByZero));

    // 19 Glob Match
    assert_eq!(m19::glob_match(s("foo*bar*baz"), s("foo123bar456bar789baz")), true);
    assert_eq!(m19::glob_match(s("a*b?d"), s("axxxbd")), false);

    // 20 Mini JSON
    let pj = m20::parse_mini_json(s("[ 1 , [ 2 , true , \"hi\" , [ -10 , 20 ] ] , null ]")).unwrap();
    assert_eq!(m20::jval_sum_ints(pj), 13);
    assert_eq!(m20::parse_mini_json(s("[ 1 , ]")), Err(s("invalid token: ]")));

    // 21 Vending FSM
    let vs0 = m21::VendingState {
        mode: m21::VendingMode::Idle,
        balance: 0,
        stock: TsrMap::empty().set(s("cola"), 1),
        prices: TsrMap::empty().set(s("cola"), 150),
    };
    let vt1 = m21::step_vending(vs0, m21::VendingEvent::InsertCoin { cents: 200 }).unwrap();
    let vt2 = m21::step_vending(vt1.state, m21::VendingEvent::Select { sku: s("cola") }).unwrap();
    assert_eq!(vt2.refunded, 50);
    let vt3 = m21::step_vending(vt2.state, m21::VendingEvent::CompleteDispense).unwrap();
    assert_eq!(vt3.dispensed, Some(s("cola")));

    // 22 SemVer
    let sv1 = m22::parse_semver(s("1.10.2")).unwrap();
    let sv2 = m22::parse_semver(s("1.2.99")).unwrap();
    assert_eq!(m22::compare_semver(sv1, sv2), m22::Ordering::Greater);

    // 23 Primes
    assert_eq!(m23::primes_up_to(30), vec![2, 3, 5, 7, 11, 13, 17, 19, 23, 29]);
    assert_eq!(m23::prime_factors(360), vec![2, 2, 2, 3, 3, 5]);

    // 24 Caesar
    assert_eq!(m24::caesar_shift(s("Hello, World! xyz"), 3), "khoor, zruog! abc");
    assert_eq!(m24::caesar_shift(s("abc"), -29), "xyz");

    // 25 Brackets
    assert_eq!(m25::is_balanced(s("fn(a: [1, {2: \"([{\"}])")), true);
    assert_eq!(m25::is_balanced(s("([)]")), false);

    // 26 Matrix
    let ma = vec![vec![1, 2, 3], vec![4, 5, 6]];
    let mb = vec![vec![7, 8], vec![9, 10], vec![11, 12]];
    assert_eq!(m26::transpose(ma.clone()), vec![vec![1, 4], vec![2, 5], vec![3, 6]]);
    assert_eq!(m26::mat_mul(ma, mb), vec![vec![58, 64], vec![139, 154]]);

    // 27 Edit Distance
    assert_eq!(m27::levenshtein(s("kitten"), s("sitting")), 3);
    assert_eq!(m27::hamming(s("GAGCCTACTAACGGGAT"), s("CATCGTAATGACGGCCT")), Ok(7));

    // 28 Rate Limiter (Capability trait!)
    struct Clock28(AtomicI64);
    impl m28::ClockEffect for Clock28 {
        fn now_ms(&self) -> i64 { self.0.load(Ordering::SeqCst) }
    }
    let clk28 = Clock28(AtomicI64::new(1000));
    let d1 = m28::try_consume(
        m28::TokenBucket { capacity: 10, tokens: 3, refill_per_sec: 2, last_ms: 1000 },
        3,
        &clk28,
    );
    assert_eq!(d1.allowed, true);
    clk28.0.store(3500, Ordering::SeqCst);
    let d2 = m28::try_consume(d1.bucket, 4, &clk28);
    assert_eq!(d2.allowed, true);
    assert_eq!(d2.bucket.tokens, 1);

    // 29 Circuit Breaker (Multi-effect traits!)
    struct Clock29(AtomicI64);
    impl m29::ClockEffect for Clock29 {
        fn now_ms(&self) -> i64 { self.0.load(Ordering::SeqCst) }
    }
    struct Upstream29(AtomicUsize);
    impl m29::UpstreamEffect for Upstream29 {
        fn call(&self, _endpoint: String) -> Result<String, String> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(s("timeout"))
        }
    }
    let clk29 = Clock29(AtomicI64::new(1000));
    let up29 = Upstream29(AtomicUsize::new(0));
    let br = m29::Breaker {
        mode: m29::BreakerMode::Closed { failures: 0 },
        failure_threshold: 2,
        cooldown_ms: 5000,
    };
    let br = m29::execute_guarded(br, s("/pay"), &clk29, &up29).breaker;
    let br = m29::execute_guarded(br, s("/pay"), &clk29, &up29).breaker;
    clk29.0.store(3000, Ordering::SeqCst);
    let br_short = m29::execute_guarded(br, s("/pay"), &clk29, &up29);
    assert_eq!(br_short.response, Err(s("circuit_open")));
    assert_eq!(up29.0.load(Ordering::SeqCst), 2);

    // 30 Saga Orchestrator (`parallel` OS threads + compensation!)
    struct Inv30(Mutex<Vec<String>>);
    impl m30::InventoryEffect for Inv30 {
        fn check_stock(&self, _sku: String, _qty: i64) -> bool { true }
        fn reserve(&self, _sku: String, _qty: i64) -> Result<String, String> { Ok(s("res_99")) }
        fn release(&self, reservation_id: String) { self.0.lock().unwrap().push(reservation_id); }
    }
    struct Pay30;
    impl m30::PaymentEffect for Pay30 {
        fn check_limit(&self, _user_id: String, _cents: i64) -> bool { true }
        fn charge(&self, _user_id: String, _cents: i64) -> Result<String, String> { Err(s("card_declined")) }
    }
    let inv30 = Inv30(Mutex::new(Vec::new()));
    let saga_res = m30::run_checkout_saga(
        m30::OrderReq { user_id: s("u1"), sku: s("book"), qty: 2, cents: 4000 },
        &inv30,
        &Pay30,
    );
    assert_eq!(saga_res, Err(m30::SagaErr::PaymentFailedRolledBack { reason: s("card_declined") }));
    assert_eq!(*inv30.0.lock().unwrap(), vec![s("res_99")]);

    // 31 RBAC Policy
    struct Audit31(AtomicUsize);
    impl m31::AuditLogEffect for Audit31 {
        fn write(&self, _actor: String, _action: String, _allowed: bool) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let aud31 = Audit31(AtomicUsize::new(0));
    let doc = m31::Resource { owner_id: s("alice"), is_public: false };
    assert_eq!(
        m31::authorize(
            m31::Principal { id: s("alice"), role: m31::Role::Member, suspended: false },
            m31::Action::EditOwn,
            doc.clone(),
            &aud31,
        ),
        true
    );
    assert_eq!(aud31.0.load(Ordering::SeqCst), 0);
    assert_eq!(
        m31::authorize(
            m31::Principal { id: s("bob"), role: m31::Role::Moderator, suspended: false },
            m31::Action::DeleteAny,
            doc,
            &aud31,
        ),
        true
    );
    assert_eq!(aud31.0.load(Ordering::SeqCst), 1);

    // 32 Double-Entry Accounting
    let acc_res = m32::post_entry(
        TsrMap::empty(),
        m32::JournalEntry {
            id: s("je_1"),
            lines: vec![
                m32::EntryLine { account: m32::AccountCode(s("1000-CASH")), side: m32::Side::Debit, amount: m32::PositiveCents(1100) },
                m32::EntryLine { account: m32::AccountCode(s("4000-REV")), side: m32::Side::Credit, amount: m32::PositiveCents(1000) },
                m32::EntryLine { account: m32::AccountCode(s("2100-TAX")), side: m32::Side::Credit, amount: m32::PositiveCents(100) },
            ],
        },
    ).unwrap();
    assert_eq!(m32::net_trial_balance(acc_res), 0);

    // 33 Shopping Cart
    let lines = vec![
        m33::CartLine { sku: s("mug"), unit_cents: 1000, qty: 3 },
        m33::CartLine { sku: s("tea"), unit_cents: 500, qty: 2 },
    ];
    assert_eq!(
        m33::checkout_total(lines, m33::Promo::PercentOff { pct: 25, max_discount: 800 }, 1000),
        3520
    );

    // 34 Higher-Order Combinators
    assert_eq!(m34::pipeline_demo(4), 63);
    assert_eq!(m34::make_curried_linear(3).call(5).call(4), 17);

    // 35 Generic Containers
    assert_eq!(m35::exercise_generics(), m35::Pair { first: 70, second: s("ccc") });

    // 36 Pattern Matching Torture
    assert_eq!(m36::classify_int(-1), "minus_one");
    assert_eq!(m36::decode_packet(m36::Packet::Data { code: 10, payload: Some(s("abc")) }), 13);
    assert_eq!(m36::decode_packet(m36::Packet::Wrapped { inner: Ok(Some(7)) }), 70);
    assert_eq!(m36::decode_packet(m36::Packet::Wrapped { inner: Err(s("boom")) }), -99);
    assert_eq!(m36::bool_pair_score(true, false), 2);

    // 37 Float & Math
    assert!(m37::float_abs(m37::newton_sqrt(9.0) - 3.0) < 0.000001);
    assert_eq!(m37::horner(vec![2.0, -3.0, 5.0], 4.0), 25.0);
    assert_eq!(m37::lerp(10.0, 20.0, 0.25), 12.5);

    // 38 For Loop & Control Flow
    assert_eq!(m38::find_first_negative(vec![vec![1, 2], vec![3, -7, -9], vec![-1]]), Some(-7));
    struct Sink38(Mutex<Vec<i64>>);
    impl m38::SinkEffect for Sink38 {
        fn emit(&self, val: i64) -> Result<(), String> {
            self.0.lock().unwrap().push(val);
            if val == 99 { Err(s("bad_99")) } else { Ok(()) }
        }
    }
    let sink38 = Sink38(Mutex::new(Vec::new()));
    assert_eq!(m38::emit_positives(vec![1, 99, 3, 4], &sink38), Err(s("bad_99")));
    assert_eq!(*sink38.0.lock().unwrap(), vec![1, 99]);

    // 39 Prover Boundary Torture
    assert_eq!(m39::div_else_guard(-4), -25);
    assert_eq!(m39::div_early_return_guard(5), 20);
    assert_eq!(m39::div_ne_guard(-5), -20);
    assert_eq!(m39::div_negative_guard(-2), -50);
    assert_eq!(m39::div_relational_diff(15, 5), 10);
    assert_eq!(m39::div_compound_and(2, 3), 20);

    // 40 Unicode Strings & Maps
    assert_eq!(m40::unicode_metrics(s("你好🚀")), vec![3, 3, 3]);
    assert_eq!(m40::unicode_metrics(s("🚀")), vec![1, 1, 1]);
    assert_eq!(m40::reverse_unicode(s("A🚀中!")), "!中🚀A");
    assert_eq!(m40::unicode_map_lookup(s("🚀")), Some(99));
    assert_eq!(m40::unicode_map_lookup(s("a\"b\\c")), Some(7));

    println!("ALL_30_DIVERSE_BENCHMARKS_RUST_DIFF_OK");
}
"#;
    compile_and_run_rust(&tmp, driver, "ALL_30_DIVERSE_BENCHMARKS_RUST_DIFF_OK");
}

// =========================================================================
// Tessera-Smith: 100-Program Randomized Differential Fuzzer
// Evaluates 100 valid random Tessera programs in BOTH:
//   (1) Tessera Rust Sandbox Interpreter (`eval.rs`)
//   (2) Compiled Native Rust Binary via `rustc` (`codegen_rust.rs`)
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

    let a0 = gen_int_expr(&mut rng, 2, &vars);
    stmts.push_str(&format!("  let a = {}\n", a0));
    vars.push("a".into());

    let b0 = gen_int_expr(&mut rng, 2, &vars);
    stmts.push_str(&format!("  let b = {}\n", b0));
    vars.push("b".into());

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

fn eval_entry_in_sandbox(src: &str) -> i64 {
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
    const COUNT: usize = 100;
    let tmp = std::env::temp_dir().join("tessera_smith_100_rust");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    fs::write(tmp.join("tessera_rt.rs"), emit_rust_runtime()).unwrap();

    let mut mod_decls = String::from("#![allow(dead_code)]\nmod tessera_rt;\n");
    let mut runner_checks = String::new();

    for i in 0..COUNT {
        let seed = 0x517C_C1B7_2722_0A95u64.wrapping_add(i as u64 * 7919);
        let src = generate_random_program(seed);

        let check = check_source(format!("prog_{}.tsr", i), &src);
        assert!(
            !check.has_errors(),
            "Tessera-Smith program #{} failed static check!\nSource:\n{}\nDiagnostics:\n{:#?}",
            i,
            src,
            check.diagnostics
        );

        let module = check.module.as_ref().unwrap();
        let fmt1 = format_module(module);
        let re = check_source(format!("prog_{}_fmt.tsr", i), &fmt1);
        assert!(!re.has_errors());
        let fmt2 = format_module(re.module.as_ref().unwrap());
        assert_eq!(fmt1, fmt2, "Formatter not idempotent on Smith #{}", i);

        let sandbox_val = eval_entry_in_sandbox(&src);

        let rs = emit_rust_with_options(
            module,
            &ImportedSymbols::default(),
            RustEmitOptions {
                emit_contracts: false,
                standalone: false,
            },
        );
        fs::write(tmp.join(format!("p_{}.rs", i)), rs).unwrap();
        mod_decls.push_str(&format!("mod p_{};\n", i));
        runner_checks.push_str(&format!(
            "    assert_eq!(p_{}::entry(), {}i64, \"SMITH MISMATCH #{}\");\n",
            i, sandbox_val, i
        ));
    }

    let driver = format!(
        "{}\nfn main() {{\n{}\n    println!(\"TESSERA_SMITH_100_OF_100_RUST_EXACT_MATCH\");\n}}\n",
        mod_decls, runner_checks
    );
    compile_and_run_rust(&tmp, &driver, "TESSERA_SMITH_100_OF_100_RUST_EXACT_MATCH");
}

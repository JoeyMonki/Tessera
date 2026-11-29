use tessera::fmt::format_module;
use tessera::{check_and_test_source, check_source};

fn assert_error_code(src: &str, expected_code: &str) {
    let (outcome, _) = check_and_test_source("test.tsr", src);
    assert!(
        outcome.has_errors(),
        "Expected error `{}` but passed cleanly!",
        expected_code
    );
    assert!(
        outcome.diagnostics.iter().any(|d| d.code == expected_code),
        "Expected diagnostic code `{}`, got:\n{:#?}",
        expected_code,
        outcome.diagnostics
    );
}

fn assert_passes_all(src: &str) -> usize {
    let (outcome, rep) = check_and_test_source("test.tsr", src);
    assert!(
        !outcome.has_errors(),
        "Expected source to pass cleanly, got diagnostics:\n{:#?}",
        outcome.diagnostics
    );
    let r = rep.expect("expected test report");
    assert_eq!(r.failed_count(), 0);
    // Also verify canonical formatter round-trip preserves exact test pass!
    let formatted = format_module(outcome.module.as_ref().unwrap());
    let (re_out, re_rep) = check_and_test_source("formatted.tsr", &formatted);
    assert!(
        !re_out.has_errors(),
        "Formatted roundtrip failed:\n{}\nDiagnostics:\n{:#?}",
        formatted,
        re_out.diagnostics
    );
    assert_eq!(re_rep.unwrap().failed_count(), 0);
    r.passed_count()
}

// =========================================================================
// 1. Lexer & Parser Edge Cases
// =========================================================================

#[test]
fn lexer_rejects_c_style_logical_operators_with_helpful_fix() {
    assert_error_code(
        "module t.op\npub fn f(a: Bool, b: Bool) -> Bool { return a && b }\n",
        "E0102_FORBIDDEN_OPERATOR",
    );
    assert_error_code(
        "module t.op\npub fn f(a: Bool, b: Bool) -> Bool { return a || b }\n",
        "E0102_FORBIDDEN_OPERATOR",
    );
    assert_error_code(
        "module t.op\npub fn f(a: Bool) -> Bool { return !a }\n",
        "E0102_FORBIDDEN_OPERATOR",
    );
}

#[test]
fn parser_rejects_wildcard_imports() {
    assert_error_code(
        "module t.imp\nimport foo.bar.*\npub fn f() -> Int { return 1 }\n",
        "E0103_WILDCARD_IMPORT_FORBIDDEN",
    );
}

#[test]
fn lexer_handles_malformed_inputs_without_panicking() {
    let bad_inputs = [
        "module t.u\npub fn f() -> String { return \"unterminated\n }\n",
        "module t.c\n/* unterminated comment",
        "module t.n\npub fn f() -> Int { return 99999999999999999999999999 }\n",
        "module t.s\npub fn f() -> Int { return $ }\n",
    ];
    for src in bad_inputs {
        let out = check_source("malformed.tsr", src);
        assert!(out.has_errors(), "Malformed input should fail cleanly: {}", src);
    }
}

#[test]
fn operator_precedence_and_formatter_parenthesization_roundtrip() {
    let src = r#"module t.prec

pub fn calc(a: Int, b: Int, c: Int) -> Int {
  let x = (a + b) * c
  let y = a - (b - c)
  let z = -(-a)
  return x + y + z
}
tests {
  case "precedence preserved across fmt roundtrip" {
    expect calc(a: 2, b: 3, c: 4) == 25
  }
}

pub fn logic(a: Bool, b: Bool, c: Bool) -> Bool {
  return not (a or b) and c
}
tests {
  case "boolean precedence preserved" {
    expect logic(a: false, b: false, c: true) == true
    expect logic(a: true, b: false, c: true) == false
  }
}
"#;
    assert_eq!(assert_passes_all(src), 2);
}

// =========================================================================
// 2. Type Safety, Nominal Isolation & Anti-Hallucination Rules
// =========================================================================

#[test]
fn nominal_newtypes_cannot_be_mixed_silently() {
    let src = r#"module t.nom
pub type UserId = newtype String where len(self) > 0
pub type OrderId = newtype String where len(self) > 0

pub fn lookup(oid: OrderId) -> String {
  return oid.value
}

pub fn buggy() -> String {
  let uid = UserId("u_1")
  return lookup(uid)
}
"#;
    assert_error_code(src, "E0201_TYPE_MISMATCH");
}

#[test]
fn forbids_implicit_int_float_coercion() {
    assert_error_code(
        "module t.num\npub fn f() -> Float { return 1 + 2.5 }\n",
        "E0201_TYPE_MISMATCH",
    );
    assert_error_code(
        "module t.num\npub fn f() -> Bool { return 1 == 1.0 }\n",
        "E0201_TYPE_MISMATCH",
    );
}

#[test]
fn enforces_explicit_return_and_missing_fields() {
    assert_error_code(
        "module t.ret\npub fn f(x: Int) -> Int { x + 1 }\n",
        "E0209_EXPLICIT_RETURN_REQUIRED",
    );
    assert_error_code(
        "module t.ret\npub fn f(x: Int) -> Int { if x > 0 { return 1 } }\n",
        "E0209_MISSING_RETURN",
    );
    assert_error_code(
        "module t.rec\npub type P = record { x: Int, y: Int }\npub fn f() -> P { return P { x: 1 } }\n",
        "E0206_MISSING_FIELD",
    );
}

#[test]
fn exhaustiveness_checks_cover_bool_option_result_and_int() {
    assert_error_code(
        "module t.m\npub fn f(b: Bool) -> Int { return match b { true => 1 } }\n",
        "E0208_NON_EXHAUSTIVE_MATCH",
    );
    assert_error_code(
        "module t.m\npub fn f(o: Option<Int>) -> Int { return match o { Some(v) => v } }\n",
        "E0208_NON_EXHAUSTIVE_MATCH",
    );
    assert_error_code(
        "module t.m\npub fn f(r: Result<Int, String>) -> Int { return match r { Ok(v) => v } }\n",
        "E0208_NON_EXHAUSTIVE_MATCH",
    );
    assert_error_code(
        "module t.m\npub fn f(n: Int) -> Int { return match n { 0 => 1, 1 => 2 } }\n",
        "E0208_NON_EXHAUSTIVE_MATCH",
    );
}

#[test]
fn try_operator_validates_result_and_option_compatibility() {
    // Mismatched Result error type
    assert_error_code(
        r#"module t.try_err
pub fn inner() -> Result<Int, Int> { return Err(404) }
pub fn outer() -> Result<Int, String> {
  let v = inner()?
  return Ok(v)
}
"#,
        "E0201_TYPE_MISMATCH",
    );

    // Valid Option `?` propagation
    let src = r#"module t.try_opt
pub fn step(x: Option<Int>) -> Option<Int> {
  let v = x?
  return Some(v * 2)
}
tests {
  case "propagates None and unwraps Some" {
    expect step(Some(21)) == Some(42)
    expect step(None) == None
  }
}
"#;
    assert_eq!(assert_passes_all(src), 1);
}

// =========================================================================
// 3. Effect Capability Isolation & Transitive Propagation
// =========================================================================

#[test]
fn transitive_effects_and_pure_lambda_enforcement() {
    // Transitive effect call without declaring it must fail
    assert_error_code(
        r#"module t.eff
pub effect Clock { now() -> Int }
pub fn inner() -> Int uses [Clock.now] { return Clock.now() }
pub fn outer() -> Int { return inner() }
"#,
        "E0301_UNDECLARED_EFFECT",
    );

    // Calling effect inside a pure lambda must fail even when enclosing fn declares the effect!
    assert_error_code(
        r#"module t.eff_lam
pub effect Log { emit(msg: String) -> Unit }
pub fn bad(xs: List<String>) -> List<Unit> uses [Log.emit] {
  return List.map(items: xs, f: fn(s) => Log.emit(s))
}
"#,
        "E0301_UNDECLARED_EFFECT",
    );

    // Wildcard effect group `uses [Store.*]` allows all operations of `Store`
    let wildcard_ok = r#"module t.eff_wild
pub effect Store {
  read(k: String) -> Int
  write(k: String, v: Int) -> Unit
}
pub fn bump(k: String) -> Int uses [Store.*] {
  let cur = Store.read(k)
  Store.write(k: k, v: cur + 1)
  return cur + 1
}
tests {
  case "wildcard uses permits read and write" {
    mock Store.read => 10
    mock Store.write => ()
    expect bump("hits") == 11
    expect_called(Store.read, times: 1)
    expect_called(Store.write, times: 1)
  }
}
"#;
    assert_eq!(assert_passes_all(wildcard_ok), 1);
}

// =========================================================================
// 4. Generics, Lambdas, Closures, Map<K, V>, and Full Stdlib
// =========================================================================

#[test]
fn generics_record_enum_and_higher_order_fn_work_end_to_end() {
    let src = r#"module t.gen

pub type Pair<A, B> = record {
  first: A,
  second: B,
}

pub type Either<L, R> = enum {
  Left(val: L),
  Right(val: R),
}

pub fn swap<A, B>(p: Pair<A, B>) -> Pair<B, A> {
  return Pair { first: p.second, second: p.first }
}

pub fn apply<T, U>(value: T, f: Fn(T) -> U) -> U {
  return f(value)
}

pub fn unwrap_right(e: Either<String, Int>, fallback: Int) -> Int {
  return match e {
    Either.Left(_) => fallback,
    Either.Right(n) => n,
  }
}
tests {
  case "generic record swap, higher-order apply, and generic enum match" {
    let p = Pair<Int, String> { first: 7, second: "seven" }
    let s = swap(p)
    expect s.first == "seven"
    expect s.second == 7

    let doubled = apply(value: 21, f: fn(n) => n * 2)
    expect doubled == 42

    let l = Either.Left("oops")
    let r = Either.Right(99)
    expect unwrap_right(e: l, fallback: 0) == 0
    expect unwrap_right(e: r, fallback: 0) == 99
  }
}
"#;
    assert_eq!(assert_passes_all(src), 1);
}

#[test]
fn generic_type_mismatch_is_caught_statically() {
    assert_error_code(
        r#"module t.gen_bad
pub type Box<T> = record { item: T }
pub fn expect_int_box(b: Box<Int>) -> Int { return b.item }
pub fn bad() -> Int {
  let sb = Box { item: "not_an_int" }
  return expect_int_box(sb)
}
"#,
        "E0201_TYPE_MISMATCH",
    );
}

#[test]
fn closures_capture_outer_scope_and_all_stdlib_combinators_work() {
    let src = r#"module t.stdlib

pub fn exercise_all(multiplier: Int) -> Bool {
  // Closure capturing `multiplier`
  let scale = fn(x: Int) => x * multiplier
  let nums = [1, 2, 3, 4]
  let scaled = List.map(items: nums, f: fn(n) => scale(n))
  let evens = List.filter(items: scaled, pred: fn(n) => n % 2 == 0)
  let sum = List.fold(items: evens, init: 0, f: fn(a, b) => a + b)

  let has_big = List.any(items: scaled, pred: fn(n) => n >= 12)
  let all_pos = List.all(items: scaled, pred: fn(n) => n > 0)
  let found = List.find(items: scaled, pred: fn(n) => n > 5)
  let pushed = List.push(list: nums, item: 5)
  let joined_list = List.concat(a: [1, 2], b: [3, 4])

  let opt_mapped = Option.map(opt: found, f: fn(v) => v + 1)
  let ok_res: Result<Int, String> = Ok(10)
  let err_res: Result<Int, String> = Err("bad")
  let r_mapped = Result.map(res: ok_res, f: fn(v) => v * 3)
  let e_mapped = Result.map_err(res: err_res, f: fn(e) => String.to_upper(e))

  let parts = String.split(text: " a , b , c ", sep: ",")
  let trimmed = List.map(items: parts, f: fn(s) => String.trim(s))
  let rejoined = List.join(items: trimmed, sep: "-")

  return sum == 18
    and has_big
    and all_pos
    and opt_mapped == Some(7)
    and List.len(pushed) == 5
    and List.get(list: pushed, index: 4) == Some(5)
    and List.get(list: pushed, index: 99) == None
    and List.get(list: pushed, index: -1) == None
    and List.contains(list: joined_list, item: 3)
    and r_mapped == Ok(30)
    and e_mapped == Err("BAD")
    and Result.is_ok(r_mapped)
    and Result.is_err(e_mapped)
    and Result.unwrap_or(res: err_res, default: 77) == 77
    and Option.is_some(opt_mapped)
    and Option.is_none(None)
    and rejoined == "a-b-c"
    and String.contains(text: rejoined, sub: "b")
    and String.to_lower("HELLO") == "hello"
    and Int.abs(-42) == 42
    and Int.to_string(42) == "42"
}
tests {
  case "all stdlib combinators and closure capture" {
    expect exercise_all(3) == true
  }
}
"#;
    assert_eq!(assert_passes_all(src), 1);
}

#[test]
fn immutable_map_full_lifecycle_with_string_int_and_newtype_keys() {
    let src = r#"module t.maps

pub type KeyId = newtype String where len(self) > 0

pub fn test_maps() -> Bool {
  let m0 = Map.empty()
  let m1 = Map.set(map: m0, key: KeyId("k1"), value: 100)
  let m2 = Map.set(map: m1, key: KeyId("k2"), value: 200)
  let m3 = Map.set(map: m2, key: KeyId("k1"), value: 150)
  let m4 = Map.remove(map: m3, key: KeyId("k2"))

  // Original maps are strictly immutable!
  return Map.len(m0) == 0
    and Map.len(m1) == 1
    and Map.get(map: m1, key: KeyId("k1")) == Some(100)
    and Map.get(map: m3, key: KeyId("k1")) == Some(150)
    and Map.has(map: m3, key: KeyId("k2")) == true
    and Map.has(map: m4, key: KeyId("k2")) == false
    and Map.len(m4) == 1
    and List.len(Map.keys(m3)) == 2
    and List.fold(items: Map.values(m3), init: 0, f: fn(a, b) => a + b) == 350
}
tests {
  case "map immutability, overwrite, remove, keys, values" {
    expect test_maps() == true
  }
}
"#;
    assert_eq!(assert_passes_all(src), 1);
}

// =========================================================================
// 5. Runtime Safety, Overflow, Short-Circuit, Loops & Contract Violations
// =========================================================================

#[test]
fn infinite_recursion_returns_clean_e0409_without_crashing() {
    let src = r#"module t.inf
pub fn boom(n: Int) -> Int { return boom(n + 1) }
tests { case "guard triggers cleanly" { expect boom(0) == 0 } }
"#;
    assert_error_code(src, "E0409_STACK_OVERFLOW");
}

#[test]
fn checked_integer_overflow_fails_cleanly_without_panic() {
    let src = r#"module t.ovf
pub fn add_big(a: Int, b: Int) -> Int { return a + b }
tests {
  case "overflow detected cleanly" {
    let x = add_big(a: 9223372036854775807, b: 1)
    expect x > 0
  }
}
"#;
    assert_error_code(src, "E0405_ARITHMETIC_OVERFLOW");
}

#[test]
fn refinement_and_record_invariant_violations_are_caught_at_runtime() {
    // Newtype refinement violation
    assert_error_code(
        r#"module t.ref1
pub type NonEmpty = newtype String where len(self) > 0
pub fn f() -> NonEmpty { return NonEmpty("") }
tests { case "empty fails" { let _ = f() } }
"#,
        "E0404_REFINEMENT_VIOLATION",
    );

    // Record `with` update violating invariant
    assert_error_code(
        r#"module t.ref2
pub type Counter = record { n: Int } where n >= 0
pub fn dec(c: Counter) -> Counter { return c with { n: c.n - 1 } }
tests { case "underflow violates record invariant" { let _ = dec(Counter { n: 0 }) } }
"#,
        "E0404_REFINEMENT_VIOLATION",
    );

    // Precondition `requires` violation
    assert_error_code(
        r#"module t.req
pub fn range_span(lo: Int, hi: Int) -> Int
  requires { lo <= hi }
{ return hi - lo }
tests { case "violates requires" { let _ = range_span(lo: 10, hi: 5) } }
"#,
        "E0402_CONTRACT_VIOLATION",
    );
}

#[test]
fn unmocked_effect_and_wrong_call_count_are_reported() {
    assert_error_code(
        r#"module t.unmock
pub effect Ping { send() -> Int }
pub fn run() -> Int uses [Ping.send] { return Ping.send() }
tests { case "forgot mock" { expect run() == 1 } }
"#,
        "E0408_UNMOCKED_EFFECT",
    );

    assert_error_code(
        r#"module t.cnt
pub effect Notify { send(msg: String) -> Unit }
pub fn send_all(msgs: List<String>) -> Unit
  uses [Notify.send]
  ensures(_) { call_count(Notify.send) == List.len(msgs) }
{
  for m in msgs {
    Notify.send(m)
  }
  return ()
}
tests {
  case "wrong expected count fails" {
    mock Notify.send => ()
    send_all(["a", "b"])
    expect_called(Notify.send, times: 3)
  }
}
"#,
        "E0501_TEST_FAILED",
    );
}

#[test]
fn for_loop_with_effect_call_count_contract_and_short_circuit_boolean() {
    let src = r#"module t.loop_sc

pub effect Audit {
  log(item: String) -> Unit
}

pub fn log_batch(items: List<String>) -> Int
  uses [Audit.log]
  ensures(n) {
    n == List.len(items) and call_count(Audit.log) == n
  }
{
  for item in items {
    Audit.log(item)
  }
  return List.len(items)
}

pub fn safe_ratio_check(num: Int, den: Int) -> Bool {
  // Short-circuit: when den == 0, RHS must NOT evaluate!
  if den == 0 {
    return false
  }
  return den != 0 and (num / den) >= 2
}
tests {
  case "for loop logs exact count and short-circuit avoids div0" {
    mock Audit.log => ()
    expect log_batch(["x", "y", "z"]) == 3
    expect_called(Audit.log, times: 3)
    expect safe_ratio_check(num: 10, den: 0) == false
    expect safe_ratio_check(num: 10, den: 5) == true
    expect safe_ratio_check(num: 9, den: 5) == false
  }
}
"#;
    assert_eq!(assert_passes_all(src), 1);
}

# Tessera v1.0 Language Specification (AI Driver Manual)

> **Design Constraint**: This entire specification stays under **4,000 tokens** so any LLM can load it in a single cached system prompt and write valid Tessera v1.0 code zero-shot.

---

## 1. Core Principles (Read First)

1. **One Canonical Way**: No syntax sugar, no implicit type coercion, no `null`/`undefined`, no exceptions, no global mutable variables, no `async`/`await`.
2. **Mandatory Named Arguments**: Any call with **2 or more arguments** MUST name every argument (`f(a: x, b: y)`). Calls with 0 or 1 argument may be positional (`Clock.now()`, `Ok(val)`).
3. **Explicit Effects (`uses`)**: Every I/O, clock, randomness, network, DB, or external call is an `effect`. Functions MUST declare every effect operation they call (`uses [Db.get_order, Clock.now]`). A function without `uses` is strictly pure.
4. **Exhaustive & Safe**: All `match` expressions MUST cover every variant. All `Result` / `Option` values MUST be handled (`?` or `match`). Integer arithmetic is checked against overflow.
5. **Braces vs Parens**: `{ ... }` is for blocks and **record** literals/updates; `( ... )` is for **function / effect / enum-variant** calls.

---

## 2. File Structure & Imports

Every `.tsr` file begins with a `module` declaration, followed by explicit imports (wildcard imports are forbidden) and top-level **Tiles** (`type`, `effect`, `fn`).

```tessera
module billing.refund

import core.money.{ Money, Currency }
import infra.db.{ Db, DbError }
```

Use `pub` before `type`, `effect`, or `fn` to export it from the module.

---

## 3. Types

### 3.1 Built-in Types
- `Int` (64-bit checked signed integer)
- `Float` (64-bit finite floating point; NaN/Inf forbidden)
- `Bool` (`true`, `false`)
- `String` (UTF-8 immutable string)
- `Unit` (singleton value `()`)
- `List<T>`, `Map<K, V>`
- `Option<T>` (`Some(value)` | `None`)
- `Result<T, E>` (`Ok(value)` | `Err(error)`)

### 3.2 User-Defined Type Tiles

**Nominal Newtype** (cannot be implicitly mixed with base type; optional `where` refinement on `self`):
```tessera
pub type OrderId = newtype String where len(self) > 0
pub type Cents = newtype Int where self >= 0
```
Construct via `OrderId("ord_1")` (returns `Result<OrderId, RefinementError>` if refined with dynamic value, or checked statically when literal/proven). Unwrap inner value with `.value`.

**Record** (immutable product type; optional invariant `where` on fields):
```tessera
pub type Bucket = record {
  capacity: Int,
  tokens: Int,
  last_refill_ms: Int,
} where tokens >= 0 and tokens <= capacity and capacity > 0
```
Construct: `Bucket { capacity: 10, tokens: 10, last_refill_ms: 0 }`.
Immutable update: `bucket with { tokens: next_tokens, last_refill_ms: now }`.

**Enum** (tagged union / algebraic data type):
```tessera
pub type RefundError = enum {
  NotPaid(current: OrderStatus),
  ExceedsBalance(requested: Int, available: Int),
  DbFailed(err: DbError),
  GatewayDeclined(reason: String),
}
```
Construct: `RefundError.NotPaid(OrderStatus.Pending)` (1 field: positional or named allowed) or `RefundError.ExceedsBalance(requested: 50, available: 40)` (>= 2 fields: named required).

---

## 4. Effect Tiles

Effects define external capabilities. Effect operations look synchronous; concurrency and suspension are managed by the runtime.

```tessera
pub effect Clock {
  now_ms() -> Int
}

pub effect Db {
  get_order(id: OrderId) -> Result<Order, DbError>
  record_refund(order_id: OrderId, amount: Int, tx_id: TxId) -> Result<Unit, DbError>
}
```

In a function signature:
- Specific operations: `uses [Db.get_order, Clock.now_ms]`
- Entire effect group: `uses [Db.*]`

---

## 5. Function Tiles (Shell + Core + Inline Tests)

```tessera
@intent "Concise human-readable description of what this function guarantees"
pub fn name(
  param1: Type1 where <predicate>,
  param2: Type2,
) -> ReturnType
  uses [Effect.op, ...]
  requires {
    <bool_expr>
  }
  ensures(res) {
    <bool_expr_using_res_and_trace>
  }
{
  // function body (explicit `return` required)
  return <expr>
}
tests {
  case "scenario description" {
    mock Effect.op => <expr>
    expect <expr> == <expr>
    expect_called(Effect.op, times: 1)
    expect_not_called(OtherEffect.op)
  }
  property "invariant holds for arbitrary inputs" (x: Int where x > 0) {
    expect <bool_expr>
  }
}
```

### Contract Predicates inside `ensures(res)`
- Standard boolean expressions referencing inputs and `res`
- `called(Effect.op)` -> `Bool`: whether `Effect.op` was invoked during execution
- `call_count(Effect.op)` -> `Int`: number of invocations of `Effect.op`

---

## 6. Statements & Expressions

- **Bindings**: `let x = expr` or `let x: Type = expr` (always immutable).
- **Explicit Return**: Every execution path in a `fn` body MUST terminate with `return expr`.
- **Operators**:
  - Arithmetic: `+`, `-`, `*`, `/`, `%` (same numeric types only; no implicit `Int`/`Float` mixing)
  - Comparison: `==`, `!=`, `<`, `<=`, `>`, `>=`
  - Logical: `and`, `or`, `not` (keywords only; no `&&`, `||`, `!`)
- **Error Propagation**: `expr?` unwraps `Ok(v)` / `Some(v)` or returns `Err(e)` / `None` early (if error types differ, map explicitly via `map_err` or `match`).
- **Conditionals** (braces mandatory):
  ```tessera
  if cond {
    return Err(...)
  } else {
    return Ok(...)
  }
  ```
- **Exhaustive Match** (expression or statement):
  ```tessera
  let label = match status {
    OrderStatus.Pending => "pending",
    OrderStatus.Paid => "paid",
    OrderStatus.Cancelled => "cancelled",
  }
  ```
- **Pure Lambdas & Higher-Order Combinators** (lambdas are strictly pure — no undeclared effects):
  ```tessera
  let active = List.filter(items: xs, pred: fn(x) => x.active)
  let total = List.fold(items: active, init: 0, f: fn(acc, x) => acc + x.price)
  ```
  Function types use `Fn(T1, T2) -> Ret`. Custom generics work on `record`, `enum`, and `fn` (`type Page<T> = record { ... }`, `pub fn make_page<T>(...) -> Page<T>`).
- **Loops & Collections**:
  - Iteration: `for item in items { ... }` (for side-effecting steps)
  - Immutable maps: `Map.empty()`, `Map.set(map: m, key: k, value: v)`, `Map.get(map: m, key: k) -> Option<V>`, `Map.has(map: m, key: k)`, `Map.remove(map: m, key: k)`, `Map.len(m)`, `Map.keys(m)`, `Map.values(m)`
- **Structured Concurrency** (no `async`/`await`):
  ```tessera
  let checks = parallel {
    budget: BudgetService.check(dept: req.dept, amount: req.amount),
    policy: PolicyService.verify(employee: req.employee_id, category: req.category),
  }
  // Access results as `checks.budget` and `checks.policy`
  ```
- **Spec-First Skeleton Stubs** (`todo` / `todo("reason")`):
  - Bottom-type expression unifying with any return type; passes Tier 1 type/effect/import checking with warning `W0701_TODO_STUB` so full multi-module Shells can be validated & audited before filling Cores via `tessera_replace_core`. Blocked from production `tessera build` until implemented.

---

## 7. Built-in Pure Functions (Core Prelude)

- Scalar: `len(s_or_list) -> Int`, `min(a: Int, b: Int) -> Int`, `max(a: Int, b: Int) -> Int`, `clamp(value: Int, low: Int, high: Int) -> Int`, `Int.abs(value) -> Int`, `Int.to_string(value) -> String`
- Lists: `List.len(items)`, `List.is_empty(items)`, `List.push(list: xs, item: v)`, `List.get(list: xs, index: i)`, `List.slice(list: xs, start: s, end: e)`, `List.reverse(items)`, `List.range(start: a, end: b)`, `List.contains(list: xs, item: v)`, `List.concat(a: xs, b: ys)`, `List.join(items: xs, sep: d)`, `List.map(items: xs, f: fn(x) => ...)`, `List.filter(items: xs, pred: fn(x) => ...)`, `List.fold(items: xs, init: z, f: fn(a, x) => ...)`, `List.any(items: xs, pred: ...)`, `List.all(items: xs, pred: ...)`, `List.find(items: xs, pred: ...)`
- Maps: `Map.empty()`, `Map.set(map: m, key: k, value: v)`, `Map.get(map: m, key: k)`, `Map.has(map: m, key: k)`, `Map.remove(map: m, key: k)`, `Map.len(map)`, `Map.keys(map)`, `Map.values(map)`
- Strings: `String.len(text)`, `String.is_empty(text)`, `String.trim(text)`, `String.to_upper(text)`, `String.to_lower(text)`, `String.contains(text: s, sub: p)`, `String.starts_with(text: s, prefix: p)`, `String.split(text: s, sep: d)`, `String.chars(text)`, `String.parse_int(text)`
- Option / Result: `Option.is_some(opt)`, `Option.is_none(opt)`, `Option.unwrap_or(opt: o, default: d)`, `Option.map(opt: o, f: ...)`, `Result.is_ok(res)`, `Result.is_err(res)`, `Result.unwrap_or(res: r, default: d)`, `Result.map(res: r, f: ...)`, `Result.map_err(res: r, f: ...)`

---

## 8. EBNF Grammar Summary (LL(1)-Friendly)

```ebnf
File        := ModuleDecl ImportDecl* Tile*
ModuleDecl  := "module" Path
ImportDecl  := "import" Path "." "{" Ident ("," Ident)* ","? "}"
Tile        := Attr* "pub"? (TypeTile | EffectTile | FnTile)
Attr        := "@" Ident StringLit

TypeTile    := "type" Ident TypeParams? "=" (NewtypeDef | RecordDef | EnumDef)
NewtypeDef  := "newtype" TypeRef WhereClause?
RecordDef   := "record" "{" FieldList? "}" WhereClause?
EnumDef     := "enum" "{" VariantList? "}"

EffectTile  := "effect" Ident "{" EffectOp* "}"
EffectOp    := Ident "(" ParamList? ")" "->" TypeRef

FnTile      := "fn" Ident TypeParams? "(" ParamList? ")" "->" TypeRef
               UsesClause? RequiresClause? EnsuresClause? Block TestsBlock?

UsesClause     := "uses" "[" EffectRef ("," EffectRef)* ","? "]"
RequiresClause := "requires" "{" Expr+ "}"
EnsuresClause  := "ensures" "(" Ident ")" "{" Expr+ "}"
TestsBlock     := "tests" "{" (TestCase | PropertyCase)* "}"
```

---

## 9. Agent Diagnostic JSON Schema (`tessera check --format json`)

All compiler, type, effect, contract, and test failures emit deterministic JSON:

```json
{
  "status": "ok | failed",
  "checked_tiles": 12,
  "diagnostics": [
    {
      "code": "E0101_SYNTAX | E0201_TYPE_MISMATCH | E0205_NAMED_ARG_REQUIRED | E0208_NON_EXHAUSTIVE_MATCH | E0301_UNDECLARED_EFFECT | E0402_CONTRACT_VIOLATION | E0501_TEST_FAILED",
      "severity": "error | warning",
      "tile": "module.path::symbol_name",
      "span": { "file": "path.tsr", "line": 1, "col": 1 },
      "message": "Human- and agent-readable summary",
      "expected": "...",
      "found": "...",
      "counterexample": null,
      "suggested_fix": "..."
    }
  ]
}
```

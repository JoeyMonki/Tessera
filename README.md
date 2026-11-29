# Tessera

**An AI-First Programming Language, Verifier, LSP & MCP Toolchain**

English | [简体中文](README_zh.md)

> **Humans define intent & boundaries. AI writes implementations. The compiler is the absolute judge.**
>
> *Proves, fuzzes, slices, atomically edits, and compiles to zero-dependency Rust (multi-threaded or async) and WebAssembly — built in pure Rust with zero external dependencies.*

---

## Why Tessera?

Mainstream languages were designed around human keystrokes, implicit conventions, and line-oriented text files. Coding agents fail in predictable ways on them: swapped positional arguments, forgotten `await`, silent side effects on error paths, non-exhaustive branches, and attention dilution across giant files.

**Tessera v1.1** is engineered from first principles for **AI coding agents and human collaborative auditing**:

* **One binary, zero dependencies**: The compiler, Tier 2 interval prover, deterministic sandbox, property fuzzer, Rust & WebAssembly backends, LSP 3.17 server, and stateful incremental MCP server are all implemented in **pure Rust (`std` only)** for single-binary builds and sub-millisecond feedback.
* **Tile-first semantics on Git-friendly files**: Every top-level definition (`type`, `effect`, `fn`) is indexed as a content-addressed **Tile** split into a **Shell** (`@intent`, signature, `uses`, `requires`, `ensures`) and a **Core** (body + inline `tests`) with independent `shell_hash` / `body_hash` / `tests_hash` / `core_hash` fingerprints and a scope-aware AST symbol graph. Agents read minimal Shell-only context slices; humans audit collapsed Shells while the compiler enforces every Core.
* **Spec-First `todo` skeletons & zero cold-start friction**: Architects can author full multi-module Shells using `todo("...")` stubs that pass Tier 1 type/effect checking, audit boundaries with `tessera audit`, then fan out locked Core implementations via `tessera_replace_core`. The entire language specification ([docs/SPEC.md](docs/SPEC.md)) fits in **under 4,000 tokens** and exports a bidirectionally verified LL(1) GGML GBNF grammar.

---

## At a Glance

```tessera
module billing.refund

pub type OrderId = newtype String where len(self) > 0

pub effect Db {
  get_order(id: OrderId) -> Result<Order, String>
  record_refund(order_id: OrderId, amount_cents: Int, tx_id: TxId) -> Result<Unit, String>
}

pub effect PaymentGateway {
  refund(charge_id: ChargeId, amount_cents: Int) -> Result<TxId, String>
}

@intent "Execute a partial or full refund; never pollute the ledger on failure"
pub fn refund_order(
  order_id: OrderId,
  amount_cents: Int where amount_cents > 0,
) -> Result<RefundReceipt, RefundError>
  uses [Db.get_order, Db.record_refund, PaymentGateway.refund]
  ensures(res) {
    match res {
      Ok(r) => r.refunded_cents == amount_cents
               and called(PaymentGateway.refund)
               and called(Db.record_refund),
      Err(_) => not called(Db.record_refund),
    }
  }
{
  let order = Db.get_order(order_id) ...
  let tx_id = PaymentGateway.refund(charge_id: order.charge_id, amount_cents: amount_cents) ...
  Db.record_refund(order_id: order_id, amount_cents: amount_cents, tx_id: tx_id) ...
  return Ok(RefundReceipt { tx_id: tx_id, refunded_cents: amount_cents, remaining_cents: remaining })
}
tests {
  case "gateway failure never writes a refund record" {
    mock Db.get_order => Ok(paid_order)
    mock PaymentGateway.refund => Err("declined")
    expect Result.is_err(refund_order(order_id: oid, amount_cents: 500))
    expect_not_called(Db.record_refund)
  }
}
```

If an agent accidentally writes to `Db.record_refund` *before* calling `PaymentGateway.refund`, `tessera check` rejects it statically with `E0401_STATIC_EFFECT_CONTRACT_VIOLATION` before a single test even runs.

---

## v1.1 Feature Matrix

### 1. Language Core
* **Nominal Types, True Generics & Value-Cycle Safety**: Nominal `newtype` with `where` refinements, immutable `record` with invariants and `with` copy-updates, algebraic `enum` (with automatic recursive field boxing in Rust codegen), and full user-defined generics across `record`, `enum`, and `fn` (e.g. `Page<T>`, `Envelope<T, E>`, `make_page<T>`). Statically rejects infinite-size inline `record`/`newtype` cycles (`E0214`) while allowing heap-indirected `List`, `Map`, `Fn`, and recursive `enum` definitions.
* **Pure Lambdas & High-Arity Closures**: Unambiguous LL(1) `fn(x) => expr` and first-class `Fn(...) -> R` types supporting **0–12 parameters** (`TsrFn0`..`TsrFn12`) with bidirectional inference; rich prelude covering `List` (`map`, `filter`, `fold`, `any`, `all`, `find`, `join`, `push`, `get`, `slice`, `reverse`, `range`, `contains`, `concat`), `Option`, `Result`, and Unicode-aware `String` helpers.
* **Immutable Copy-on-Write `Map<K, V>`**: `Map.empty / set / get / has / remove / len / keys / values`, supporting nominal newtypes (such as `Sku`) as keys. Backed in compiled Rust/Wasm by copy-on-write `Arc<BTreeMap<TsrKey<K>, V>>` with zero-dependency total ordering (`TsrOrd`), delivering $O(\log n)$ lookup/updates, zero-clone in-place mutation when uniquely owned, and deterministic sorted key iteration matching the sandbox 1:1.
* **Mandatory Named Arguments (`E0205`) & Exhaustive `match` (`E0208`)**: Any call with 2+ arguments must name every parameter, eliminating swapped arguments and unhandled enum variants.
* **Zero Function Coloring & Fine-Grained Effects (`uses [...]`)**: No `async`/`await` coloring — source code reads synchronously while structured concurrency uses `parallel { ... }`, which lowers cleanly to OS threads (`--concurrency threads`), Rust `async fn` + concurrent futures (`--concurrency async`), or single-threaded Wasm (`--concurrency sequential`). Every external capability is declared per operation; calling an undeclared effect fails with `E0301`.
* **Spec-First `todo` Skeleton Mode**: `todo` / `todo()` / `todo("reason")` bottom-type expressions unify with any return type, pass Tier 1 type/effect/import verification with `W0701_TODO_STUB` warnings, never produce false Tier 2 proofs, fail cleanly in Tier 3 tests (`E0503_TODO_UNIMPLEMENTED`), are tracked via `stub_count` in `tessera index`, and are blocked from production builds unless `--allow-todo` is explicitly passed.
* **Multi-File Modules & `tessera.toml`**: Explicit `import` declarations (no wildcards), `pub` visibility checking (`E0210`), module cycle detection (`E0213`), UTF-8 BOM tolerance, bounded parser/JSON nesting guards (`E0104`), and `tessera init` scaffolding.

### 2. Three-Tier Verification Engine
* **Tier 1 — Static Checker ([src/checker.rs](src/checker.rs))**: Nominal type checking, generic instantiation, infinite-size type-cycle rejection (`E0214`), named-argument enforcement, exhaustiveness checking, transitive `uses` effect propagation, and static error-path effect-contract analysis (`E0401`).
* **Tier 2 — Static Interval & Relational Prover ([src/prover.rs](src/prover.rs))**: Tracks `where`, `requires`, and `if` guard constraints with shadowing-safe abstract environments to statically catch unguarded integer/float division/modulo by zero (`E0410`, including inside lambdas) and provably false postconditions (`E0411`), emitting machine-readable proof certificates via `tessera prove`.
* **Tier 3 — Deterministic Sandbox & Property Fuzzer ([src/eval.rs](src/eval.rs))**: Overflow-checked arithmetic, inline `tests { case ... property ... }`, deterministic `mock` interception, trace assertions (`called(...)`, `call_count(...)`), and automatic counterexample shrinking (`E0502`).

### 3. Dual Toolchain: AI-Native & Human-Friendly
* **For Coding Agents**:
  * **`tessera mcp` ([src/mcp.rs](src/mcp.rs))**: Stateful stdio JSON-RPC 2.0 **MCP Server** with an in-memory incremental `ProjectCache` (skipping re-lex/re-parse/re-check for unchanged files & modules) and fingerprint-verified `.tessera/graph.json` reuse, exposing **11 tools**: `tessera_spec`, `tessera_index`, `tessera_context`, `tessera_check`, `tessera_test`, `tessera_edit_tile`, `tessera_replace_core`, `tessera_add_test`, `tessera_rename_symbol`, `tessera_audit`, and `tessera_build_rust`.
  * **`tessera context` ([src/context.rs](src/context.rs) & [src/project.rs](src/project.rs))**: Compiler-accurate, scope-aware AST symbol graph (zero text matching) with multi-hop cross-module transitive type/effect shell expansion, canonical sorted dependency ordering for KV-cache prefix stability, and decoupled `shell_hash` / `body_hash` / `tests_hash` / `core_hash`.
  * **Atomic Cross-Module Editing & Semantic Primitives ([src/editor.rs](src/editor.rs))**:
    * `tessera edit`: Re-verifies all affected downstream modules in memory whenever `shell_hash` changes (rolling back atomically if any caller breaks), skips downstream modules when only Core changes, and supports CAS optimistic locking (`--expected-shell` / `--expected-core`, rejecting stale edits with `E0601_HASH_MISMATCH`).
    * `tessera edit-core` / `tessera_replace_core`: Replaces ONLY a function's `{ ... }` body while physically locking its Shell and `tests`.
    * `tessera add-test` / `tessera_add_test`: Appends or updates `case` / `property` tests while locking Shell and Body.
    * `tessera rename` / `tessera_rename_symbol`: Project-wide scope-aware AST symbol rename across declarations, imports, and references with ambiguity rejection and atomic multi-file commit/rollback.
  * **`tessera grammar` ([src/gbnf.rs](src/gbnf.rs))**: Exports complete LL(1) GGML GBNF and EBNF grammars for constrained decoding, verified bidirectionally against the real lexer/parser.
* **For Humans & Production**:
  * **`tessera audit`**: Collapses all implementation bodies (highlighting any `STUB (todo)` Tiles) so reviewers audit only `@intent`, signatures, `uses`, and `ensures` contracts.
  * **`tessera lsp` ([src/lsp.rs](src/lsp.rs)) & VSCode Extension ([editors/vscode-tessera/](editors/vscode-tessera/))**: Incremental-cached LSP 3.17 server with strict **UTF-16 code-unit** positions/ranges (full CJK + astral emoji accuracy), live diagnostics, Shell/contract hover previews, cross-file go-to-definition, document symbols, and canonical formatting.
  * **`tessera build --target rust [--concurrency threads|sequential|async] [--contracts]` ([src/codegen_rust.rs](src/codegen_rust.rs)) + Runtime Adapters ([runtime/rust/adapters.rs](runtime/rust/adapters.rs))**: Compiles to clean, zero-dependency, **`rustc --edition 2021 -D warnings`-clean** Rust (`std`-only crate). Supports OS-thread `std::thread::scope` (`threads`), single-threaded (`sequential`), and true `async fn` + `TsrFuture<'_, R>` + zero-`unsafe` concurrent polling `tsr_poll_fn`/`tsr_block_on` (`async`, directly interoperable with Tokio/async-std).
  * **`tessera build --target wasm [--contracts]` ([src/codegen_wasm.rs](src/codegen_wasm.rs))**: Compiles multi-module Tessera projects directly to zero-dependency browser/Node WebAssembly (`<pkg>.wasm` + `tessera_wasm.js` ES module bridge + `file://`-ready `tessera_wasm_inline.js`), showcased by the interactive 3D [Ray Tracer](examples/ray_tracer/) and [Snake Game](examples/snake_game/) demos.

---

## Benchmarks & Verification Suite

Measured with the v1.0 release binary on the multi-file flagship project [examples/order_hub/](examples/order_hub/) (3 modules, 15 Tiles, covering generics `Page<T>` / `Envelope<T, E>`, lambdas, `Map<Sku, Int>`, `parallel` concurrency, and property fuzzing):

| Metric | Result |
| :--- | :--- |
| Load + Parse | **`~0.7 ms`** |
| Tier 1 + Tier 2 Static Check & Proof | **`~0.45 ms`** |
| Tier 3 Deterministic Sandbox + Property Fuzz | **`~1.3–1.4 ms`** |
| Average LLM Context Reduction (`tessera context`) | **`80.9%`** (up to **`93.5%`** on pure rules) |

### Full Verification & Conformance Matrix (`cargo test`)

**71/71 tests passing** across **10 test suites** ([tests/](tests/)) with **0 compiler warnings** (`cargo build --release`) and strict **`rustc --edition 2021 -D warnings`** clean output (both sync & async Rust crates + WebAssembly):

| Layer | Suite / Coverage | What It Guarantees |
| :--- | :--- | :--- |
| **Core & Toolchain** | `integration` (15) · `language_edge_cases` (19) · `prover_and_toolchain` (8) | Golden examples, 7 negative `bad/` cases, multi-file `ledger_app` & `order_hub`, MCP 11 tools, LSP, atomic editor, JSON parser, interval prover guards |
| **v1.1 Incremental, Semantic Ops & Async** | `v1_1_upgrades` (7) | Scope-aware AST symbol graph & shadowing safety, triple hashes (`shell`/`body`/`tests`), cross-module incremental verification & rollback, CAS optimistic locks, `replace_core` / `add_test` / `rename_symbol`, `todo` skeleton lifecycle, stateful MCP `ProjectCache`, 2,000-key COW `TsrMap`, and true concurrent `async` `parallel` future interleaving (`rustc -D warnings`) |
| **WebAssembly & Real-World Apps** | `ray_tracer` (3) · `snake_game` (2) · `wasm_backend` (1) | Multi-module 3D Ray Tracer & Snake Game verified through Tier 1/2/3, compiled to native Rust (`std::thread::scope`) AND `wasm32-unknown-unknown` with live Node.js execution |
| **Benchmark Differential Parity** | **45 benchmarks** ([benchmarks/](benchmarks/)) in `torture_and_diff` & `conformance_and_soundness` | Classic algorithms, data structures, JSON parser, functional mini-interpreter, N-body float physics, Exercism canonical tasks, Unicode/CJK/emoji, higher-order effects — **100% sandbox ↔ native `rustc` parity + formatter idempotence** |
| **Tessera-Smith Differential Fuzzing** | **220 random programs** (100 single-type + 120 multi-type) | Random Float, Unicode/Emoji, `Map`, `Record`/`with`, `Enum`, `Option`/`?`, closures & shadowing — **100% sandbox ↔ native `rustc` parity** |
| **Prover Soundness Fuzzing** | **150 random functions** + targeted shadowing / `or`-guard / lambda tests | **Zero false proofs** across division/modulo-by-zero, shadowed variables, `ensures` pre-state bindings, and `Int::MIN / -1` / `Float` edge cases |
| **Adversarial Limits & Crash Fuzzing** | `adversarial_limits` (5) — **2,500+ malformed/deep/mutated inputs** | **0 panics & 0 stack overflows** across 250-deep parens/braces/unary/types/patterns, 500-deep JSON, UTF-8 escape boundaries (`\中`, `\🚀`, `\u中文`), 750 random token-soup programs, 750 mutated real files, 500 malformed JSON inputs; plus LSP UTF-16 CJK+emoji accuracy, infinite type-cycle rejection (`E0214`), 0–12 arg `Fn` codegen, and `rustc -D warnings` zero-warning checks |
| **Bidirectional GBNF Conformance** | **45/45 forward** benchmarks + **500/500 reverse** full-coverage sampled programs | Every real program matches `export_gbnf()`, and 500 randomly sampled GBNF programs (covering `if`, `match`, `for`, `fn`, `parallel`, `todo`, `tests`, `with`) lex & parse with **0 errors** |

---

## Quick Start

### Build & Run Tests

```bash
# Build single static v1.0 release binary (zero external crate dependencies)
cargo build --release

# Run full test, soundness, and differential-fuzzing suite
cargo test
```

### CLI Walkthrough

```bash
# Scaffold a ready-to-run Tessera project (includes tessera.toml and .mcp.json)
tessera init my_shop

# Static verification / deterministic tests / Tier 2 proof certificates / benchmarks
tessera check   examples/order_hub --format json
tessera test    examples/order_hub
tessera prove   examples/order_hub
tessera bench   examples/order_hub

# Semantic graph index / minimal context slice / human audit view / semantic atomic edits
tessera index     examples/order_hub --write
tessera context   examples/order_hub hub.checkout::checkout_cart
tessera audit     examples/order_hub
tessera edit      examples/order_hub/src/pricing.tsr make_page --file snippet.tsr --project examples/order_hub
tessera edit-core examples/order_hub/src/pricing.tsr apply_coupon_percent --file body.tsr --project examples/order_hub
tessera add-test  examples/order_hub/src/pricing.tsr apply_coupon_percent --file case.tsr --project examples/order_hub
tessera rename    examples/order_hub hub.models::Sku ProductSku

# Compile to zero-dependency Rust (multi-threaded or async) or WebAssembly
tessera build     examples/order_hub --target rust --concurrency threads -o dist/
tessera build     examples/order_hub --target rust --concurrency async --contracts -o dist_async/
tessera build     examples/ray_tracer --target wasm -o dist_wasm/

# Export constrained-decoding grammar / launch LSP / launch MCP server
tessera grammar --format gbnf
tessera lsp     --root examples/order_hub/src
tessera mcp     --root examples/order_hub
```

---

## Coding Agent (MCP) & IDE Integration

### MCP Configuration (Claude Code / Cursor / Windsurf / Antigravity)

Add the built `tessera` binary to your `PATH` (or reference its path directly) and configure `.mcp.json`:

```json
{
  "mcpServers": {
    "tessera": {
      "command": "tessera",
      "args": ["mcp", "--root", "."]
    }
  }
}
```

### VSCode Extension & LSP

Copy [editors/vscode-tessera/](editors/vscode-tessera/) into your extensions folder (`~/.vscode/extensions/tessera-lang-1.0.0`) and reload the window for `.tsr` syntax highlighting and bracket/comment support, then pair with `tessera lsp --root <project-src>`.

---

## Project Layout

```text
.
├── src/                      # Pure-Rust compiler, prover, sandbox, Rust/Async & Wasm codegen, LSP & MCP
├── tests/                    # 10 suites (71 tests): integration, edge cases, v1.1 upgrades, Wasm, apps & fuzzers
├── benchmarks/               # 45 canonical & stress benchmarks (01..45)
├── examples/
│   ├── 01_refund_order.tsr   # Golden single-file examples (01..03)
│   ├── bad/                  # 7 negative examples showcasing static & fuzz diagnostics
│   ├── ledger_app/           # Multi-file double-entry ledger project
│   ├── order_hub/            # Flagship multi-file e-commerce project with tessera.toml
│   ├── ray_tracer/           # Multi-file 3D Ray Tracer (native parallel Rust + browser Wasm demo)
│   └── snake_game/           # Multi-file Snake Game engine & replay arena (native Rust + browser Wasm demo)
├── runtime/rust/adapters.rs  # Zero-dependency Rust capability adapters (Clock, KV, Logger, Bus)
├── editors/vscode-tessera/   # VSCode TextMate grammar & language configuration
└── docs/
    ├── SPEC.md               # Complete <4,000-token Language Specification (AI Driver Manual)
    └── DESIGN.md             # Architecture & first-principles design decisions
```

---

## Documentation

* **[Language Specification (SPEC.md)](docs/SPEC.md)** — Complete grammar, types, effects, contracts, prelude, and JSON diagnostic schema in under 4,000 tokens.
* **[Architecture & Design Decisions (DESIGN.md)](docs/DESIGN.md)** — Deep dive into Tile-first architecture, verification tiers, and cold-start mitigation.

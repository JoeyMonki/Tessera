# Tessera Architecture & Design Decisions

This document records the first-principles reasoning, trade-offs, and engineering blueprint behind every core design decision in **Tessera**.

---

## 1. Core Worldview: Why Existing Languages Aren't "AI-Native"

Today's mainstream languages (Python, TypeScript, Rust, Go) are built on the assumption that **humans are the primary authors**:
* To save human keystrokes, they introduce heavy **implicit machinery** (implicit type coercions, implicit global state, implicit inheritance, positional arguments, and extensive syntactic sugar).
* To fit human browsing habits, code is organized around **text files and line numbers**.
* Compiler diagnostics target human eyes as unstructured prose.

Large Language Models (LLMs) and coding agents face fundamentally different bottlenecks:
1. **Attention Dilution**: The longer a file grows and the more implicit dependencies it hides, the more easily models miss critical constraints.
2. **Autoregressive Left-to-Right Generation**: Token-by-token generation lacks backtracking; deep nesting, indentation sensitivity, and positional argument ordering are high-frequency hallucination sites.
3. **Verification Hunger**: LLMs are far stronger at generating hypotheses than verifying them. When the environment provides **fast, exact, counterexample-backed** deterministic feedback, agent solve rates rise dramatically.

Every design choice in Tessera directly targets these three bottlenecks.

---

## 2. Tile-First Architecture

### 2.1 Git-Friendly on Disk, Semantic Graph in Tooling
Abandoning text files completely (e.g., storing source strictly in a database) causes massive friction with Git, PR reviews, and existing IDEs.
Tessera adopts a **Hybrid Representation**:
* **On Disk (Source of Truth)**: Clean, deterministically formatted `.tsr` text files enforced by `tessera fmt`, 100% compatible with Git.
* **In Tooling (Scope-Aware AST Semantic Graph & Incremental Cache)**: The compiler builds a compiler-accurate, shadowing-safe AST symbol graph (zero text matching) and maintains fingerprint-verified `.tessera/graph.json` plus an in-memory `ProjectCache` for MCP/LSP servers, indexing every top-level definition as a content-addressed **Tile** with decoupled hashes:
  * `shell_hash` = `hash(@intent + visibility + signature + uses + requires + ensures)` (invariant to body edits, `todo` stub completion, and test additions)
  * `body_hash` = `hash(function body)`
  * `tests_hash` = `hash(inline tests)`
  * `core_hash` = `hash(body + tests)`
  * Semantic editing primitives (`tessera_edit_tile`, `tessera_replace_core`, `tessera_add_test`, `tessera_rename_symbol`) support optimistic CAS hash locks (`expected_shell_hash` / `expected_core_hash`) and cross-module incremental verification with automatic rollback whenever a `shell_hash` change breaks downstream callers.

### 2.2 Two Major Wins from Shell / Core Separation
1. **Minimal Context Slicing**
   When an agent edits function `A`, the toolchain provides only:
   - `A`'s full Tile (Shell + Core)
   - The **Shells only** (never implementation bodies) of all types, effects, and functions directly referenced by `A`
   - Upstream caller signatures that depend on `A` (for blast-radius analysis)
2. **KV-Cache Preservation & Sub-Millisecond Incremental Verification**
   Whenever an edit to `B` changes only its implementation without altering `B`'s `shell_hash`, downstream Tiles depending on `B` do not need re-checking and the agent's context prefix remains KV-cache stable.

---

## 3. Language Trade-Offs (What Was Intentionally Included & Cut)

### 3.1 Deliberately Included AI-First Features
| Feature | Design Detail | AI Failure Mode Eliminated |
| :--- | :--- | :--- |
| **Mandatory Named Arguments** | Calls with `>= 2` parameters must name every argument (`fn(a: x, b: y)`); single-arg calls may omit the name | Eliminates swapped positional arguments (e.g., `from`/`to`, `width`/`height`) |
| **Fine-Grained Effect System** | `uses [Db.get_order, Clock.now]` declares exact capabilities down to individual operations or `Db.*` | Eliminates hidden side effects; separates read/write privileges; enables zero-boilerplate mocking |
| **Zero Function Coloring (`async/await`-free)** | Effect calls read synchronously in source; concurrency uses explicit `parallel { ... }` blocks | Eliminates forgotten `await` bugs and viral sync-to-async refactoring cascades |
| **Nominal Newtypes + Refinements** | `type UserId = newtype String where len(self) > 0` | Prevents mixing `UserId` with `OrderId` and pushes boundary checks into the type layer |
| **Trace-Aware Postconditions** | `ensures(res)` can assert both return values and effect traces (`not called(Db.record_refund)`) | Catches critical business bugs like writing to a database before returning an error |
| **Inline Deterministic & Property Tests** | `tests { case ... property ... }` live directly at the end of a function Tile | Co-locates spec, implementation, and verification in one atomic edit unit |

### 3.2 Deliberately Removed Human-Centric Baggage
* **No `class` / inheritance / mixins**: Only `record` (product types), `enum` (sum types), and `effect` (capability interfaces).
* **No `null` / `undefined` / `throw` exceptions**: All absence and failures flow explicitly via `Option<T>`, `Result<T, E>`, and `?`.
* **No globals or implicit shared mutable state**: Bindings are immutable by default; records update via immutable copy syntax `obj with { field: val }`.
* **No manual lifetime annotations (borrow checker)**: Business logic stays free of lifetime wrestling, using immutable value semantics and automatic memory management (with value cloning and `Arc` closures in the Rust backend, and Perceus-style reference counting planned for future direct native/Wasm targets).
* **No wildcard imports (`import foo.*`)**: Every imported symbol is listed explicitly so provenance is locally traceable.

---

## 4. Three-Tier Verification Pipeline (The Verifier Engine)

Running `tessera check` / `tessera test` executes verification in order of increasing cost:

1. **Tier 1: Sub-Millisecond Static Core Checking**
   - LL(1) syntax verification & canonical formatting
   - Nominal type & generic instantiation + mandatory named-argument checks
   - Exhaustive `match` verification (no missing variants)
   - Transitive `uses [...]` effect propagation checking
   - Static effect-contract path analysis on error returns (`E0401`)
2. **Tier 2: Static Interval & Relational Prover**
   - Tracks `where` refinements, `requires` preconditions, and `if` guard branches
   - Statically catches unguarded integer division/modulo by zero (`E0410`) and provably false postconditions (`E0411`)
   - Emits machine-readable proof certificates via `tessera prove`
3. **Tier 3: Deterministic Sandbox & Property-Based Fuzzing**
   - Runs inline `tests { case ... }` in a fully deterministic sandbox where all effects are intercepted by `mock` (no real network/clock flakiness)
   - Fuzzes `property` blocks and contracts with boundary seeds (`0`, `1`, `-1`, extremes, empty strings/lists) plus deterministic PRNG inputs; automatically shrinks failing inputs to a **minimal counterexample** (`E0502`)

---

## 5. Machine-First Diagnostics Protocol

With `--format json`, every compiler failure produces a structured payload built to drive automated agent self-repair:

```json
{
  "status": "failed",
  "diagnostics": [
    {
      "code": "E0402_CONTRACT_VIOLATION",
      "severity": "error",
      "tile": "billing.refund::refund_order",
      "span": { "line": 24, "col": 3 },
      "clause": "ensures: Err(_) => not called(Db.record_refund)",
      "message": "Effect `Db.record_refund` was called on a path that returned `Err`.",
      "counterexample": {
        "inputs": { "order_id": "o1", "amount": 50 },
        "effect_trace": ["Db.get_order -> Ok(...)", "Db.record_refund -> Ok(())", "PaymentGateway.refund -> Err(Declined)"]
      },
      "suggested_fix": "Invoke `PaymentGateway.refund` before `Db.record_refund`, or handle rollback explicitly."
    }
  ]
}
```

---

## 6. Four-Layer Strategy Against Cold-Start / Training-Data Gravity

The biggest obstacle for a new language is unfamiliarity in pretraining corpora. Tessera addresses cold-start from day one:

1. **Syntax Anchored in the Rust + TypeScript Intersection**: Keeps familiar tokens (`fn`, `let`, `match`, `if/else`, `Result`, `Option`, `->`) with zero esoteric sigils.
2. **`SPEC.md < 4,000 Tokens` Hard Budget**: The entire language specification fits inside a single cached system prompt, enabling immediate zero-shot authoring by frontier models.
3. **Strict LL(1) Grammar with GBNF Export**: `tessera grammar --format gbnf` exports a complete GGML GBNF grammar for constrained decoding, eliminating syntax errors at sampling time.
4. **Ecosystem Symbiosis & Natural RLVR Fit**:
   * Compiles cleanly to zero-dependency multi-module **Rust** (`std`-only crate) with explicit `&dyn <Effect>Effect` capability traits, checked 64-bit integer / finite float arithmetic, and real OS-thread structured concurrency via `std::thread::scope`.
   * Provides fast, deterministic 0/1 verification signals ideal for RLVR (Reinforcement Learning with Verifiable Rewards) synthetic data generation and post-training.

---

## 7. Engineering Choices

* **Compiler & Toolchain Language**: **Pure Rust (zero external crate dependencies)**
  - Sub-millisecond startup for high-frequency agent tool calls, single static binary, instant builds, and clean algebraic representations for AST / Checker / Prover / Evaluator.
* **Execution Backends**:
  - **Built-in Deterministic Tree-Walking Sandbox**: Native effect mocking, call-trace recording, `ensures` checking, `todo` stub trapping (`E0503`), and property fuzzing with shrinking.
  - **Rust Code Generator (`tessera build --target rust [--concurrency threads|sequential|async] [--contracts]`)**: Lowers `uses [...]` into explicit `&dyn <Effect>Effect` capability traits (or `TsrFuture<'_, R>` async traits under `--concurrency async`), lowers `parallel { ... }` into `std::thread::scope` (OS threads), sequential evaluation (Wasm), or zero-`unsafe` concurrent future polling (`tsr_poll_fn` / `tsr_block_on`), backed by copy-on-write $O(\log n)$ `Arc<BTreeMap>` `TsrMap<K, V>` with `TsrOrd`, checked `i64`/`f64` arithmetic, auto-boxed recursive ADTs, and optional runtime `ensures` assertions.
  - **WebAssembly Code Generator (`tessera build --target wasm [--contracts]`)**: Compiles verified multi-module projects to zero-dependency `wasm32-unknown-unknown` binaries paired with an ES module JS bridge (`tessera_wasm.js`) and a self-contained `file://` inline bundle (`tessera_wasm_inline.js`).
* **Agent & IDE Surfaces**:
  - **CLI**: `init`, `check`, `test`, `prove`, `index`, `context`, `audit`, `edit`, `edit-core`, `add-test`, `rename`, `delete-tile`, `fmt`, `build`, `grammar`, `bench`, `lsp`, `mcp`
  - **MCP Server (`tessera mcp`)**: Stateful stdio JSON-RPC 2.0 server with incremental `ProjectCache` and 11 tools for coding agents
  - **LSP Server (`tessera lsp`)** + **VSCode Extension**: Incremental-cached real-time diagnostics, hover previews, cross-file go-to-definition, document symbols, and formatting

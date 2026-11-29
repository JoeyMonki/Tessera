# Tessera

**面向 AI Coding Agent 与人类协同审计的编程语言、三级验证器、LSP 与 MCP 工具链**

[English](README.md) | 简体中文

> **人类定义边界，AI 填充实现，编译器充当绝对裁判。**
>
> *零外部依赖纯 Rust 实现，单二进制静态编译、亚毫秒级反馈，支持静态区间证明、属性模糊测试、精确 AST 语义切片、跨模块增量原子编辑，并可编译为零依赖原生 Rust（多线程 / 异步并发）与 WebAssembly。*

---

## 为什么设计 Tessera？

现有主流编程语言面向“人类敲代码”设计，充满隐式机制与按行组织的文本负担。AI Coding Agent 在上面反复踩坑：位置参数传反、漏写 `await`、报错路径提前污染数据库、遗漏枚举分支，以及超大文件导致的注意力稀释。

**Tessera v1.1** 从第一性原理出发，为 **AI 编写与人类审计协同工作流** 而生：

* **纯 Rust 零外部依赖，单二进制极速反馈**：编译器、Tier 2 静态区间证明器、确定性沙箱、属性模糊测试器、Rust（同步/异步）与 WebAssembly 代码生成器、LSP 3.17 服务器与带增量缓存的 MCP 服务器全部仅依赖 Rust `std`，单文件静态编译、毫秒级响应。
* **磁盘兼容 Git，工具层精确 AST 语义图**：每个顶层定义（`type`、`effect`、`fn`）都被索引为内容寻址的 **Tile（语义砖块）**，拆分为 **Shell**（`@intent`、签名、`uses`、`requires`、`ensures`）与 **Core**（函数体与内联 `tests`），并独立计算 `shell_hash` / `body_hash` / `tests_hash` / `core_hash`。AI 仅需读取规范排序的极简 Shell 切片；人类审查折叠后的契约边界，编译器严格裁决每一个实现体与跨模块影响面。
* **Spec-First `todo` 骨架模式 & 破解冷启动**：架构 Agent 可先用 `todo("...")` 写出全项目 Shell 骨架并通过 Tier 1 静态联编与人类 `tessera audit` 审计，再分发给子 Agent 通过锁死契约的 `tessera_replace_core` 并行填肉。完整语言规范（[docs/SPEC.md](docs/SPEC.md)）严格控制在 **4,000 Tokens 以内**，并支持一键导出双向校验的 LL(1) GGML GBNF 约束解码文法。

---

## 代码速览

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

如果 AI 不小心在调用 `PaymentGateway.refund` **之前** 先写了 `Db.record_refund`，`tessera check` 会在编译期直接拦截并返回 `E0401_STATIC_EFFECT_CONTRACT_VIOLATION`，无需等到线上或测试才暴露。

---

## v1.1 完整特性矩阵

### 1. 语言内核
* **名义类型、真泛型与循环值类型安全**：`newtype`（带 `where` 精化约束）、不可变 `record`（带不变量与 `with` 拷贝更新）、代数 `enum`（编译到 Rust 时自动对递归变体字段装箱 `Box<T>`），完整支持自定义泛型 `record` / `enum` / `fn`（如 `Page<T>`、`Envelope<T, E>`、`make_page<T>`）。编译期静态拦截无限大小的内联 `record`/`newtype` 循环定义（`E0214`），同时合法放行经 `List`、`Map`、`Fn` 或 `enum` 堆间接引用的递归结构。
* **纯 Lambda & 高元数一等闭包**：LL(1) 零歧义 `fn(x) => expr` 与函数类型 `Fn(...) -> R`，完整支持 **0–12 个参数**（`TsrFn0`..`TsrFn12`）与上下文双向推导；内置丰富的 `List`（`map / filter / fold / any / all / find / join / push / get / slice / reverse / range / contains / concat`）、`Option`、`Result` 及完整 Unicode 感知的 `String` 标准库。
* **写时复制（COW）不可变 `Map<K, V>`**：`Map.empty / set / get / has / remove / len / keys / values`，支持名义新类型（如 `Sku`）作键。编译到 Rust/Wasm 时由零依赖全序 `TsrOrd` + `Arc<BTreeMap<TsrKey<K>, V>>` 驱动，实现 $O(\log n)$ 读写、独占时零拷贝原地更新、$O(1)$ 指针短路判等，且键顺序与沙箱 1:1 一致。
* **多参数强制具名传参（`E0205`）+ 穷尽 `match`（`E0208`）**：凡 2 个及以上参数的调用必须具名，彻底根除位置参数传反与遗漏枚举分支。
* **零异步染色（Zero Function Coloring）+ 多运行时并发 + 细粒度效应系统（`uses [...]`）**：无 `async/await` 传染，源码同步直写，并发显式使用 `parallel { ... }`，底层可按目标无缝编译为 OS 线程（`--concurrency threads`）、标准 Rust `async fn` 并发轮询（`--concurrency async`）或单线程 Wasm（`--concurrency sequential`）；所有外部 I/O 能力声明到具体操作级，纯函数偷调效应直接触发 `E0301`。
* **Spec-First `todo` 骨架模式**：支持 `todo` / `todo()` / `todo("说明")` 底类型占位表达，通过 Tier 1 静态检查并报 `W0701_TODO_STUB` 警告、Tier 2 绝不产生误证、Tier 3 命中报 `E0503_TODO_UNIMPLEMENTED`、`tessera index` 汇报 `stub_count`，生产 `tessera build` 默认拦截未实现骨架（需 `--allow-todo` 显式放行）。
* **多文件模块联编 & `tessera.toml` 清单**：显式 `import`（禁止通配符导入）、`pub` 可见性校验（`E0210`）、模块循环依赖拦截（`E0213`）、自动容忍 Windows UTF-8 BOM、解析器与 JSON 深度嵌套守卫（`E0104`），支持 `tessera init` 一键脚手架。

### 2. 三级自动验证引擎
* **Tier 1 — 静态检查器（[src/checker.rs](src/checker.rs)）**：名义类型与泛型实例化、无限大小类型循环拦截（`E0214`）、强制具名参数、穷尽匹配、传递性 `uses` 效应传播，以及错误路径静态效应契约分析（`E0401`）。
* **Tier 2 — 静态区间与关系证明器（[src/prover.rs](src/prover.rs)）**：带遮蔽（shadowing）安全抽象环境的区间追踪，自动分析 `where`、`requires`、`if` 守卫分支与 Lambda 体，编译期静态拦截未守卫整数/浮点除零（`E0410`）与可反证后置契约（`E0411`），并通过 `tessera prove` 输出机器可读的证明证书。
* **Tier 3 — 确定性沙箱 & 属性模糊测试（[src/eval.rs](src/eval.rs)）**：溢出检查算术、内联 `tests { case ... property ... }`、确定性 `mock` 拦截、`ensures` 轨迹断言（`called(...)` / `call_count(...)`）以及自动缩减最小反例（`E0502`）。

### 3. AI 原生 & 人类友好双工具链
* **给 Coding Agent 用**：
  * **`tessera mcp`（[src/mcp.rs](src/mcp.rs)）**：有状态 stdio JSON-RPC 2.0 **MCP Server**，内置内存增量 `ProjectCache`（按内容哈希跳过未改动文件的解析与检查）并支持 `.tessera/graph.json` 指纹复用，暴露 **11 个原生工具**：`tessera_spec`、`tessera_index`、`tessera_context`、`tessera_check`、`tessera_test`、`tessera_edit_tile`、`tessera_replace_core`、`tessera_add_test`、`tessera_rename_symbol`、`tessera_audit`、`tessera_build_rust`。
  * **`tessera context`（[src/context.rs](src/context.rs) & [src/project.rs](src/project.rs)）**：基于编译器词法作用域感知 AST 符号图（零文本匹配启发式）的最小语义上下文切片，支持跨模块多层传递类型/效应 Shell 展开、规范排序前缀，以及解耦的 `shell_hash` / `body_hash` / `tests_hash` / `core_hash`。
  * **跨模块增量原子编辑 & 语义级受限原语（[src/editor.rs](src/editor.rs)）**：
    * `tessera edit`：Shell 变更时自动在内存中重检全部受影响下游模块，任一调用方报错即原子回滚；Shell 不变时精确跳过下游；支持 `--expected-shell` / `--expected-core` 乐观并发锁（`E0601_HASH_MISMATCH`）。
    * `tessera edit-core` / `tessera_replace_core`：仅替换函数体 `{ ... }`，物理锁死 Shell 与内联 `tests`，杜绝 Agent 偷改契约。
    * `tessera add-test` / `tessera_add_test`：仅追加或更新 `case` / `property` 测试，物理锁死 Shell 与 Body。
    * `tessera rename` / `tessera_rename_symbol`：跨项目作用域感知 AST 安全重命名（自动拦截跨模块裸名歧义），全量校验后原子落盘或回滚。
  * **`tessera grammar`（[src/gbnf.rs](src/gbnf.rs)）**：一键导出完整 LL(1) GGML GBNF / EBNF 约束解码文法，并通过双向一致性验证确保与真实词法/解析器 100% 对齐。
* **给人类与生产环境用**：
  * **`tessera audit`**：一键折叠所有实现体（高亮标记未实现的 `STUB (todo)`），人类只需审查 `@intent`、签名、`uses` 与 `ensures` 契约。
  * **`tessera lsp`（[src/lsp.rs](src/lsp.rs)）& VSCode 插件（[editors/vscode-tessera/](editors/vscode-tessera/)）**：接入增量 `ProjectCache`、严格遵循 LSP 3.17 **UTF-16 码元**偏移规范（中文 + Astral Emoji 同行零偏移误差），支持实时红线、悬停查看 Shell/契约、跨文件跳转定义、文档大纲与格式化。
  * **`tessera build --target rust [--concurrency threads|sequential|async] [--contracts]`（[src/codegen_rust.rs](src/codegen_rust.rs)）+ 宿主适配器库（[runtime/rust/adapters.rs](runtime/rust/adapters.rs)）**：编译为零外部依赖、通过 **`rustc --edition 2021 -D warnings` 零警告检查** 的纯 Rust 多模块 crate；支持 `std::thread::scope` 真多线程（`threads`）、单线程（`sequential`），以及零 `unsafe` 异步并发轮询 `async fn` + `TsrFuture<'_, R>` + `tsr_poll_fn`/`tsr_block_on`（`async`，无缝对接 Tokio / async-std）。
  * **`tessera build --target wasm [--contracts]`（[src/codegen_wasm.rs](src/codegen_wasm.rs)）**：直接编译为零依赖浏览器 / Node WebAssembly 产物（`<pkg>.wasm` + ES 模块桥接 `tessera_wasm.js` + 支持 `file://` 双击即开的 `tessera_wasm_inline.js`），附带可交互的 3D [光线追踪器](examples/ray_tracer/) 与 [贪吃蛇](examples/snake_game/) 浏览器示例。

---

## 实测基准与验证套件

在 v1.0 Release 二进制下，对旗舰多文件电商项目 [examples/order_hub/](examples/order_hub/)（3 个模块、15 个 Tile，涵盖真泛型 `Page<T>` / `Envelope<T, E>`、Lambda、`Map<Sku, Int>`、`parallel` 并发与属性模糊测试）实测结果：

| 指标 | 实测数据 |
| :--- | :--- |
| 加载与解析耗时 | **`~0.7 ms`** |
| Tier 1 + Tier 2 静态校验与证明 | **`~0.45 ms`** |
| Tier 3 确定性沙箱 + 属性模糊测试 | **`~1.3–1.4 ms`** |
| AI 上下文切片平均节省（`tessera context`） | **`80.9%`**（纯规则函数最高省 **`93.5%`**） |

### 全量验证与一致性矩阵（`cargo test`）

**71/71 测试全部通过**（覆盖 **10 个测试套件** [tests/](tests/)），`cargo build --release` 零警告，且生成同步/异步 Rust 产物全部通过 **`rustc --edition 2021 -D warnings`** 严苛编译（含 Wasm Node 实测）：

| 验证维度 | 套件与规模 | 保障范围 |
| :--- | :--- | :--- |
| **核心语义与工具链** | `integration` (15) · `language_edge_cases` (19) · `prover_and_toolchain` (8) | 黄金样例、7 个反例 `bad/`、多文件 `ledger_app` 与 `order_hub`、MCP 11 工具、LSP、原子编辑、零依赖 JSON 解析器、区间证明守卫 |
| **v1.1 增量验证、语义原语与异步并发** | `v1_1_upgrades` (7) | 词法遮蔽安全 AST 符号图、三元组哈希（`shell`/`body`/`tests`）、跨模块增量校验与原子回滚、乐观锁、`replace_core` / `add_test` / `rename_symbol`、`todo` 骨架全流程、MCP `ProjectCache` 命中、2,000 键 COW `TsrMap`，以及异步 `parallel` 真并发交错唤醒证明（`rustc -D warnings`） |
| **WebAssembly 与真实多文件应用** | `ray_tracer` (3) · `snake_game` (2) · `wasm_backend` (1) | 多文件 3D 光线追踪器与贪吃蛇游戏通过三级验证，同时编译为原生多线程 Rust 与 `wasm32-unknown-unknown` 并在 Node.js 中端到端执行 |
| **基准程序差分一致性** | **45 个基准程序**（[benchmarks/](benchmarks/)） | 经典算法、数据结构、递归下降 JSON 解析器、函数式迷你解释器、N-Body 浮点模拟、Exercism 规范题、Unicode/中文/Emoji、高阶效应并发 — **100% 沙箱 ↔ 原生 `rustc` 运行一致 + 格式化幂等** |
| **Tessera-Smith 差分模糊** | **220 个随机程序**（100 单类型 + 120 多类型） | 随机浮点、Unicode/Emoji、`Map`、`Record`/`with`、`Enum`、`Option`/`?`、高阶闭包与变量遮蔽 — **100% 沙箱 ↔ 原生 `rustc` 一致** |
| **证明器严谨性模糊** | **150 个随机函数** + 遮蔽 / `or` 守卫 / Lambda 定向反例 | **零误证（Zero False Proofs）**，覆盖除零/取模、变量遮蔽、`ensures` 初始态求值、`Int::MIN / -1` 与浮点边界 |
| **高危边界与防崩溃模糊** | `adversarial_limits` (5) — **2,500+ 畸形/深嵌套/变异输入** | 250 层括号/块/一元/泛型/模式嵌套、500 层 JSON、UTF-8 转义边界（`\中`、`\🚀`、`\u中文`）、750 份随机词法汤、750 份真实代码变异、500 份畸形 JSON **零 Panic、零栈溢出**；并覆盖 LSP UTF-16 中文+Emoji 精确偏移、无限循环类型拦截（`E0214`）、高元数闭包与 `rustc -D warnings` 零警告 |
| **GBNF 双向文法一致性** | **45/45 正向**基准校验 + **500/500 反向**全覆盖随机采样 | 真实代码 100% 符合 `export_gbnf()`，且从 GBNF 反向采样 500 份覆盖 `if / match / for / fn / parallel / todo / tests / with` 的程序全部 **0 词法/语法错误** |

---

## 快速上手

### 构建与测试

```bash
# 构建 v1.0 Release 单二进制（零外部依赖）
cargo build --release

# 运行完整测试、严谨性与差分模糊测试套件
cargo test
```

### 完整 CLI 示例

```bash
# 新建开箱即用的 Tessera 项目（自动生成 tessera.toml 与 .mcp.json）
tessera init my_shop

# 静态校验 / 确定性测试 / Tier 2 证明证书 / 基准评测（自动识别 tessera.toml）
tessera check   examples/order_hub --format json
tessera test    examples/order_hub
tessera prove   examples/order_hub
tessera bench   examples/order_hub

# 语义图索引 / 最小上下文切片 / 人类审计视图 / 语义级原子编辑与重命名
tessera index     examples/order_hub --write
tessera context   examples/order_hub hub.checkout::checkout_cart
tessera audit     examples/order_hub
tessera edit      examples/order_hub/src/pricing.tsr make_page --file snippet.tsr --project examples/order_hub
tessera edit-core examples/order_hub/src/pricing.tsr apply_coupon_percent --file body.tsr --project examples/order_hub
tessera add-test  examples/order_hub/src/pricing.tsr apply_coupon_percent --file case.tsr --project examples/order_hub
tessera rename    examples/order_hub hub.models::Sku ProductSku

# 编译为零依赖 Rust（多线程或异步并发）或 WebAssembly
tessera build     examples/order_hub --target rust --concurrency threads -o dist/
tessera build     examples/order_hub --target rust --concurrency async --contracts -o dist_async/
tessera build     examples/ray_tracer --target wasm -o dist_wasm/

# 导出 GBNF 约束解码文法 / 启动 LSP / 启动 MCP Server
tessera grammar --format gbnf
tessera lsp     --root examples/order_hub/src
tessera mcp     --root examples/order_hub
```

---

## 接入 Coding Agent（MCP）与 IDE（VSCode + LSP）

### MCP 客户端配置（Claude Code / Cursor / Windsurf / Antigravity）

将编译出的 `tessera` 加入 `PATH`（或填写绝对路径），并在项目根目录配置 `.mcp.json`：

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

### VSCode 语法高亮与 LSP

将 [editors/vscode-tessera/](editors/vscode-tessera/) 复制到 `~/.vscode/extensions/tessera-lang-1.0.0` 并重载窗口，即可获得 `.tsr` 语法高亮与括号/注释配置，并可配合 `tessera lsp --root <项目源码目录>` 使用。

---

## 目录结构

```text
.
├── src/                      # 纯 Rust 编译器、静态证明器、沙箱、Rust(同步/异步) & Wasm 代码生成、LSP 与 MCP
├── tests/                    # 10 套测试（71 项）：集成、语言边界、v1.1 增量与异步、Wasm、应用与模糊测试
├── benchmarks/               # 45 个经典与高压基准程序（01..45）
├── examples/
│   ├── 01_refund_order.tsr   # 单文件黄金样例（01..03）
│   ├── bad/                  # 7 个反例，演示静态分析与模糊测试拦截能力
│   ├── ledger_app/           # 多文件双账本转账示例项目
│   ├── order_hub/            # 旗舰多文件电商项目（含 tessera.toml）
│   ├── ray_tracer/           # 多文件 3D 光线追踪器（原生多线程 Rust + 浏览器 Wasm 交互页面）
│   └── snake_game/           # 多文件贪吃蛇引擎与回放竞技场（原生 Rust + 浏览器 Wasm 交互页面）
├── runtime/rust/adapters.rs  # 零依赖 Rust 宿主能力适配器（Clock、KV、Logger、EventBus）
├── editors/vscode-tessera/   # VSCode 语法高亮与语言配置插件
└── docs/
    ├── SPEC.md               # 完整语言规范（<4,000 Tokens，AI 驾驶手册）
    └── DESIGN.md             # 架构与第一性原理设计文档
```

---

## 延伸文档

* **[语言规范（docs/SPEC.md）](docs/SPEC.md)** — 严格控制在 4,000 Tokens 内的完整语法、类型、效应、契约、标准库与诊断协议。
* **[架构与设计决策（docs/DESIGN.md）](docs/DESIGN.md)** — 深入解析 Tile-First 架构、三级验证流水线与冷启动破局策略。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tessera::codegen_wasm::WasmBuildOptions;
use tessera::manifest::Manifest;
use tessera::project::Project;

fn repo_path(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel)
}

fn wasm32_target_installed() -> bool {
    let Ok(out) = Command::new("rustc")
        .args(["--print", "target-libdir", "--target", "wasm32-unknown-unknown"])
        .output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let dir = String::from_utf8_lossy(&out.stdout).trim().to_string();
    !dir.is_empty() && Path::new(&dir).exists()
}

fn node_available() -> bool {
    Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

#[test]
fn wasm_backend_compiles_snake_ray_tracer_and_order_hub_and_executes_in_node() {
    if !wasm32_target_installed() {
        eprintln!("Skipping wasm32 test: `wasm32-unknown-unknown` target not installed.");
        return;
    }

    let tmp = std::env::temp_dir().join("tessera_wasm_backend_suite");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    // 1. Build `examples/snake_game` -> Wasm
    let snake_dir = repo_path("examples/snake_game");
    let snake_manifest = Manifest::load_from_dir(&snake_dir).unwrap();
    let snake_proj = Project::load(&snake_manifest.resolve_src_path(&snake_dir)).unwrap();
    let snake_out = tmp.join("snake");
    let snake_rep = snake_proj
        .build_wasm_dir_with_options(
            &snake_out,
            &WasmBuildOptions {
                emit_contracts: true,
                package_name: "snake_game".into(),
                opt_level: "2".into(),
            },
        )
        .expect("build snake_game to wasm");
    assert!(snake_rep.wasm_path.exists());
    assert!(snake_rep.js_bridge_path.exists());
    assert!(snake_rep.inline_js_path.exists());
    assert!(snake_rep.wasm_bytes > 10_000);
    let magic = fs::read(&snake_rep.wasm_path).unwrap();
    assert_eq!(&magic[0..4], b"\0asm", "Invalid Wasm magic header");
    assert!(snake_rep.exported_functions.len() >= 20);

    // 2. Build `examples/ray_tracer` -> Wasm (verifies zero-copy List<Int> u32 fast-path!)
    let rt_dir = repo_path("examples/ray_tracer");
    let rt_manifest = Manifest::load_from_dir(&rt_dir).unwrap();
    let rt_proj = Project::load(&rt_manifest.resolve_src_path(&rt_dir)).unwrap();
    let rt_out = tmp.join("ray_tracer");
    let rt_rep = rt_proj
        .build_wasm_dir_with_options(
            &rt_out,
            &WasmBuildOptions {
                emit_contracts: true,
                package_name: "ray_tracer".into(),
                opt_level: "2".into(),
            },
        )
        .expect("build ray_tracer to wasm");
    assert!(rt_rep.wasm_path.exists());
    assert!(
        rt_rep
            .exported_functions
            .iter()
            .any(|e| e.fn_name == "render_orbit_rgba" && e.u32_export_symbol.is_some()),
        "Expected zero-copy u32 fast-path export for `render_orbit_rgba`"
    );

    // 3. Build `examples/order_hub` -> Wasm (verifies generics Envelope<T,E>, Map<Sku, Int>, parallel)
    let hub_dir = repo_path("examples/order_hub");
    let hub_manifest = Manifest::load_from_dir(&hub_dir).unwrap();
    let hub_proj = Project::load(&hub_manifest.resolve_src_path(&hub_dir)).unwrap();
    let hub_out = tmp.join("order_hub");
    let hub_rep = hub_proj
        .build_wasm_dir_with_options(
            &hub_out,
            &WasmBuildOptions {
                emit_contracts: true,
                package_name: "order_hub".into(),
                opt_level: "2".into(),
            },
        )
        .expect("build order_hub to wasm");
    assert!(hub_rep.wasm_path.exists());
    assert!(hub_rep.exported_functions.iter().any(|e| e.fn_name == "checkout_cart"));

    // 4. Execute all 3 compiled Wasm bundles inside Node.js and verify JS <-> Wasm interop, effects, contracts, and zero-copy RGBA!
    if node_available() {
        let runner_js = r#"
import assert from "node:assert/strict";
import path from "node:path";
import { pathToFileURL } from "node:url";

const base = process.argv[2];

// --- A. Snake Game Wasm ---
{
  const { loadTesseraWasm } = await import(pathToFileURL(path.join(base, "snake", "tessera_wasm.js")).href);
  let seed = 42;
  let best = 20;
  const trace = [];
  const api = await loadTesseraWasm(undefined, {
    effects: {
      Rng: { next_index: (bound) => { seed = (seed * 1103515245 + 12345) & 0x7fffffff; return seed % bound; } },
      SoundFx: { play_eat: () => {}, play_crash: () => {}, play_win: () => {} },
      HighScoreStore: {
        get_best: () => ({ ok: best }),
        save_best: (_player, score) => { best = score; return { ok: null }; },
      },
    },
    onEffect: (eff, op) => trace.push(`${eff}.${op}`),
  });

  const cfg = { width: 10, height: 8, points_per_food: 10 };
  const s0 = api.snake_model.new_game(cfg, { x: 8, y: 4 });
  const s1 = api.snake_engine.run_autopilot(s0, 35, 6);
  assert.ok(s1.score >= 20, "autopilot must eat >= 2 foods in Wasm");
  assert.equal(api.snake_model.state_invariants_hold(s1), true);
  assert.ok(trace.includes("SoundFx.play_eat"));
  assert.ok(trace.includes("Rng.next_index"));

  const sum = api.snake_engine.commit_high_score("wasm_user", s1);
  assert.ok("ok" in sum && sum.ok.is_new_record === true && sum.ok.final_score === s1.score);
  assert.equal(best, s1.score);

  const arena = api.snake_replay.compare_bot_strategies(cfg, { x: 8, y: 4 }, 2026, 80);
  assert.ok(arena.greedy.foods_eaten >= 2 && arena.cautious.foods_eaten >= 2);

  // Verify capability isolation: missing effect handler surfaces a clear error
  const restricted = await loadTesseraWasm(undefined, { effects: {} });
  assert.throws(
    () => restricted.snake_engine.commit_high_score("wasm_user", s1),
    /Missing host effect capability handler: HighScoreStore\.get_best/
  );
  // Verify file:// inline classic-script bundle works with ZERO fetch() or ES-module imports!
  const fs = await import("node:fs/promises");
  const vm = await import("node:vm");
  const inlineCode = await fs.readFile(path.join(base, "snake", "tessera_wasm_inline.js"), "utf8");
  const sandbox = { WebAssembly, TextEncoder, TextDecoder, Uint8Array, Uint32Array, Uint8ClampedArray, DataView, atob, JSON, Error };
  sandbox.globalThis = sandbox;
  vm.runInNewContext(inlineCode, sandbox);
  const inlineApi = await sandbox.loadTesseraWasm({ effects: {} });
  const inlineS0 = inlineApi.snake_model.new_game(cfg, { x: 8, y: 4 });
  assert.equal(inlineS0.body.length, 3);
}

// --- B. Ray Tracer Wasm (Zero-Copy RGBA Fast Path!) ---
{
  const { loadTesseraWasm } = await import(pathToFileURL(path.join(base, "ray_tracer", "tessera_wasm.js")).href);
  const api = await loadTesseraWasm();
  const w = 32, h = 20;
  const rgba = api.rt_tracer.render_orbit_rgba_rgba(15.0, 14.0, 5.0, w, h, 3);
  assert.ok(rgba instanceof Uint8ClampedArray);
  assert.equal(rgba.length, w * h * 4);
  // Every pixel alpha must be 255, and image must contain non-uniform colors (not blank!)
  let uniqueR = new Set();
  for (let i = 0; i < rgba.length; i += 4) {
    assert.equal(rgba[i + 3], 255);
    uniqueR.add(rgba[i]);
  }
  assert.ok(uniqueR.size >= 15, `Expected rich rendered shading, got only ${uniqueR.size} unique R levels`);
}

// --- C. Order Hub Wasm (Generics Envelope<T,E>, Map<Sku,Int>, parallel) ---
{
  const { loadTesseraWasm } = await import(pathToFileURL(path.join(base, "order_hub", "tessera_wasm.js")).href);
  let reserved = 0;
  const api = await loadTesseraWasm(undefined, {
    effects: {
      Clock: { now_ms: () => 1750000000 },
      InventoryStore: {
        snapshot: () => ({ ok: { "GPU-1": 10 } }),
        reserve: () => { reserved += 1; return { ok: null }; },
      },
      CouponStore: { lookup_percent: (code) => (code === "VIP20" ? 20 : null) },
    },
  });

  const env = api.hub_checkout.checkout_cart(
    [{ sku: "GPU-1", unit_price_cents: 50000, qty: 2, active: true }],
    "VIP20"
  );
  assert.equal(env.variant, "Success");
  assert.equal(env.data.payable_cents, 80000);
  assert.equal(env.data.discount_cents, 20000);
  assert.equal(reserved, 1);
}

console.log("WASM_ALL_3_PROJECTS_NODE_OK");
"#;
        let runner_path = tmp.join("verify_wasm.mjs");
        fs::write(&runner_path, runner_js).unwrap();
        let run = Command::new("node")
            .arg(&runner_path)
            .arg(&tmp)
            .output()
            .expect("invoke node to test Wasm bundles");
        let stdout = String::from_utf8_lossy(&run.stdout).to_string();
        let stderr = String::from_utf8_lossy(&run.stderr).to_string();
        let _ = fs::remove_dir_all(&tmp);
        assert!(
            run.status.success() && stdout.contains("WASM_ALL_3_PROJECTS_NODE_OK"),
            "Node.js Wasm verification FAILED!\nSTDOUT:\n{}\nSTDERR:\n{}",
            stdout,
            stderr
        );
    } else {
        let _ = fs::remove_dir_all(&tmp);
    }
}

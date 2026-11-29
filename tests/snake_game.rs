use std::fs;
use std::path::PathBuf;
use std::process::Command;

use tessera::codegen_rust::RustEmitOptions;
use tessera::context::render_audit_view;
use tessera::fmt::format_module;
use tessera::manifest::Manifest;
use tessera::project::Project;
use tessera::prover::{prove_module_with_imports, ProofStatus};

fn example_path(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel)
}

#[test]
fn snake_game_passes_tier1_tier2_proofs_tier3_fuzz_fmt_and_context_slicing() {
    let dir = example_path("examples/snake_game");
    let manifest = Manifest::load_from_dir(&dir).expect("load snake_game/tessera.toml");
    assert_eq!(manifest.name, "snake_game");
    assert!(manifest.emit_contracts);

    let proj = Project::load(&manifest.resolve_src_path(&dir)).expect("load snake_game project");
    assert_eq!(proj.modules.len(), 3);

    // Tier 1 + Tier 2 static check
    let check_rep = proj.check_all();
    assert!(
        !check_rep.has_errors(),
        "snake_game failed check_all:\n{:#?}",
        check_rep
            .modules
            .iter()
            .flat_map(|m| m.diagnostics.clone())
            .collect::<Vec<_>>()
    );
    assert!(check_rep.total_tiles() >= 45);

    // Tier 2 static proof certificates: all modulo/div and manhattan_distance ensures must be PROVEN
    let mut total_obligations = 0usize;
    for (idx, lm) in proj.modules.iter().enumerate() {
        let m = lm.module.as_ref().expect("parsed module");
        let (imports, imp_diags) = proj.resolve_explicit_imports(idx);
        assert!(imp_diags.is_empty(), "Unexpected import diagnostics: {:#?}", imp_diags);
        let proof = prove_module_with_imports(m, &imports);
        assert!(
            proof.diagnostics.is_empty(),
            "Prover diagnostics in `{}`: {:#?}",
            lm.module_name,
            proof.diagnostics
        );
        for ob in &proof.obligations {
            total_obligations += 1;
            assert_eq!(
                ob.status,
                ProofStatus::Proven,
                "Expected PROVEN obligation in `{}`, got {:?}: {} ({})",
                ob.tile,
                ob.status,
                ob.description,
                ob.detail
            );
        }
    }
    assert!(total_obligations >= 6);

    // Tier 3 sandbox + mocks + effect traces + property fuzzing
    let test_rep = proj.test_all();
    assert!(
        !test_rep.has_errors(),
        "snake_game tests failed:\n{:#?}",
        test_rep
            .check
            .modules
            .iter()
            .flat_map(|m| m.diagnostics.clone())
            .collect::<Vec<_>>()
    );
    assert!(test_rep.passed_count() >= 18);
    assert_eq!(test_rep.failed_count(), 0);

    // Canonical formatter idempotence across all 3 modules
    for lm in &proj.modules {
        let m = lm.module.as_ref().expect("parsed module");
        let fmt1 = format_module(m);
        let (toks, lex_d) = tessera::lexer::lex(&fmt1);
        assert!(lex_d.is_empty(), "Lex error after formatting `{}`: {:#?}", lm.module_name, lex_d);
        let (re_mod, parse_d) = tessera::parser::parse(&toks);
        assert!(parse_d.is_empty(), "Parse error after formatting `{}`: {:#?}", lm.module_name, parse_d);
        let fmt2 = format_module(&re_mod.unwrap());
        assert_eq!(fmt1, fmt2, "Formatter not idempotent on `{}`", lm.module_name);
    }

    // AI context slicing & human audit view
    let slice = proj
        .slice_context("snake.engine::commit_high_score")
        .expect("slice commit_high_score");
    assert!(
        slice.slice_chars * 100 < slice.full_module_chars * 25,
        "Expected >75% context reduction, got {}/{}",
        slice.slice_chars,
        slice.full_module_chars
    );

    let eng_idx = proj.module_index["snake.engine"];
    let audit = render_audit_view(proj.modules[eng_idx].module.as_ref().unwrap());
    assert!(audit.contains("@intent"));
    assert!(audit.contains("ensures("));
    assert!(audit.contains("implementation elided"));
}

#[test]
fn snake_game_compiles_zero_warnings_and_runs_native_rust_engine_and_parallel_arena() {
    let dir = example_path("examples/snake_game");
    let manifest = Manifest::load_from_dir(&dir).expect("load manifest");
    let proj = Project::load(&manifest.resolve_src_path(&dir)).expect("load snake_game");

    let tmp = std::env::temp_dir().join("tessera_snake_game_native_rust");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    proj.build_rust_dir_with_options(
        &tmp,
        RustEmitOptions {
            emit_contracts: true,
            standalone: false,
        },
    )
    .expect("build Rust crate for snake_game");

    // 1. Strict `-D warnings` compilation check
    let rlib = tmp.join("libsnake_game.rlib");
    let lib_comp = Command::new("rustc")
        .args(["--edition", "2021", "--crate-type", "lib", "-D", "warnings"])
        .arg(tmp.join("lib.rs"))
        .arg("-o")
        .arg(&rlib)
        .output()
        .expect("invoke rustc lib check");
    if !lib_comp.status.success() {
        let stderr = String::from_utf8_lossy(&lib_comp.stderr).to_string();
        let _ = fs::remove_dir_all(&tmp);
        panic!("rustc -D warnings FAILED on snake_game crate!\nSTDERR:\n{}", stderr);
    }

    // 2. Native Rust host driver testing effects, autopilot, leaderboard contracts, and parallel bot arena
    let driver = r#"#![allow(unused_imports, dead_code)]
mod tessera_rt;
mod snake_model;
mod snake_engine;
mod snake_replay;

use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::Mutex;

struct LcgRng {
    state: AtomicI64,
    calls: AtomicUsize,
}

impl LcgRng {
    fn new(seed: i64) -> Self {
        Self { state: AtomicI64::new(seed), calls: AtomicUsize::new(0) }
    }
}

impl snake_engine::RngEffect for LcgRng {
    fn next_index(&self, bound: i64) -> i64 {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let prev = self.state.load(Ordering::SeqCst);
        let next = (prev.wrapping_mul(1103515245).wrapping_add(12345)) & 0x7fff_ffff;
        self.state.store(next, Ordering::SeqCst);
        if bound > 0 { next % bound } else { 0 }
    }
}

struct RecordingSoundFx {
    eat: AtomicUsize,
    crash: AtomicUsize,
    win: AtomicUsize,
}

impl RecordingSoundFx {
    fn new() -> Self {
        Self {
            eat: AtomicUsize::new(0),
            crash: AtomicUsize::new(0),
            win: AtomicUsize::new(0),
        }
    }
}

impl snake_engine::SoundFxEffect for RecordingSoundFx {
    fn play_eat(&self) { self.eat.fetch_add(1, Ordering::SeqCst); }
    fn play_crash(&self) { self.crash.fetch_add(1, Ordering::SeqCst); }
    fn play_win(&self) { self.win.fetch_add(1, Ordering::SeqCst); }
}

struct MemoryHighScore {
    best: AtomicI64,
    fail_read: bool,
    fail_write: bool,
    writes: Mutex<Vec<(String, i64)>>,
}

impl snake_engine::HighScoreStoreEffect for MemoryHighScore {
    fn get_best(&self) -> Result<i64, String> {
        if self.fail_read {
            Err(String::from("read_down"))
        } else {
            Ok(self.best.load(Ordering::SeqCst))
        }
    }

    fn save_best(&self, player: snake_model::PlayerId, score: i64) -> Result<(), String> {
        self.writes.lock().unwrap().push((player.value, score));
        if self.fail_write {
            Err(String::from("write_timeout"))
        } else {
            self.best.store(score, Ordering::SeqCst);
            Ok(())
        }
    }
}

fn main() {
    let cfg = snake_model::BoardConfig { width: 12, height: 8, points_per_food: 10 };
    let s0 = snake_model::new_game(cfg.clone(), snake_model::Point { x: 9, y: 4 });
    let rng = LcgRng::new(1337);
    let sfx = RecordingSoundFx::new();

    // 1. Run 80 ticks of effectful autopilot in native Rust
    let final_state = snake_engine::run_autopilot(s0, 80, 6, &rng, &sfx);
    assert!(snake_model::state_invariants_hold(final_state.clone()));
    assert!(final_state.score >= 40, "Expected autopilot to eat >= 4 foods, got score {}", final_state.score);
    let expected_eats = (final_state.score / 10) as usize;
    assert_eq!(sfx.eat.load(Ordering::SeqCst), expected_eats);
    assert_eq!(rng.calls.load(Ordering::SeqCst), expected_eats);
    assert_eq!(final_state.body.len(), 3 + expected_eats);

    // 2. Leaderboard persistence contract checks
    let store = MemoryHighScore {
        best: AtomicI64::new(20),
        fail_read: false,
        fail_write: false,
        writes: Mutex::new(Vec::new()),
    };
    let summary = snake_engine::commit_high_score(
        snake_model::PlayerId(String::from("neo")),
        final_state.clone(),
        &store,
    )
    .expect("new high score must persist");
    assert!(summary.is_new_record);
    assert_eq!(summary.previous_best, 20);
    assert_eq!(summary.final_score, final_state.score);
    assert_eq!(store.writes.lock().unwrap().len(), 1);

    // Second submission with same score must NOT call save_best
    let tie = snake_engine::commit_high_score(
        snake_model::PlayerId(String::from("neo")),
        final_state.clone(),
        &store,
    )
    .expect("tie must succeed without saving");
    assert!(!tie.is_new_record);
    assert_eq!(store.writes.lock().unwrap().len(), 1);

    // Read failure must return ReadFailed without calling save_best
    let broken_read = MemoryHighScore {
        best: AtomicI64::new(0),
        fail_read: true,
        fail_write: false,
        writes: Mutex::new(Vec::new()),
    };
    assert_eq!(
        snake_engine::commit_high_score(snake_model::PlayerId(String::from("neo")), final_state.clone(), &broken_read),
        Err(snake_model::LeaderboardError::ReadFailed { reason: String::from("read_down") })
    );
    assert_eq!(broken_read.writes.lock().unwrap().len(), 0);

    // Write failure returns WriteFailed after attempting save_best
    let broken_write = MemoryHighScore {
        best: AtomicI64::new(0),
        fail_read: false,
        fail_write: true,
        writes: Mutex::new(Vec::new()),
    };
    assert_eq!(
        snake_engine::commit_high_score(snake_model::PlayerId(String::from("neo")), final_state, &broken_write),
        Err(snake_model::LeaderboardError::WriteFailed { reason: String::from("write_timeout") })
    );
    assert_eq!(broken_write.writes.lock().unwrap().len(), 1);

    // 3. Parallel Bot Arena (Greedy vs Cautious running concurrently on 2 OS threads!)
    let cmp = snake_replay::compare_bot_strategies(cfg, snake_model::Point { x: 9, y: 4 }, 2026, 120);
    assert!(snake_model::state_invariants_hold(cmp.greedy.final_state.clone()));
    assert!(snake_model::state_invariants_hold(cmp.cautious.final_state.clone()));
    assert!(cmp.greedy.foods_eaten >= 4);
    assert!(cmp.cautious.foods_eaten >= 4);
    assert!(cmp.greedy.dir_counts.len() >= 2);
    assert!(cmp.cautious.dir_counts.len() >= 2);

    println!(
        "SNAKE_NATIVE_RUST_OK greedy={} cautious={} winner={}",
        cmp.greedy.final_state.score, cmp.cautious.final_state.score, cmp.winner_label
    );
}
"#;

    fs::write(tmp.join("driver.rs"), driver).unwrap();
    let bin = tmp.join(if cfg!(windows) { "snake_driver.exe" } else { "snake_driver" });
    let comp = Command::new("rustc")
        .args(["--edition", "2021", "-O"])
        .arg(tmp.join("driver.rs"))
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("compile snake driver");
    if !comp.status.success() {
        let stderr = String::from_utf8_lossy(&comp.stderr).to_string();
        let _ = fs::remove_dir_all(&tmp);
        panic!("rustc snake driver compilation FAILED!\nSTDERR:\n{}", stderr);
    }

    let run = Command::new(&bin).output().expect("run snake driver");
    let stdout = String::from_utf8_lossy(&run.stdout).to_string();
    let stderr = String::from_utf8_lossy(&run.stderr).to_string();
    let _ = fs::remove_dir_all(&tmp);
    assert!(
        run.status.success() && stdout.contains("SNAKE_NATIVE_RUST_OK"),
        "Compiled snake_game execution FAILED!\nSTDOUT:\n{}\nSTDERR:\n{}",
        stdout,
        stderr
    );
}

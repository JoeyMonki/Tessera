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
fn ray_tracer_passes_tier1_tier2_proofs_tier3_fuzz_fmt_and_context_slicing() {
    let dir = example_path("examples/ray_tracer");
    let manifest = Manifest::load_from_dir(&dir).expect("load ray_tracer/tessera.toml");
    assert_eq!(manifest.name, "ray_tracer");
    assert!(manifest.emit_contracts);

    let src_root = manifest.resolve_src_path(&dir);
    let proj = Project::load(&src_root).expect("load ray_tracer project");
    assert_eq!(proj.modules.len(), 3);

    // Tier 1 + Tier 2 static verification across all 3 modules
    let check_rep = proj.check_all();
    assert!(
        !check_rep.has_errors(),
        "ray_tracer failed check_all:\n{:#?}",
        check_rep
            .modules
            .iter()
            .flat_map(|m| m.diagnostics.clone())
            .collect::<Vec<_>>()
    );
    assert!(check_rep.total_tiles() >= 65);

    // Tier 2 static proof certificates: every single division and `float_to_byte` ensures bound must be PROVEN
    let mut total_obligations = 0usize;
    let mut proven_obligations = 0usize;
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
            proven_obligations += 1;
        }
    }
    assert!(total_obligations >= 25, "Expected >= 25 proof obligations, got {}", total_obligations);
    assert_eq!(proven_obligations, total_obligations);

    // Tier 3 deterministic sandbox + mocks + effect traces + property fuzzing
    let test_rep = proj.test_all();
    assert!(
        !test_rep.has_errors(),
        "ray_tracer tests failed:\n{:#?}",
        test_rep
            .check
            .modules
            .iter()
            .flat_map(|m| m.diagnostics.clone())
            .collect::<Vec<_>>()
    );
    assert!(test_rep.passed_count() >= 20, "Expected >= 20 test cases/properties");
    assert_eq!(test_rep.failed_count(), 0);

    // Canonical formatter idempotence on all 3 modules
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
        .slice_context("rt.tracer::render_to_framebuffer")
        .expect("slice render_to_framebuffer");
    assert!(
        slice.slice_chars * 100 < slice.full_module_chars * 30,
        "Expected >70% context reduction, got {}/{}",
        slice.slice_chars,
        slice.full_module_chars
    );

    let tracer_idx = proj.module_index["rt.tracer"];
    let audit = render_audit_view(proj.modules[tracer_idx].module.as_ref().unwrap());
    assert!(audit.contains("@intent"));
    assert!(audit.contains("ensures("));
    assert!(audit.contains("implementation elided"));
}

#[test]
fn ray_tracer_compiles_zero_warnings_and_runs_parallel_native_rust_renderer() {
    let dir = example_path("examples/ray_tracer");
    let manifest = Manifest::load_from_dir(&dir).expect("load manifest");
    let proj = Project::load(&manifest.resolve_src_path(&dir)).expect("load ray_tracer");

    let tmp = std::env::temp_dir().join("tessera_ray_tracer_native_rust");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    proj.build_rust_dir_with_options(
        &tmp,
        RustEmitOptions {
            emit_contracts: true,
            standalone: false,
        },
    )
    .expect("build Rust crate for ray_tracer");

    // 1. Strict `-D warnings` library compilation check
    let rlib = tmp.join("libray_tracer.rlib");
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
        panic!("rustc -D warnings FAILED on ray_tracer crate!\nSTDERR:\n{}", stderr);
    }

    // 2. Compile and execute a native Rust driver testing geometry, optics, parallel 4-band rendering, and FrameBuffer effects
    let driver = r#"#![allow(unused_imports, dead_code)]
mod tessera_rt;
mod rt_math;
mod rt_scene;
mod rt_tracer;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

struct RecordingFrameBuffer {
    fail_on_row: Option<i64>,
    begin_calls: AtomicUsize,
    write_calls: AtomicUsize,
    finish_calls: AtomicUsize,
    rows: Mutex<Vec<String>>,
}

impl RecordingFrameBuffer {
    fn new(fail_on_row: Option<i64>) -> Self {
        Self {
            fail_on_row,
            begin_calls: AtomicUsize::new(0),
            write_calls: AtomicUsize::new(0),
            finish_calls: AtomicUsize::new(0),
            rows: Mutex::new(Vec::new()),
        }
    }
}

impl rt_tracer::FrameBufferEffect for RecordingFrameBuffer {
    fn begin_frame(&self, _width: i64, _height: i64) -> Result<(), String> {
        self.begin_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn write_row(&self, y: i64, row_ppm: String) -> Result<(), String> {
        self.write_calls.fetch_add(1, Ordering::SeqCst);
        if self.fail_on_row == Some(y) {
            return Err(String::from("io_err"));
        }
        self.rows.lock().unwrap().push(row_ppm);
        Ok(())
    }

    fn finish_frame(&self, _total_pixels: i64) -> Result<(), String> {
        self.finish_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

fn approx(a: f64, b: f64, eps: f64, label: &str) {
    assert!(
        a.is_finite() && (a - b).abs() <= eps,
        "FLOAT MISMATCH [{}]: got {}, expected {}",
        label,
        a,
        b
    );
}

fn main() {
    // Math & optics checks
    approx(rt_math::sqrt_approx(2.0), std::f64::consts::SQRT_2, 1e-8, "sqrt(2)");
    assert_eq!(rt_math::floor_int(-2.01), -3);
    assert_eq!(rt_math::floor_int(-2.0), -2);
    assert_eq!(rt_math::float_to_byte(0.5), 128);
    assert_eq!(rt_math::float_to_byte(2.5), 255);
    assert_eq!(rt_math::float_to_byte(-0.2), 0);

    let norm = rt_math::vec3_normalize(rt_math::Vec3 { x: 3.0, y: 4.0, z: 12.0 });
    approx(rt_math::vec3_len(norm), 1.0, 1e-8, "normalize(3,4,12)");

    // Scene intersection + shadow ray checks
    let scene = rt_scene::default_scene();
    let cam = rt_scene::default_camera(1.6);
    let center = rt_tracer::trace_ray(scene.clone(), rt_scene::camera_ray(cam.clone(), 0.5, 0.5), 4);
    assert!(center.hit && center.color.r > center.color.b);
    let sky = rt_tracer::trace_ray(scene.clone(), rt_scene::camera_ray(cam.clone(), 0.5, 0.95), 4);
    assert!(!sky.hit && sky.color.b > 0.3);

    // 4-band parallel render via FrameBufferEffect (runs across 4 OS threads via std::thread::scope!)
    let fb_ok = RecordingFrameBuffer::new(None);
    let stats = rt_tracer::render_to_framebuffer(scene.clone(), cam.clone(), 48, 30, 4, &fb_ok)
        .expect("48x30 parallel render must succeed");
    assert_eq!(stats.width, 48);
    assert_eq!(stats.height, 30);
    assert_eq!(stats.total_pixels, 1440);
    assert_eq!(stats.hit_pixels + stats.sky_pixels, 1440);
    assert!(stats.hit_pixels > 500 && stats.sky_pixels > 200);
    assert_eq!(fb_ok.begin_calls.load(Ordering::SeqCst), 1);
    assert_eq!(fb_ok.write_calls.load(Ordering::SeqCst), 30);
    assert_eq!(fb_ok.finish_calls.load(Ordering::SeqCst), 1);

    // Validate every emitted PPM RGB value is in 0..=255 and exact triplet count = 48*3 per row
    let rows = fb_ok.rows.lock().unwrap();
    assert_eq!(rows.len(), 30);
    for r in rows.iter() {
        let nums: Vec<i64> = r.split_whitespace().map(|s| s.parse::<i64>().unwrap()).collect();
        assert_eq!(nums.len(), 48 * 3);
        assert!(nums.iter().all(|&v| (0..=255).contains(&v)));
    }

    // Invalid inputs must abort before touching FrameBuffer
    let fb_unused = RecordingFrameBuffer::new(None);
    assert_eq!(
        rt_tracer::render_to_framebuffer(scene.clone(), cam.clone(), 0, 10, 3, &fb_unused),
        Err(rt_tracer::RenderError::InvalidDimensions { width: 0, height: 10 })
    );
    assert_eq!(
        rt_tracer::render_to_framebuffer(scene.clone(), cam.clone(), 8, 8, -2, &fb_unused),
        Err(rt_tracer::RenderError::InvalidDepth { depth: -2 })
    );
    assert_eq!(fb_unused.begin_calls.load(Ordering::SeqCst), 0);
    assert_eq!(fb_unused.write_calls.load(Ordering::SeqCst), 0);
    assert_eq!(fb_unused.finish_calls.load(Ordering::SeqCst), 0);

    // Mid-frame sink error stops streaming and never calls finish_frame
    let fb_fail = RecordingFrameBuffer::new(Some(4));
    assert_eq!(
        rt_tracer::render_to_framebuffer(scene, cam, 12, 8, 2, &fb_fail),
        Err(rt_tracer::RenderError::SinkFailed { reason: String::from("io_err") })
    );
    assert_eq!(fb_fail.begin_calls.load(Ordering::SeqCst), 1);
    assert_eq!(fb_fail.write_calls.load(Ordering::SeqCst), 5);
    assert_eq!(fb_fail.finish_calls.load(Ordering::SeqCst), 0);

    // ASCII preview sanity
    let art = rt_tracer::render_ascii_preview(24, 12, 3);
    let art_lines: Vec<&str> = art.lines().collect();
    assert_eq!(art_lines.len(), 12);
    assert!(art_lines.iter().all(|l| l.len() == 24));

    println!("RAY_TRACER_NATIVE_RUST_OK");
}
"#;

    fs::write(tmp.join("driver.rs"), driver).unwrap();
    let bin = tmp.join(if cfg!(windows) { "rt_driver.exe" } else { "rt_driver" });
    let comp = Command::new("rustc")
        .args(["--edition", "2021", "-O"])
        .arg(tmp.join("driver.rs"))
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("compile ray_tracer driver");
    if !comp.status.success() {
        let stderr = String::from_utf8_lossy(&comp.stderr).to_string();
        let _ = fs::remove_dir_all(&tmp);
        panic!("rustc driver compilation FAILED!\nSTDERR:\n{}", stderr);
    }

    let run = Command::new(&bin).output().expect("run ray_tracer driver");
    let stdout = String::from_utf8_lossy(&run.stdout).to_string();
    let stderr = String::from_utf8_lossy(&run.stderr).to_string();
    let _ = fs::remove_dir_all(&tmp);
    assert!(
        run.status.success() && stdout.contains("RAY_TRACER_NATIVE_RUST_OK"),
        "Compiled ray_tracer execution FAILED!\nSTDOUT:\n{}\nSTDERR:\n{}",
        stdout,
        stderr
    );
}

#[test]
fn private_helper_still_blocked_from_cross_module_import_while_pub_caller_works() {
    let tmp = std::env::temp_dir().join("tessera_private_helper_visibility");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    fs::write(
        tmp.join("a.tsr"),
        "module vis.a\n\nfn secret_double(x: Int) -> Int {\n  return x * 2\n}\n\npub fn public_quad(x: Int) -> Int {\n  return secret_double(x) * 2\n}\n",
    )
    .unwrap();
    fs::write(
        tmp.join("b.tsr"),
        "module vis.b\n\nimport vis.a.{ secret_double }\n\npub fn bad(x: Int) -> Int {\n  return secret_double(x)\n}\n",
    )
    .unwrap();

    let proj = Project::load(&tmp).expect("load visibility test project");
    let rep = proj.check_all();
    assert!(rep.has_errors(), "Importing private helper must still fail static check");
    assert!(
        rep.modules
            .iter()
            .flat_map(|m| &m.diagnostics)
            .any(|d| d.code == "E0210_PRIVATE_SYMBOL"),
        "Expected E0210_PRIVATE_SYMBOL when importing private helper"
    );

    let _ = fs::remove_dir_all(&tmp);
}

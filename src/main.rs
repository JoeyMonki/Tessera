use std::env;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process;
use std::time::Instant;

use tessera::codegen_rust::{emit_rust_with_concurrency, ConcurrencyMode, RustEmitOptions};
use tessera::codegen_wasm::WasmBuildOptions;
use tessera::checker::ImportedSymbols;
use tessera::context::{render_audit_view, render_slice_human, render_slice_json};
use tessera::editor::{
    add_test_to_tile_in_file, delete_tile_in_file, edit_tile_in_file, rename_symbol_in_project,
    replace_tile_core_in_file, EditOptions,
};
use tessera::fmt::format_module;
use tessera::gbnf::{export_ebnf, export_gbnf};
use tessera::json::JsonValue;
use tessera::lsp::run_lsp_stdio;
use tessera::manifest::{init_project, Manifest};
use tessera::mcp::run_mcp_stdio;
use tessera::project::{render_project_check_json, Project};
use tessera::prover::prove_module_with_imports;
use tessera::check_source;

fn print_usage() {
    eprintln!(
        "Tessera v1.0 — An AI-First Programming Language, Verifier, LSP & MCP Toolchain\n\n\
         USAGE:\n\
         \x20 tessera init        <dir> [--name <pkg>]\n\
         \x20 tessera check       <file|dir> [--format human|json]\n\
         \x20 tessera test        <file|dir> [--format human|json]\n\
         \x20 tessera prove       <file|dir> [--format human|json]\n\
         \x20 tessera index       <file|dir> [--write]\n\
         \x20 tessera context     <file|dir> <symbol|mod::sym> [--format human|json]\n\
         \x20 tessera audit       <file|dir>\n\
         \x20 tessera edit        <file.tsr> <tile> (--source <code> | --file <snip.tsr>) [--project <dir>] [--expected-shell <h>] [--expected-core <h>] [--force]\n\
         \x20 tessera edit-core   <file.tsr> <tile> (--source <body> | --file <snip.tsr>) [--project <dir>] [--expected-shell <h>] [--expected-core <h>] [--force]\n\
         \x20 tessera add-test    <file.tsr> <tile> (--source <test> | --file <snip.tsr>) [--project <dir>] [--force]\n\
         \x20 tessera rename      <dir> <symbol|mod::sym> <new_name> [--force]\n\
         \x20 tessera delete-tile <file.tsr> <tile> [--project <dir>] [--force]\n\
         \x20 tessera fmt         <file.tsr> [--write]\n\
         \x20 tessera build       <file|dir> [--target rust|wasm] [--concurrency threads|sequential|async] [-o <out.rs|out_dir>] [--contracts] [--allow-todo]\n\
         \x20 tessera grammar     [--format gbnf|ebnf]\n\
         \x20 tessera bench       <file|dir>\n\
         \x20 tessera lsp         [--root <dir>]\n\
         \x20 tessera mcp         [--root <dir>]"
    );
}

fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    for i in 0..args.len() {
        if args[i] == flag {
            return args.get(i + 1).map(|s| s.as_str());
        }
    }
    None
}

fn read_snippet_arg(args: &[String]) -> String {
    if let Some(s) = flag_value(args, "--source") {
        s.to_string()
    } else if let Some(fp) = flag_value(args, "--file") {
        match fs::read_to_string(fp) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: failed to read `{}`: {}", fp, e);
                process::exit(2);
            }
        }
    } else {
        let mut buf = String::new();
        if let Err(e) = io::stdin().read_to_string(&mut buf) {
            eprintln!("error: failed to read snippet from stdin: {}", e);
            process::exit(2);
        }
        buf
    }
}

fn load_project_or_exit(path: &str) -> Project {
    let p = Path::new(path);
    let resolved = if p.is_dir() {
        if let Some(manifest) = Manifest::load_from_dir(p) {
            manifest.resolve_src_path(p)
        } else {
            p.to_path_buf()
        }
    } else {
        p.to_path_buf()
    };
    match Project::load(&resolved) {
        Ok(proj) => proj,
        Err(e) => {
            eprintln!("error: {}", e);
            process::exit(2);
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        print_usage();
        return;
    }

    match args[0].as_str() {
        "init" => {
            let Some(dir) = args.get(1) else {
                print_usage();
                process::exit(2);
            };
            let name = flag_value(&args[2..], "--name");
            match init_project(Path::new(dir), name) {
                Ok(files) => {
                    println!("Initialized Tessera v1.0 project in `{}`:", dir);
                    for f in files {
                        println!("  created {}", f.display());
                    }
                }
                Err(e) => {
                    eprintln!("error: {}", e);
                    process::exit(1);
                }
            }
        }
        "check" => {
            let Some(path) = args.get(1) else {
                print_usage();
                process::exit(2);
            };
            let format = flag_value(&args[2..], "--format").unwrap_or("human");
            let proj = load_project_or_exit(path);
            let report = proj.check_all();
            if format == "json" {
                print!("{}", render_project_check_json(&report));
            } else if !report.has_errors() && report.total_diagnostics() == 0 {
                println!(
                    "OK: `{}` passed Tier 1 + Tier 2 static verification ({} module(s), {} tile(s)).",
                    path,
                    report.modules.len(),
                    report.total_tiles()
                );
            } else {
                for m in &report.modules {
                    for d in &m.diagnostics {
                        eprintln!("{}", d.render_human(&m.source));
                    }
                }
                if !report.has_errors() {
                    println!(
                        "OK (with {} warning(s)): `{}` passed Tier 1 + Tier 2 static verification ({} module(s), {} tile(s)).",
                        report.total_diagnostics(),
                        path,
                        report.modules.len(),
                        report.total_tiles()
                    );
                }
            }
            if report.has_errors() {
                process::exit(1);
            }
        }
        "test" => {
            let Some(path) = args.get(1) else {
                print_usage();
                process::exit(2);
            };
            let format = flag_value(&args[2..], "--format").unwrap_or("human");
            let proj = load_project_or_exit(path);
            let report = proj.test_all();
            if format == "json" {
                print!("{}", render_project_check_json(&report.check));
            } else {
                for r in &report.results {
                    let badge = if r.passed { "PASS" } else { "FAIL" };
                    if r.kind == "property" {
                        println!(
                            "[{}] {} :: property {:?} ({} iterations)",
                            badge, r.tile, r.name, r.iterations
                        );
                    } else {
                        println!("[{}] {} :: case {:?}", badge, r.tile, r.name);
                    }
                }
                println!(
                    "\nSummary: {} passed, {} failed across {} module(s).",
                    report.passed_count(),
                    report.failed_count(),
                    report.check.modules.len()
                );
                for m in &report.check.modules {
                    for d in &m.diagnostics {
                        eprintln!("\n{}", d.render_human(&m.source));
                    }
                }
            }
            if report.has_errors() {
                process::exit(1);
            }
        }
        "prove" => {
            let Some(path) = args.get(1) else {
                print_usage();
                process::exit(2);
            };
            let format = flag_value(&args[2..], "--format").unwrap_or("human");
            let proj = load_project_or_exit(path);
            let mut obligations = Vec::new();
            let mut has_falsified = false;
            for (idx, lm) in proj.modules.iter().enumerate() {
                if let Some(m) = &lm.module {
                    let (imports, _) = proj.resolve_explicit_imports(idx);
                    let rep = prove_module_with_imports(m, &imports);
                    if !rep.diagnostics.is_empty() {
                        has_falsified = true;
                    }
                    obligations.extend(rep.obligations);
                }
            }
            if format == "json" {
                let arr: Vec<JsonValue> = obligations
                    .iter()
                    .map(|o| {
                        JsonValue::obj(vec![
                            ("tile", JsonValue::String(o.tile.clone())),
                            ("kind", JsonValue::String(o.kind.into())),
                            ("status", JsonValue::String(o.status.label().into())),
                            ("description", JsonValue::String(o.description.clone())),
                            ("detail", JsonValue::String(o.detail.clone())),
                        ])
                    })
                    .collect();
                print!(
                    "{}",
                    JsonValue::obj(vec![
                        ("status", JsonValue::String(if has_falsified { "failed" } else { "ok" }.into())),
                        ("obligations", JsonValue::Array(arr)),
                    ])
                    .to_pretty_string()
                );
            } else {
                println!("=== TESSERA TIER-2 STATIC PROOF CERTIFICATES ===");
                if obligations.is_empty() {
                    println!("No numeric/division proof obligations found in `{}`.", path);
                }
                for o in &obligations {
                    println!(
                        "[{:<15}] {} :: {} ({})",
                        o.status.label(),
                        o.tile,
                        o.description,
                        o.detail
                    );
                }
            }
            if has_falsified {
                process::exit(1);
            }
        }
        "index" => {
            let Some(path) = args.get(1) else {
                print_usage();
                process::exit(2);
            };
            let write = args.iter().any(|a| a == "--write");
            let proj = load_project_or_exit(path);
            if write {
                match proj.write_graph_index() {
                    Ok(out) => println!(
                        "Indexed {} module(s) -> `{}`",
                        proj.modules.len(),
                        out.display()
                    ),
                    Err(e) => {
                        eprintln!("error: {}", e);
                        process::exit(1);
                    }
                }
            } else {
                print!("{}", proj.build_graph_json().to_pretty_string());
            }
        }
        "context" => {
            let (Some(path), Some(symbol)) = (args.get(1), args.get(2)) else {
                print_usage();
                process::exit(2);
            };
            let format = flag_value(&args[3..], "--format").unwrap_or("human");
            let proj = load_project_or_exit(path);
            match proj.slice_context(symbol) {
                Some(slice) => {
                    if format == "json" {
                        print!("{}", render_slice_json(&slice));
                    } else {
                        print!("{}", render_slice_human(&slice));
                    }
                }
                None => {
                    eprintln!("error: tile `{}` not found in `{}`.", symbol, path);
                    process::exit(1);
                }
            }
        }
        "audit" => {
            let Some(path) = args.get(1) else {
                print_usage();
                process::exit(2);
            };
            let proj = load_project_or_exit(path);
            let check = proj.check_all();
            if check.has_errors() {
                for m in &check.modules {
                    for d in &m.diagnostics {
                        eprintln!("{}", d.render_human(&m.source));
                    }
                }
                process::exit(1);
            }
            for lm in &proj.modules {
                if let Some(m) = &lm.module {
                    println!("{}", render_audit_view(m));
                }
            }
        }
        "edit" => {
            let (Some(file), Some(tile_name)) = (args.get(1), args.get(2)) else {
                print_usage();
                process::exit(2);
            };
            let new_source = if let Some(s) = flag_value(&args[3..], "--source") {
                s.to_string()
            } else if let Some(fp) = flag_value(&args[3..], "--file") {
                match fs::read_to_string(fp) {
                    Ok(s) => s,
                    Err(e) => {
                        eprintln!("error: failed to read `{}`: {}", fp, e);
                        process::exit(2);
                    }
                }
            } else {
                let mut buf = String::new();
                if let Err(e) = io::stdin().read_to_string(&mut buf) {
                    eprintln!("error: failed to read snippet from stdin: {}", e);
                    process::exit(2);
                }
                buf
            };
            let force = args.iter().any(|a| a == "--force");
            let proj_root = flag_value(&args[3..], "--project").map(PathBuf::from);
            let opts = EditOptions {
                allow_add: true,
                atomic: !force,
                run_tests: true,
                expected_shell_hash: flag_value(&args[3..], "--expected-shell").map(|s| s.to_string()),
                expected_core_hash: flag_value(&args[3..], "--expected-core").map(|s| s.to_string()),
            };
            match edit_tile_in_file(
                Path::new(file),
                tile_name,
                &new_source,
                proj_root.as_deref(),
                opts,
            ) {
                Ok(outcome) => {
                    print!("{}", outcome.to_json().to_pretty_string());
                    if !outcome.applied {
                        process::exit(1);
                    }
                }
                Err(e) => {
                    eprintln!("error: {}", e);
                    process::exit(1);
                }
            }
        }
        "edit-core" => {
            let (Some(file), Some(tile_name)) = (args.get(1), args.get(2)) else {
                print_usage();
                process::exit(2);
            };
            let new_body = read_snippet_arg(&args[3..]);
            let force = args.iter().any(|a| a == "--force");
            let proj_root = flag_value(&args[3..], "--project").map(PathBuf::from);
            let opts = EditOptions {
                allow_add: false,
                atomic: !force,
                run_tests: true,
                expected_shell_hash: flag_value(&args[3..], "--expected-shell").map(|s| s.to_string()),
                expected_core_hash: flag_value(&args[3..], "--expected-core").map(|s| s.to_string()),
            };
            match replace_tile_core_in_file(
                Path::new(file),
                tile_name,
                &new_body,
                proj_root.as_deref(),
                opts,
            ) {
                Ok(outcome) => {
                    print!("{}", outcome.to_json().to_pretty_string());
                    if !outcome.applied {
                        process::exit(1);
                    }
                }
                Err(e) => {
                    eprintln!("error: {}", e);
                    process::exit(1);
                }
            }
        }
        "add-test" => {
            let (Some(file), Some(tile_name)) = (args.get(1), args.get(2)) else {
                print_usage();
                process::exit(2);
            };
            let test_snip = read_snippet_arg(&args[3..]);
            let force = args.iter().any(|a| a == "--force");
            let proj_root = flag_value(&args[3..], "--project").map(PathBuf::from);
            let opts = EditOptions {
                allow_add: false,
                atomic: !force,
                run_tests: true,
                expected_shell_hash: flag_value(&args[3..], "--expected-shell").map(|s| s.to_string()),
                expected_core_hash: flag_value(&args[3..], "--expected-core").map(|s| s.to_string()),
            };
            match add_test_to_tile_in_file(
                Path::new(file),
                tile_name,
                &test_snip,
                proj_root.as_deref(),
                opts,
            ) {
                Ok(outcome) => {
                    print!("{}", outcome.to_json().to_pretty_string());
                    if !outcome.applied {
                        process::exit(1);
                    }
                }
                Err(e) => {
                    eprintln!("error: {}", e);
                    process::exit(1);
                }
            }
        }
        "rename" => {
            let (Some(dir), Some(symbol), Some(new_name)) = (args.get(1), args.get(2), args.get(3))
            else {
                print_usage();
                process::exit(2);
            };
            let force = args.iter().any(|a| a == "--force");
            let p = Path::new(dir);
            let root = if p.is_dir() {
                if let Some(m) = Manifest::load_from_dir(p) {
                    m.resolve_src_path(p)
                } else {
                    p.to_path_buf()
                }
            } else {
                p.to_path_buf()
            };
            match rename_symbol_in_project(&root, symbol, new_name, true, !force) {
                Ok(outcome) => {
                    print!("{}", outcome.to_json().to_pretty_string());
                    if !outcome.applied {
                        process::exit(1);
                    }
                }
                Err(e) => {
                    eprintln!("error: {}", e);
                    process::exit(1);
                }
            }
        }
        "delete-tile" => {
            let (Some(file), Some(tile_name)) = (args.get(1), args.get(2)) else {
                print_usage();
                process::exit(2);
            };
            let force = args.iter().any(|a| a == "--force");
            let proj_root = flag_value(&args[3..], "--project").map(PathBuf::from);
            match delete_tile_in_file(Path::new(file), tile_name, proj_root.as_deref(), force) {
                Ok(json) => {
                    let deleted = json.get("deleted").and_then(|v| v.as_bool()).unwrap_or(false);
                    print!("{}", json.to_pretty_string());
                    if !deleted {
                        process::exit(1);
                    }
                }
                Err(e) => {
                    eprintln!("error: {}", e);
                    process::exit(1);
                }
            }
        }
        "fmt" => {
            let Some(path) = args.get(1) else {
                print_usage();
                process::exit(2);
            };
            let write_in_place = args.iter().any(|a| a == "--write");
            let src = match fs::read_to_string(path) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("error: failed to read `{}`: {}", path, e);
                    process::exit(2);
                }
            };
            let outcome = check_source(path, src);
            let Some(module) = outcome.module else {
                for d in &outcome.diagnostics {
                    eprintln!("{}", d.render_human(&outcome.source));
                }
                process::exit(1);
            };
            let formatted = format_module(&module);
            if write_in_place {
                if let Err(e) = fs::write(path, formatted) {
                    eprintln!("error: failed to write `{}`: {}", path, e);
                    process::exit(2);
                }
                println!("Formatted `{}` in canonical Tessera form.", path);
            } else {
                print!("{}", formatted);
            }
        }
        "build" => {
            let Some(path) = args.get(1) else {
                print_usage();
                process::exit(2);
            };
            let out_opt = flag_value(&args[2..], "-o");
            let p = Path::new(path);
            let manifest = if p.is_dir() {
                Manifest::load_from_dir(p)
            } else {
                None
            };
            let target = flag_value(&args[2..], "--target")
                .or_else(|| manifest.as_ref().map(|m| m.target.as_str()))
                .unwrap_or("rust");
            if !matches!(target, "rust" | "rs" | "wasm") {
                eprintln!(
                    "error: unsupported build target `{}` (supported: `rust`, `wasm`).",
                    target
                );
                process::exit(2);
            }
            let emit_contracts = args.iter().any(|a| a == "--contracts")
                || manifest.as_ref().is_some_and(|m| m.emit_contracts);
            let allow_todo = args.iter().any(|a| a == "--allow-todo");
            let concurrency = match flag_value(&args[2..], "--concurrency").unwrap_or("threads") {
                "threads" | "os" => ConcurrencyMode::Threads,
                "sequential" | "seq" => ConcurrencyMode::Sequential,
                "async" => ConcurrencyMode::Async,
                other => {
                    eprintln!(
                        "error: unsupported `--concurrency` mode `{}` (use `threads`, `sequential`, or `async`).",
                        other
                    );
                    process::exit(2);
                }
            };
            let proj = load_project_or_exit(path);
            let check = proj.check_all();
            if check.has_errors() {
                for m in &check.modules {
                    for d in &m.diagnostics {
                        eprintln!("{}", d.render_human(&m.source));
                    }
                }
                process::exit(1);
            }
            let stubs = proj.stub_tiles();
            if !allow_todo && !stubs.is_empty() {
                eprintln!(
                    "error: cannot build production artifact while {} `todo` stub tile(s) remain:\n  - {}\nPass `--allow-todo` to emit stubbed code anyway.",
                    stubs.len(),
                    stubs.join("\n  - ")
                );
                process::exit(1);
            }
            if target == "wasm" {
                let pkg_name = manifest
                    .as_ref()
                    .map(|m| m.name.clone())
                    .or_else(|| {
                        p.file_stem()
                            .and_then(|s| s.to_str())
                            .map(|s| s.to_string())
                    })
                    .unwrap_or_else(|| "tessera_app".to_string());
                let default_out = if p.is_dir() {
                    manifest
                        .as_ref()
                        .map(|m| p.join(format!("{}_wasm", m.out_dir)))
                        .unwrap_or_else(|| p.join("dist_wasm"))
                } else {
                    PathBuf::from("dist_wasm")
                };
                let out_dir = out_opt.map(PathBuf::from).unwrap_or(default_out);
                let wopts = WasmBuildOptions {
                    emit_contracts,
                    package_name: pkg_name,
                    opt_level: "3".to_string(),
                };
                match proj.build_wasm_dir_with_options(&out_dir, &wopts) {
                    Ok(rep) => {
                        println!(
                            "Built WebAssembly module -> `{}` ({:.1} KB, {} exported fn(s))",
                            rep.wasm_path.display(),
                            rep.wasm_bytes as f64 / 1024.0,
                            rep.exported_functions.len()
                        );
                        println!("Built JS ES module bridge -> `{}`", rep.js_bridge_path.display());
                        println!("Built file:// inline bundle -> `{}`", rep.inline_js_path.display());
                    }
                    Err(e) => {
                        eprintln!("error: {}", e);
                        process::exit(1);
                    }
                }
            } else if p.is_dir() {
                let opts = RustEmitOptions {
                    emit_contracts,
                    standalone: false,
                };
                let default_out = manifest
                    .as_ref()
                    .map(|m| p.join(&m.out_dir))
                    .unwrap_or_else(|| PathBuf::from("dist"));
                let out_dir = out_opt.map(PathBuf::from).unwrap_or(default_out);
                match proj.build_rust_dir_with_concurrency(&out_dir, opts, concurrency) {
                    Ok(files) => {
                        for f in files {
                            println!("Built Rust module -> `{}`", f.display());
                        }
                    }
                    Err(e) => {
                        eprintln!("error: {}", e);
                        process::exit(1);
                    }
                }
            } else if let Some(m) = proj.modules.first().and_then(|lm| lm.module.as_ref()) {
                let opts = RustEmitOptions {
                    emit_contracts,
                    standalone: true,
                };
                let rs = emit_rust_with_concurrency(m, &ImportedSymbols::default(), opts, concurrency);
                if let Some(op) = out_opt {
                    if let Err(e) = fs::write(op, rs) {
                        eprintln!("error: failed to write `{}`: {}", op, e);
                        process::exit(2);
                    }
                    println!("Built Rust target -> `{}`", op);
                } else {
                    print!("{}", rs);
                }
            }
        }
        "grammar" => {
            let format = flag_value(&args[1..], "--format").unwrap_or("gbnf");
            match format {
                "gbnf" => print!("{}", export_gbnf()),
                "ebnf" => print!("{}", export_ebnf()),
                other => {
                    eprintln!("error: unknown grammar format `{}` (use `gbnf` or `ebnf`).", other);
                    process::exit(2);
                }
            }
        }
        "bench" => {
            let Some(path) = args.get(1) else {
                print_usage();
                process::exit(2);
            };
            let t0 = Instant::now();
            let proj = load_project_or_exit(path);
            let load_ms = t0.elapsed().as_secs_f64() * 1000.0;

            let t1 = Instant::now();
            let check = proj.check_all();
            let check_ms = t1.elapsed().as_secs_f64() * 1000.0;

            let t2 = Instant::now();
            let test_rep = proj.test_all();
            let test_ms = t2.elapsed().as_secs_f64() * 1000.0;

            let mut fn_savings = Vec::new();
            for lm in &proj.modules {
                if let Some(m) = &lm.module {
                    for tile in &m.tiles {
                        if matches!(tile.kind, tessera::ast::TileKind::Fn(_)) {
                            let q = format!("{}::{}", lm.module_name, tile.name());
                            if let Some(s) = proj.slice_context(&q) {
                                let saved_pct = if s.full_module_chars > 0 {
                                    (1.0 - s.slice_chars as f64 / s.full_module_chars as f64) * 100.0
                                } else {
                                    0.0
                                };
                                fn_savings.push((q, s.slice_chars, s.full_module_chars, saved_pct));
                            }
                        }
                    }
                }
            }

            println!("=== TESSERA BENCHMARK: `{}` ===", path);
            println!(
                "Modules: {} | Tiles: {} | Tests: {} passed, {} failed",
                proj.modules.len(),
                check.total_tiles(),
                test_rep.passed_count(),
                test_rep.failed_count()
            );
            println!(
                "Latency: load+parse {:.2} ms | Tier1+Tier2 check {:.2} ms | Tier3 sandbox+fuzz {:.2} ms",
                load_ms, check_ms, test_ms
            );
            if !fn_savings.is_empty() {
                println!("\nContext Slicing Savings (vs feeding full project to LLM):");
                for (name, slice_c, full_c, pct) in &fn_savings {
                    println!(
                        "  {:40} {:5} / {:5} chars (saves {:5.1}%)",
                        name, slice_c, full_c, pct
                    );
                }
                let avg: f64 =
                    fn_savings.iter().map(|x| x.3).sum::<f64>() / fn_savings.len() as f64;
                println!("  Average context reduction: {:.1}%", avg);
            }
        }
        "lsp" => {
            let root = flag_value(&args[1..], "--root").map(PathBuf::from);
            if let Err(e) = run_lsp_stdio(root) {
                eprintln!("LSP server error: {}", e);
                process::exit(1);
            }
        }
        "mcp" => {
            let root = flag_value(&args[1..], "--root")
                .map(PathBuf::from)
                .unwrap_or_else(|| env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            if let Err(e) = run_mcp_stdio(root) {
                eprintln!("MCP server error: {}", e);
                process::exit(1);
            }
        }
        other => {
            eprintln!("error: unknown subcommand `{}`.\n", other);
            print_usage();
            process::exit(2);
        }
    }
}

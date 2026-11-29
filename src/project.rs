use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::ast::*;
use crate::checker::{check_module_with_imports, ImportedSymbols};
use crate::codegen_rust::{
    emit_rust_runtime, emit_rust_with_options, rust_module_ident, RustEmitOptions,
};
use crate::context::{build_tile_index, ContextSlice, TileSummary};
use crate::diagnostic::{Diagnostic, Severity};
use crate::eval::{run_module_tests_with_imports, TestCaseResult};
use crate::fmt::{format_module, format_tile, format_tile_shell};
use crate::json::JsonValue;
use crate::lexer;
use crate::parser;
use crate::span::SourceFile;

#[derive(Debug, Clone)]
pub struct LoadedModule {
    pub file_path: PathBuf,
    pub source: SourceFile,
    pub module_name: String,
    pub module: Option<ModuleFile>,
    pub parse_diagnostics: Vec<Diagnostic>,
}

pub struct Project {
    pub root: PathBuf,
    pub modules: Vec<LoadedModule>,
    pub module_index: HashMap<String, usize>,
}

pub struct ModuleCheckResult {
    pub file_path: PathBuf,
    pub module_name: String,
    pub source: SourceFile,
    pub tile_count: usize,
    pub diagnostics: Vec<Diagnostic>,
}

pub struct ProjectCheckReport {
    pub modules: Vec<ModuleCheckResult>,
}

impl ProjectCheckReport {
    pub fn has_errors(&self) -> bool {
        self.modules.iter().any(|m| {
            m.diagnostics
                .iter()
                .any(|d| d.severity == Severity::Error)
        })
    }

    pub fn total_tiles(&self) -> usize {
        self.modules.iter().map(|m| m.tile_count).sum()
    }

    pub fn total_diagnostics(&self) -> usize {
        self.modules.iter().map(|m| m.diagnostics.len()).sum()
    }
}

pub struct ProjectTestReport {
    pub check: ProjectCheckReport,
    pub results: Vec<TestCaseResult>,
}

impl ProjectTestReport {
    pub fn has_errors(&self) -> bool {
        self.check.has_errors() || self.results.iter().any(|r| !r.passed)
    }

    pub fn passed_count(&self) -> usize {
        self.results.iter().filter(|r| r.passed).count()
    }

    pub fn failed_count(&self) -> usize {
        self.results.iter().filter(|r| !r.passed).count()
    }
}

impl Project {
    pub fn load(path: &Path) -> Result<Self, String> {
        let mut files = Vec::new();
        if path.is_file() {
            files.push(path.to_path_buf());
        } else if path.is_dir() {
            collect_tsr_files(path, &mut files)?;
            files.sort();
        } else {
            return Err(format!("Path `{}` does not exist.", path.display()));
        }

        let root = if path.is_dir() {
            path.to_path_buf()
        } else {
            path.parent().unwrap_or_else(|| Path::new(".")).to_path_buf()
        };

        let mut modules = Vec::new();
        let mut module_index = HashMap::new();

        for fp in files {
            let text = fs::read_to_string(&fp)
                .map_err(|e| format!("Failed to read `{}`: {}", fp.display(), e))?;
            let display_name = fp.to_string_lossy().to_string();
            let source = SourceFile::new(display_name, text);
            let (tokens, mut diags) = lexer::lex(&source.source);
            let (parsed, parse_diags) = parser::parse(&tokens);
            diags.extend(parse_diags);

            let mod_name = parsed
                .as_ref()
                .map(|m| m.module_path.join("."))
                .unwrap_or_else(|| fp.file_stem().unwrap_or_default().to_string_lossy().to_string());

            let idx = modules.len();
            module_index.entry(mod_name.clone()).or_insert(idx);
            modules.push(LoadedModule {
                file_path: fp,
                source,
                module_name: mod_name,
                module: parsed,
                parse_diagnostics: diags,
            });
        }

        Ok(Self {
            root,
            modules,
            module_index,
        })
    }

    /// Resolve explicit imports for a single module with strict `pub` visibility checking.
    pub fn resolve_explicit_imports(
        &self,
        mod_idx: usize,
    ) -> (ImportedSymbols<'_>, Vec<Diagnostic>) {
        let mut imported = ImportedSymbols::default();
        let mut diags = Vec::new();
        let lm = &self.modules[mod_idx];
        let Some(m) = &lm.module else {
            return (imported, diags);
        };

        for imp in &m.imports {
            let target_name = imp.path.join(".");
            let Some(&target_idx) = self.module_index.get(&target_name) else {
                let known: Vec<&str> = self
                    .modules
                    .iter()
                    .map(|x| x.module_name.as_str())
                    .collect();
                diags.push(
                    Diagnostic::error(
                        "E0211_UNKNOWN_MODULE",
                        imp.span,
                        format!("Cannot import unknown module `{}`.", target_name),
                    )
                    .with_expected_found(format!("one of [{}]", known.join(", ")), target_name)
                    .with_fix("Create a `.tsr` file with matching `module ...` header in the project."),
                );
                continue;
            };
            let Some(target_mod) = &self.modules[target_idx].module else {
                continue;
            };

            let exported_names: Vec<&str> = target_mod
                .tiles
                .iter()
                .filter(|t| t.is_pub)
                .map(|t| t.name())
                .collect();

            for sym in &imp.symbols {
                match target_mod.tiles.iter().find(|t| t.name() == sym) {
                    None => {
                        diags.push(
                            Diagnostic::error(
                                "E0212_UNKNOWN_IMPORT_SYMBOL",
                                imp.span,
                                format!("Module `{}` has no symbol `{}`.", target_name, sym),
                            )
                            .with_expected_found(
                                format!("exported symbols [{}]", exported_names.join(", ")),
                                sym,
                            ),
                        );
                    }
                    Some(tile) if !tile.is_pub => {
                        diags.push(
                            Diagnostic::error(
                                "E0210_PRIVATE_SYMBOL",
                                imp.span,
                                format!(
                                    "Symbol `{}` in module `{}` is private and cannot be imported.",
                                    sym, target_name
                                ),
                            )
                            .with_fix(format!(
                                "Add `pub` before `{}` in module `{}`.",
                                sym, target_name
                            )),
                        );
                    }
                    Some(tile) => match &tile.kind {
                        TileKind::Type(t) => {
                            imported.types.insert(t.name.clone(), t);
                        }
                        TileKind::Effect(e) => {
                            imported.effects.insert(e.name.clone(), e);
                        }
                        TileKind::Fn(f) => {
                            imported.fns.insert(f.name.clone(), f);
                        }
                    },
                }
            }
        }

        (imported, diags)
    }

    /// Collect all transitive public symbols for sandbox runtime execution across modules.
    pub fn collect_runtime_imports(&self, mod_idx: usize) -> ImportedSymbols<'_> {
        let mut all = ImportedSymbols::default();
        let mut visited = HashSet::new();
        let mut stack = vec![mod_idx];
        while let Some(cur) = stack.pop() {
            if !visited.insert(cur) {
                continue;
            }
            if let Some(m) = &self.modules[cur].module {
                if cur != mod_idx {
                    for tile in &m.tiles {
                        if !tile.is_pub {
                            continue;
                        }
                        match &tile.kind {
                            TileKind::Type(t) => {
                                all.types.entry(t.name.clone()).or_insert(t);
                            }
                            TileKind::Effect(e) => {
                                all.effects.entry(e.name.clone()).or_insert(e);
                            }
                            TileKind::Fn(f) => {
                                all.fns.entry(f.name.clone()).or_insert(f);
                            }
                        }
                    }
                }
                for imp in &m.imports {
                    let target = imp.path.join(".");
                    if let Some(&tidx) = self.module_index.get(&target) {
                        stack.push(tidx);
                    }
                }
            }
        }
        all
    }

    /// Detect module-level import cycles.
    fn detect_import_cycles(&self) -> HashMap<usize, Diagnostic> {
        let mut cycle_diags = HashMap::new();
        let mut state: HashMap<usize, u8> = HashMap::new(); // 0=unvisited, 1=visiting, 2=done
        let mut path_stack: Vec<usize> = Vec::new();

        for i in 0..self.modules.len() {
            if state.get(&i).copied().unwrap_or(0) == 0 {
                self.dfs_cycle(i, &mut state, &mut path_stack, &mut cycle_diags);
            }
        }
        cycle_diags
    }

    fn dfs_cycle(
        &self,
        u: usize,
        state: &mut HashMap<usize, u8>,
        stack: &mut Vec<usize>,
        out: &mut HashMap<usize, Diagnostic>,
    ) {
        state.insert(u, 1);
        stack.push(u);
        if let Some(m) = &self.modules[u].module {
            for imp in &m.imports {
                let target = imp.path.join(".");
                if let Some(&v) = self.module_index.get(&target) {
                    match state.get(&v).copied().unwrap_or(0) {
                        1 => {
                            let cycle_start = stack.iter().position(|&x| x == v).unwrap_or(0);
                            let mut names: Vec<&str> = stack[cycle_start..]
                                .iter()
                                .map(|&idx| self.modules[idx].module_name.as_str())
                                .collect();
                            names.push(&self.modules[v].module_name);
                            out.entry(u).or_insert_with(|| {
                                Diagnostic::error(
                                    "E0213_IMPORT_CYCLE",
                                    imp.span,
                                    format!("Cyclic module import detected: {}.", names.join(" -> ")),
                                )
                                .with_fix("Extract shared types/effects into a lower-layer leaf module to keep the Tile DAG acyclic.")
                            });
                        }
                        0 => self.dfs_cycle(v, state, stack, out),
                        _ => {}
                    }
                }
            }
        }
        stack.pop();
        state.insert(u, 2);
    }

    pub fn check_all(&self) -> ProjectCheckReport {
        let cycle_diags = self.detect_import_cycles();
        let mut results = Vec::with_capacity(self.modules.len());

        for (idx, lm) in self.modules.iter().enumerate() {
            let mut diags = lm.parse_diagnostics.clone();
            if let Some(cd) = cycle_diags.get(&idx) {
                diags.push(cd.clone());
            }
            let tile_count = lm.module.as_ref().map(|m| m.tiles.len()).unwrap_or(0);

            if diags.iter().all(|d| d.severity != Severity::Error) {
                if let Some(m) = &lm.module {
                    let (imports, imp_diags) = self.resolve_explicit_imports(idx);
                    diags.extend(imp_diags);
                    if diags.iter().all(|d| d.severity != Severity::Error) {
                        diags.extend(check_module_with_imports(m, &imports));
                        // Tier 2 static interval & contract prover
                        if diags.iter().all(|d| d.severity != Severity::Error) {
                            let proof = crate::prover::prove_module_with_imports(m, &imports);
                            diags.extend(proof.diagnostics);
                        }
                    }
                }
            }

            results.push(ModuleCheckResult {
                file_path: lm.file_path.clone(),
                module_name: lm.module_name.clone(),
                source: lm.source.clone(),
                tile_count,
                diagnostics: diags,
            });
        }

        ProjectCheckReport { modules: results }
    }

    pub fn test_all(&self) -> ProjectTestReport {
        let mut check = self.check_all();
        let mut all_results = Vec::new();

        for (idx, lm) in self.modules.iter().enumerate() {
            if check.modules[idx]
                .diagnostics
                .iter()
                .any(|d| d.severity == Severity::Error)
            {
                continue;
            }
            if let Some(m) = &lm.module {
                let runtime_imports = self.collect_runtime_imports(idx);
                let rep = run_module_tests_with_imports(m, &runtime_imports);
                check.modules[idx].diagnostics.extend(rep.diagnostics);
                all_results.extend(rep.results);
            }
        }

        ProjectTestReport {
            check,
            results: all_results,
        }
    }

    /// Build project-wide Tile Graph JSON (suitable for `.tessera/graph.json` and MCP `tessera_index`).
    pub fn build_graph_json(&self) -> JsonValue {
        // Map each tile_id -> (file_rel, TileSummary)
        let mut all_summaries: Vec<(String, String, TileSummary)> = Vec::new();
        let mut symbol_to_ids: HashMap<String, Vec<String>> = HashMap::new();

        for lm in &self.modules {
            let Some(m) = &lm.module else {
                continue;
            };
            let rel = lm
                .file_path
                .strip_prefix(&self.root)
                .unwrap_or(&lm.file_path)
                .to_string_lossy()
                .replace('\\', "/");
            let local_index = build_tile_index(m);
            for s in local_index {
                symbol_to_ids
                    .entry(s.name.clone())
                    .or_default()
                    .push(s.id.clone());
                all_summaries.push((lm.module_name.clone(), rel.clone(), s));
            }
        }

        // Compute cross-module edges from imports
        let mut cross_deps: HashMap<String, BTreeSet<String>> = HashMap::new();
        let mut cross_rev: HashMap<String, BTreeSet<String>> = HashMap::new();

        for lm in &self.modules {
            let Some(m) = &lm.module else {
                continue;
            };
            let mut imported_map: HashMap<String, String> = HashMap::new();
            for imp in &m.imports {
                let target_mod = imp.path.join(".");
                for sym in &imp.symbols {
                    imported_map.insert(sym.clone(), format!("{}::{}", target_mod, sym));
                }
            }
            for tile in &m.tiles {
                let tid = format!("{}::{}", lm.module_name, tile.name());
                let tile_text = format_tile(tile, false);
                for (sym, target_id) in &imported_map {
                    if contains_word(&tile_text, sym) {
                        cross_deps
                            .entry(tid.clone())
                            .or_default()
                            .insert(target_id.clone());
                        cross_rev
                            .entry(target_id.clone())
                            .or_default()
                            .insert(tid.clone());
                    }
                }
            }
        }

        let mut tiles_json = Vec::new();
        for (mod_name, rel_file, summary) in all_summaries {
            let mut deps: BTreeSet<String> = summary
                .dependencies
                .iter()
                .map(|d| format!("{}::{}", mod_name, d))
                .collect();
            if let Some(cd) = cross_deps.get(&summary.id) {
                deps.extend(cd.iter().cloned());
            }

            let mut dependents: BTreeSet<String> = summary
                .dependents
                .iter()
                .map(|d| format!("{}::{}", mod_name, d))
                .collect();
            if let Some(cr) = cross_rev.get(&summary.id) {
                dependents.extend(cr.iter().cloned());
            }

            let uses_list: Vec<JsonValue> = self
                .find_tile(&summary.id)
                .and_then(|(_, t)| match &t.kind {
                    TileKind::Fn(f) => Some(
                        f.uses
                            .iter()
                            .map(|u| JsonValue::String(u.display_name()))
                            .collect(),
                    ),
                    _ => None,
                })
                .unwrap_or_default();

            tiles_json.push(JsonValue::obj(vec![
                ("id", JsonValue::String(summary.id)),
                ("module", JsonValue::String(mod_name)),
                ("name", JsonValue::String(summary.name)),
                ("kind", JsonValue::String(summary.kind.to_string())),
                ("file", JsonValue::String(rel_file)),
                (
                    "intent",
                    summary
                        .intent
                        .map(JsonValue::String)
                        .unwrap_or(JsonValue::Null),
                ),
                ("shell_hash", JsonValue::String(summary.shell_hash)),
                ("core_hash", JsonValue::String(summary.core_hash)),
                ("uses", JsonValue::Array(uses_list)),
                (
                    "dependencies",
                    JsonValue::Array(deps.into_iter().map(JsonValue::String).collect()),
                ),
                (
                    "blast_radius",
                    JsonValue::Array(dependents.into_iter().map(JsonValue::String).collect()),
                ),
            ]));
        }

        JsonValue::obj(vec![
            ("version", JsonValue::String("0.2".to_string())),
            (
                "module_count",
                JsonValue::Int(self.modules.len() as i64),
            ),
            ("tile_count", JsonValue::Int(tiles_json.len() as i64)),
            ("tiles", JsonValue::Array(tiles_json)),
        ])
    }

    pub fn write_graph_index(&self) -> Result<PathBuf, String> {
        let graph = self.build_graph_json();
        let dir = self.root.join(".tessera");
        fs::create_dir_all(&dir)
            .map_err(|e| format!("Failed to create `{}`: {}", dir.display(), e))?;
        let out_path = dir.join("graph.json");
        fs::write(&out_path, graph.to_pretty_string())
            .map_err(|e| format!("Failed to write `{}`: {}", out_path.display(), e))?;
        Ok(out_path)
    }

    /// Project-wide minimal context slice supporting both `symbol` and `module::symbol`.
    pub fn slice_context(&self, query: &str) -> Option<ContextSlice> {
        let (target_mod_idx, target_tile) = self.find_tile_with_mod_idx(query)?;
        let target_lm = &self.modules[target_mod_idx];
        let target_m = target_lm.module.as_ref()?;
        let local_index = build_tile_index(target_m);
        let mut target_summary = local_index
            .into_iter()
            .find(|s| s.name == target_tile.name())?;

        // Collect same-module dependency shells (bodies elided)
        let mut dep_shells: Vec<(String, String, String)> = Vec::new();
        let mut seen_ids: BTreeSet<String> = BTreeSet::new();
        seen_ids.insert(target_summary.id.clone());

        if let Some(local_slice) = crate::context::slice_context(target_m, target_tile.name()) {
            for (name, hash, shell) in local_slice.dependency_shells {
                let full_id = format!("{}::{}", target_lm.module_name, name);
                if seen_ids.insert(full_id.clone()) {
                    dep_shells.push((full_id, hash, shell));
                }
            }
        }

        // Collect cross-module imported symbol shells referenced by target tile
        let target_full_source = format_tile(target_tile, false);
        for imp in &target_m.imports {
            let imp_mod_name = imp.path.join(".");
            let Some(&imp_idx) = self.module_index.get(&imp_mod_name) else {
                continue;
            };
            let Some(imp_mod) = &self.modules[imp_idx].module else {
                continue;
            };
            for sym in &imp.symbols {
                if !contains_word(&target_full_source, sym) {
                    continue;
                }
                if let Some(dep_tile) = imp_mod.tiles.iter().find(|t| t.name() == sym) {
                    let dep_id = format!("{}::{}", imp_mod_name, sym);
                    if seen_ids.insert(dep_id.clone()) {
                        let shell = format_tile_shell(dep_tile);
                        let hash = fnv1a_hex(&shell);
                        dep_shells.push((dep_id, hash, shell));
                    }
                    // Include transitive type dependencies inside the imported module (e.g. Order -> OrderId)
                    let dep_local = build_tile_index(imp_mod);
                    if let Some(ds) = dep_local.iter().find(|s| s.name == *sym) {
                        for trans in &ds.dependencies {
                            if let Some(tt) = imp_mod.tiles.iter().find(|t| t.name() == trans) {
                                if !matches!(tt.kind, TileKind::Fn(_)) {
                                    let tid = format!("{}::{}", imp_mod_name, trans);
                                    if seen_ids.insert(tid.clone()) {
                                        let sh = format_tile_shell(tt);
                                        let h = fnv1a_hex(&sh);
                                        dep_shells.push((tid, h, sh));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // Compute project-wide blast radius (same-module + other modules importing target)
        let mut blast: BTreeSet<String> = target_summary
            .dependents
            .iter()
            .map(|d| format!("{}::{}", target_lm.module_name, d))
            .collect();
        for (idx, lm) in self.modules.iter().enumerate() {
            if idx == target_mod_idx {
                continue;
            }
            let Some(m) = &lm.module else {
                continue;
            };
            let imports_target = m.imports.iter().any(|imp| {
                imp.path.join(".") == target_lm.module_name
                    && imp.symbols.iter().any(|s| s == target_tile.name())
            });
            if imports_target {
                for t in &m.tiles {
                    let src = format_tile(t, false);
                    if contains_word(&src, target_tile.name()) {
                        blast.insert(format!("{}::{}", lm.module_name, t.name()));
                    }
                }
            }
        }
        target_summary.dependents = blast.iter().cloned().collect();

        let full_project_chars: usize = self
            .modules
            .iter()
            .filter_map(|lm| lm.module.as_ref())
            .map(|m| format_module(m).len())
            .sum();
        let slice_chars = target_full_source.len()
            + dep_shells.iter().map(|(_, _, s)| s.len()).sum::<usize>();

        Some(ContextSlice {
            target: target_summary,
            target_full_source,
            dependency_shells: dep_shells,
            blast_radius: blast.into_iter().collect(),
            full_module_chars: full_project_chars,
            slice_chars,
        })
    }

    /// Build all project modules into a zero-dependency Rust crate (`lib.rs` + `tessera_rt.rs` + per-module `.rs`) inside `out_dir`.
    pub fn build_rust_dir(&self, out_dir: &Path) -> Result<Vec<PathBuf>, String> {
        self.build_rust_dir_with_options(
            out_dir,
            RustEmitOptions {
                emit_contracts: false,
                standalone: false,
            },
        )
    }

    pub fn build_rust_dir_with_options(
        &self,
        out_dir: &Path,
        opts: RustEmitOptions,
    ) -> Result<Vec<PathBuf>, String> {
        fs::create_dir_all(out_dir)
            .map_err(|e| format!("Failed to create `{}`: {}", out_dir.display(), e))?;
        let mut emitted = Vec::new();

        let rt_file = out_dir.join("tessera_rt.rs");
        fs::write(&rt_file, emit_rust_runtime())
            .map_err(|e| format!("Failed to write `{}`: {}", rt_file.display(), e))?;
        emitted.push(rt_file);

        let mut mod_idents = Vec::new();
        let mod_opts = RustEmitOptions {
            emit_contracts: opts.emit_contracts,
            standalone: false,
        };
        for (idx, lm) in self.modules.iter().enumerate() {
            let Some(m) = &lm.module else {
                continue;
            };
            let (imports, _) = self.resolve_explicit_imports(idx);
            let rs = emit_rust_with_options(m, &imports, mod_opts);
            let mod_ident = rust_module_ident(&m.module_path);
            let out_file = out_dir.join(format!("{}.rs", mod_ident));
            fs::write(&out_file, rs)
                .map_err(|e| format!("Failed to write `{}`: {}", out_file.display(), e))?;
            emitted.push(out_file);
            mod_idents.push(mod_ident);
        }

        let mut lib_rs = String::from(
            "// Generated by Tessera v1.0 — zero-dependency Rust crate root.\n\
             #![allow(unused_variables, dead_code, unused_parens, non_snake_case, unused_imports, unused_mut)]\n\n\
             pub mod tessera_rt;\n",
        );
        for mi in &mod_idents {
            lib_rs.push_str(&format!("pub mod {};\n", mi));
        }
        let lib_file = out_dir.join("lib.rs");
        fs::write(&lib_file, lib_rs)
            .map_err(|e| format!("Failed to write `{}`: {}", lib_file.display(), e))?;
        emitted.push(lib_file);

        Ok(emitted)
    }

    pub fn find_tile(&self, query: &str) -> Option<(&LoadedModule, &Tile)> {
        let (idx, tile) = self.find_tile_with_mod_idx(query)?;
        Some((&self.modules[idx], tile))
    }

    fn find_tile_with_mod_idx(&self, query: &str) -> Option<(usize, &Tile)> {
        if let Some((mod_part, sym_part)) = query.split_once("::") {
            let &idx = self.module_index.get(mod_part)?;
            let m = self.modules[idx].module.as_ref()?;
            let tile = m.tiles.iter().find(|t| t.name() == sym_part)?;
            return Some((idx, tile));
        }
        for (idx, lm) in self.modules.iter().enumerate() {
            if let Some(m) = &lm.module {
                if let Some(tile) = m.tiles.iter().find(|t| t.name() == query) {
                    return Some((idx, tile));
                }
            }
        }
        None
    }
}

fn collect_tsr_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("Failed to read directory `{}`: {}", dir.display(), e))?;
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|x| x.path()))
        .collect();
    paths.sort();

    for p in paths {
        if p.is_dir() {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if matches!(name, "target" | ".git" | ".tessera" | "node_modules" | "dist") {
                continue;
            }
            collect_tsr_files(&p, out)?;
        } else if p.extension().and_then(|e| e.to_str()) == Some("tsr") {
            out.push(p);
        }
    }
    Ok(())
}

fn contains_word(haystack: &str, word: &str) -> bool {
    if word.is_empty() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(word) {
        let abs = start + pos;
        let left_ok = abs == 0
            || !(bytes[abs - 1].is_ascii_alphanumeric() || bytes[abs - 1] == b'_');
        let end = abs + word.len();
        let right_ok = end == bytes.len()
            || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
        if left_ok && right_ok {
            return true;
        }
        start = abs + word.len();
    }
    false
}

fn fnv1a_hex(s: &str) -> String {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    format!("{:016x}", h)
}

/// Render a multi-module project check report as machine-first JSON.
pub fn render_project_check_json(report: &ProjectCheckReport) -> String {
    let status = if report.has_errors() { "failed" } else { "ok" };
    let mut diag_arr = Vec::new();
    for m in &report.modules {
        for d in &m.diagnostics {
            let lc = m.source.line_col(d.span.start);
            let mut obj = BTreeMap::new();
            obj.insert("code".into(), JsonValue::String(d.code.clone()));
            obj.insert(
                "severity".into(),
                JsonValue::String(d.severity.as_str().into()),
            );
            obj.insert(
                "tile".into(),
                d.tile
                    .clone()
                    .map(JsonValue::String)
                    .unwrap_or(JsonValue::Null),
            );
            obj.insert(
                "span".into(),
                JsonValue::obj(vec![
                    ("file", JsonValue::String(m.source.name.clone())),
                    ("line", JsonValue::Int(lc.line as i64)),
                    ("col", JsonValue::Int(lc.col as i64)),
                ]),
            );
            obj.insert("message".into(), JsonValue::String(d.message.clone()));
            obj.insert(
                "clause".into(),
                d.clause
                    .clone()
                    .map(JsonValue::String)
                    .unwrap_or(JsonValue::Null),
            );
            obj.insert(
                "expected".into(),
                d.expected
                    .clone()
                    .map(JsonValue::String)
                    .unwrap_or(JsonValue::Null),
            );
            obj.insert(
                "found".into(),
                d.found
                    .clone()
                    .map(JsonValue::String)
                    .unwrap_or(JsonValue::Null),
            );
            if let Some(cx) = &d.counterexample {
                let mut inp = BTreeMap::new();
                for (k, v) in &cx.inputs {
                    inp.insert(k.clone(), JsonValue::String(v.clone()));
                }
                obj.insert(
                    "counterexample".into(),
                    JsonValue::obj(vec![
                        ("inputs", JsonValue::Object(inp)),
                        (
                            "output",
                            cx.output
                                .clone()
                                .map(JsonValue::String)
                                .unwrap_or(JsonValue::Null),
                        ),
                        (
                            "effect_trace",
                            JsonValue::Array(
                                cx.effect_trace
                                    .iter()
                                    .map(|s| JsonValue::String(s.clone()))
                                    .collect(),
                            ),
                        ),
                    ]),
                );
            } else {
                obj.insert("counterexample".into(), JsonValue::Null);
            }
            obj.insert(
                "suggested_fix".into(),
                d.suggested_fix
                    .clone()
                    .map(JsonValue::String)
                    .unwrap_or(JsonValue::Null),
            );
            diag_arr.push(JsonValue::Object(obj));
        }
    }

    JsonValue::obj(vec![
        ("status", JsonValue::String(status.into())),
        ("checked_modules", JsonValue::Int(report.modules.len() as i64)),
        ("checked_tiles", JsonValue::Int(report.total_tiles() as i64)),
        ("diagnostics", JsonValue::Array(diag_arr)),
    ])
    .to_pretty_string()
}

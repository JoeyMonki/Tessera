use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::ast::*;
use crate::checker::{check_module_with_imports, ImportedSymbols};
use crate::codegen_rust::{
    emit_rust_runtime, emit_rust_with_concurrency, rust_module_ident, ConcurrencyMode,
    RustEmitOptions,
};
use crate::context::{
    collect_tile_symbol_refs, compute_tile_hashes, fnv1a_hex, ContextSlice, TileSummary,
};
use crate::diagnostic::{Diagnostic, Severity};
use crate::eval::{run_module_tests_with_imports, TestCaseResult};
use crate::fmt::{format_module, format_tile, format_tile_shell};
use crate::json::{parse_json, JsonValue};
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

#[derive(Debug, Clone)]
pub struct Project {
    pub root: PathBuf,
    pub modules: Vec<LoadedModule>,
    pub module_index: HashMap<String, usize>,
}

#[derive(Debug, Clone)]
pub struct ProjectSymbolNode {
    pub summary: TileSummary,
    pub module_name: String,
    pub file_rel: String,
    pub mod_idx: usize,
}

#[derive(Debug, Clone)]
pub struct ProjectSymbolGraph {
    pub nodes: Vec<ProjectSymbolNode>,
    pub id_to_idx: HashMap<String, usize>,
    pub deps: HashMap<String, BTreeSet<String>>,
    pub shell_deps: HashMap<String, BTreeSet<String>>,
    pub core_deps: HashMap<String, BTreeSet<String>>,
    pub rev_deps: HashMap<String, BTreeSet<String>>,
}

#[derive(Debug, Clone, Default)]
pub struct CacheStats {
    pub files_reused: usize,
    pub files_reparsed: usize,
    pub modules_check_cached: usize,
    pub modules_rechecked: usize,
}

#[derive(Debug, Clone)]
struct CachedFileEntry {
    content_hash: String,
    loaded: LoadedModule,
}

#[derive(Debug, Clone)]
struct CachedCheckEntry {
    content_hash: String,
    dep_shells_hash: String,
    diagnostics: Vec<Diagnostic>,
}

/// Stateful incremental project cache for long-lived MCP / LSP servers.
/// Re-lexes & re-parses ONLY modified `.tsr` files, and re-runs Tier 1 + Tier 2
/// ONLY on modules whose source or transitive imported Shell hashes changed.
#[derive(Debug, Default)]
pub struct ProjectCache {
    files: HashMap<PathBuf, CachedFileEntry>,
    checks: HashMap<String, CachedCheckEntry>,
}

impl ProjectCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn invalidate_file(&mut self, path: &Path) {
        let key = canonical_cache_key(path);
        self.files.remove(&key);
    }

    pub fn load_project(&mut self, path: &Path) -> Result<(Project, CacheStats), String> {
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
        let mut stats = CacheStats::default();

        for fp in files {
            let key = canonical_cache_key(&fp);
            // Always verify exact content hash on disk so sub-tick same-length external edits
            // (e.g. Windows ~15.6ms mtime granularity) NEVER serve a stale AST.
            let text = fs::read_to_string(&fp)
                .map_err(|e| format!("Failed to read `{}`: {}", fp.display(), e))?;
            let content_hash = fnv1a_hex(&text);

            let loaded = if let Some(entry) = self.files.get_mut(&key) {
                if entry.content_hash == content_hash {
                    stats.files_reused += 1;
                    entry.loaded.clone()
                } else {
                    let lm = parse_loaded_module(fp.clone(), text);
                    entry.content_hash = content_hash;
                    entry.loaded = lm.clone();
                    stats.files_reparsed += 1;
                    lm
                }
            } else {
                let lm = parse_loaded_module(fp.clone(), text);
                self.files.insert(
                    key,
                    CachedFileEntry {
                        content_hash,
                        loaded: lm.clone(),
                    },
                );
                stats.files_reparsed += 1;
                lm
            };

            let idx = modules.len();
            module_index.entry(loaded.module_name.clone()).or_insert(idx);
            modules.push(loaded);
        }

        Ok((
            Project {
                root,
                modules,
                module_index,
            },
            stats,
        ))
    }

    pub fn check_all_incremental(&mut self, proj: &Project) -> (ProjectCheckReport, CacheStats) {
        let cycle_diags = proj.detect_import_cycles();
        let mut results = Vec::with_capacity(proj.modules.len());
        let mut stats = CacheStats::default();

        for (idx, lm) in proj.modules.iter().enumerate() {
            let content_hash = fnv1a_hex(&lm.source.source);
            let dep_shells_hash = proj.transitive_import_shell_fingerprint(idx, cycle_diags.get(&idx));
            let cache_key = format!("{}::{}", lm.file_path.to_string_lossy(), lm.module_name);
            let tile_count = lm.module.as_ref().map(|m| m.tiles.len()).unwrap_or(0);

            if let Some(cached) = self.checks.get(&cache_key) {
                if cached.content_hash == content_hash && cached.dep_shells_hash == dep_shells_hash {
                    stats.modules_check_cached += 1;
                    results.push(ModuleCheckResult {
                        file_path: lm.file_path.clone(),
                        module_name: lm.module_name.clone(),
                        source: lm.source.clone(),
                        tile_count,
                        diagnostics: cached.diagnostics.clone(),
                    });
                    continue;
                }
            }

            stats.modules_rechecked += 1;
            let res = proj.check_single_module(idx, cycle_diags.get(&idx));
            self.checks.insert(
                cache_key,
                CachedCheckEntry {
                    content_hash,
                    dep_shells_hash,
                    diagnostics: res.diagnostics.clone(),
                },
            );
            results.push(res);
        }

        (ProjectCheckReport { modules: results }, stats)
    }
}

fn canonical_cache_key(p: &Path) -> PathBuf {
    fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

pub fn parse_loaded_module(fp: PathBuf, text: String) -> LoadedModule {
    let display_name = fp.to_string_lossy().to_string();
    let source = SourceFile::new(display_name, text);
    let (tokens, mut diags) = lexer::lex(&source.source);
    let (parsed, parse_diags) = parser::parse(&tokens);
    diags.extend(parse_diags);

    let mod_name = parsed
        .as_ref()
        .map(|m| m.module_path.join("."))
        .unwrap_or_else(|| {
            fp.file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string()
        });

    LoadedModule {
        file_path: fp,
        source,
        module_name: mod_name,
        module: parsed,
        parse_diagnostics: diags,
    }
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
            let loaded = parse_loaded_module(fp, text);
            let idx = modules.len();
            module_index.entry(loaded.module_name.clone()).or_insert(idx);
            modules.push(loaded);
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

    /// Collect all transitive symbols for sandbox runtime execution across already-checked modules.
    /// Private helpers of dependency modules are included so exported (`pub`) functions can invoke
    /// their own internal helpers at runtime; static `pub` visibility is enforced in `resolve_explicit_imports`.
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

    /// Clone this project in memory with a single module replaced (used for atomic cross-module verification).
    pub fn with_replaced_module(&self, mod_idx: usize, new_lm: LoadedModule) -> Self {
        let mut modules = self.modules.clone();
        modules[mod_idx] = new_lm;
        let mut module_index = HashMap::new();
        for (i, lm) in modules.iter().enumerate() {
            module_index.entry(lm.module_name.clone()).or_insert(i);
        }
        Self {
            root: self.root.clone(),
            modules,
            module_index,
        }
    }

    /// Return all Tile IDs across the project that currently contain `todo` skeleton stubs.
    pub fn stub_tiles(&self) -> Vec<String> {
        let mut out = Vec::new();
        for lm in &self.modules {
            if let Some(m) = &lm.module {
                for tile in &m.tiles {
                    if tile.is_stub() {
                        out.push(format!("{}::{}", lm.module_name, tile.name()));
                    }
                }
            }
        }
        out
    }

    /// Deterministic fingerprint of all `.tsr` module sources in this project.
    pub fn source_fingerprint(&self) -> String {
        let mut acc = String::new();
        for lm in &self.modules {
            let rel = lm
                .file_path
                .strip_prefix(&self.root)
                .unwrap_or(&lm.file_path)
                .to_string_lossy()
                .replace('\\', "/");
            acc.push_str(&rel);
            acc.push(':');
            acc.push_str(&fnv1a_hex(&lm.source.source));
            acc.push('\n');
        }
        fnv1a_hex(&acc)
    }

    /// Compute a sound fingerprint of all transitively imported module Shells for incremental caching.
    pub(crate) fn transitive_import_shell_fingerprint(
        &self,
        mod_idx: usize,
        cycle_diag: Option<&Diagnostic>,
    ) -> String {
        let mut acc = String::new();
        if let Some(cd) = cycle_diag {
            acc.push_str("CYCLE:");
            acc.push_str(&cd.message);
            acc.push('\n');
        }
        let mut visited = HashSet::new();
        let mut queue = vec![mod_idx];
        while let Some(cur) = queue.pop() {
            if !visited.insert(cur) {
                continue;
            }
            let Some(m) = &self.modules[cur].module else {
                continue;
            };
            for imp in &m.imports {
                let target_name = imp.path.join(".");
                acc.push_str("IMP:");
                acc.push_str(&target_name);
                acc.push(':');
                if let Some(&tidx) = self.module_index.get(&target_name) {
                    acc.push_str("FOUND;");
                    if let Some(tm) = &self.modules[tidx].module {
                        for tile in &tm.tiles {
                            let h = compute_tile_hashes(tile);
                            acc.push_str(tile.name());
                            acc.push('=');
                            acc.push_str(if tile.is_pub { "pub:" } else { "priv:" });
                            acc.push_str(&h.shell_hash);
                            acc.push(';');
                        }
                    }
                    if !visited.contains(&tidx) {
                        queue.push(tidx);
                    }
                } else {
                    acc.push_str("MISSING;");
                }
                acc.push('\n');
            }
        }
        fnv1a_hex(&acc)
    }

    /// Run Tier 1 + Tier 2 checks for a single module index in the project.
    pub fn check_single_module(
        &self,
        idx: usize,
        cycle_diag: Option<&Diagnostic>,
    ) -> ModuleCheckResult {
        let lm = &self.modules[idx];
        let mut diags = lm.parse_diagnostics.clone();
        if let Some(cd) = cycle_diag {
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

        ModuleCheckResult {
            file_path: lm.file_path.clone(),
            module_name: lm.module_name.clone(),
            source: lm.source.clone(),
            tile_count,
            diagnostics: diags,
        }
    }

    /// Run Tier 1 + Tier 2 (+ optional Tier 3) for a single module index.
    pub fn check_and_test_module(
        &self,
        idx: usize,
        run_tests: bool,
    ) -> (ModuleCheckResult, Vec<TestCaseResult>) {
        let cycle_diags = self.detect_import_cycles();
        let mut res = self.check_single_module(idx, cycle_diags.get(&idx));
        let mut test_results = Vec::new();
        if run_tests
            && res
                .diagnostics
                .iter()
                .all(|d| d.severity != Severity::Error)
        {
            if let Some(m) = &self.modules[idx].module {
                let runtime_imports = self.collect_runtime_imports(idx);
                let rep = run_module_tests_with_imports(m, &runtime_imports);
                res.diagnostics.extend(rep.diagnostics);
                test_results = rep.results;
            }
        }
        (res, test_results)
    }

    pub fn check_all(&self) -> ProjectCheckReport {
        let cycle_diags = self.detect_import_cycles();
        let mut results = Vec::with_capacity(self.modules.len());

        for idx in 0..self.modules.len() {
            results.push(self.check_single_module(idx, cycle_diags.get(&idx)));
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

    /// Build a compiler-accurate project-wide AST symbol dependency graph
    /// (zero text/substring heuristics; respects lexical shadowing and explicit `import` declarations).
    pub fn build_symbol_graph(&self) -> ProjectSymbolGraph {
        let mut nodes = Vec::new();
        let mut id_to_idx = HashMap::new();
        let mut deps: HashMap<String, BTreeSet<String>> = HashMap::new();
        let mut shell_deps: HashMap<String, BTreeSet<String>> = HashMap::new();
        let mut core_deps: HashMap<String, BTreeSet<String>> = HashMap::new();
        let mut rev_deps: HashMap<String, BTreeSet<String>> = HashMap::new();

        for (mod_idx, lm) in self.modules.iter().enumerate() {
            let Some(m) = &lm.module else {
                continue;
            };
            let rel = lm
                .file_path
                .strip_prefix(&self.root)
                .unwrap_or(&lm.file_path)
                .to_string_lossy()
                .replace('\\', "/");

            // Map every in-scope symbol name (explicit imports + local tiles) -> canonical `module::symbol` ID.
            let mut sym_to_id: HashMap<String, String> = HashMap::new();
            for imp in &m.imports {
                let target_mod = imp.path.join(".");
                for sym in &imp.symbols {
                    sym_to_id.insert(sym.clone(), format!("{}::{}", target_mod, sym));
                }
            }
            for tile in &m.tiles {
                sym_to_id.insert(
                    tile.name().to_string(),
                    format!("{}::{}", lm.module_name, tile.name()),
                );
            }
            let known_names: BTreeSet<String> = sym_to_id.keys().cloned().collect();

            for tile in &m.tiles {
                let tid = format!("{}::{}", lm.module_name, tile.name());
                let raw_refs = collect_tile_symbol_refs(tile, &known_names);

                let mut s_set = BTreeSet::new();
                for r in raw_refs.shell_refs {
                    if let Some(target_id) = sym_to_id.get(&r) {
                        if target_id != &tid {
                            s_set.insert(target_id.clone());
                        }
                    }
                }
                let mut c_set = BTreeSet::new();
                for r in raw_refs.core_refs {
                    if let Some(target_id) = sym_to_id.get(&r) {
                        if target_id != &tid {
                            c_set.insert(target_id.clone());
                        }
                    }
                }
                let mut all_set = s_set.clone();
                all_set.extend(c_set.iter().cloned());

                for target_id in &all_set {
                    rev_deps
                        .entry(target_id.clone())
                        .or_default()
                        .insert(tid.clone());
                }

                shell_deps.insert(tid.clone(), s_set.clone());
                core_deps.insert(tid.clone(), c_set.clone());
                deps.insert(tid.clone(), all_set.clone());

                let kind = match tile.kind {
                    TileKind::Type(_) => "type",
                    TileKind::Effect(_) => "effect",
                    TileKind::Fn(_) => "fn",
                };
                let hashes = compute_tile_hashes(tile);
                let summary = TileSummary {
                    id: tid.clone(),
                    name: tile.name().to_string(),
                    kind,
                    intent: tile.intent().map(|s| s.to_string()),
                    is_stub: tile.is_stub(),
                    shell_hash: hashes.shell_hash,
                    body_hash: hashes.body_hash,
                    tests_hash: hashes.tests_hash,
                    core_hash: hashes.core_hash,
                    shell_dependencies: s_set.into_iter().collect(),
                    core_dependencies: c_set.into_iter().collect(),
                    dependencies: all_set.into_iter().collect(),
                    dependents: Vec::new(), // populated after all modules scanned
                };
                let nidx = nodes.len();
                id_to_idx.insert(tid, nidx);
                nodes.push(ProjectSymbolNode {
                    summary,
                    module_name: lm.module_name.clone(),
                    file_rel: rel.clone(),
                    mod_idx,
                });
            }
        }

        // Fill resolved reverse dependencies (`blast_radius`) into each node summary
        for node in &mut nodes {
            if let Some(revs) = rev_deps.get(&node.summary.id) {
                node.summary.dependents = revs.iter().cloned().collect();
            }
        }

        ProjectSymbolGraph {
            nodes,
            id_to_idx,
            deps,
            shell_deps,
            core_deps,
            rev_deps,
        }
    }

    /// Compute all other module indices that depend on `mod_name::tile_name`
    /// (either via explicit `import` declaration or AST symbol reference, including transitive importers).
    pub fn downstream_dependent_modules(
        &self,
        mod_name: &str,
        tile_name: &str,
    ) -> Vec<usize> {
        let graph = self.build_symbol_graph();
        let tid = format!("{}::{}", mod_name, tile_name);
        let mut affected_mods: BTreeSet<usize> = BTreeSet::new();
        let mut queue: Vec<usize> = Vec::new();

        // Direct AST symbol dependents
        if let Some(revs) = graph.rev_deps.get(&tid) {
            for dep_tid in revs {
                if let Some(&nidx) = graph.id_to_idx.get(dep_tid) {
                    let midx = graph.nodes[nidx].mod_idx;
                    if self.modules[midx].module_name != mod_name && affected_mods.insert(midx) {
                        queue.push(midx);
                    }
                }
            }
        }

        // Also include any module whose `import` statement directly names `mod_name.{ ..., tile_name, ... }`
        for (idx, lm) in self.modules.iter().enumerate() {
            if lm.module_name == mod_name {
                continue;
            }
            if let Some(m) = &lm.module {
                let imports_sym = m.imports.iter().any(|imp| {
                    imp.path.join(".") == mod_name && imp.symbols.iter().any(|s| s == tile_name)
                });
                if imports_sym && affected_mods.insert(idx) {
                    queue.push(idx);
                }
            }
        }

        // Propagate to modules that import from any affected module (covers transitive type/signature shifts)
        while let Some(cur_idx) = queue.pop() {
            let cur_name = self.modules[cur_idx].module_name.as_str();
            for (idx, lm) in self.modules.iter().enumerate() {
                if lm.module_name == mod_name || affected_mods.contains(&idx) {
                    continue;
                }
                if let Some(m) = &lm.module {
                    if m.imports.iter().any(|imp| imp.path.join(".") == cur_name) {
                        affected_mods.insert(idx);
                        queue.push(idx);
                    }
                }
            }
        }

        affected_mods.into_iter().collect()
    }

    /// Build project-wide Tile Graph JSON (suitable for `.tessera/graph.json` and MCP `tessera_index`).
    pub fn build_graph_json(&self) -> JsonValue {
        let graph = self.build_symbol_graph();
        let mut tiles_json = Vec::with_capacity(graph.nodes.len());
        let mut stub_count = 0i64;

        for node in &graph.nodes {
            if node.summary.is_stub {
                stub_count += 1;
            }
            let uses_list: Vec<JsonValue> = self
                .find_tile(&node.summary.id)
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
                ("id", JsonValue::String(node.summary.id.clone())),
                ("module", JsonValue::String(node.module_name.clone())),
                ("name", JsonValue::String(node.summary.name.clone())),
                ("kind", JsonValue::String(node.summary.kind.to_string())),
                (
                    "status",
                    JsonValue::String(
                        if node.summary.is_stub {
                            "stub"
                        } else {
                            "implemented"
                        }
                        .to_string(),
                    ),
                ),
                ("file", JsonValue::String(node.file_rel.clone())),
                (
                    "intent",
                    node.summary
                        .intent
                        .clone()
                        .map(JsonValue::String)
                        .unwrap_or(JsonValue::Null),
                ),
                ("shell_hash", JsonValue::String(node.summary.shell_hash.clone())),
                ("body_hash", JsonValue::String(node.summary.body_hash.clone())),
                ("tests_hash", JsonValue::String(node.summary.tests_hash.clone())),
                ("core_hash", JsonValue::String(node.summary.core_hash.clone())),
                ("uses", JsonValue::Array(uses_list)),
                (
                    "shell_dependencies",
                    JsonValue::Array(
                        node.summary
                            .shell_dependencies
                            .iter()
                            .cloned()
                            .map(JsonValue::String)
                            .collect(),
                    ),
                ),
                (
                    "core_dependencies",
                    JsonValue::Array(
                        node.summary
                            .core_dependencies
                            .iter()
                            .cloned()
                            .map(JsonValue::String)
                            .collect(),
                    ),
                ),
                (
                    "dependencies",
                    JsonValue::Array(
                        node.summary
                            .dependencies
                            .iter()
                            .cloned()
                            .map(JsonValue::String)
                            .collect(),
                    ),
                ),
                (
                    "blast_radius",
                    JsonValue::Array(
                        node.summary
                            .dependents
                            .iter()
                            .cloned()
                            .map(JsonValue::String)
                            .collect(),
                    ),
                ),
            ]));
        }

        JsonValue::obj(vec![
            ("version", JsonValue::String("1.1".to_string())),
            ("source_fingerprint", JsonValue::String(self.source_fingerprint())),
            ("module_count", JsonValue::Int(self.modules.len() as i64)),
            ("tile_count", JsonValue::Int(tiles_json.len() as i64)),
            ("stub_count", JsonValue::Int(stub_count)),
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

    /// Read `.tessera/graph.json` from disk if it exists AND matches this project's `source_fingerprint`.
    pub fn load_fresh_graph_index(&self) -> Option<JsonValue> {
        let path = self.root.join(".tessera").join("graph.json");
        let text = fs::read_to_string(path).ok()?;
        let parsed = parse_json(&text).ok()?;
        let fp = parsed.get("source_fingerprint").and_then(|v| v.as_str())?;
        if fp == self.source_fingerprint() {
            Some(parsed)
        } else {
            None
        }
    }

    /// Project-wide minimal context slice supporting both `symbol` and `module::symbol`.
    /// Uses the compiler's exact AST symbol graph with cross-module transitive type/effect expansion
    /// and deterministic canonical ordering for KV-cache prefix stability.
    pub fn slice_context(&self, query: &str) -> Option<ContextSlice> {
        let (target_mod_idx, target_tile) = self.find_tile_with_mod_idx(query)?;
        let target_lm = &self.modules[target_mod_idx];
        let target_id = format!("{}::{}", target_lm.module_name, target_tile.name());

        let graph = self.build_symbol_graph();
        let &target_node_idx = graph.id_to_idx.get(&target_id)?;
        let target_summary = graph.nodes[target_node_idx].summary.clone();

        // Transitive BFS across ALL modules for non-fn shells (types & effects);
        // direct fn dependencies are included as Shells ONLY (bodies never expanded).
        let mut visited: BTreeSet<String> = BTreeSet::new();
        visited.insert(target_id.clone());
        let mut dep_ids: BTreeSet<String> = BTreeSet::new();
        let mut queue: Vec<String> = target_summary.dependencies.clone();

        while let Some(dep_id) = queue.pop() {
            if !visited.insert(dep_id.clone()) {
                continue;
            }
            if let Some(&nidx) = graph.id_to_idx.get(&dep_id) {
                dep_ids.insert(dep_id.clone());
                let dep_node = &graph.nodes[nidx];
                if dep_node.summary.kind != "fn" {
                    for next in &dep_node.summary.dependencies {
                        if !visited.contains(next) {
                            queue.push(next.clone());
                        }
                    }
                }
            }
        }

        // Build dependency shells in deterministic canonical `tile_id` order (`BTreeSet`)
        let mut dep_shells: Vec<(String, String, String)> = Vec::new();
        for dep_id in dep_ids {
            if let Some((_, dep_tile)) = self.find_tile(&dep_id) {
                let shell = format_tile_shell(dep_tile);
                let hash = compute_tile_hashes(dep_tile).shell_hash;
                dep_shells.push((dep_id, hash, shell));
            }
        }

        let target_full_source = format_tile(target_tile, false);
        let full_project_chars: usize = self
            .modules
            .iter()
            .filter_map(|lm| lm.module.as_ref())
            .map(|m| format_module(m).len())
            .sum();
        let slice_chars = target_full_source.len()
            + dep_shells.iter().map(|(_, _, s)| s.len()).sum::<usize>();
        let blast_radius = target_summary.dependents.clone();

        Some(ContextSlice {
            target: target_summary,
            target_full_source,
            dependency_shells: dep_shells,
            blast_radius,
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
        self.build_rust_dir_with_concurrency(out_dir, opts, ConcurrencyMode::Threads)
    }

    pub fn build_rust_dir_with_concurrency(
        &self,
        out_dir: &Path,
        opts: RustEmitOptions,
        concurrency: ConcurrencyMode,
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
            let rs = emit_rust_with_concurrency(m, &imports, mod_opts, concurrency);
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

    /// Build all project modules into a zero-dependency browser/Node WebAssembly bundle
    /// (`<pkg>.wasm` + `tessera_wasm.js` + `_wasm_src/`).
    pub fn build_wasm_dir_with_options(
        &self,
        out_dir: &Path,
        opts: &crate::codegen_wasm::WasmBuildOptions,
    ) -> Result<crate::codegen_wasm::WasmBuildReport, String> {
        crate::codegen_wasm::build_wasm_project(self, out_dir, opts)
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

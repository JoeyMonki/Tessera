use std::collections::{BTreeSet, HashMap, HashSet};

use crate::ast::*;
use crate::diagnostic::json_escape;
use crate::fmt::{
    format_module, format_tile, format_tile_body, format_tile_shell, format_tile_shell_canonical,
    format_tile_tests,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileHashes {
    /// Hash of pure contract Shell (`@intent` + visibility + signature + `uses` + `requires` + `ensures`),
    /// independent of function body and test count.
    pub shell_hash: String,
    /// Hash of function implementation body only (empty string hash for types/effects).
    pub body_hash: String,
    /// Hash of inline `tests { ... }` block only (empty string hash if none).
    pub tests_hash: String,
    /// Combined hash of Core implementation + inline tests (decoupled from Shell).
    pub core_hash: String,
}

#[derive(Debug, Clone, Default)]
pub struct TileSymbolRefs {
    pub shell_refs: BTreeSet<String>,
    pub core_refs: BTreeSet<String>,
}

impl TileSymbolRefs {
    pub fn all_refs(&self) -> BTreeSet<String> {
        let mut all = self.shell_refs.clone();
        all.extend(self.core_refs.iter().cloned());
        all
    }
}

#[derive(Debug, Clone)]
pub struct TileSummary {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub intent: Option<String>,
    pub is_stub: bool,
    pub shell_hash: String,
    pub body_hash: String,
    pub tests_hash: String,
    pub core_hash: String,
    pub shell_dependencies: Vec<String>,
    pub core_dependencies: Vec<String>,
    pub dependencies: Vec<String>,
    pub dependents: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ContextSlice {
    pub target: TileSummary,
    pub target_full_source: String,
    pub dependency_shells: Vec<(String, String, String)>, // (name/id, shell_hash, shell_source)
    pub blast_radius: Vec<String>,
    pub full_module_chars: usize,
    pub slice_chars: usize,
}

pub fn compute_tile_hashes(tile: &Tile) -> TileHashes {
    let shell_canon = format_tile_shell_canonical(tile);
    let body_src = format_tile_body(tile);
    let tests_src = format_tile_tests(tile);
    let core_combined = format!("{}\n---tests---\n{}", body_src, tests_src);
    TileHashes {
        shell_hash: fnv1a_hex(&shell_canon),
        body_hash: fnv1a_hex(&body_src),
        tests_hash: fnv1a_hex(&tests_src),
        core_hash: fnv1a_hex(&core_combined),
    }
}

pub fn build_tile_index(module: &ModuleFile) -> Vec<TileSummary> {
    let mod_name = module.module_path.join(".");
    let known: BTreeSet<String> = module.tiles.iter().map(|t| t.name().to_string()).collect();

    let mut shell_deps_map: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut core_deps_map: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut deps_map: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut rev_deps: HashMap<String, BTreeSet<String>> = HashMap::new();

    for tile in &module.tiles {
        let name = tile.name().to_string();
        let mut refs = collect_tile_symbol_refs(tile, &known);
        refs.shell_refs.remove(&name);
        refs.core_refs.remove(&name);
        let all = refs.all_refs();
        for d in &all {
            rev_deps.entry(d.clone()).or_default().insert(name.clone());
        }
        shell_deps_map.insert(name.clone(), refs.shell_refs);
        core_deps_map.insert(name.clone(), refs.core_refs);
        deps_map.insert(name, all);
    }

    module
        .tiles
        .iter()
        .map(|tile| {
            let name = tile.name().to_string();
            let kind = match tile.kind {
                TileKind::Type(_) => "type",
                TileKind::Effect(_) => "effect",
                TileKind::Fn(_) => "fn",
            };
            let hashes = compute_tile_hashes(tile);
            TileSummary {
                id: format!("{}::{}", mod_name, name),
                name: name.clone(),
                kind,
                intent: tile.intent().map(|s| s.to_string()),
                is_stub: tile.is_stub(),
                shell_hash: hashes.shell_hash,
                body_hash: hashes.body_hash,
                tests_hash: hashes.tests_hash,
                core_hash: hashes.core_hash,
                shell_dependencies: shell_deps_map
                    .get(&name)
                    .map(|s| s.iter().cloned().collect())
                    .unwrap_or_default(),
                core_dependencies: core_deps_map
                    .get(&name)
                    .map(|s| s.iter().cloned().collect())
                    .unwrap_or_default(),
                dependencies: deps_map
                    .get(&name)
                    .map(|s| s.iter().cloned().collect())
                    .unwrap_or_default(),
                dependents: rev_deps
                    .get(&name)
                    .map(|s| s.iter().cloned().collect())
                    .unwrap_or_default(),
            }
        })
        .collect()
}

pub fn slice_context(module: &ModuleFile, target_symbol: &str) -> Option<ContextSlice> {
    let index = build_tile_index(module);
    let target_summary = index.iter().find(|t| t.name == target_symbol)?.clone();
    let tile_map: HashMap<&str, &Tile> = module.tiles.iter().map(|t| (t.name(), t)).collect();
    let target_tile = tile_map.get(target_symbol)?;

    // Expand transitive type/effect dependencies for shell completeness,
    // but NEVER include dependency function bodies!
    let mut visited = BTreeSet::new();
    let mut queue: Vec<String> = target_summary.dependencies.clone();
    while let Some(dep_name) = queue.pop() {
        if !visited.insert(dep_name.clone()) {
            continue;
        }
        if let Some(dep_summary) = index.iter().find(|t| t.name == dep_name) {
            if dep_summary.kind != "fn" {
                for next in &dep_summary.dependencies {
                    if next != target_symbol && !visited.contains(next) {
                        queue.push(next.clone());
                    }
                }
            }
        }
    }

    let mut dependency_shells = Vec::new();
    for tile in &module.tiles {
        if visited.contains(tile.name()) {
            let shell = format_tile_shell(tile);
            let hash = compute_tile_hashes(tile).shell_hash;
            dependency_shells.push((tile.name().to_string(), hash, shell));
        }
    }
    // Canonical sort for deterministic KV-cache-friendly prompt prefixes
    dependency_shells.sort_by(|a, b| a.0.cmp(&b.0));

    let target_full_source = format_tile(target_tile, false);
    let full_module_chars = format_module(module).len();
    let slice_chars = target_full_source.len()
        + dependency_shells
            .iter()
            .map(|(_, _, s)| s.len())
            .sum::<usize>();

    Some(ContextSlice {
        blast_radius: target_summary.dependents.clone(),
        target: target_summary,
        target_full_source,
        dependency_shells,
        full_module_chars,
        slice_chars,
    })
}

pub fn render_audit_view(module: &ModuleFile) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "// === TESSERA HUMAN AUDIT VIEW (Shells & Contracts Only) ===\nmodule {}\n",
        module.module_path.join(".")
    ));
    for tile in &module.tiles {
        out.push('\n');
        out.push_str(&format_tile_shell(tile));
    }
    out
}

pub fn render_slice_human(slice: &ContextSlice) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "=== TESSERA MINIMAL CONTEXT SLICE: {} ===\n",
        slice.target.id
    ));
    out.push_str(&format!(
        "shell_hash: {} | body_hash: {} | tests_hash: {} | core_hash: {} | status: {}\n",
        slice.target.shell_hash,
        slice.target.body_hash,
        slice.target.tests_hash,
        slice.target.core_hash,
        if slice.target.is_stub {
            "stub"
        } else {
            "implemented"
        }
    ));
    if !slice.blast_radius.is_empty() {
        out.push_str(&format!(
            "blast_radius (dependents): [{}]\n",
            slice.blast_radius.join(", ")
        ));
    } else {
        out.push_str("blast_radius (dependents): []\n");
    }
    let ratio = if slice.full_module_chars > 0 {
        (slice.slice_chars as f64 / slice.full_module_chars as f64) * 100.0
    } else {
        100.0
    };
    out.push_str(&format!(
        "context_size: {} chars ({:.1}% of full module; dependency bodies elided)\n\n",
        slice.slice_chars, ratio
    ));

    out.push_str("// --- Dependency Shells (KV-Cache Friendly, Bodies Elided) ---\n");
    for (name, hash, src) in &slice.dependency_shells {
        out.push_str(&format!("// [tile {} shell={}]\n{}\n", name, hash, src));
    }

    out.push_str("// --- Target Tile (Full Core + Tests) ---\n");
    out.push_str(&slice.target_full_source);
    out
}

pub fn render_slice_json(slice: &ContextSlice) -> String {
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str(&format!("  \"target\": {},\n", json_escape(&slice.target.id)));
    out.push_str(&format!(
        "  \"status\": {},\n",
        json_escape(if slice.target.is_stub {
            "stub"
        } else {
            "implemented"
        })
    ));
    out.push_str(&format!(
        "  \"shell_hash\": {},\n",
        json_escape(&slice.target.shell_hash)
    ));
    out.push_str(&format!(
        "  \"body_hash\": {},\n",
        json_escape(&slice.target.body_hash)
    ));
    out.push_str(&format!(
        "  \"tests_hash\": {},\n",
        json_escape(&slice.target.tests_hash)
    ));
    out.push_str(&format!(
        "  \"core_hash\": {},\n",
        json_escape(&slice.target.core_hash)
    ));
    out.push_str(&format!(
        "  \"full_module_chars\": {},\n",
        slice.full_module_chars
    ));
    out.push_str(&format!("  \"slice_chars\": {},\n", slice.slice_chars));
    let br: Vec<String> = slice.blast_radius.iter().map(|s| json_escape(s)).collect();
    out.push_str(&format!("  \"blast_radius\": [{}],\n", br.join(", ")));
    out.push_str("  \"dependency_shells\": [\n");
    for (i, (name, hash, src)) in slice.dependency_shells.iter().enumerate() {
        out.push_str(&format!(
            "    {{ \"name\": {}, \"shell_hash\": {}, \"source\": {} }}",
            json_escape(name),
            json_escape(hash),
            json_escape(src)
        ));
        if i + 1 < slice.dependency_shells.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("  ],\n");
    out.push_str(&format!(
        "  \"target_source\": {}\n",
        json_escape(&slice.target_full_source)
    ));
    out.push_str("}\n");
    out
}

pub fn fnv1a_hex(s: &str) -> String {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    format!("{:016x}", h)
}

/// Scope-aware AST symbol reference collector.
/// Properly respects local variable shadowing (`let`, params, `for`, `match` patterns, lambdas,
/// `ensures` bindings, `newtype` `self`, `record` invariant fields) and generic type parameters,
/// so comments, string literals, field names, and shadowed locals NEVER create false dependency edges.
pub fn collect_tile_symbol_refs(tile: &Tile, known: &BTreeSet<String>) -> TileSymbolRefs {
    let mut refs = TileSymbolRefs::default();
    match &tile.kind {
        TileKind::Type(t) => {
            let tparams: HashSet<String> = t.type_params.iter().cloned().collect();
            match &t.def {
                TypeDef::Newtype { base, refinement } => {
                    collect_type_ref(base, known, &tparams, &mut refs.shell_refs);
                    if let Some(e) = refinement {
                        let mut bound = HashSet::new();
                        bound.insert("self".to_string());
                        collect_expr_refs(e, known, &tparams, &bound, &mut refs.shell_refs);
                    }
                }
                TypeDef::Record { fields, invariant } => {
                    let mut bound = HashSet::new();
                    for f in fields {
                        collect_type_ref(&f.ty, known, &tparams, &mut refs.shell_refs);
                        bound.insert(f.name.clone());
                    }
                    if let Some(e) = invariant {
                        collect_expr_refs(e, known, &tparams, &bound, &mut refs.shell_refs);
                    }
                }
                TypeDef::Enum { variants } => {
                    for v in variants {
                        for f in &v.fields {
                            collect_type_ref(&f.ty, known, &tparams, &mut refs.shell_refs);
                        }
                    }
                }
            }
        }
        TileKind::Effect(e) => {
            let tparams = HashSet::new();
            for op in &e.ops {
                for p in &op.params {
                    collect_type_ref(&p.ty, known, &tparams, &mut refs.shell_refs);
                }
                collect_type_ref(&op.return_type, known, &tparams, &mut refs.shell_refs);
            }
        }
        TileKind::Fn(f) => {
            let tparams: HashSet<String> = f.type_params.iter().cloned().collect();
            let mut param_bound = HashSet::new();
            for p in &f.params {
                collect_type_ref(&p.ty, known, &tparams, &mut refs.shell_refs);
                param_bound.insert(p.name.clone());
            }
            for p in &f.params {
                if let Some(e) = &p.refinement {
                    collect_expr_refs(e, known, &tparams, &param_bound, &mut refs.shell_refs);
                }
            }
            collect_type_ref(&f.return_type, known, &tparams, &mut refs.shell_refs);
            for u in &f.uses {
                if known.contains(&u.effect) {
                    refs.shell_refs.insert(u.effect.clone());
                }
            }
            for r in &f.requires {
                collect_expr_refs(r, known, &tparams, &param_bound, &mut refs.shell_refs);
            }
            if let Some(ens) = &f.ensures {
                let mut ens_bound = param_bound.clone();
                ens_bound.insert(ens.result_binding.clone());
                for p in &ens.predicates {
                    collect_expr_refs(p, known, &tparams, &ens_bound, &mut refs.shell_refs);
                }
            }
            collect_block_refs(&f.body, known, &tparams, &param_bound, &mut refs.core_refs);
            for item in &f.tests {
                collect_test_item_refs(item, known, &tparams, &mut refs.core_refs);
            }
        }
    }
    refs
}

fn collect_test_item_refs(
    item: &TestItem,
    known: &BTreeSet<String>,
    tparams: &HashSet<String>,
    out: &mut BTreeSet<String>,
) {
    let mut bound = HashSet::new();
    let stmts = match item {
        TestItem::Case { stmts, .. } => stmts,
        TestItem::Property { params, stmts, .. } => {
            for p in params {
                collect_type_ref(&p.ty, known, tparams, out);
                bound.insert(p.name.clone());
            }
            for p in params {
                if let Some(e) = &p.refinement {
                    collect_expr_refs(e, known, tparams, &bound, out);
                }
            }
            stmts
        }
    };
    for s in stmts {
        match s {
            TestStmt::Let {
                name, ty, value, ..
            } => {
                if let Some(t) = ty {
                    collect_type_ref(t, known, tparams, out);
                }
                collect_expr_refs(value, known, tparams, &bound, out);
                bound.insert(name.clone());
            }
            TestStmt::Mock {
                effect,
                params,
                return_expr,
                ..
            } => {
                if known.contains(effect) {
                    out.insert(effect.clone());
                }
                let mut mock_bound = bound.clone();
                for p in params {
                    mock_bound.insert(p.clone());
                }
                collect_expr_refs(return_expr, known, tparams, &mock_bound, out);
            }
            TestStmt::Expect { expr, .. } | TestStmt::Expr { expr, .. } => {
                collect_expr_refs(expr, known, tparams, &bound, out);
            }
            TestStmt::ExpectCalled { effect, times, .. } => {
                if known.contains(effect) {
                    out.insert(effect.clone());
                }
                if let Some(t) = times {
                    collect_expr_refs(t, known, tparams, &bound, out);
                }
            }
            TestStmt::ExpectNotCalled { effect, .. } => {
                if known.contains(effect) {
                    out.insert(effect.clone());
                }
            }
        }
    }
}

fn collect_type_ref(
    tr: &TypeRef,
    known: &BTreeSet<String>,
    tparams: &HashSet<String>,
    out: &mut BTreeSet<String>,
) {
    if !tparams.contains(&tr.name) && known.contains(&tr.name) {
        out.insert(tr.name.clone());
    }
    for a in &tr.args {
        collect_type_ref(a, known, tparams, out);
    }
}

fn collect_block_refs(
    b: &Block,
    known: &BTreeSet<String>,
    tparams: &HashSet<String>,
    bound: &HashSet<String>,
    out: &mut BTreeSet<String>,
) {
    let mut local_bound = bound.clone();
    for s in &b.stmts {
        match s {
            Stmt::Let {
                name, ty, value, ..
            } => {
                if let Some(t) = ty {
                    collect_type_ref(t, known, tparams, out);
                }
                collect_expr_refs(value, known, tparams, &local_bound, out);
                local_bound.insert(name.clone());
            }
            Stmt::Return { value, .. } => {
                if let Some(e) = value {
                    collect_expr_refs(e, known, tparams, &local_bound, out);
                }
            }
            Stmt::For {
                var, iter, body, ..
            } => {
                collect_expr_refs(iter, known, tparams, &local_bound, out);
                let mut loop_bound = local_bound.clone();
                loop_bound.insert(var.clone());
                collect_block_refs(body, known, tparams, &loop_bound, out);
            }
            Stmt::Expr { expr, .. } => {
                collect_expr_refs(expr, known, tparams, &local_bound, out);
            }
        }
    }
    if let Some(tail) = &b.tail {
        collect_expr_refs(tail, known, tparams, &local_bound, out);
    }
}

fn collect_expr_refs(
    e: &Expr,
    known: &BTreeSet<String>,
    tparams: &HashSet<String>,
    bound: &HashSet<String>,
    out: &mut BTreeSet<String>,
) {
    match &e.kind {
        ExprKind::Ident(name) => {
            if !bound.contains(name) && known.contains(name) {
                out.insert(name.clone());
            }
        }
        ExprKind::FieldAccess { target, .. } => {
            collect_expr_refs(target, known, tparams, bound, out)
        }
        ExprKind::Call { callee, args } => {
            collect_expr_refs(callee, known, tparams, bound, out);
            for a in args {
                collect_expr_refs(&a.value, known, tparams, bound, out);
            }
        }
        ExprKind::RecordLit {
            type_name,
            type_args,
            fields,
        } => {
            if !tparams.contains(type_name) && known.contains(type_name) {
                out.insert(type_name.clone());
            }
            for ta in type_args {
                collect_type_ref(ta, known, tparams, out);
            }
            for (_, v, _) in fields {
                collect_expr_refs(v, known, tparams, bound, out);
            }
        }
        ExprKind::Lambda {
            params,
            return_type,
            body,
        } => {
            let mut lam_bound = bound.clone();
            for p in params {
                if let Some(t) = &p.ty {
                    collect_type_ref(t, known, tparams, out);
                }
                lam_bound.insert(p.name.clone());
            }
            if let Some(r) = return_type {
                collect_type_ref(r, known, tparams, out);
            }
            collect_expr_refs(body, known, tparams, &lam_bound, out);
        }
        ExprKind::RecordUpdate { base, updates } => {
            collect_expr_refs(base, known, tparams, bound, out);
            for (_, v, _) in updates {
                collect_expr_refs(v, known, tparams, bound, out);
            }
        }
        ExprKind::ListLit(xs) => {
            for x in xs {
                collect_expr_refs(x, known, tparams, bound, out);
            }
        }
        ExprKind::Unary { expr, .. } | ExprKind::Try(expr) => {
            collect_expr_refs(expr, known, tparams, bound, out)
        }
        ExprKind::Binary { left, right, .. } => {
            collect_expr_refs(left, known, tparams, bound, out);
            collect_expr_refs(right, known, tparams, bound, out);
        }
        ExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            collect_expr_refs(cond, known, tparams, bound, out);
            collect_block_refs(then_block, known, tparams, bound, out);
            if let Some(eb) = else_branch {
                collect_expr_refs(eb, known, tparams, bound, out);
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_expr_refs(scrutinee, known, tparams, bound, out);
            for arm in arms {
                let mut arm_bound = bound.clone();
                collect_pattern_refs(&arm.pattern, known, &mut arm_bound, out);
                collect_expr_refs(&arm.body, known, tparams, &arm_bound, out);
            }
        }
        ExprKind::Parallel { branches } => {
            for (_, b, _) in branches {
                collect_expr_refs(b, known, tparams, bound, out);
            }
        }
        ExprKind::Block(blk) => collect_block_refs(blk, known, tparams, bound, out),
        ExprKind::Return(val) => {
            if let Some(v) = val {
                collect_expr_refs(v, known, tparams, bound, out);
            }
        }
        ExprKind::IntLit(_)
        | ExprKind::FloatLit(_)
        | ExprKind::BoolLit(_)
        | ExprKind::StringLit(_)
        | ExprKind::UnitLit
        | ExprKind::Todo(_) => {}
    }
}

fn collect_pattern_refs(
    p: &Pattern,
    known: &BTreeSet<String>,
    bound: &mut HashSet<String>,
    out: &mut BTreeSet<String>,
) {
    match p {
        Pattern::Ident(name, _) => {
            bound.insert(name.clone());
        }
        Pattern::Variant { path, args, .. } => {
            if let Some(first) = path.first() {
                if known.contains(first) {
                    out.insert(first.clone());
                }
            }
            for a in args {
                collect_pattern_refs(&a.pattern, known, bound, out);
            }
        }
        _ => {}
    }
}

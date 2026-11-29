use std::collections::{BTreeSet, HashMap};

use crate::ast::*;
use crate::diagnostic::json_escape;
use crate::fmt::{format_module, format_tile, format_tile_shell};

#[derive(Debug, Clone)]
pub struct TileSummary {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub intent: Option<String>,
    pub shell_hash: String,
    pub core_hash: String,
    pub dependencies: Vec<String>,
    pub dependents: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ContextSlice {
    pub target: TileSummary,
    pub target_full_source: String,
    pub dependency_shells: Vec<(String, String, String)>, // (name, shell_hash, shell_source)
    pub blast_radius: Vec<String>,
    pub full_module_chars: usize,
    pub slice_chars: usize,
}

pub fn build_tile_index(module: &ModuleFile) -> Vec<TileSummary> {
    let mod_name = module.module_path.join(".");
    let known: BTreeSet<String> = module.tiles.iter().map(|t| t.name().to_string()).collect();

    let mut deps_map: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut rev_deps: HashMap<String, BTreeSet<String>> = HashMap::new();

    for tile in &module.tiles {
        let name = tile.name().to_string();
        let mut deps = BTreeSet::new();
        collect_tile_refs(tile, &known, &mut deps);
        deps.remove(&name);
        for d in &deps {
            rev_deps.entry(d.clone()).or_default().insert(name.clone());
        }
        deps_map.insert(name, deps);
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
            let shell = format_tile_shell(tile);
            let full = format_tile(tile, false);
            TileSummary {
                id: format!("{}::{}", mod_name, name),
                name: name.clone(),
                kind,
                intent: tile.intent().map(|s| s.to_string()),
                shell_hash: fnv1a_hex(&shell),
                core_hash: fnv1a_hex(&full),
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

    // Expand transitive type/effect dependencies for shell completeness, but NEVER include dependency function bodies!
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
            let hash = fnv1a_hex(&shell);
            dependency_shells.push((tile.name().to_string(), hash, shell));
        }
    }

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
        "shell_hash: {} | core_hash: {}\n",
        slice.target.shell_hash, slice.target.core_hash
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
        "  \"shell_hash\": {},\n",
        json_escape(&slice.target.shell_hash)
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

fn fnv1a_hex(s: &str) -> String {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    format!("{:016x}", h)
}

fn collect_tile_refs(tile: &Tile, known: &BTreeSet<String>, out: &mut BTreeSet<String>) {
    match &tile.kind {
        TileKind::Type(t) => match &t.def {
            TypeDef::Newtype { base, refinement } => {
                collect_type_ref(base, known, out);
                if let Some(e) = refinement {
                    collect_expr_refs(e, known, out);
                }
            }
            TypeDef::Record { fields, invariant } => {
                for f in fields {
                    collect_type_ref(&f.ty, known, out);
                }
                if let Some(e) = invariant {
                    collect_expr_refs(e, known, out);
                }
            }
            TypeDef::Enum { variants } => {
                for v in variants {
                    for f in &v.fields {
                        collect_type_ref(&f.ty, known, out);
                    }
                }
            }
        },
        TileKind::Effect(e) => {
            for op in &e.ops {
                for p in &op.params {
                    collect_type_ref(&p.ty, known, out);
                }
                collect_type_ref(&op.return_type, known, out);
            }
        }
        TileKind::Fn(f) => {
            for p in &f.params {
                collect_type_ref(&p.ty, known, out);
                if let Some(e) = &p.refinement {
                    collect_expr_refs(e, known, out);
                }
            }
            collect_type_ref(&f.return_type, known, out);
            for u in &f.uses {
                if known.contains(&u.effect) {
                    out.insert(u.effect.clone());
                }
            }
            for r in &f.requires {
                collect_expr_refs(r, known, out);
            }
            if let Some(ens) = &f.ensures {
                for p in &ens.predicates {
                    collect_expr_refs(p, known, out);
                }
            }
            collect_block_refs(&f.body, known, out);
        }
    }
}

fn collect_type_ref(tr: &TypeRef, known: &BTreeSet<String>, out: &mut BTreeSet<String>) {
    if known.contains(&tr.name) {
        out.insert(tr.name.clone());
    }
    for a in &tr.args {
        collect_type_ref(a, known, out);
    }
}

fn collect_block_refs(b: &Block, known: &BTreeSet<String>, out: &mut BTreeSet<String>) {
    for s in &b.stmts {
        match s {
            Stmt::Let { ty, value, .. } => {
                if let Some(t) = ty {
                    collect_type_ref(t, known, out);
                }
                collect_expr_refs(value, known, out);
            }
            Stmt::Return { value, .. } => {
                if let Some(e) = value {
                    collect_expr_refs(e, known, out);
                }
            }
            Stmt::For { iter, body, .. } => {
                collect_expr_refs(iter, known, out);
                collect_block_refs(body, known, out);
            }
            Stmt::Expr { expr, .. } => collect_expr_refs(expr, known, out),
        }
    }
    if let Some(tail) = &b.tail {
        collect_expr_refs(tail, known, out);
    }
}

fn collect_expr_refs(e: &Expr, known: &BTreeSet<String>, out: &mut BTreeSet<String>) {
    match &e.kind {
        ExprKind::Ident(name) => {
            if known.contains(name) {
                out.insert(name.clone());
            }
        }
        ExprKind::FieldAccess { target, .. } => collect_expr_refs(target, known, out),
        ExprKind::Call { callee, args } => {
            collect_expr_refs(callee, known, out);
            for a in args {
                collect_expr_refs(&a.value, known, out);
            }
        }
        ExprKind::RecordLit {
            type_name,
            type_args,
            fields,
        } => {
            if known.contains(type_name) {
                out.insert(type_name.clone());
            }
            for ta in type_args {
                collect_type_ref(ta, known, out);
            }
            for (_, v, _) in fields {
                collect_expr_refs(v, known, out);
            }
        }
        ExprKind::Lambda {
            params,
            return_type,
            body,
        } => {
            for p in params {
                if let Some(t) = &p.ty {
                    collect_type_ref(t, known, out);
                }
            }
            if let Some(r) = return_type {
                collect_type_ref(r, known, out);
            }
            collect_expr_refs(body, known, out);
        }
        ExprKind::RecordUpdate { base, updates } => {
            collect_expr_refs(base, known, out);
            for (_, v, _) in updates {
                collect_expr_refs(v, known, out);
            }
        }
        ExprKind::ListLit(xs) => {
            for x in xs {
                collect_expr_refs(x, known, out);
            }
        }
        ExprKind::Unary { expr, .. } | ExprKind::Try(expr) => collect_expr_refs(expr, known, out),
        ExprKind::Binary { left, right, .. } => {
            collect_expr_refs(left, known, out);
            collect_expr_refs(right, known, out);
        }
        ExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            collect_expr_refs(cond, known, out);
            collect_block_refs(then_block, known, out);
            if let Some(eb) = else_branch {
                collect_expr_refs(eb, known, out);
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_expr_refs(scrutinee, known, out);
            for arm in arms {
                collect_pattern_refs(&arm.pattern, known, out);
                collect_expr_refs(&arm.body, known, out);
            }
        }
        ExprKind::Parallel { branches } => {
            for (_, b, _) in branches {
                collect_expr_refs(b, known, out);
            }
        }
        ExprKind::Block(blk) => collect_block_refs(blk, known, out),
        ExprKind::Return(val) => {
            if let Some(v) = val {
                collect_expr_refs(v, known, out);
            }
        }
        ExprKind::IntLit(_)
        | ExprKind::FloatLit(_)
        | ExprKind::BoolLit(_)
        | ExprKind::StringLit(_)
        | ExprKind::UnitLit => {}
    }
}

fn collect_pattern_refs(p: &Pattern, known: &BTreeSet<String>, out: &mut BTreeSet<String>) {
    if let Pattern::Variant { path, args, .. } = p {
        if let Some(first) = path.first() {
            if known.contains(first) {
                out.insert(first.clone());
            }
        }
        for a in args {
            collect_pattern_refs(&a.pattern, known, out);
        }
    }
}

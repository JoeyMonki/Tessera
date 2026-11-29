use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};

use crate::ast::*;
use crate::checker::ImportedSymbols;

#[derive(Debug, Clone, Copy, Default)]
pub struct TsEmitOptions {
    pub emit_contracts: bool,
}

/// Emit clean, zero-dependency TypeScript from a verified Tessera module.
/// - Pure functions emit as synchronous TS functions.
/// - Effectful functions emit as `async function(..., caps: { ... })` with zero source-level async coloring.
/// - `parallel { a: e1, b: e2 }` emits as `Promise.all` structured concurrency.
pub fn emit_typescript(module: &ModuleFile) -> String {
    emit_typescript_with_options(module, &ImportedSymbols::default(), TsEmitOptions::default())
}

pub fn emit_typescript_with_imports<'a>(
    module: &'a ModuleFile,
    imports: &ImportedSymbols<'a>,
) -> String {
    emit_typescript_with_options(module, imports, TsEmitOptions::default())
}

pub fn emit_typescript_with_options<'a>(
    module: &'a ModuleFile,
    imports: &ImportedSymbols<'a>,
    opts: TsEmitOptions,
) -> String {
    let mut emitter = TsEmitter::new(module, imports, opts);
    emitter.emit_module()
}

struct TsEmitter<'a> {
    module: &'a ModuleFile,
    types: HashMap<String, &'a TypeTile>,
    effects: HashMap<String, &'a EffectTile>,
    fns: HashMap<String, &'a FnTile>,
    opts: TsEmitOptions,
    scopes: RefCell<Vec<HashMap<String, String>>>,
    var_types: RefCell<Vec<HashMap<String, String>>>,
    used_names: RefCell<HashSet<String>>,
    temp_seq: Cell<usize>,
}

impl<'a> TsEmitter<'a> {
    fn new(module: &'a ModuleFile, imports: &ImportedSymbols<'a>, opts: TsEmitOptions) -> Self {
        let mut types = imports.types.clone();
        let mut effects = imports.effects.clone();
        let mut fns = imports.fns.clone();
        for t in &module.tiles {
            match &t.kind {
                TileKind::Type(td) => {
                    types.insert(td.name.clone(), td);
                }
                TileKind::Effect(ef) => {
                    effects.insert(ef.name.clone(), ef);
                }
                TileKind::Fn(f) => {
                    fns.insert(f.name.clone(), f);
                }
            }
        }
        Self {
            module,
            types,
            effects,
            fns,
            opts,
            scopes: RefCell::new(Vec::new()),
            var_types: RefCell::new(Vec::new()),
            used_names: RefCell::new(HashSet::new()),
            temp_seq: Cell::new(0),
        }
    }

    fn next_id(&self) -> usize {
        let id = self.temp_seq.get() + 1;
        self.temp_seq.set(id);
        id
    }

    fn reset_fn_scope(&self) {
        self.scopes.borrow_mut().clear();
        self.var_types.borrow_mut().clear();
        self.used_names.borrow_mut().clear();
        self.temp_seq.set(0);
        self.scopes.borrow_mut().push(HashMap::new());
        self.var_types.borrow_mut().push(HashMap::new());
    }

    fn push_scope(&self) {
        self.scopes.borrow_mut().push(HashMap::new());
        self.var_types.borrow_mut().push(HashMap::new());
    }

    fn pop_scope(&self) {
        self.scopes.borrow_mut().pop();
        self.var_types.borrow_mut().pop();
    }

    fn record_var_type(&self, name: &str, ty_name: String) {
        if let Some(top) = self.var_types.borrow_mut().last_mut() {
            top.insert(name.to_string(), ty_name);
        }
    }

    fn lookup_var_type(&self, name: &str) -> Option<String> {
        for scope in self.var_types.borrow().iter().rev() {
            if let Some(t) = scope.get(name) {
                return Some(t.clone());
            }
        }
        None
    }

    fn infer_expr_type_name(&self, expr: &Expr) -> Option<String> {
        match &expr.kind {
            ExprKind::FloatLit(_) => Some("Float".into()),
            ExprKind::IntLit(_) => Some("Int".into()),
            ExprKind::BoolLit(_) => Some("Bool".into()),
            ExprKind::StringLit(_) => Some("String".into()),
            ExprKind::Ident(name) => self.lookup_var_type(name),
            ExprKind::Unary {
                op: UnaryOp::Neg,
                expr: inner,
            } => self.infer_expr_type_name(inner),
            ExprKind::Binary { op, left, right } => match op {
                BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => {
                    let lt = self.infer_expr_type_name(left);
                    if lt.as_deref() == Some("Float") {
                        return lt;
                    }
                    let rt = self.infer_expr_type_name(right);
                    if rt.as_deref() == Some("Float") {
                        return rt;
                    }
                    lt.or(rt)
                }
                _ => Some("Bool".into()),
            },
            ExprKind::Call { callee, .. } => {
                if let ExprKind::Ident(name) = &callee.kind {
                    if let Some(f) = self.fns.get(name) {
                        return Some(f.return_type.name.clone());
                    }
                    if self.types.contains_key(name) {
                        return Some(name.clone());
                    }
                }
                if let ExprKind::FieldAccess { target, field } = &callee.kind {
                    if let ExprKind::Ident(ns) = &target.kind {
                        if let Some(eff) = self.effects.get(ns) {
                            if let Some(op) = eff.ops.iter().find(|o| &o.name == field) {
                                return Some(op.return_type.name.clone());
                            }
                        }
                    }
                }
                None
            }
            ExprKind::FieldAccess { target, field } => {
                let rec_ty = self.infer_expr_type_name(target)?;
                if let Some(td) = self.types.get(&rec_ty) {
                    if let TypeDef::Record { fields, .. } = &td.def {
                        if let Some(fd) = fields.iter().find(|f| &f.name == field) {
                            return Some(fd.ty.name.clone());
                        }
                    }
                    if let TypeDef::Newtype { base, .. } = &td.def {
                        if field == "value" {
                            return Some(base.name.clone());
                        }
                    }
                }
                None
            }
            ExprKind::If {
                then_block,
                else_branch,
                ..
            } => then_block
                .tail
                .as_ref()
                .and_then(|e| self.infer_expr_type_name(e))
                .or_else(|| {
                    else_branch
                        .as_deref()
                        .and_then(|e| self.infer_expr_type_name(e))
                }),
            ExprKind::Block(blk) => blk
                .tail
                .as_ref()
                .and_then(|e| self.infer_expr_type_name(e)),
            ExprKind::Match { arms, .. } => arms
                .iter()
                .find_map(|a| self.infer_expr_type_name(&a.body)),
            ExprKind::RecordLit { type_name, .. } => Some(type_name.clone()),
            ExprKind::RecordUpdate { base, .. } => self.infer_expr_type_name(base),
            _ => None,
        }
    }

    fn is_float_expr(&self, expr: &Expr) -> bool {
        self.infer_expr_type_name(expr).as_deref() == Some("Float")
    }

    fn bind_exact(&self, name: &str) {
        self.used_names.borrow_mut().insert(name.to_string());
        if let Some(top) = self.scopes.borrow_mut().last_mut() {
            top.insert(name.to_string(), name.to_string());
        }
    }

    fn bind_local(&self, name: &str) -> String {
        let mut used = self.used_names.borrow_mut();
        let js_name = if name == "_" {
            format!("__unused_{}", self.next_id())
        } else if used.contains(name) || is_js_reserved(name) {
            let mut candidate = format!("{}__{}", name, self.next_id());
            while used.contains(&candidate) {
                candidate = format!("{}__{}", name, self.next_id());
            }
            candidate
        } else {
            name.to_string()
        };
        used.insert(js_name.clone());
        drop(used);
        if let Some(top) = self.scopes.borrow_mut().last_mut() {
            top.insert(name.to_string(), js_name.clone());
        }
        js_name
    }

    fn resolve_var(&self, name: &str) -> String {
        let scopes = self.scopes.borrow();
        for scope in scopes.iter().rev() {
            if let Some(mapped) = scope.get(name) {
                return mapped.clone();
            }
        }
        name.to_string()
    }

    fn is_local_var(&self, name: &str) -> bool {
        let scopes = self.scopes.borrow();
        scopes.iter().rev().any(|s| s.contains_key(name))
    }

    fn emit_module(&mut self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "// Generated by Tessera v0.2 from module `{}`\n",
            self.module.module_path.join(".")
        ));
        out.push_str("// Zero-dependency TypeScript output with explicit capability injection.\n\n");

        // Emit ESM imports for cross-module symbols
        for imp in &self.module.imports {
            let mod_file = format!("./{}.ts", imp.path.join("."));
            let mut ts_syms = Vec::new();
            for sym in &imp.symbols {
                if self.effects.contains_key(sym) {
                    ts_syms.push(format!("type {}Effect", sym));
                } else {
                    ts_syms.push(sym.clone());
                    if let Some(td) = self.types.get(sym) {
                        if matches!(td.def, TypeDef::Record { invariant: Some(_), .. }) {
                            ts_syms.push(format!("__check_{}", sym));
                        }
                    }
                }
            }
            if !ts_syms.is_empty() {
                out.push_str(&format!(
                    "import {{ {} }} from {:?};\n",
                    ts_syms.join(", "),
                    mod_file
                ));
            }
        }
        if !self.module.imports.is_empty() {
            out.push('\n');
        }
        out.push_str("export type Result<T, E> = { readonly ok: true; readonly value: T } | { readonly ok: false; readonly error: E };\n");
        out.push_str("export type Option<T> = { readonly some: true; readonly value: T } | { readonly some: false };\n");
        out.push_str("export const Ok = <T, E = never>(value: T): Result<T, E> => ({ ok: true, value });\n");
        out.push_str("export const Err = <E, T = never>(error: E): Result<T, E> => ({ ok: false, error });\n");
        out.push_str("export const Some = <T>(value: T): Option<T> => ({ some: true, value });\n");
        out.push_str("export const None: Option<never> = { some: false };\n");
        out.push_str("const __len = (v: string | readonly unknown[]): number => (typeof v === \"string\" ? Array.from(v).length : v.length);\n");
        out.push_str("const __unwrap_val = (v: any): any => (v !== null && typeof v === \"object\" && \"value\" in v ? v.value : v);\n");
        out.push_str("const __min = (a: number, b: number): number => Math.min(a, b);\n");
        out.push_str("const __max = (a: number, b: number): number => Math.max(a, b);\n");
        out.push_str("const __clamp = (v: number, lo: number, hi: number): number => Math.min(hi, Math.max(lo, v));\n");
        out.push_str("function __assert(cond: boolean, msg: string): void { if (!cond) throw new Error(msg); }\n");
        out.push_str("function __eq(a: unknown, b: unknown): boolean {\n");
        out.push_str("  if (a === b) return true;\n");
        out.push_str("  if (typeof a !== \"object\" || typeof b !== \"object\" || a === null || b === null) return false;\n");
        out.push_str("  if (a instanceof Map || b instanceof Map) {\n");
        out.push_str("    if (!(a instanceof Map && b instanceof Map) || a.size !== b.size) return false;\n");
        out.push_str("    for (const [k, v] of a) { if (!b.has(k) || !__eq(v, b.get(k))) return false; }\n");
        out.push_str("    return true;\n");
        out.push_str("  }\n");
        out.push_str("  if (Array.isArray(a) || Array.isArray(b)) {\n");
        out.push_str("    if (!(Array.isArray(a) && Array.isArray(b)) || a.length !== b.length) return false;\n");
        out.push_str("    return a.every((v, i) => __eq(v, b[i]));\n");
        out.push_str("  }\n");
        out.push_str("  const ka = Object.keys(a as Record<string, unknown>);\n");
        out.push_str("  const kb = Object.keys(b as Record<string, unknown>);\n");
        out.push_str("  if (ka.length !== kb.length) return false;\n");
        out.push_str("  return ka.every((k) => Object.prototype.hasOwnProperty.call(b, k) && __eq((a as any)[k], (b as any)[k]));\n");
        out.push_str("}\n");
        out.push_str("export type TMap<K, V> = { readonly __entries: ReadonlyMap<string, readonly [K, V]> };\n");
        out.push_str("function __mkey(k: unknown): string {\n");
        out.push_str("  if (typeof k !== \"object\" || k === null) return `${typeof k}:${String(k)}`;\n");
        out.push_str("  if (Array.isArray(k)) return `[${k.map(__mkey).join(\",\")}]`;\n");
        out.push_str("  if (k instanceof Map) return `M{${Array.from(k.entries()).sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0).map(([ek, ev]) => `${ek}=>${__mkey(ev)}`).join(\",\")}}`;\n");
        out.push_str("  const obj = k as Record<string, unknown>;\n");
        out.push_str("  return `{${Object.keys(obj).sort().map((p) => `${JSON.stringify(p)}:${__mkey(obj[p])}`).join(\",\")}}`;\n");
        out.push_str("}\n");
        out.push_str("const __map_empty = <K, V>(): TMap<K, V> => ({ __entries: new Map() });\n");
        out.push_str("const __map_set = <K, V>(m: TMap<K, V>, k: K, v: V): TMap<K, V> => { const n = new Map(m.__entries); n.set(__mkey(k), [k, v]); return { __entries: n }; };\n");
        out.push_str("const __map_get = <K, V>(m: TMap<K, V>, k: K): Option<V> => { const hit = m.__entries.get(__mkey(k)); return hit ? Some(hit[1]) : None; };\n");
        out.push_str("const __map_has = <K, V>(m: TMap<K, V>, k: K): boolean => m.__entries.has(__mkey(k));\n");
        out.push_str("const __map_remove = <K, V>(m: TMap<K, V>, k: K): TMap<K, V> => { const n = new Map(m.__entries); n.delete(__mkey(k)); return { __entries: n }; };\n");
        out.push_str("const __map_len = <K, V>(m: TMap<K, V>): number => m.__entries.size;\n");
        out.push_str("const __map_keys = <K, V>(m: TMap<K, V>): readonly K[] => Array.from(m.__entries.values(), (e) => e[0]);\n");
        out.push_str("const __map_values = <K, V>(m: TMap<K, V>): readonly V[] => Array.from(m.__entries.values(), (e) => e[1]);\n\n");

        for tile in &self.module.tiles {
            let exp = if tile.is_pub { "export " } else { "" };
            if let Some(intent) = tile.intent() {
                out.push_str(&format!("/** @intent {} */\n", intent));
            }
            match &tile.kind {
                TileKind::Type(t) => out.push_str(&self.emit_type(t, exp)),
                TileKind::Effect(e) => out.push_str(&self.emit_effect(e, exp)),
                TileKind::Fn(f) => out.push_str(&self.emit_fn(f, exp)),
            }
            out.push('\n');
        }
        out
    }

    fn ts_type(&self, tr: &TypeRef) -> String {
        match tr.name.as_str() {
            "Int" | "Float" => "number".into(),
            "Bool" => "boolean".into(),
            "String" => "string".into(),
            "Unit" => "void".into(),
            "List" => format!("readonly {}[]", self.ts_type(&tr.args[0])),
            "Map" => format!(
                "TMap<{}, {}>",
                self.ts_type(&tr.args[0]),
                self.ts_type(&tr.args[1])
            ),
            "Option" => format!("Option<{}>", self.ts_type(&tr.args[0])),
            "Result" => format!(
                "Result<{}, {}>",
                self.ts_type(&tr.args[0]),
                self.ts_type(&tr.args[1])
            ),
            "Fn" if !tr.args.is_empty() => {
                let ret = self.ts_type(tr.args.last().unwrap());
                let ps: Vec<String> = tr.args[..tr.args.len() - 1]
                    .iter()
                    .enumerate()
                    .map(|(i, a)| format!("a{}: {}", i, self.ts_type(a)))
                    .collect();
                format!("(({}) => {})", ps.join(", "), ret)
            }
            other => {
                if tr.args.is_empty() {
                    other.to_string()
                } else {
                    let args: Vec<String> = tr.args.iter().map(|a| self.ts_type(a)).collect();
                    format!("{}<{}>", other, args.join(", "))
                }
            }
        }
    }

    fn emit_type(&self, t: &TypeTile, exp: &str) -> String {
        let mut out = String::new();
        let tparams = if t.type_params.is_empty() {
            String::new()
        } else {
            format!("<{}>", t.type_params.join(", "))
        };
        match &t.def {
            TypeDef::Newtype { base, refinement } => {
                let bts = self.ts_type(base);
                out.push_str(&format!(
                    "{}interface {}{} {{ readonly __brand: {:?}; readonly value: {}; }}\n",
                    exp, t.name, tparams, t.name, bts
                ));
                out.push_str(&format!(
                    "{}function {}{}(self: {}): {}{} {{\n",
                    exp, t.name, tparams, bts, t.name, tparams
                ));
                if let Some(pred) = refinement {
                    out.push_str(&format!(
                        "  __assert({}, \"Refinement failed for {}\");\n",
                        self.emit_expr(pred, false),
                        t.name
                    ));
                }
                out.push_str(&format!(
                    "  return {{ __brand: {:?}, value: self }};\n}}\n",
                    t.name
                ));
            }
            TypeDef::Record { fields, invariant } => {
                out.push_str(&format!("{}interface {}{} {{\n", exp, t.name, tparams));
                for f in fields {
                    out.push_str(&format!("  readonly {}: {};\n", f.name, self.ts_type(&f.ty)));
                }
                out.push_str("}\n");
                if let Some(inv) = invariant {
                    let destruct: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
                    out.push_str(&format!(
                        "{}function __check_{}{}(v: {}{}): {}{} {{\n  const {{ {} }} = v;\n  __assert({}, \"Record invariant failed for {}\");\n  return v;\n}}\n",
                        exp,
                        t.name,
                        tparams,
                        t.name,
                        tparams,
                        t.name,
                        tparams,
                        destruct.join(", "),
                        self.emit_expr(inv, false),
                        t.name
                    ));
                }
            }
            TypeDef::Enum { variants } => {
                let parts: Vec<String> = variants
                    .iter()
                    .map(|v| {
                        if v.fields.is_empty() {
                            format!("{{ readonly _tag: {:?} }}", v.name)
                        } else {
                            let fs: Vec<String> = v
                                .fields
                                .iter()
                                .map(|f| format!("readonly {}: {}", f.name, self.ts_type(&f.ty)))
                                .collect();
                            format!("{{ readonly _tag: {:?}; {} }}", v.name, fs.join("; "))
                        }
                    })
                    .collect();
                out.push_str(&format!(
                    "{}type {}{} = {};\n",
                    exp,
                    t.name,
                    tparams,
                    parts.join(" | ")
                ));
                let any_args = if t.type_params.is_empty() {
                    String::new()
                } else {
                    format!("<{}>", t.type_params.iter().map(|_| "any").collect::<Vec<_>>().join(", "))
                };
                out.push_str(&format!("{}const {} = {{\n", exp, t.name));
                for v in variants {
                    if v.fields.is_empty() {
                        out.push_str(&format!(
                            "  {}: {{ _tag: {:?} }} as {}{},\n",
                            v.name, v.name, t.name, any_args
                        ));
                    } else {
                        let ps: Vec<String> = v
                            .fields
                            .iter()
                            .map(|f| format!("{}: {}", f.name, self.ts_type(&f.ty)))
                            .collect();
                        let names: Vec<&str> = v.fields.iter().map(|f| f.name.as_str()).collect();
                        out.push_str(&format!(
                            "  {}: {}({{ {} }}: {{ {} }}): {}{} => ({{ _tag: {:?}, {} }}),\n",
                            v.name,
                            tparams,
                            names.join(", "),
                            ps.join("; "),
                            t.name,
                            tparams,
                            v.name,
                            names.join(", ")
                        ));
                    }
                }
                out.push_str("} as const;\n");
            }
        }
        out
    }

    fn emit_effect(&self, e: &EffectTile, exp: &str) -> String {
        let mut out = format!("{}interface {}Effect {{\n", exp, e.name);
        for op in &e.ops {
            let ret = self.ts_type(&op.return_type);
            let params_str = if op.params.is_empty() {
                String::new()
            } else {
                let ps: Vec<String> = op
                    .params
                    .iter()
                    .map(|p| format!("{}: {}", p.name, self.ts_type(&p.ty)))
                    .collect();
                format!("args: {{ {} }}", ps.join("; "))
            };
            out.push_str(&format!(
                "  readonly {}: ({}) => {} | Promise<{}>;\n",
                op.name, params_str, ret, ret
            ));
        }
        out.push_str("}\n");
        out
    }

    fn emit_fn(&self, f: &FnTile, exp: &str) -> String {
        self.reset_fn_scope();
        let mut param_bindings: Vec<(String, String)> = Vec::new();
        for p in &f.params {
            let local = if is_js_reserved(&p.name) {
                self.bind_local(&p.name)
            } else {
                self.bind_exact(&p.name);
                p.name.clone()
            };
            self.record_var_type(&p.name, p.ty.name.clone());
            param_bindings.push((p.name.clone(), local));
        }
        let is_async = !f.uses.is_empty();
        let mut eff_names: BTreeSet<String> = BTreeSet::new();
        for u in &f.uses {
            eff_names.insert(u.effect.clone());
        }

        let args_type = if f.params.is_empty() {
            String::new()
        } else {
            let ps: Vec<String> = f
                .params
                .iter()
                .map(|p| format!("{}: {}", p.name, self.ts_type(&p.ty)))
                .collect();
            format!("args: {{ {} }}", ps.join("; "))
        };
        let caps_type = if eff_names.is_empty() {
            String::new()
        } else {
            let cs: Vec<String> = eff_names
                .iter()
                .map(|e| format!("{}: {}Effect", e, e))
                .collect();
            format!("caps: {{ {} }}", cs.join("; "))
        };
        let sig_params = match (args_type.is_empty(), caps_type.is_empty()) {
            (true, true) => String::new(),
            (false, true) => args_type,
            (true, false) => caps_type,
            (false, false) => format!("{}, {}", args_type, caps_type),
        };

        let ret_ts = self.ts_type(&f.return_type);
        let full_ret = if is_async {
            format!("Promise<{}>", ret_ts)
        } else {
            ret_ts
        };

        let fn_tparams = if f.type_params.is_empty() {
            String::new()
        } else {
            format!("<{}>", f.type_params.join(", "))
        };
        let mut out = format!(
            "{}{}function {}{}({}): {} {{\n",
            exp,
            if is_async { "async " } else { "" },
            f.name,
            fn_tparams,
            sig_params,
            full_ret
        );
        if !param_bindings.is_empty() {
            let bindings: Vec<String> = param_bindings
                .iter()
                .map(|(orig, local)| {
                    if orig == local {
                        orig.clone()
                    } else {
                        format!("{}: {}", orig, local)
                    }
                })
                .collect();
            out.push_str(&format!("  const {{ {} }} = args;\n", bindings.join(", ")));
        }
        for p in &f.params {
            if let Some(pred) = &p.refinement {
                out.push_str(&format!(
                    "  __assert({}, \"Refinement failed for parameter `{}`\");\n",
                    self.emit_expr(pred, false),
                    p.name
                ));
            }
        }
        for req in &f.requires {
            out.push_str(&format!(
                "  __assert({}, \"Precondition `requires` failed in `{}`\");\n",
                self.emit_expr(req, false),
                f.name
            ));
        }

        if self.opts.emit_contracts {
            if let Some(ens) = &f.ensures {
                let pure_preds: Vec<&Expr> = ens
                    .predicates
                    .iter()
                    .filter(|p| !expr_uses_trace_pred(p))
                    .collect();
                if !pure_preds.is_empty() {
                    out.push_str(&format!(
                        "  const __body = {}() => {{\n",
                        if is_async { "async " } else { "" }
                    ));
                    out.push_str(&self.emit_block_stmts(&f.body, 2, is_async, false));
                    out.push_str("  };\n");
                    let res_js = self.bind_local(&ens.result_binding);
                    out.push_str(&format!(
                        "  const {} = {}__body();\n",
                        res_js,
                        if is_async { "await " } else { "" }
                    ));
                    for pred in pure_preds {
                        out.push_str(&format!(
                            "  __assert({}, \"Postcondition `ensures` failed in `{}`\");\n",
                            self.emit_expr(pred, false),
                            f.name
                        ));
                    }
                    out.push_str(&format!("  return {};\n}}\n", res_js));
                    return out;
                }
            }
        }

        out.push_str(&self.emit_block_stmts(&f.body, 1, is_async, false));
        out.push_str("}\n");
        out
    }

    fn emit_block_stmts(
        &self,
        block: &Block,
        level: usize,
        is_async: bool,
        return_tail: bool,
    ) -> String {
        self.push_scope();
        let pad = "  ".repeat(level);
        let mut out = String::new();
        for stmt in &block.stmts {
            match stmt {
                Stmt::Let { name, ty, value, .. } => {
                    out.push_str(&self.emit_let_with_try(name, ty.as_ref(), value, level, is_async));
                }
                Stmt::Return { value, .. } => match value {
                    Some(v) => {
                        if expr_has_control_flow(v) {
                            let tmp = format!("__ret_{}", self.next_id());
                            out.push_str(&format!("{}let {}!: any;\n", pad, tmp));
                            out.push_str(&self.emit_assign_expr(&tmp, v, level, is_async));
                            out.push_str(&format!("{}return {};\n", pad, tmp));
                        } else {
                            out.push_str(&format!(
                                "{}return {};\n",
                                pad,
                                self.emit_expr(v, is_async)
                            ));
                        }
                    }
                    None => out.push_str(&format!("{}return;\n", pad)),
                },
                Stmt::For { var, iter, body, .. } => {
                    let iter_js = self.emit_expr(iter, is_async);
                    self.push_scope();
                    let var_js = self.bind_local(var);
                    out.push_str(&format!("{}for (const {} of {}) {{\n", pad, var_js, iter_js));
                    out.push_str(&self.emit_block_stmts(body, level + 1, is_async, false));
                    out.push_str(&format!("{}}}\n", pad));
                    self.pop_scope();
                }
                Stmt::Expr { expr, .. } => {
                    out.push_str(&self.emit_expr_stmt(expr, level, is_async));
                }
            }
        }
        if let Some(tail) = &block.tail {
            if return_tail {
                if expr_has_control_flow(tail) {
                    let tmp = format!("__tail_{}", self.next_id());
                    out.push_str(&format!("{}let {}!: any;\n", pad, tmp));
                    out.push_str(&self.emit_assign_expr(&tmp, tail, level, is_async));
                    out.push_str(&format!("{}return {};\n", pad, tmp));
                } else {
                    out.push_str(&format!(
                        "{}return {};\n",
                        pad,
                        self.emit_expr(tail, is_async)
                    ));
                }
            } else {
                out.push_str(&self.emit_expr_stmt(tail, level, is_async));
            }
        }
        self.pop_scope();
        out
    }

    fn emit_let_with_try(
        &self,
        name: &str,
        ty: Option<&TypeRef>,
        value: &Expr,
        level: usize,
        is_async: bool,
    ) -> String {
        let inferred_ty = ty
            .map(|t| t.name.clone())
            .or_else(|| self.infer_expr_type_name(value));
        let pad = "  ".repeat(level);
        if let ExprKind::Parallel { branches } = &value.kind {
            let names: Vec<&str> = branches.iter().map(|(k, _, _)| k.as_str()).collect();
            let exprs: Vec<String> = branches
                .iter()
                .map(|(_, e, _)| format!("(async () => ({}))()", self.emit_expr(e, true)))
                .collect();
            let pid = self.next_id();
            let pairs: Vec<String> = names.iter().map(|n| format!("__p_{}_{}", pid, n)).collect();
            let obj: Vec<String> = names
                .iter()
                .map(|n| format!("{}: __p_{}_{}", n, pid, n))
                .collect();
            let js_name = self.bind_local(name);
            if let Some(t) = inferred_ty {
                self.record_var_type(name, t);
            }
            return format!(
                "{}const [{}] = await Promise.all([{}]);\n{}const {} = {{ {} }};\n",
                pad,
                pairs.join(", "),
                exprs.join(", "),
                pad,
                js_name,
                obj.join(", ")
            );
        }

        if expr_has_control_flow(value) {
            // Evaluate RHS under OLD scope before binding shadowed `name`!
            let tmp = format!("__val_{}", self.next_id());
            let mut out = format!("{}let {}!: any;\n", pad, tmp);
            out.push_str(&self.emit_assign_expr(&tmp, value, level, is_async));
            let js_name = self.bind_local(name);
            if let Some(t) = inferred_ty {
                self.record_var_type(name, t);
            }
            out.push_str(&format!("{}const {} = {};\n", pad, js_name, tmp));
            return out;
        }

        // Standard binding: emit RHS first (under old scope), THEN bind `js_name`!
        let rhs = self.emit_expr(value, is_async);
        let js_name = self.bind_local(name);
        if let Some(t) = inferred_ty {
            self.record_var_type(name, t);
        }
        format!("{}const {} = {};\n", pad, js_name, rhs)
    }

    /// Lower an expression (possibly containing `return`, `?`, `match`, `if`, or multi-stmt blocks)
    /// into statements assigning its final value to `target_var`, while letting `return` / `?`
    /// escape the enclosing function directly!
    fn emit_assign_expr(
        &self,
        target_var: &str,
        expr: &Expr,
        level: usize,
        is_async: bool,
    ) -> String {
        let pad = "  ".repeat(level);
        match &expr.kind {
            ExprKind::Return(rval) => match rval {
                Some(rv) => {
                    if expr_has_control_flow(rv) {
                        let tmp = format!("__ret_{}", self.next_id());
                        let mut out = format!("{}let {}!: any;\n", pad, tmp);
                        out.push_str(&self.emit_assign_expr(&tmp, rv, level, is_async));
                        out.push_str(&format!("{}return {};\n", pad, tmp));
                        out
                    } else {
                        format!("{}return {};\n", pad, self.emit_expr(rv, is_async))
                    }
                }
                None => format!("{}return;\n", pad),
            },
            ExprKind::Try(inner) => {
                let tmp = format!("__try_{}", self.next_id());
                let mut out = String::new();
                if expr_has_control_flow(inner) {
                    out.push_str(&format!("{}let {}!: any;\n", pad, tmp));
                    out.push_str(&self.emit_assign_expr(&tmp, inner, level, is_async));
                } else {
                    out.push_str(&format!("{}const {} = {};\n", pad, tmp, self.emit_expr(inner, is_async)));
                }
                out.push_str(&format!(
                    "{}if (\"ok\" in {}) {{ if (!{}.ok) return {}; {} = {}.value; }} else {{ if (!{}.some) return {}; {} = {}.value; }}\n",
                    pad, tmp, tmp, tmp, target_var, tmp, tmp, tmp, target_var, tmp
                ));
                out
            }
            ExprKind::Block(blk) => {
                self.push_scope();
                let mut out = String::new();
                for stmt in &blk.stmts {
                    match stmt {
                        Stmt::Let { name, ty, value, .. } => {
                            out.push_str(&self.emit_let_with_try(name, ty.as_ref(), value, level, is_async));
                        }
                        Stmt::Return { value, .. } => match value {
                            Some(v) => {
                                if expr_has_control_flow(v) {
                                    let tmp = format!("__ret_{}", self.next_id());
                                    out.push_str(&format!("{}let {}!: any;\n", pad, tmp));
                                    out.push_str(&self.emit_assign_expr(&tmp, v, level, is_async));
                                    out.push_str(&format!("{}return {};\n", pad, tmp));
                                } else {
                                    out.push_str(&format!("{}return {};\n", pad, self.emit_expr(v, is_async)));
                                }
                            }
                            None => out.push_str(&format!("{}return;\n", pad)),
                        },
                        Stmt::For { var, iter, body, .. } => {
                            let iter_js = self.emit_expr(iter, is_async);
                            self.push_scope();
                            let var_js = self.bind_local(var);
                            out.push_str(&format!("{}for (const {} of {}) {{\n", pad, var_js, iter_js));
                            out.push_str(&self.emit_block_stmts(body, level + 1, is_async, false));
                            out.push_str(&format!("{}}}\n", pad));
                            self.pop_scope();
                        }
                        Stmt::Expr { expr, .. } => {
                            out.push_str(&self.emit_expr_stmt(expr, level, is_async));
                        }
                    }
                }
                if let Some(tail) = &blk.tail {
                    out.push_str(&self.emit_assign_expr(target_var, tail, level, is_async));
                }
                self.pop_scope();
                out
            }
            ExprKind::If {
                cond,
                then_block,
                else_branch,
            } => {
                let mut out = String::new();
                let cond_js = if expr_has_control_flow(cond) {
                    let ctmp = format!("__cond_{}", self.next_id());
                    out.push_str(&format!("{}let {}!: any;\n", pad, ctmp));
                    out.push_str(&self.emit_assign_expr(&ctmp, cond, level, is_async));
                    ctmp
                } else {
                    self.emit_expr(cond, is_async)
                };
                out.push_str(&format!("{}if ({}) {{\n", pad, cond_js));
                let then_expr = Expr {
                    kind: ExprKind::Block(then_block.clone()),
                    span: then_block.span,
                };
                out.push_str(&self.emit_assign_expr(target_var, &then_expr, level + 1, is_async));
                out.push_str(&format!("{}}}", pad));
                if let Some(eb) = else_branch {
                    out.push_str(" else {\n");
                    out.push_str(&self.emit_assign_expr(target_var, eb, level + 1, is_async));
                    out.push_str(&format!("{}}}\n", pad));
                } else {
                    out.push('\n');
                }
                out
            }
            ExprKind::Match { scrutinee, arms } => {
                let scr = format!("__match_{}", self.next_id());
                let mut out = String::new();
                if expr_has_control_flow(scrutinee) {
                    out.push_str(&format!("{}let {}!: any;\n", pad, scr));
                    out.push_str(&self.emit_assign_expr(&scr, scrutinee, level, is_async));
                } else {
                    out.push_str(&format!(
                        "{}const {} = {};\n",
                        pad,
                        scr,
                        self.emit_expr(scrutinee, is_async)
                    ));
                }
                for (i, arm) in arms.iter().enumerate() {
                    let kw = if i == 0 { "if" } else { "else if" };
                    let (cond, bindings) = self.emit_pattern_match(&arm.pattern, &scr);
                    if cond == "true" && i > 0 {
                        out.push_str(&format!("{}else {{\n", pad));
                    } else {
                        out.push_str(&format!("{}{} ({}) {{\n", pad, kw, cond));
                    }
                    self.push_scope();
                    for (bname, bexpr) in bindings {
                        let bjs = self.bind_local(&bname);
                        out.push_str(&format!("{}  const {} = {};\n", pad, bjs, bexpr));
                    }
                    out.push_str(&self.emit_assign_expr(target_var, &arm.body, level + 1, is_async));
                    self.pop_scope();
                    out.push_str(&format!("{}}}\n", pad));
                }
                out
            }
            ExprKind::Unary { op, expr: inner } if expr_has_control_flow(inner) => {
                let tmp = format!("__un_{}", self.next_id());
                let mut out = format!("{}let {}!: any;\n", pad, tmp);
                out.push_str(&self.emit_assign_expr(&tmp, inner, level, is_async));
                let res = match op {
                    UnaryOp::Neg => format!("((-({})) || 0)", tmp),
                    UnaryOp::Not => format!("!({})", tmp),
                };
                out.push_str(&format!("{}{} = {};\n", pad, target_var, res));
                out
            }
            ExprKind::Binary { op, left, right }
                if expr_has_control_flow(left) || expr_has_control_flow(right) =>
            {
                let mut out = String::new();
                let lv = format!("__lhs_{}", self.next_id());
                out.push_str(&format!("{}let {}!: any;\n", pad, lv));
                out.push_str(&self.emit_assign_expr(&lv, left, level, is_async));
                match op {
                    BinaryOp::And => {
                        out.push_str(&format!("{}if ({}) {{\n", pad, lv));
                        out.push_str(&self.emit_assign_expr(target_var, right, level + 1, is_async));
                        out.push_str(&format!(
                            "{}}} else {{\n{}  {} = false;\n{}}}\n",
                            pad, pad, target_var, pad
                        ));
                    }
                    BinaryOp::Or => {
                        out.push_str(&format!(
                            "{}if ({}) {{\n{}  {} = true;\n{}}} else {{\n",
                            pad, lv, pad, target_var, pad
                        ));
                        out.push_str(&self.emit_assign_expr(target_var, right, level + 1, is_async));
                        out.push_str(&format!("{}}}\n", pad));
                    }
                    _ => {
                        let rv = format!("__rhs_{}", self.next_id());
                        out.push_str(&format!("{}let {}!: any;\n", pad, rv));
                        out.push_str(&self.emit_assign_expr(&rv, right, level, is_async));
                        let combined = match op {
                            BinaryOp::Div => {
                                if self.is_float_expr(left) || self.is_float_expr(right) {
                                    format!("(({}) / ({}))", lv, rv)
                                } else {
                                    format!("(Math.trunc(({}) / ({})) || 0)", lv, rv)
                                }
                            }
                            BinaryOp::Mod => format!("((({}) % ({})) || 0)", lv, rv),
                            BinaryOp::Eq => format!("__eq({}, {})", lv, rv),
                            BinaryOp::Ne => format!("!__eq({}, {})", lv, rv),
                            _ => format!("({} {} {})", lv, op.symbol(), rv),
                        };
                        out.push_str(&format!("{}{} = {};\n", pad, target_var, combined));
                    }
                }
                out
            }
            ExprKind::Call { callee, args } if expr_has_control_flow(expr) => {
                let mut out = String::new();
                let mut lowered_args = Vec::with_capacity(args.len());
                for a in args {
                    if expr_has_control_flow(&a.value) {
                        let tmp = format!("__arg_{}", self.next_id());
                        out.push_str(&format!("{}let {}!: any;\n", pad, tmp));
                        out.push_str(&self.emit_assign_expr(&tmp, &a.value, level, is_async));
                        lowered_args.push(CallArg {
                            name: a.name.clone(),
                            value: Expr {
                                kind: ExprKind::Ident(tmp),
                                span: a.value.span,
                            },
                            span: a.span,
                        });
                    } else {
                        lowered_args.push(a.clone());
                    }
                }
                let lowered_callee = if expr_has_control_flow(callee) {
                    let tmp = format!("__cal_{}", self.next_id());
                    out.push_str(&format!("{}let {}!: any;\n", pad, tmp));
                    out.push_str(&self.emit_assign_expr(&tmp, callee, level, is_async));
                    Expr {
                        kind: ExprKind::Ident(tmp),
                        span: callee.span,
                    }
                } else {
                    (**callee).clone()
                };
                out.push_str(&format!(
                    "{}{} = {};\n",
                    pad,
                    target_var,
                    self.emit_call(&lowered_callee, &lowered_args, is_async)
                ));
                out
            }
            ExprKind::FieldAccess { target, field } if expr_has_control_flow(target) => {
                let tmp = format!("__obj_{}", self.next_id());
                let mut out = format!("{}let {}!: any;\n", pad, tmp);
                out.push_str(&self.emit_assign_expr(&tmp, target, level, is_async));
                out.push_str(&format!("{}{} = {}.{};\n", pad, target_var, tmp, field));
                out
            }
            ExprKind::ListLit(elems) if expr_has_control_flow(expr) => {
                let mut out = String::new();
                let mut parts = Vec::with_capacity(elems.len());
                for e in elems {
                    if expr_has_control_flow(e) {
                        let tmp = format!("__el_{}", self.next_id());
                        out.push_str(&format!("{}let {}!: any;\n", pad, tmp));
                        out.push_str(&self.emit_assign_expr(&tmp, e, level, is_async));
                        parts.push(tmp);
                    } else {
                        parts.push(self.emit_expr(e, is_async));
                    }
                }
                out.push_str(&format!("{}{} = [{}];\n", pad, target_var, parts.join(", ")));
                out
            }
            ExprKind::RecordLit {
                type_name,
                type_args,
                fields,
            } if expr_has_control_flow(expr) => {
                let mut out = String::new();
                let mut lowered = Vec::with_capacity(fields.len());
                for (fname, fexpr, fspan) in fields {
                    if expr_has_control_flow(fexpr) {
                        let tmp = format!("__fld_{}", self.next_id());
                        out.push_str(&format!("{}let {}!: any;\n", pad, tmp));
                        out.push_str(&self.emit_assign_expr(&tmp, fexpr, level, is_async));
                        lowered.push((
                            fname.clone(),
                            Expr {
                                kind: ExprKind::Ident(tmp),
                                span: fexpr.span,
                            },
                            *fspan,
                        ));
                    } else {
                        lowered.push((fname.clone(), fexpr.clone(), *fspan));
                    }
                }
                let syn = Expr {
                    kind: ExprKind::RecordLit {
                        type_name: type_name.clone(),
                        type_args: type_args.clone(),
                        fields: lowered,
                    },
                    span: expr.span,
                };
                out.push_str(&format!(
                    "{}{} = {};\n",
                    pad,
                    target_var,
                    self.emit_expr(&syn, is_async)
                ));
                out
            }
            ExprKind::RecordUpdate { base, updates } if expr_has_control_flow(expr) => {
                let mut out = String::new();
                let base_expr = if expr_has_control_flow(base) {
                    let tmp = format!("__base_{}", self.next_id());
                    out.push_str(&format!("{}let {}!: any;\n", pad, tmp));
                    out.push_str(&self.emit_assign_expr(&tmp, base, level, is_async));
                    Expr {
                        kind: ExprKind::Ident(tmp),
                        span: base.span,
                    }
                } else {
                    (**base).clone()
                };
                let mut lowered = Vec::with_capacity(updates.len());
                for (k, v, sp) in updates {
                    if expr_has_control_flow(v) {
                        let tmp = format!("__upd_{}", self.next_id());
                        out.push_str(&format!("{}let {}!: any;\n", pad, tmp));
                        out.push_str(&self.emit_assign_expr(&tmp, v, level, is_async));
                        lowered.push((
                            k.clone(),
                            Expr {
                                kind: ExprKind::Ident(tmp),
                                span: v.span,
                            },
                            *sp,
                        ));
                    } else {
                        lowered.push((k.clone(), v.clone(), *sp));
                    }
                }
                let syn = Expr {
                    kind: ExprKind::RecordUpdate {
                        base: Box::new(base_expr),
                        updates: lowered,
                    },
                    span: expr.span,
                };
                out.push_str(&format!(
                    "{}{} = {};\n",
                    pad,
                    target_var,
                    self.emit_expr(&syn, is_async)
                ));
                out
            }
            _ => format!("{}{} = {};\n", pad, target_var, self.emit_expr(expr, is_async)),
        }
    }

    fn emit_expr_stmt(&self, expr: &Expr, level: usize, is_async: bool) -> String {
        let pad = "  ".repeat(level);
        match &expr.kind {
            ExprKind::If {
                cond,
                then_block,
                else_branch,
            } => {
                let mut out = String::new();
                let cond_js = if expr_has_control_flow(cond) {
                    let ctmp = format!("__cond_{}", self.next_id());
                    out.push_str(&format!("{}let {}!: any;\n", pad, ctmp));
                    out.push_str(&self.emit_assign_expr(&ctmp, cond, level, is_async));
                    ctmp
                } else {
                    self.emit_expr(cond, is_async)
                };
                out.push_str(&format!("{}if ({}) {{\n", pad, cond_js));
                out.push_str(&self.emit_block_stmts(then_block, level + 1, is_async, false));
                out.push_str(&format!("{}}}", pad));
                if let Some(eb) = else_branch {
                    out.push_str(" else ");
                    if let ExprKind::Block(blk) = &eb.kind {
                        out.push_str("{\n");
                        out.push_str(&self.emit_block_stmts(blk, level + 1, is_async, false));
                        out.push_str(&format!("{}}}\n", pad));
                    } else {
                        out.push_str(self.emit_expr_stmt(eb, level, is_async).trim_start());
                    }
                } else {
                    out.push('\n');
                }
                out
            }
            ExprKind::Match { scrutinee, arms } => {
                let scr = format!("__match_val_{}", self.next_id());
                let mut out = format!("{}{{\n", pad);
                if expr_has_control_flow(scrutinee) {
                    out.push_str(&format!("{}  let {}!: any;\n", pad, scr));
                    out.push_str(&self.emit_assign_expr(&scr, scrutinee, level + 1, is_async));
                } else {
                    out.push_str(&format!(
                        "{}  const {} = {};\n",
                        pad,
                        scr,
                        self.emit_expr(scrutinee, is_async)
                    ));
                }
                for (i, arm) in arms.iter().enumerate() {
                    let kw = if i == 0 { "if" } else { "else if" };
                    let (cond, bindings) = self.emit_pattern_match(&arm.pattern, &scr);
                    if cond == "true" && i > 0 {
                        out.push_str(&format!("{}  else {{\n", pad));
                    } else {
                        out.push_str(&format!("{}  {} ({}) {{\n", pad, kw, cond));
                    }
                    self.push_scope();
                    for (bname, bexpr) in bindings {
                        let bjs = self.bind_local(&bname);
                        out.push_str(&format!("{}    const {} = {};\n", pad, bjs, bexpr));
                    }
                    if let ExprKind::Return(rval) = &arm.body.kind {
                        match rval {
                            Some(rv) => {
                                if expr_has_control_flow(rv) {
                                    let rtmp = format!("__ret_{}", self.next_id());
                                    out.push_str(&format!("{}    let {}!: any;\n", pad, rtmp));
                                    out.push_str(&self.emit_assign_expr(&rtmp, rv, level + 2, is_async));
                                    out.push_str(&format!("{}    return {};\n", pad, rtmp));
                                } else {
                                    out.push_str(&format!(
                                        "{}    return {};\n",
                                        pad,
                                        self.emit_expr(rv, is_async)
                                    ));
                                }
                            }
                            None => out.push_str(&format!("{}    return;\n", pad)),
                        }
                    } else if !matches!(arm.body.kind, ExprKind::UnitLit) {
                        out.push_str(&self.emit_expr_stmt(&arm.body, level + 2, is_async));
                    }
                    self.pop_scope();
                    out.push_str(&format!("{}  }}\n", pad));
                }
                out.push_str(&format!("{}}}\n", pad));
                out
            }
            ExprKind::Try(inner) => {
                let tmp = format!("__try_{}", self.next_id());
                let mut out = String::new();
                if expr_has_control_flow(inner) {
                    out.push_str(&format!("{}let {}!: any;\n", pad, tmp));
                    out.push_str(&self.emit_assign_expr(&tmp, inner, level, is_async));
                } else {
                    out.push_str(&format!("{}const {} = {};\n", pad, tmp, self.emit_expr(inner, is_async)));
                }
                out.push_str(&format!(
                    "{}if (\"ok\" in {}) {{ if (!{}.ok) return {}; }} else {{ if (!{}.some) return {}; }}\n",
                    pad, tmp, tmp, tmp, tmp, tmp
                ));
                out
            }
            ExprKind::Block(blk) => self.emit_block_stmts(blk, level, is_async, false),
            ExprKind::Return(rval) => match rval {
                Some(rv) => {
                    if expr_has_control_flow(rv) {
                        let tmp = format!("__ret_{}", self.next_id());
                        let mut out = format!("{}let {}!: any;\n", pad, tmp);
                        out.push_str(&self.emit_assign_expr(&tmp, rv, level, is_async));
                        out.push_str(&format!("{}return {};\n", pad, tmp));
                        out
                    } else {
                        format!("{}return {};\n", pad, self.emit_expr(rv, is_async))
                    }
                }
                None => format!("{}return;\n", pad),
            },
            _ => format!("{}{};\n", pad, self.emit_expr(expr, is_async)),
        }
    }

    fn emit_pattern_match(&self, pat: &Pattern, scrutinee: &str) -> (String, Vec<(String, String)>) {
        fn join_cond(base: String, sub: String) -> String {
            if sub == "true" {
                base
            } else if base == "true" {
                sub
            } else {
                format!("({} && ({}))", base, sub)
            }
        }
        match pat {
            Pattern::Wildcard(_) => ("true".into(), Vec::new()),
            Pattern::Ident(name, _) => ("true".into(), vec![(name.clone(), scrutinee.to_string())]),
            Pattern::IntLit(n, _) => (format!("{} === {}", scrutinee, n), Vec::new()),
            Pattern::BoolLit(b, _) => (format!("{} === {}", scrutinee, b), Vec::new()),
            Pattern::StringLit(s, _) => (format!("{} === {:?}", scrutinee, s), Vec::new()),
            Pattern::Unit(_) => ("true".into(), Vec::new()),
            Pattern::Variant { path, args, .. } => {
                let vname = path.last().map(|s| s.as_str()).unwrap_or("");
                match vname {
                    "Ok" => {
                        let mut cond = format!("{}.ok === true", scrutinee);
                        let mut binds = Vec::new();
                        if let Some(a) = args.first() {
                            let sub_scr = format!("{}.value", scrutinee);
                            let (sc, sb) = self.emit_pattern_match(&a.pattern, &sub_scr);
                            cond = join_cond(cond, sc);
                            binds.extend(sb);
                        }
                        (cond, binds)
                    }
                    "Err" => {
                        let mut cond = format!("{}.ok === false", scrutinee);
                        let mut binds = Vec::new();
                        if let Some(a) = args.first() {
                            let sub_scr = format!("{}.error", scrutinee);
                            let (sc, sb) = self.emit_pattern_match(&a.pattern, &sub_scr);
                            cond = join_cond(cond, sc);
                            binds.extend(sb);
                        }
                        (cond, binds)
                    }
                    "Some" => {
                        let mut cond = format!("{}.some === true", scrutinee);
                        let mut binds = Vec::new();
                        if let Some(a) = args.first() {
                            let sub_scr = format!("{}.value", scrutinee);
                            let (sc, sb) = self.emit_pattern_match(&a.pattern, &sub_scr);
                            cond = join_cond(cond, sc);
                            binds.extend(sb);
                        }
                        (cond, binds)
                    }
                    "None" => (format!("{}.some === false", scrutinee), Vec::new()),
                    _ => {
                        let mut cond = format!("{}._tag === {:?}", scrutinee, vname);
                        let mut binds = Vec::new();
                        let field_names: Vec<String> = path
                            .first()
                            .and_then(|en| self.types.get(en))
                            .and_then(|td| match &td.def {
                                TypeDef::Enum { variants } => variants
                                    .iter()
                                    .find(|v| v.name == vname)
                                    .map(|v| v.fields.iter().map(|f| f.name.clone()).collect()),
                                _ => None,
                            })
                            .unwrap_or_default();
                        for (i, parg) in args.iter().enumerate() {
                            let fname = parg
                                .name
                                .as_deref()
                                .or_else(|| field_names.get(i).map(|s| s.as_str()))
                                .unwrap_or("value");
                            let sub_scr = format!("{}.{}", scrutinee, fname);
                            let (sc, sb) = self.emit_pattern_match(&parg.pattern, &sub_scr);
                            cond = join_cond(cond, sc);
                            binds.extend(sb);
                        }
                        (cond, binds)
                    }
                }
            }
        }
    }

    fn emit_expr(&self, expr: &Expr, allow_await: bool) -> String {
        match &expr.kind {
            ExprKind::IntLit(v) => v.to_string(),
            ExprKind::FloatLit(v) => format!("{}", v),
            ExprKind::BoolLit(b) => b.to_string(),
            ExprKind::StringLit(s) => format!("{:?}", s),
            ExprKind::UnitLit => "undefined".into(),
            ExprKind::ListLit(xs) => {
                let ps: Vec<String> = xs.iter().map(|x| self.emit_expr(x, allow_await)).collect();
                format!("[{}]", ps.join(", "))
            }
            ExprKind::Ident(s) => self.resolve_var(s),
            ExprKind::FieldAccess { target, field } => {
                if field == "value" {
                    format!("__unwrap_val({})", self.emit_expr(target, allow_await))
                } else {
                    format!("{}.{}", self.emit_expr(target, allow_await), field)
                }
            }
            ExprKind::RecordLit {
                type_name, fields, ..
            } => {
                let fs: Vec<String> = fields
                    .iter()
                    .map(|(k, v, _)| format!("{}: {}", k, self.emit_expr(v, allow_await)))
                    .collect();
                let obj = format!("{{ {} }}", fs.join(", "));
                let has_inv = self
                    .types
                    .get(type_name)
                    .is_some_and(|td| matches!(td.def, TypeDef::Record { invariant: Some(_), .. }));
                if has_inv {
                    format!("__check_{}({})", type_name, obj)
                } else {
                    obj
                }
            }
            ExprKind::RecordUpdate { base, updates } => {
                let us: Vec<String> = updates
                    .iter()
                    .map(|(k, v, _)| format!("{}: {}", k, self.emit_expr(v, allow_await)))
                    .collect();
                format!(
                    "{{ ...{}, {} }}",
                    self.emit_expr(base, allow_await),
                    us.join(", ")
                )
            }
            ExprKind::Lambda {
                params,
                return_type,
                body,
            } => {
                self.push_scope();
                let ps: Vec<String> = params
                    .iter()
                    .map(|p| {
                        let js_p = self.bind_local(&p.name);
                        match &p.ty {
                            Some(t) => {
                                self.record_var_type(&p.name, t.name.clone());
                                format!("{}: {}", js_p, self.ts_type(t))
                            }
                            None => format!("{}: any", js_p),
                        }
                    })
                    .collect();
                let ret = return_type
                    .as_ref()
                    .map(|r| format!(": {}", self.ts_type(r)))
                    .unwrap_or_default();
                let emitted = match &body.kind {
                    ExprKind::Block(blk) => format!(
                        "(({}){} => {{\n{}}})",
                        ps.join(", "),
                        ret,
                        self.emit_block_stmts(blk, 2, false, true)
                    ),
                    _ => format!(
                        "(({}){} => ({}))",
                        ps.join(", "),
                        ret,
                        self.emit_expr(body, false)
                    ),
                };
                self.pop_scope();
                emitted
            }
            ExprKind::Unary { op, expr } => match op {
                UnaryOp::Neg => format!("((-({})) || 0)", self.emit_expr(expr, allow_await)),
                UnaryOp::Not => format!("!({})", self.emit_expr(expr, allow_await)),
            },
            ExprKind::Binary { op, left, right } => {
                let l = self.emit_expr(left, allow_await);
                let r = self.emit_expr(right, allow_await);
                match op {
                    BinaryOp::Div => {
                        if self.is_float_expr(left) || self.is_float_expr(right) {
                            format!("(({}) / ({}))", l, r)
                        } else {
                            format!("(Math.trunc(({}) / ({})) || 0)", l, r)
                        }
                    }
                    BinaryOp::Mod => format!("((({}) % ({})) || 0)", l, r),
                    BinaryOp::Eq => format!("__eq({}, {})", l, r),
                    BinaryOp::Ne => format!("!__eq({}, {})", l, r),
                    BinaryOp::And => format!("({} && {})", l, r),
                    BinaryOp::Or => format!("({} || {})", l, r),
                    _ => format!("({} {} {})", l, op.symbol(), r),
                }
            }
            ExprKind::Call { callee, args } => self.emit_call(callee, args, allow_await),
            ExprKind::If {
                cond,
                then_block,
                else_branch,
            } => {
                let c = self.emit_expr(cond, allow_await);
                let t = self.emit_block_as_expr(then_block, allow_await);
                let e = else_branch
                    .as_ref()
                    .map(|eb| match &eb.kind {
                        ExprKind::Block(blk) => self.emit_block_as_expr(blk, allow_await),
                        _ => self.emit_expr(eb, allow_await),
                    })
                    .unwrap_or_else(|| "undefined".into());
                format!("({} ? {} : {})", c, t, e)
            }
            ExprKind::Block(blk) => self.emit_block_as_expr(blk, allow_await),
            ExprKind::Try(inner) => self.emit_expr(inner, allow_await),
            ExprKind::Match { scrutinee, arms } => {
                let scr = format!("__m_{}", self.next_id());
                let mut body = String::new();
                for (i, arm) in arms.iter().enumerate() {
                    let kw = if i == 0 { "if" } else { "else if" };
                    let (cond, bindings) = self.emit_pattern_match(&arm.pattern, &scr);
                    if cond == "true" && i > 0 {
                        body.push_str(" else { ");
                    } else {
                        body.push_str(&format!(" {} ({}) {{ ", kw, cond));
                    }
                    self.push_scope();
                    for (bname, bexpr) in bindings {
                        let bjs = self.bind_local(&bname);
                        body.push_str(&format!("const {} = {}; ", bjs, bexpr));
                    }
                    body.push_str(&format!("return {}; }}", self.emit_expr(&arm.body, allow_await)));
                    self.pop_scope();
                }
                body.push_str(" throw new Error(\"Non-exhaustive match\");");
                if allow_await {
                    format!(
                        "(await (async ({}: any) => {{{} }})({}))",
                        scr,
                        body,
                        self.emit_expr(scrutinee, allow_await)
                    )
                } else {
                    format!(
                        "((({}: any) => {{{} }})({}))",
                        scr,
                        body,
                        self.emit_expr(scrutinee, allow_await)
                    )
                }
            }
            ExprKind::Parallel { branches } => {
                let names: Vec<&str> = branches.iter().map(|(k, _, _)| k.as_str()).collect();
                let exprs: Vec<String> = branches
                    .iter()
                    .map(|(_, e, _)| format!("(async () => ({}))()", self.emit_expr(e, true)))
                    .collect();
                let pairs: Vec<String> = names.iter().map(|n| format!("__p_{}", n)).collect();
                let obj: Vec<String> = names
                    .iter()
                    .map(|n| format!("{}: __p_{}", n, n))
                    .collect();
                format!(
                    "(await Promise.all([{}]).then(([{}]) => ({{ {} }})))",
                    exprs.join(", "),
                    pairs.join(", "),
                    obj.join(", ")
                )
            }
            ExprKind::Return(_) => "undefined".into(),
        }
    }

    fn emit_block_as_expr(&self, blk: &Block, allow_await: bool) -> String {
        if blk.stmts.is_empty() {
            return blk
                .tail
                .as_ref()
                .map(|e| self.emit_expr(e, allow_await))
                .unwrap_or_else(|| "undefined".into());
        }
        let body = self.emit_block_stmts(blk, 2, allow_await, true);
        if allow_await {
            format!("(await (async () => {{\n{}}})())", body)
        } else {
            format!("((() => {{\n{}}})())", body)
        }
    }

    fn emit_call(&self, callee: &Expr, args: &[CallArg], allow_await: bool) -> String {
        if let ExprKind::Ident(name) = &callee.kind {
            if self.is_local_var(name) {
                let as_str: Vec<String> = args
                    .iter()
                    .map(|a| self.emit_expr(&a.value, allow_await))
                    .collect();
                return format!("{}({})", self.resolve_var(name), as_str.join(", "));
            }
            match name.as_str() {
                "Ok" | "Err" | "Some" => {
                    return format!("{}({})", name, self.emit_expr(&args[0].value, allow_await));
                }
                "len" => {
                    return format!("__len({})", self.emit_expr(&args[0].value, allow_await));
                }
                "min" | "max" => {
                    let a = self.find_arg(args, "a", 0, allow_await);
                    let b = self.find_arg(args, "b", 1, allow_await);
                    return format!("__{}({}, {})", name, a, b);
                }
                "clamp" => {
                    let v = self.find_arg(args, "value", 0, allow_await);
                    let lo = self.find_arg(args, "low", 1, allow_await);
                    let hi = self.find_arg(args, "high", 2, allow_await);
                    return format!("__clamp({}, {}, {})", v, lo, hi);
                }
                _ => {}
            }
            if self.types.contains_key(name) {
                return format!("{}({})", name, self.emit_expr(&args[0].value, allow_await));
            }
            if let Some(target_fn) = self.fns.get(name).copied() {
                let obj = self.emit_arg_obj(&target_fn.params, args, allow_await);
                let prefix = if !target_fn.uses.is_empty() && allow_await {
                    "await "
                } else {
                    ""
                };
                return match (obj.is_empty(), target_fn.uses.is_empty()) {
                    (true, true) => format!("{}{}()", prefix, name),
                    (false, true) => format!("{}{}({})", prefix, name, obj),
                    (true, false) => format!("{}{}(caps)", prefix, name),
                    (false, false) => format!("{}{}({}, caps)", prefix, name, obj),
                };
            }
        }

        if let ExprKind::FieldAccess { target, field } = &callee.kind {
            if let ExprKind::Ident(ns) = &target.kind {
                if let Some(std_ts) = self.emit_stdlib_call(ns, field, args, allow_await) {
                    return std_ts;
                }
                if let Some(eff) = self.effects.get(ns).copied() {
                    let op = eff.ops.iter().find(|o| &o.name == field);
                    let obj = op
                        .map(|o| self.emit_arg_obj(&o.params, args, allow_await))
                        .unwrap_or_default();
                    let prefix = if allow_await { "await " } else { "" };
                    return format!("{}caps.{}.{}({})", prefix, ns, field, obj);
                }
                if let Some(td) = self.types.get(ns).copied() {
                    if let TypeDef::Enum { variants } = &td.def {
                        if let Some(v) = variants.iter().find(|v| &v.name == field) {
                            let pairs: Vec<String> = v
                                .fields
                                .iter()
                                .enumerate()
                                .map(|(i, fd)| {
                                    format!(
                                        "{}: {}",
                                        fd.name,
                                        self.find_arg(args, &fd.name, i, allow_await)
                                    )
                                })
                                .collect();
                            return format!("{}.{}({{ {} }})", ns, field, pairs.join(", "));
                        }
                    }
                }
            }
        }

        let as_str: Vec<String> = args
            .iter()
            .map(|a| self.emit_expr(&a.value, allow_await))
            .collect();
        format!(
            "{}({})",
            self.emit_expr(callee, allow_await),
            as_str.join(", ")
        )
    }

    fn emit_stdlib_call(
        &self,
        ns: &str,
        op: &str,
        args: &[CallArg],
        allow_await: bool,
    ) -> Option<String> {
        match (ns, op) {
            ("List", "len") => Some(format!("({}).length", self.find_arg(args, "items", 0, allow_await))),
            ("List", "is_empty") => Some(format!("(({}).length === 0)", self.find_arg(args, "items", 0, allow_await))),
            ("List", "push") => Some(format!(
                "[...({}), {}]",
                self.find_arg(args, "list", 0, allow_await),
                self.find_arg(args, "item", 1, allow_await)
            )),
            ("List", "get") => Some(format!(
                "((__l, __i) => (__i >= 0 && __i < __l.length ? Some(__l[__i]) : None))({}, {})",
                self.find_arg(args, "list", 0, allow_await),
                self.find_arg(args, "index", 1, allow_await)
            )),
            ("List", "contains") => Some(format!(
                "({}).some((__x) => __eq(__x, {}))",
                self.find_arg(args, "list", 0, allow_await),
                self.find_arg(args, "item", 1, allow_await)
            )),
            ("List", "concat") => Some(format!(
                "[...({}), ...({})]",
                self.find_arg(args, "a", 0, allow_await),
                self.find_arg(args, "b", 1, allow_await)
            )),
            ("List", "join") => Some(format!(
                "({}).join({})",
                self.find_arg(args, "items", 0, allow_await),
                self.find_arg(args, "sep", 1, allow_await)
            )),
            ("List", "slice") => Some(format!(
                "((__l, __s, __e) => __l.slice(Math.max(0, __s), Math.max(0, __e)))({}, {}, {})",
                self.find_arg(args, "list", 0, allow_await),
                self.find_arg(args, "start", 1, allow_await),
                self.find_arg(args, "end", 2, allow_await)
            )),
            ("List", "reverse") => Some(format!(
                "[...({})].reverse()",
                self.find_arg(args, "items", 0, allow_await)
            )),
            ("List", "range") => Some(format!(
                "((__a, __b) => __a < __b ? Array.from({{ length: __b - __a }}, (_, __i) => __a + __i) : [])({}, {})",
                self.find_arg(args, "start", 0, allow_await),
                self.find_arg(args, "end", 1, allow_await)
            )),
            ("List", "map") => Some(format!(
                "({}).map({})",
                self.find_arg(args, "items", 0, allow_await),
                self.find_arg(args, "f", 1, allow_await)
            )),
            ("List", "filter") => Some(format!(
                "({}).filter({})",
                self.find_arg(args, "items", 0, allow_await),
                self.find_arg(args, "pred", 1, allow_await)
            )),
            ("List", "fold") => Some(format!(
                "({}).reduce({}, {})",
                self.find_arg(args, "items", 0, allow_await),
                self.find_arg(args, "f", 2, allow_await),
                self.find_arg(args, "init", 1, allow_await)
            )),
            ("List", "any") => Some(format!(
                "({}).some({})",
                self.find_arg(args, "items", 0, allow_await),
                self.find_arg(args, "pred", 1, allow_await)
            )),
            ("List", "all") => Some(format!(
                "({}).every({})",
                self.find_arg(args, "items", 0, allow_await),
                self.find_arg(args, "pred", 1, allow_await)
            )),
            ("List", "find") => Some(format!(
                "((__arr, __p) => {{ const __i = __arr.findIndex(__p); return __i >= 0 ? Some(__arr[__i]) : None; }})({}, {})",
                self.find_arg(args, "items", 0, allow_await),
                self.find_arg(args, "pred", 1, allow_await)
            )),
            ("Map", "empty") => Some("__map_empty()".into()),
            ("Map", "len") => Some(format!("__map_len({})", self.find_arg(args, "map", 0, allow_await))),
            ("Map", "keys") => Some(format!("__map_keys({})", self.find_arg(args, "map", 0, allow_await))),
            ("Map", "values") => Some(format!("__map_values({})", self.find_arg(args, "map", 0, allow_await))),
            ("Map", "set") => Some(format!(
                "__map_set({}, {}, {})",
                self.find_arg(args, "map", 0, allow_await),
                self.find_arg(args, "key", 1, allow_await),
                self.find_arg(args, "value", 2, allow_await)
            )),
            ("Map", "get") => Some(format!(
                "__map_get({}, {})",
                self.find_arg(args, "map", 0, allow_await),
                self.find_arg(args, "key", 1, allow_await)
            )),
            ("Map", "has") => Some(format!(
                "__map_has({}, {})",
                self.find_arg(args, "map", 0, allow_await),
                self.find_arg(args, "key", 1, allow_await)
            )),
            ("Map", "remove") => Some(format!(
                "__map_remove({}, {})",
                self.find_arg(args, "map", 0, allow_await),
                self.find_arg(args, "key", 1, allow_await)
            )),
            ("String", "split") => Some(format!(
                "({}).split({})",
                self.find_arg(args, "text", 0, allow_await),
                self.find_arg(args, "sep", 1, allow_await)
            )),
            ("String", "chars") => Some(format!(
                "Array.from({})",
                self.find_arg(args, "text", 0, allow_await)
            )),
            ("String", "parse_int") => Some(format!(
                "((__s) => {{ const __t = __s.trim(); return /^-?\\d+$/.test(__t) ? Some(Number(__t)) : None; }})({})",
                self.find_arg(args, "text", 0, allow_await)
            )),
            ("Option", "map") => Some(format!(
                "((__o, __f) => (__o.some ? Some(__f(__o.value)) : None))({}, {})",
                self.find_arg(args, "opt", 0, allow_await),
                self.find_arg(args, "f", 1, allow_await)
            )),
            ("Result", "map") => Some(format!(
                "((__r, __f) => (__r.ok ? Ok(__f(__r.value)) : __r))({}, {})",
                self.find_arg(args, "res", 0, allow_await),
                self.find_arg(args, "f", 1, allow_await)
            )),
            ("Result", "map_err") => Some(format!(
                "((__r, __f) => (__r.ok ? __r : Err(__f(__r.error))))({}, {})",
                self.find_arg(args, "res", 0, allow_await),
                self.find_arg(args, "f", 1, allow_await)
            )),
            ("String", "len") => Some(format!("Array.from({}).length", self.find_arg(args, "text", 0, allow_await))),
            ("String", "is_empty") => Some(format!("(({}).length === 0)", self.find_arg(args, "text", 0, allow_await))),
            ("String", "trim") => Some(format!("({}).trim()", self.find_arg(args, "text", 0, allow_await))),
            ("String", "to_upper") => Some(format!("({}).toUpperCase()", self.find_arg(args, "text", 0, allow_await))),
            ("String", "to_lower") => Some(format!("({}).toLowerCase()", self.find_arg(args, "text", 0, allow_await))),
            ("String", "contains") => Some(format!(
                "({}).includes({})",
                self.find_arg(args, "text", 0, allow_await),
                self.find_arg(args, "sub", 1, allow_await)
            )),
            ("String", "starts_with") => Some(format!(
                "({}).startsWith({})",
                self.find_arg(args, "text", 0, allow_await),
                self.find_arg(args, "prefix", 1, allow_await)
            )),
            ("Int", "to_string") => Some(format!("String({})", self.find_arg(args, "value", 0, allow_await))),
            ("Int", "abs") => Some(format!("Math.abs({})", self.find_arg(args, "value", 0, allow_await))),
            ("Option", "is_some") => Some(format!("({}).some === true", self.find_arg(args, "opt", 0, allow_await))),
            ("Option", "is_none") => Some(format!("({}).some === false", self.find_arg(args, "opt", 0, allow_await))),
            ("Option", "unwrap_or") => Some(format!(
                "((__o, __d) => (__o.some ? __o.value : __d))({}, {})",
                self.find_arg(args, "opt", 0, allow_await),
                self.find_arg(args, "default", 1, allow_await)
            )),
            ("Result", "is_ok") => Some(format!("({}).ok === true", self.find_arg(args, "res", 0, allow_await))),
            ("Result", "is_err") => Some(format!("({}).ok === false", self.find_arg(args, "res", 0, allow_await))),
            ("Result", "unwrap_or") => Some(format!(
                "((__r, __d) => (__r.ok ? __r.value : __d))({}, {})",
                self.find_arg(args, "res", 0, allow_await),
                self.find_arg(args, "default", 1, allow_await)
            )),
            _ => None,
        }
    }

    fn emit_arg_obj(&self, params: &[ParamDecl], args: &[CallArg], allow_await: bool) -> String {
        if params.is_empty() {
            return String::new();
        }
        let pairs: Vec<String> = params
            .iter()
            .enumerate()
            .map(|(i, p)| format!("{}: {}", p.name, self.find_arg(args, &p.name, i, allow_await)))
            .collect();
        format!("{{ {} }}", pairs.join(", "))
    }

    fn find_arg(&self, args: &[CallArg], name: &str, idx: usize, allow_await: bool) -> String {
        args.iter()
            .find(|a| a.name.as_deref() == Some(name))
            .or_else(|| args.get(idx))
            .map(|a| self.emit_expr(&a.value, allow_await))
            .unwrap_or_else(|| "undefined".into())
    }
}

fn is_js_reserved(name: &str) -> bool {
    matches!(
        name,
        "default"
            | "class"
            | "delete"
            | "function"
            | "import"
            | "export"
            | "switch"
            | "case"
            | "const"
            | "let"
            | "var"
            | "new"
            | "try"
            | "catch"
            | "finally"
            | "throw"
            | "typeof"
            | "void"
            | "in"
            | "instanceof"
            | "while"
            | "do"
            | "break"
            | "continue"
            | "this"
            | "super"
            | "extends"
            | "enum"
            | "implements"
            | "interface"
            | "package"
            | "private"
            | "protected"
            | "public"
            | "static"
            | "yield"
            | "await"
            | "debugger"
            | "with"
            | "return"
            | "if"
            | "else"
            | "for"
            | "null"
            | "true"
            | "false"
    )
}

fn expr_has_control_flow(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Return(_) | ExprKind::Try(_) | ExprKind::Match { .. } => true,
        ExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            expr_has_control_flow(cond)
                || block_has_control_flow(then_block)
                || else_branch.as_deref().is_some_and(expr_has_control_flow)
        }
        ExprKind::Block(blk) => block_has_control_flow(blk),
        ExprKind::Binary { left, right, .. } => {
            expr_has_control_flow(left) || expr_has_control_flow(right)
        }
        ExprKind::Unary { expr, .. } | ExprKind::FieldAccess { target: expr, .. } => {
            expr_has_control_flow(expr)
        }
        ExprKind::Call { callee, args } => {
            expr_has_control_flow(callee)
                || args.iter().any(|a| expr_has_control_flow(&a.value))
        }
        ExprKind::ListLit(xs) => xs.iter().any(expr_has_control_flow),
        ExprKind::RecordLit { fields, .. } => {
            fields.iter().any(|(_, e, _)| expr_has_control_flow(e))
        }
        ExprKind::RecordUpdate { base, updates } => {
            expr_has_control_flow(base)
                || updates.iter().any(|(_, e, _)| expr_has_control_flow(e))
        }
        _ => false,
    }
}

fn block_has_control_flow(blk: &Block) -> bool {
    blk.stmts.iter().any(|s| match s {
        Stmt::Return { .. } => true,
        Stmt::Let { value, .. } | Stmt::Expr { expr: value, .. } => expr_has_control_flow(value),
        Stmt::For { body, .. } => block_has_control_flow(body),
    }) || blk.tail.as_deref().is_some_and(expr_has_control_flow)
}

fn expr_uses_trace_pred(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Call { callee, args } => {
            if let ExprKind::Ident(n) = &callee.kind {
                if matches!(n.as_str(), "called" | "call_count") {
                    return true;
                }
            }
            expr_uses_trace_pred(callee) || args.iter().any(|a| expr_uses_trace_pred(&a.value))
        }
        ExprKind::Binary { left, right, .. } => {
            expr_uses_trace_pred(left) || expr_uses_trace_pred(right)
        }
        ExprKind::Unary { expr, .. } | ExprKind::Try(expr) => expr_uses_trace_pred(expr),
        ExprKind::FieldAccess { target, .. } => expr_uses_trace_pred(target),
        ExprKind::Match { scrutinee, arms } => {
            expr_uses_trace_pred(scrutinee)
                || arms.iter().any(|a| expr_uses_trace_pred(&a.body))
        }
        ExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            expr_uses_trace_pred(cond)
                || then_block.tail.as_deref().is_some_and(expr_uses_trace_pred)
                || else_branch.as_deref().is_some_and(expr_uses_trace_pred)
        }
        _ => false,
    }
}

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::diagnostic::Diagnostic;
use crate::parser::pattern_span;
use crate::span::Span;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ty {
    Int,
    Float,
    Bool,
    String,
    Unit,
    Never,
    Unknown,
    Error,
    List(Box<Ty>),
    Map(Box<Ty>, Box<Ty>),
    Option(Box<Ty>),
    Result(Box<Ty>, Box<Ty>),
    Named(String, Vec<Ty>),
    AnonRecord(Vec<(String, Ty)>),
    Fn {
        params: Vec<Ty>,
        ret: Box<Ty>,
    },
    TypeParam(String),
    EnumNamespace(String),
    EffectNamespace(String),
    TypeCtor(String),
    BuiltinNamespace(String),
}

impl Ty {
    pub fn display(&self) -> String {
        match self {
            Ty::Int => "Int".into(),
            Ty::Float => "Float".into(),
            Ty::Bool => "Bool".into(),
            Ty::String => "String".into(),
            Ty::Unit => "Unit".into(),
            Ty::Never => "Never".into(),
            Ty::Unknown => "_".into(),
            Ty::Error => "<error>".into(),
            Ty::List(t) => format!("List<{}>", t.display()),
            Ty::Map(k, v) => format!("Map<{}, {}>", k.display(), v.display()),
            Ty::Option(t) => format!("Option<{}>", t.display()),
            Ty::Result(ok, err) => format!("Result<{}, {}>", ok.display(), err.display()),
            Ty::Named(name, args) => {
                if args.is_empty() {
                    name.clone()
                } else {
                    let s: Vec<String> = args.iter().map(|a| a.display()).collect();
                    format!("{}<{}>", name, s.join(", "))
                }
            }
            Ty::AnonRecord(fields) => {
                let s: Vec<String> = fields
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k, v.display()))
                    .collect();
                format!("{{ {} }}", s.join(", "))
            }
            Ty::Fn { params, ret } => {
                let ps: Vec<String> = params.iter().map(|p| p.display()).collect();
                format!("Fn({}) -> {}", ps.join(", "), ret.display())
            }
            Ty::TypeParam(p) => p.clone(),
            Ty::EnumNamespace(e) => format!("enum {}", e),
            Ty::EffectNamespace(e) => format!("effect {}", e),
            Ty::TypeCtor(t) => format!("type {}", t),
            Ty::BuiltinNamespace(b) => b.clone(),
        }
    }
}

/// Cross-module symbols resolved by `project.rs` and injected into a module's environment.
#[derive(Default, Clone)]
pub struct ImportedSymbols<'a> {
    pub types: HashMap<String, &'a TypeTile>,
    pub effects: HashMap<String, &'a EffectTile>,
    pub fns: HashMap<String, &'a FnTile>,
}

pub fn check_module(module: &ModuleFile) -> Vec<Diagnostic> {
    check_module_with_imports(module, &ImportedSymbols::default())
}

pub fn check_module_with_imports<'a>(
    module: &'a ModuleFile,
    imports: &ImportedSymbols<'a>,
) -> Vec<Diagnostic> {
    let mut checker = Checker::new(module, imports);
    checker.check();
    checker.diagnostics
}

struct Checker<'a> {
    module: &'a ModuleFile,
    module_name: String,
    types: HashMap<String, &'a TypeTile>,
    effects: HashMap<String, &'a EffectTile>,
    fns: HashMap<String, &'a FnTile>,
    diagnostics: Vec<Diagnostic>,
    current_tile: Option<String>,
}

#[derive(Clone)]
struct FnCheckContext {
    fn_name: String,
    type_params: Vec<String>,
    return_type: Ty,
    allowed_effects: Vec<(String, Option<String>)>,
    in_contract: bool,
    in_test: bool,
    forbidden_on_err: Vec<(String, String)>,
}

impl<'a> Checker<'a> {
    fn new(module: &'a ModuleFile, imports: &ImportedSymbols<'a>) -> Self {
        Self {
            module,
            module_name: module.module_path.join("."),
            types: imports.types.clone(),
            effects: imports.effects.clone(),
            fns: imports.fns.clone(),
            diagnostics: Vec::new(),
            current_tile: None,
        }
    }

    fn tile_id(&self, name: &str) -> String {
        format!("{}::{}", self.module_name, name)
    }

    fn emit(&mut self, mut d: Diagnostic) {
        if d.tile.is_none() {
            if let Some(tile) = &self.current_tile {
                d.tile = Some(tile.clone());
            }
        }
        self.diagnostics.push(d);
    }

    fn check(&mut self) {
        // Pass 1: register all top-level tiles (order-independent)
        let mut seen = HashSet::new();
        for tile in &self.module.tiles {
            let name = tile.name().to_string();
            if !seen.insert(name.clone()) {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E0200_DUPLICATE_TILE",
                        tile.span,
                        format!("Duplicate top-level tile `{}` in module `{}`.", name, self.module_name),
                    )
                    .with_tile(self.tile_id(&name)),
                );
                continue;
            }
            match &tile.kind {
                TileKind::Type(t) => {
                    self.types.insert(t.name.clone(), t);
                }
                TileKind::Effect(e) => {
                    self.effects.insert(e.name.clone(), e);
                }
                TileKind::Fn(f) => {
                    self.fns.insert(f.name.clone(), f);
                }
            }
        }

        // Pass 2: validate all tiles
        for tile in &self.module.tiles {
            self.current_tile = Some(self.tile_id(tile.name()));
            match &tile.kind {
                TileKind::Type(t) => self.check_type_tile(t),
                TileKind::Effect(e) => self.check_effect_tile(e),
                TileKind::Fn(f) => self.check_fn_tile(f),
            }
        }
        self.current_tile = None;
    }

    fn resolve_type_ref(&mut self, tr: &TypeRef, type_params: &[String]) -> Ty {
        if type_params.contains(&tr.name) {
            return Ty::TypeParam(tr.name.clone());
        }
        match tr.name.as_str() {
            "Int" => Ty::Int,
            "Float" => Ty::Float,
            "Bool" => Ty::Bool,
            "String" => Ty::String,
            "Unit" => Ty::Unit,
            "List" => {
                if tr.args.len() != 1 {
                    self.emit(Diagnostic::error(
                        "E0202_TYPE_ARITY",
                        tr.span,
                        format!("`List` expects 1 type argument, found {}.", tr.args.len()),
                    ));
                    return Ty::Error;
                }
                Ty::List(Box::new(self.resolve_type_ref(&tr.args[0], type_params)))
            }
            "Map" => {
                if tr.args.len() != 2 {
                    self.emit(Diagnostic::error(
                        "E0202_TYPE_ARITY",
                        tr.span,
                        format!("`Map` expects 2 type arguments, found {}.", tr.args.len()),
                    ));
                    return Ty::Error;
                }
                Ty::Map(
                    Box::new(self.resolve_type_ref(&tr.args[0], type_params)),
                    Box::new(self.resolve_type_ref(&tr.args[1], type_params)),
                )
            }
            "Option" => {
                if tr.args.len() != 1 {
                    self.emit(Diagnostic::error(
                        "E0202_TYPE_ARITY",
                        tr.span,
                        format!("`Option` expects 1 type argument, found {}.", tr.args.len()),
                    ));
                    return Ty::Error;
                }
                Ty::Option(Box::new(self.resolve_type_ref(&tr.args[0], type_params)))
            }
            "Result" => {
                if tr.args.len() != 2 {
                    self.emit(Diagnostic::error(
                        "E0202_TYPE_ARITY",
                        tr.span,
                        format!("`Result` expects 2 type arguments, found {}.", tr.args.len()),
                    ));
                    return Ty::Error;
                }
                Ty::Result(
                    Box::new(self.resolve_type_ref(&tr.args[0], type_params)),
                    Box::new(self.resolve_type_ref(&tr.args[1], type_params)),
                )
            }
            "Fn" => {
                if tr.args.is_empty() {
                    return Ty::Error;
                }
                let ret = self.resolve_type_ref(tr.args.last().unwrap(), type_params);
                let params: Vec<Ty> = tr.args[..tr.args.len() - 1]
                    .iter()
                    .map(|a| self.resolve_type_ref(a, type_params))
                    .collect();
                Ty::Fn {
                    params,
                    ret: Box::new(ret),
                }
            }
            other => {
                if let Some(td) = self.types.get(other).copied() {
                    if tr.args.len() != td.type_params.len() {
                        self.emit(Diagnostic::error(
                            "E0202_TYPE_ARITY",
                            tr.span,
                            format!(
                                "Type `{}` expects {} type argument(s), found {}.",
                                other,
                                td.type_params.len(),
                                tr.args.len()
                            ),
                        ));
                        return Ty::Error;
                    }
                    let resolved_args: Vec<Ty> = tr
                        .args
                        .iter()
                        .map(|a| self.resolve_type_ref(a, type_params))
                        .collect();
                    Ty::Named(other.to_string(), resolved_args)
                } else {
                    self.emit(
                        Diagnostic::error(
                            "E0203_UNKNOWN_TYPE",
                            tr.span,
                            format!("Unknown type `{}`.", other),
                        )
                        .with_fix(format!("Declare `type {} = ...` or import it explicitly.", other)),
                    );
                    Ty::Error
                }
            }
        }
    }

    fn check_type_tile(&mut self, t: &TypeTile) {
        let pure_ctx = FnCheckContext {
            fn_name: t.name.clone(),
            type_params: t.type_params.clone(),
            return_type: Ty::Bool,
            allowed_effects: Vec::new(),
            in_contract: false,
            in_test: false,
            forbidden_on_err: Vec::new(),
        };
        match &t.def {
            TypeDef::Newtype { base, refinement } => {
                let base_ty = self.resolve_type_ref(base, &t.type_params);
                if self.type_has_inline_cycle(&t.name, base) {
                    self.emit(
                        Diagnostic::error(
                            "E0214_CYCLIC_TYPE",
                            t.span,
                            format!(
                                "Infinite-size cyclic newtype `{}` contains itself without heap indirection.",
                                t.name
                            ),
                        )
                        .with_fix("Wrap the recursive reference in `List<...>`, `Map<...>`, or an `enum`."),
                    );
                }
                if let Some(pred) = refinement {
                    let mut env = HashMap::new();
                    env.insert("self".to_string(), base_ty);
                    let pty = self.check_expr(pred, &mut env, &pure_ctx, &mut HashSet::new());
                    self.expect_type(&Ty::Bool, &pty, pred.span, "Newtype `where` refinement must evaluate to `Bool`.");
                }
            }
            TypeDef::Record { fields, invariant } => {
                let mut env = HashMap::new();
                let mut seen_fields = HashSet::new();
                for f in fields {
                    if !seen_fields.insert(f.name.clone()) {
                        self.emit(Diagnostic::error(
                            "E0204_DUPLICATE_FIELD",
                            f.span,
                            format!("Duplicate field `{}` in record `{}`.", f.name, t.name),
                        ));
                    }
                    let fty = self.resolve_type_ref(&f.ty, &t.type_params);
                    if self.type_has_inline_cycle(&t.name, &f.ty) {
                        self.emit(
                            Diagnostic::error(
                                "E0214_CYCLIC_TYPE",
                                f.span,
                                format!(
                                    "Infinite-size cyclic record `{}` reaches itself via field `{}` without heap indirection.",
                                    t.name, f.name
                                ),
                            )
                            .with_fix("Use `List<T>`, `Map<K, V>`, or an `enum` variant to break the value-size cycle."),
                        );
                    }
                    env.insert(f.name.clone(), fty);
                }
                if let Some(inv) = invariant {
                    let ity = self.check_expr(inv, &mut env, &pure_ctx, &mut HashSet::new());
                    self.expect_type(&Ty::Bool, &ity, inv.span, "Record `where` invariant must evaluate to `Bool`.");
                }
            }
            TypeDef::Enum { variants } => {
                let mut seen_variants = HashSet::new();
                for v in variants {
                    if !seen_variants.insert(v.name.clone()) {
                        self.emit(Diagnostic::error(
                            "E0204_DUPLICATE_VARIANT",
                            v.span,
                            format!("Duplicate variant `{}` in enum `{}`.", v.name, t.name),
                        ));
                    }
                    for f in &v.fields {
                        let _ = self.resolve_type_ref(&f.ty, &t.type_params);
                    }
                }
            }
        }
    }

    /// Detect whether `tr` can reach `target` through strictly inline (non-heap-indirected)
    /// `record`, `newtype`, `Option`, or `Result` fields. `List`, `Map`, `Fn`, and `enum`
    /// (whose recursive variant fields are auto-boxed by the Rust backend) break value cycles.
    fn type_has_inline_cycle(&self, target: &str, tr: &TypeRef) -> bool {
        let mut visiting = HashSet::new();
        let subst = HashMap::new();
        self.type_reaches_inline(tr, target, &subst, &mut visiting, 0)
    }

    fn type_reaches_inline(
        &self,
        tr: &TypeRef,
        target: &str,
        subst: &HashMap<String, TypeRef>,
        visiting: &mut HashSet<String>,
        depth: usize,
    ) -> bool {
        if depth > 64 {
            return false;
        }
        if let Some(mapped) = subst.get(&tr.name) {
            return self.type_reaches_inline(mapped, target, &HashMap::new(), visiting, depth + 1);
        }
        if tr.name == target {
            return true;
        }
        // Heap-indirected container / closure types break inline value-size cycles.
        if matches!(tr.name.as_str(), "List" | "Map" | "Fn") {
            return false;
        }
        // `Option<T>` and `Result<T, E>` store payloads inline (no heap box).
        if matches!(tr.name.as_str(), "Option" | "Result") {
            return tr
                .args
                .iter()
                .any(|a| self.type_reaches_inline(a, target, subst, visiting, depth + 1));
        }
        let Some(td) = self.types.get(&tr.name).copied() else {
            return false;
        };
        // `enum` variants are automatically boxed when recursive in `codegen_rust`.
        if matches!(td.def, TypeDef::Enum { .. }) {
            return false;
        }
        if !visiting.insert(td.name.clone()) {
            return false;
        }
        let mut next_subst = HashMap::new();
        for (tp, arg) in td.type_params.iter().zip(tr.args.iter()) {
            let resolved_arg = Self::apply_type_ref_subst(arg, subst);
            next_subst.insert(tp.clone(), resolved_arg);
        }
        let found = match &td.def {
            TypeDef::Newtype { base, .. } => {
                self.type_reaches_inline(base, target, &next_subst, visiting, depth + 1)
            }
            TypeDef::Record { fields, .. } => fields
                .iter()
                .any(|f| self.type_reaches_inline(&f.ty, target, &next_subst, visiting, depth + 1)),
            TypeDef::Enum { .. } => false,
        };
        visiting.remove(&td.name);
        found
    }

    fn apply_type_ref_subst(tr: &TypeRef, subst: &HashMap<String, TypeRef>) -> TypeRef {
        if let Some(mapped) = subst.get(&tr.name) {
            return mapped.clone();
        }
        TypeRef {
            name: tr.name.clone(),
            args: tr
                .args
                .iter()
                .map(|a| Self::apply_type_ref_subst(a, subst))
                .collect(),
            span: tr.span,
        }
    }

    fn check_effect_tile(&mut self, e: &EffectTile) {
        let mut seen_ops = HashSet::new();
        for op in &e.ops {
            if !seen_ops.insert(op.name.clone()) {
                self.emit(Diagnostic::error(
                    "E0204_DUPLICATE_EFFECT_OP",
                    op.span,
                    format!("Duplicate operation `{}` in effect `{}`.", op.name, e.name),
                ));
            }
            for p in &op.params {
                let _ = self.resolve_type_ref(&p.ty, &[]);
            }
            let _ = self.resolve_type_ref(&op.return_type, &[]);
        }
    }

    fn check_fn_tile(&mut self, f: &FnTile) {
        // Validate uses list
        let mut allowed_effects = Vec::new();
        for u in &f.uses {
            match self.effects.get(&u.effect).copied() {
                None => {
                    self.emit(
                        Diagnostic::error(
                            "E0302_UNKNOWN_EFFECT",
                            u.span,
                            format!("Unknown effect `{}` in `uses` clause.", u.effect),
                        )
                        .with_fix(format!("Declare `effect {} {{ ... }}`.", u.effect)),
                    );
                }
                Some(eff_tile) => {
                    if let Some(op) = &u.op {
                        if !eff_tile.ops.iter().any(|o| &o.name == op) {
                            let valid: Vec<&str> = eff_tile.ops.iter().map(|o| o.name.as_str()).collect();
                            self.emit(
                                Diagnostic::error(
                                    "E0302_UNKNOWN_EFFECT",
                                    u.span,
                                    format!("Effect `{}` has no operation `{}`.", u.effect, op),
                                )
                                .with_expected_found(format!("one of [{}]", valid.join(", ")), op),
                            );
                        }
                    }
                    allowed_effects.push((u.effect.clone(), u.op.clone()));
                }
            }
        }

        let ret_ty = self.resolve_type_ref(&f.return_type, &f.type_params);
        let mut base_env = HashMap::new();
        for p in &f.params {
            let pty = self.resolve_type_ref(&p.ty, &f.type_params);
            base_env.insert(p.name.clone(), pty);
        }

        // Check param refinements & requires (must be pure Bool)
        let pure_ctx = FnCheckContext {
            fn_name: f.name.clone(),
            type_params: f.type_params.clone(),
            return_type: Ty::Bool,
            allowed_effects: Vec::new(),
            in_contract: false,
            in_test: false,
            forbidden_on_err: Vec::new(),
        };
        for p in &f.params {
            if let Some(pred) = &p.refinement {
                let mut env = base_env.clone();
                let ty = self.check_expr(pred, &mut env, &pure_ctx, &mut HashSet::new());
                self.expect_type(
                    &Ty::Bool,
                    &ty,
                    pred.span,
                    &format!("Refinement on parameter `{}` must evaluate to `Bool`.", p.name),
                );
            }
        }
        for req in &f.requires {
            let mut env = base_env.clone();
            let ty = self.check_expr(req, &mut env, &pure_ctx, &mut HashSet::new());
            self.expect_type(&Ty::Bool, &ty, req.span, "`requires` predicate must evaluate to `Bool`.");
        }

        // Extract simple static forbidden-on-Err effects from `ensures` (Tier 2 static path check)
        let forbidden_on_err = f
            .ensures
            .as_ref()
            .map(extract_forbidden_effects_on_err)
            .unwrap_or_default();

        // Check ensures predicates
        if let Some(ens) = &f.ensures {
            let contract_ctx = FnCheckContext {
                fn_name: f.name.clone(),
                type_params: f.type_params.clone(),
                return_type: ret_ty.clone(),
                allowed_effects: Vec::new(),
                in_contract: true,
                in_test: false,
                forbidden_on_err: Vec::new(),
            };
            for pred in &ens.predicates {
                let mut env = base_env.clone();
                env.insert(ens.result_binding.clone(), ret_ty.clone());
                let ty = self.check_expr(pred, &mut env, &contract_ctx, &mut HashSet::new());
                self.expect_type(&Ty::Bool, &ty, pred.span, "`ensures` predicate must evaluate to `Bool`.");
            }
        }

        // Check function body
        let body_ctx = FnCheckContext {
            fn_name: f.name.clone(),
            type_params: f.type_params.clone(),
            return_type: ret_ty.clone(),
            allowed_effects,
            in_contract: false,
            in_test: false,
            forbidden_on_err,
        };
        let mut body_env = base_env.clone();
        let mut definitely_called = HashSet::new();
        let (body_ty, always_returns) = self.check_block(&f.body, &mut body_env, &body_ctx, &mut definitely_called);
        if !always_returns {
            if ret_ty != Ty::Unit && ret_ty != Ty::Error {
                if let Some(tail) = &f.body.tail {
                    if body_ty != Ty::Unit && unify(&ret_ty, &body_ty).is_some() {
                        self.emit(
                            Diagnostic::error(
                                "E0209_EXPLICIT_RETURN_REQUIRED",
                                tail.span,
                                format!(
                                    "Function `{}` must terminate with an explicit `return` statement.",
                                    f.name
                                ),
                            )
                            .with_fix("Prefix the final returned expression with `return`."),
                        );
                    } else {
                        self.emit(
                            Diagnostic::error(
                                "E0209_MISSING_RETURN",
                                f.body.span,
                                format!(
                                    "Not all control paths in `{}` return a value of type `{}`.",
                                    f.name,
                                    ret_ty.display()
                                ),
                            )
                            .with_expected_found(ret_ty.display(), body_ty.display()),
                        );
                    }
                } else {
                    self.emit(
                        Diagnostic::error(
                            "E0209_MISSING_RETURN",
                            f.body.span,
                            format!(
                                "Not all control paths in `{}` return a value of type `{}`.",
                                f.name,
                                ret_ty.display()
                            ),
                        )
                        .with_expected_found(ret_ty.display(), body_ty.display()),
                    );
                }
            }
        }

        // Check inline tests
        for item in &f.tests {
            self.check_test_item(item, f);
        }
    }

    fn check_test_item(&mut self, item: &TestItem, owner: &FnTile) {
        let test_ctx = FnCheckContext {
            fn_name: owner.name.clone(),
            type_params: Vec::new(),
            return_type: Ty::Unit,
            allowed_effects: self
                .effects
                .keys()
                .map(|k| (k.clone(), None))
                .collect(),
            in_contract: false,
            in_test: true,
            forbidden_on_err: Vec::new(),
        };
        let mut env = HashMap::new();
        let stmts = match item {
            TestItem::Case { stmts, .. } => stmts,
            TestItem::Property { params, stmts, .. } => {
                for p in params {
                    let pty = self.resolve_type_ref(&p.ty, &[]);
                    env.insert(p.name.clone(), pty);
                }
                for p in params {
                    if let Some(pred) = &p.refinement {
                        let ty = self.check_expr(pred, &mut env, &test_ctx, &mut HashSet::new());
                        self.expect_type(&Ty::Bool, &ty, pred.span, "Property parameter `where` predicate must be `Bool`.");
                    }
                }
                stmts
            }
        };

        for s in stmts {
            match s {
                TestStmt::Let { name, ty, value, span } => {
                    let final_ty = if let Some(annot) = ty {
                        let aty = self.resolve_type_ref(annot, &[]);
                        let vty = self.check_arg_with_expected(value, &aty, &mut env, &test_ctx, &mut HashSet::new());
                        self.expect_type(&aty, &vty, *span, "Type mismatch in test `let` binding.");
                        aty
                    } else {
                        self.check_expr(value, &mut env, &test_ctx, &mut HashSet::new())
                    };
                    env.insert(name.clone(), final_ty);
                }
                TestStmt::Mock {
                    effect,
                    op,
                    params,
                    return_expr,
                    span,
                } => {
                    let Some(eff_tile) = self.effects.get(effect).copied() else {
                        self.emit(Diagnostic::error(
                            "E0302_UNKNOWN_EFFECT",
                            *span,
                            format!("Unknown effect `{}` in `mock`.", effect),
                        ));
                        continue;
                    };
                    let Some(op_decl) = eff_tile.ops.iter().find(|o| &o.name == op) else {
                        self.emit(Diagnostic::error(
                            "E0302_UNKNOWN_EFFECT",
                            *span,
                            format!("Effect `{}` has no operation `{}`.", effect, op),
                        ));
                        continue;
                    };
                    let expected_ret = self.resolve_type_ref(&op_decl.return_type, &[]);
                    let mut mock_env = env.clone();
                    for (i, pname) in params.iter().enumerate() {
                        if let Some(pdecl) = op_decl.params.get(i) {
                            let pty = self.resolve_type_ref(&pdecl.ty, &[]);
                            mock_env.insert(pname.clone(), pty);
                        }
                    }
                    let actual_ret = self.check_expr(return_expr, &mut mock_env, &test_ctx, &mut HashSet::new());
                    self.expect_type(
                        &expected_ret,
                        &actual_ret,
                        return_expr.span,
                        &format!("Mock return type mismatch for `{}.{}`.", effect, op),
                    );
                }
                TestStmt::Expect { expr, .. } => {
                    let ty = self.check_expr(expr, &mut env, &test_ctx, &mut HashSet::new());
                    self.expect_type(&Ty::Bool, &ty, expr.span, "`expect` expression must evaluate to `Bool`.");
                }
                TestStmt::ExpectCalled { effect, op, times, span } => {
                    self.check_effect_exists(effect, op, *span);
                    if let Some(t) = times {
                        let tty = self.check_expr(t, &mut env, &test_ctx, &mut HashSet::new());
                        self.expect_type(&Ty::Int, &tty, t.span, "`times` argument must be `Int`.");
                    }
                }
                TestStmt::ExpectNotCalled { effect, op, span } => {
                    self.check_effect_exists(effect, op, *span);
                }
                TestStmt::Expr { expr, .. } => {
                    let _ = self.check_expr(expr, &mut env, &test_ctx, &mut HashSet::new());
                }
            }
        }
    }

    fn check_effect_exists(&mut self, effect: &str, op: &str, span: Span) {
        match self.effects.get(effect).copied() {
            None => self.emit(Diagnostic::error(
                "E0302_UNKNOWN_EFFECT",
                span,
                format!("Unknown effect `{}`.", effect),
            )),
            Some(e) => {
                if !e.ops.iter().any(|o| o.name == op) {
                    self.emit(Diagnostic::error(
                        "E0302_UNKNOWN_EFFECT",
                        span,
                        format!("Effect `{}` has no operation `{}`.", effect, op),
                    ));
                }
            }
        }
    }

    fn check_block(
        &mut self,
        block: &Block,
        env: &mut HashMap<String, Ty>,
        ctx: &FnCheckContext,
        called: &mut HashSet<(String, String)>,
    ) -> (Ty, bool) {
        let mut local_env = env.clone();
        let mut always_returns = false;
        for stmt in &block.stmts {
            match stmt {
                Stmt::Let { name, ty, value, span } => {
                    let final_ty = if let Some(annot) = ty {
                        let aty = self.resolve_type_ref(annot, &ctx.type_params);
                        let vty = self.check_arg_with_expected(value, &aty, &mut local_env, ctx, called);
                        self.expect_type(&aty, &vty, *span, &format!("Type mismatch in `let {}`.", name));
                        aty
                    } else {
                        self.check_expr(value, &mut local_env, ctx, called)
                    };
                    if final_ty == Ty::Never {
                        always_returns = true;
                    }
                    local_env.insert(name.clone(), final_ty);
                }
                Stmt::Return { value, span } => {
                    always_returns = true;
                    match value {
                        Some(expr) => {
                            let vty = self.check_arg_with_expected(
                                expr,
                                &ctx.return_type,
                                &mut local_env,
                                ctx,
                                called,
                            );
                            self.expect_type(
                                &ctx.return_type,
                                &vty,
                                expr.span,
                                "Return value does not match function return type.",
                            );
                            if is_err_constructor_expr(expr) {
                                self.check_forbidden_effects_on_err(*span, ctx, called);
                            }
                        }
                        None => {
                            self.expect_type(
                                &ctx.return_type,
                                &Ty::Unit,
                                *span,
                                "Bare `return` requires function return type `Unit`.",
                            );
                        }
                    }
                }
                Stmt::For { var, iter, body, .. } => {
                    let ity = self.check_expr(iter, &mut local_env, ctx, called);
                    let elem_ty = match ity {
                        Ty::List(inner) => *inner,
                        Ty::Error | Ty::Unknown => Ty::Error,
                        other => {
                            self.emit(
                                Diagnostic::error(
                                    "E0201_TYPE_MISMATCH",
                                    iter.span,
                                    format!("`for` loop requires `List<T>`, found `{}`.", other.display()),
                                )
                                .with_expected_found("List<T>", other.display()),
                            );
                            Ty::Error
                        }
                    };
                    let mut loop_env = local_env.clone();
                    loop_env.insert(var.clone(), elem_ty);
                    let mut loop_called = called.clone();
                    let _ = self.check_block(body, &mut loop_env, ctx, &mut loop_called);
                }
                Stmt::Expr { expr, .. } => {
                    let ety = self.check_expr(expr, &mut local_env, ctx, called);
                    if ety == Ty::Never {
                        always_returns = true;
                    }
                }
            }
        }
        if let Some(tail) = &block.tail {
            let tty = self.check_expr(tail, &mut local_env, ctx, called);
            if tty == Ty::Never {
                always_returns = true;
            }
            (tty, always_returns)
        } else if always_returns {
            (Ty::Never, true)
        } else {
            (Ty::Unit, false)
        }
    }

    fn check_forbidden_effects_on_err(
        &mut self,
        span: Span,
        ctx: &FnCheckContext,
        called: &HashSet<(String, String)>,
    ) {
        for (eff, op) in &ctx.forbidden_on_err {
            if called.contains(&(eff.clone(), op.clone())) {
                self.emit(
                    Diagnostic::error(
                        "E0401_STATIC_EFFECT_CONTRACT_VIOLATION",
                        span,
                        format!(
                            "Static contract violation: `{}.{}` was already called before returning `Err`, violating `ensures` (`not called({}.{})`).",
                            eff, op, eff, op
                        ),
                    )
                    .with_clause(format!("ensures: Err(_) => not called({}.{})", eff, op))
                    .with_fix(format!(
                        "Move `{}.{}` after all fallible checks, or handle rollback before returning `Err`.",
                        eff, op
                    )),
                );
            }
        }
    }

    fn check_expr(
        &mut self,
        expr: &Expr,
        env: &mut HashMap<String, Ty>,
        ctx: &FnCheckContext,
        called: &mut HashSet<(String, String)>,
    ) -> Ty {
        match &expr.kind {
            ExprKind::IntLit(_) => Ty::Int,
            ExprKind::FloatLit(_) => Ty::Float,
            ExprKind::BoolLit(_) => Ty::Bool,
            ExprKind::StringLit(_) => Ty::String,
            ExprKind::UnitLit => Ty::Unit,
            ExprKind::ListLit(elems) => {
                let mut elem_ty = Ty::Unknown;
                for e in elems {
                    let t = self.check_expr(e, env, ctx, called);
                    if let Some(u) = unify(&elem_ty, &t) {
                        elem_ty = u;
                    } else {
                        self.emit(
                            Diagnostic::error(
                                "E0201_TYPE_MISMATCH",
                                e.span,
                                format!(
                                    "List element type mismatch: expected `{}`, found `{}`.",
                                    elem_ty.display(),
                                    t.display()
                                ),
                            )
                            .with_expected_found(elem_ty.display(), t.display()),
                        );
                    }
                }
                Ty::List(Box::new(elem_ty))
            }
            ExprKind::Ident(name) => {
                if let Some(ty) = env.get(name) {
                    return ty.clone();
                }
                if name == "None" {
                    return Ty::Option(Box::new(Ty::Unknown));
                }
                if matches!(name.as_str(), "List" | "Map" | "String" | "Int" | "Result" | "Option") {
                    return Ty::BuiltinNamespace(name.clone());
                }
                if self.effects.contains_key(name) {
                    return Ty::EffectNamespace(name.clone());
                }
                if let Some(t) = self.types.get(name) {
                    return match &t.def {
                        TypeDef::Enum { .. } => Ty::EnumNamespace(name.clone()),
                        TypeDef::Newtype { .. } | TypeDef::Record { .. } => {
                            Ty::TypeCtor(name.clone())
                        }
                    };
                }
                if self.fns.contains_key(name) {
                    return Ty::BuiltinNamespace(format!("fn:{}", name));
                }
                self.emit(Diagnostic::error(
                    "E0203_UNKNOWN_IDENT",
                    expr.span,
                    format!("Unknown identifier `{}`.", name),
                ));
                Ty::Error
            }
            ExprKind::FieldAccess { target, field } => {
                let tty = self.check_expr(target, env, ctx, called);
                match tty {
                    Ty::Error => Ty::Error,
                    Ty::EnumNamespace(ename) => {
                        let Some(td) = self.types.get(&ename).copied() else {
                            return Ty::Error;
                        };
                        if let TypeDef::Enum { variants } = &td.def {
                            if let Some(v) = variants.iter().find(|v| &v.name == field) {
                                if v.fields.is_empty() {
                                    return Ty::Named(ename, vec![Ty::Unknown; td.type_params.len()]);
                                } else {
                                    return Ty::BuiltinNamespace(format!("enum_variant:{}.{}", ename, field));
                                }
                            }
                            let valid: Vec<&str> = variants.iter().map(|v| v.name.as_str()).collect();
                            self.emit(
                                Diagnostic::error(
                                    "E0204_UNKNOWN_VARIANT",
                                    expr.span,
                                    format!("Enum `{}` has no variant `{}`.", ename, field),
                                )
                                .with_expected_found(format!("one of [{}]", valid.join(", ")), field),
                            );
                        }
                        Ty::Error
                    }
                    Ty::EffectNamespace(eff_name) => {
                        self.check_effect_exists(&eff_name, field, expr.span);
                        Ty::BuiltinNamespace(format!("effect_op:{}.{}", eff_name, field))
                    }
                    Ty::Named(ref tname, ref targs) => {
                        let Some(td) = self.types.get(tname).copied() else {
                            return Ty::Error;
                        };
                        let subst = make_subst(&td.type_params, targs);
                        match &td.def {
                            TypeDef::Record { fields, .. } => {
                                if let Some(f) = fields.iter().find(|f| &f.name == field) {
                                    let raw = self.resolve_type_ref(&f.ty, &td.type_params);
                                    subst_ty(&raw, &subst)
                                } else {
                                    let valid: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
                                    self.emit(
                                        Diagnostic::error(
                                            "E0204_UNKNOWN_FIELD",
                                            expr.span,
                                            format!("Record `{}` has no field `{}`.", tname, field),
                                        )
                                        .with_expected_found(format!("one of [{}]", valid.join(", ")), field),
                                    );
                                    Ty::Error
                                }
                            }
                            TypeDef::Newtype { base, .. } => {
                                if field == "value" {
                                    let raw = self.resolve_type_ref(base, &td.type_params);
                                    subst_ty(&raw, &subst)
                                } else {
                                    self.emit(
                                        Diagnostic::error(
                                            "E0204_UNKNOWN_FIELD",
                                            expr.span,
                                            format!("Newtype `{}` only exposes `.value`, found `.{}`.", tname, field),
                                        )
                                        .with_fix("Use `.value` to unwrap the newtype."),
                                    );
                                    Ty::Error
                                }
                            }
                            TypeDef::Enum { .. } => {
                                self.emit(Diagnostic::error(
                                    "E0204_UNKNOWN_FIELD",
                                    expr.span,
                                    format!("Cannot access field `.{}` directly on enum value `{}`.", field, tname),
                                ));
                                Ty::Error
                            }
                        }
                    }
                    Ty::AnonRecord(fields) => {
                        if let Some((_, fty)) = fields.iter().find(|(k, _)| k == field) {
                            fty.clone()
                        } else {
                            let valid: Vec<&str> = fields.iter().map(|(k, _)| k.as_str()).collect();
                            self.emit(
                                Diagnostic::error(
                                    "E0204_UNKNOWN_FIELD",
                                    expr.span,
                                    format!("Parallel result has no branch `{}`.", field),
                                )
                                .with_expected_found(format!("one of [{}]", valid.join(", ")), field),
                            );
                            Ty::Error
                        }
                    }
                    other => {
                        self.emit(Diagnostic::error(
                            "E0204_UNKNOWN_FIELD",
                            expr.span,
                            format!("Cannot access field `.{}` on value of type `{}`.", field, other.display()),
                        ));
                        Ty::Error
                    }
                }
            }
            ExprKind::Call { callee, args } => self.check_call(callee, args, expr.span, env, ctx, called),
            ExprKind::RecordLit {
                type_name,
                type_args,
                fields,
            } => {
                let Some(td) = self.types.get(type_name).copied() else {
                    self.emit(Diagnostic::error(
                        "E0203_UNKNOWN_TYPE",
                        expr.span,
                        format!("Unknown record type `{}`.", type_name),
                    ));
                    return Ty::Error;
                };
                let TypeDef::Record { fields: decl_fields, .. } = &td.def else {
                    self.emit(Diagnostic::error(
                        "E0201_TYPE_MISMATCH",
                        expr.span,
                        format!("`{}` is not a record type.", type_name),
                    ));
                    return Ty::Error;
                };
                let mut subst: HashMap<String, Ty> = HashMap::new();
                if !type_args.is_empty() {
                    if type_args.len() != td.type_params.len() {
                        self.emit(Diagnostic::error(
                            "E0202_TYPE_ARITY",
                            expr.span,
                            format!(
                                "Record `{}` expects {} type argument(s), found {}.",
                                type_name,
                                td.type_params.len(),
                                type_args.len()
                            ),
                        ));
                    } else {
                        for (tp, ta) in td.type_params.iter().zip(type_args.iter()) {
                            let resolved = self.resolve_type_ref(ta, &ctx.type_params);
                            subst.insert(tp.clone(), resolved);
                        }
                    }
                }
                let mut provided = HashSet::new();
                for (fname, fexpr, fspan) in fields {
                    if !provided.insert(fname.clone()) {
                        self.emit(Diagnostic::error(
                            "E0204_DUPLICATE_FIELD",
                            *fspan,
                            format!("Duplicate field `{}` in `{}` literal.", fname, type_name),
                        ));
                    }
                    let val_ty = self.check_expr(fexpr, env, ctx, called);
                    if let Some(decl) = decl_fields.iter().find(|d| &d.name == fname) {
                        let template = self.resolve_type_ref(&decl.ty, &td.type_params);
                        infer_type_bindings(&template, &val_ty, &mut subst);
                        let expected = subst_ty(&template, &subst);
                        self.expect_type(
                            &expected,
                            &val_ty,
                            fexpr.span,
                            &format!("Type mismatch for field `{}` of record `{}`.", fname, type_name),
                        );
                    } else {
                        self.emit(Diagnostic::error(
                            "E0204_UNKNOWN_FIELD",
                            *fspan,
                            format!("Record `{}` has no field `{}`.", type_name, fname),
                        ));
                    }
                }
                for decl in decl_fields {
                    if !provided.contains(&decl.name) {
                        self.emit(
                            Diagnostic::error(
                                "E0206_MISSING_FIELD",
                                expr.span,
                                format!("Missing field `{}` in `{}` literal.", decl.name, type_name),
                            )
                            .with_fix(format!("Add `{}: <{}>`.", decl.name, decl.ty.display_name())),
                        );
                    }
                }
                let final_args: Vec<Ty> = td
                    .type_params
                    .iter()
                    .map(|tp| subst.get(tp).cloned().unwrap_or(Ty::Unknown))
                    .collect();
                Ty::Named(type_name.clone(), final_args)
            }
            ExprKind::RecordUpdate { base, updates } => {
                let bty = self.check_expr(base, env, ctx, called);
                let Ty::Named(ref tname, ref targs) = bty else {
                    if bty != Ty::Error {
                        self.emit(Diagnostic::error(
                            "E0201_TYPE_MISMATCH",
                            base.span,
                            format!("`with {{ ... }}` requires a record value, found `{}`.", bty.display()),
                        ));
                    }
                    return Ty::Error;
                };
                let Some(td) = self.types.get(tname).copied() else {
                    return Ty::Error;
                };
                let subst = make_subst(&td.type_params, targs);
                let TypeDef::Record { fields: decl_fields, .. } = &td.def else {
                    self.emit(Diagnostic::error(
                        "E0201_TYPE_MISMATCH",
                        base.span,
                        format!("`{}` is not a record type.", tname),
                    ));
                    return Ty::Error;
                };
                for (fname, fexpr, fspan) in updates {
                    let val_ty = self.check_expr(fexpr, env, ctx, called);
                    if let Some(decl) = decl_fields.iter().find(|d| &d.name == fname) {
                        let raw = self.resolve_type_ref(&decl.ty, &td.type_params);
                        let expected = subst_ty(&raw, &subst);
                        self.expect_type(
                            &expected,
                            &val_ty,
                            fexpr.span,
                            &format!("Type mismatch updating field `{}` on `{}`.", fname, tname),
                        );
                    } else {
                        self.emit(Diagnostic::error(
                            "E0204_UNKNOWN_FIELD",
                            *fspan,
                            format!("Record `{}` has no field `{}`.", tname, fname),
                        ));
                    }
                }
                bty
            }
            ExprKind::Lambda {
                params,
                return_type,
                body,
            } => self.check_lambda(params, return_type.as_ref(), body, &[], None, &ctx.type_params, env),
            ExprKind::Unary { op, expr: inner } => {
                let ity = self.check_expr(inner, env, ctx, called);
                match op {
                    UnaryOp::Neg => {
                        if matches!(ity, Ty::Int | Ty::Float | Ty::Error) {
                            ity
                        } else {
                            self.emit(Diagnostic::error(
                                "E0201_TYPE_MISMATCH",
                                expr.span,
                                format!("Unary `-` requires `Int` or `Float`, found `{}`.", ity.display()),
                            ));
                            Ty::Error
                        }
                    }
                    UnaryOp::Not => {
                        self.expect_type(&Ty::Bool, &ity, inner.span, "`not` requires a `Bool` operand.");
                        Ty::Bool
                    }
                }
            }
            ExprKind::Binary { op, left, right } => {
                let lty = self.check_expr(left, env, ctx, called);
                let rty = self.check_expr(right, env, ctx, called);
                match op {
                    BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => {
                        if *op == BinaryOp::Add && lty == Ty::String && rty == Ty::String {
                            return Ty::String;
                        }
                        if (lty == Ty::Int && rty == Ty::Int) || (lty == Ty::Float && rty == Ty::Float) {
                            lty
                        } else if lty == Ty::Error || rty == Ty::Error {
                            Ty::Error
                        } else {
                            self.emit(
                                Diagnostic::error(
                                    "E0201_TYPE_MISMATCH",
                                    expr.span,
                                    format!(
                                        "Operator `{}` requires matching numeric types (no implicit coercion), found `{}` and `{}`.",
                                        op.symbol(),
                                        lty.display(),
                                        rty.display()
                                    ),
                                )
                                .with_expected_found(lty.display(), rty.display()),
                            );
                            Ty::Error
                        }
                    }
                    BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                        if (lty == Ty::Int && rty == Ty::Int) || (lty == Ty::Float && rty == Ty::Float) {
                            Ty::Bool
                        } else if lty == Ty::Error || rty == Ty::Error {
                            Ty::Bool
                        } else {
                            self.emit(Diagnostic::error(
                                "E0201_TYPE_MISMATCH",
                                expr.span,
                                format!(
                                    "Comparison `{}` requires matching `Int` or `Float` operands, found `{}` and `{}`.",
                                    op.symbol(),
                                    lty.display(),
                                    rty.display()
                                ),
                            ));
                            Ty::Bool
                        }
                    }
                    BinaryOp::Eq | BinaryOp::Ne => {
                        if unify(&lty, &rty).is_none() {
                            self.emit(
                                Diagnostic::error(
                                    "E0201_TYPE_MISMATCH",
                                    expr.span,
                                    format!(
                                        "Cannot compare `{}` with `{}` using `{}`.",
                                        lty.display(),
                                        rty.display(),
                                        op.symbol()
                                    ),
                                )
                                .with_expected_found(lty.display(), rty.display()),
                            );
                        }
                        Ty::Bool
                    }
                    BinaryOp::And | BinaryOp::Or => {
                        self.expect_type(&Ty::Bool, &lty, left.span, &format!("`{}` requires `Bool` operands.", op.symbol()));
                        self.expect_type(&Ty::Bool, &rty, right.span, &format!("`{}` requires `Bool` operands.", op.symbol()));
                        Ty::Bool
                    }
                }
            }
            ExprKind::Try(inner) => {
                let ity = self.check_expr(inner, env, ctx, called);
                match ity {
                    Ty::Result(ok, err) => {
                        if let Ty::Result(_, fn_err) = &ctx.return_type {
                            self.expect_type(
                                fn_err,
                                &err,
                                expr.span,
                                "Error type propagated by `?` does not match enclosing function's `Result` error type.",
                            );
                            self.check_forbidden_effects_on_err(expr.span, ctx, called);
                        } else if !ctx.in_test {
                            self.emit(Diagnostic::error(
                                "E0201_TYPE_MISMATCH",
                                expr.span,
                                format!(
                                    "`?` on `Result` requires enclosing function to return `Result`, found `{}`.",
                                    ctx.return_type.display()
                                ),
                            ));
                        }
                        *ok
                    }
                    Ty::Option(some) => {
                        if !matches!(ctx.return_type, Ty::Option(_)) && !ctx.in_test {
                            self.emit(Diagnostic::error(
                                "E0201_TYPE_MISMATCH",
                                expr.span,
                                format!(
                                    "`?` on `Option` requires enclosing function to return `Option`, found `{}`.",
                                    ctx.return_type.display()
                                ),
                            ));
                        }
                        *some
                    }
                    Ty::Error => Ty::Error,
                    other => {
                        self.emit(Diagnostic::error(
                            "E0201_TYPE_MISMATCH",
                            expr.span,
                            format!("`?` can only be used on `Result` or `Option`, found `{}`.", other.display()),
                        ));
                        Ty::Error
                    }
                }
            }
            ExprKind::If {
                cond,
                then_block,
                else_branch,
            } => {
                let cty = self.check_expr(cond, env, ctx, called);
                self.expect_type(&Ty::Bool, &cty, cond.span, "`if` condition must be `Bool`.");
                let mut then_called = called.clone();
                let (tty, _) = self.check_block(then_block, env, ctx, &mut then_called);
                if let Some(eb) = else_branch {
                    let mut else_called = called.clone();
                    let ety = self.check_expr(eb, env, ctx, &mut else_called);
                    // Only effects called in BOTH branches are definitely called after `if/else`
                    for item in then_called.intersection(&else_called) {
                        called.insert(item.clone());
                    }
                    match unify(&tty, &ety) {
                        Some(u) => u,
                        None => {
                            self.emit(
                                Diagnostic::error(
                                    "E0201_TYPE_MISMATCH",
                                    expr.span,
                                    format!(
                                        "`if` and `else` branches have incompatible types: `{}` vs `{}`.",
                                        tty.display(),
                                        ety.display()
                                    ),
                                )
                                .with_expected_found(tty.display(), ety.display()),
                            );
                            Ty::Error
                        }
                    }
                } else {
                    Ty::Unit
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                let sty = self.check_expr(scrutinee, env, ctx, called);
                self.check_match_exhaustiveness(&sty, arms, expr.span);
                let mut result_ty = Ty::Never;
                let mut all_arms_called: Option<HashSet<(String, String)>> = None;
                for arm in arms {
                    let mut arm_env = env.clone();
                    self.bind_pattern(&arm.pattern, &sty, &mut arm_env);
                    let mut arm_called = called.clone();
                    let aty = self.check_expr(&arm.body, &mut arm_env, ctx, &mut arm_called);
                    if aty != Ty::Never {
                        all_arms_called = Some(match all_arms_called {
                            None => arm_called,
                            Some(prev) => prev.intersection(&arm_called).cloned().collect(),
                        });
                    }
                    match unify(&result_ty, &aty) {
                        Some(u) => result_ty = u,
                        None => {
                            self.emit(
                                Diagnostic::error(
                                    "E0201_TYPE_MISMATCH",
                                    arm.body.span,
                                    format!(
                                        "`match` arm type mismatch: expected `{}`, found `{}`.",
                                        result_ty.display(),
                                        aty.display()
                                    ),
                                )
                                .with_expected_found(result_ty.display(), aty.display()),
                            );
                        }
                    }
                }
                if let Some(common) = all_arms_called {
                    for item in common {
                        called.insert(item);
                    }
                }
                result_ty
            }
            ExprKind::Parallel { branches } => {
                let mut out_fields = Vec::new();
                let mut seen = HashSet::new();
                for (bname, bexpr, bspan) in branches {
                    if !seen.insert(bname.clone()) {
                        self.emit(Diagnostic::error(
                            "E0204_DUPLICATE_FIELD",
                            *bspan,
                            format!("Duplicate branch `{}` in `parallel` block.", bname),
                        ));
                    }
                    let bty = self.check_expr(bexpr, env, ctx, called);
                    out_fields.push((bname.clone(), bty));
                }
                Ty::AnonRecord(out_fields)
            }
            ExprKind::Block(blk) => {
                let (ty, _) = self.check_block(blk, env, ctx, called);
                ty
            }
            ExprKind::Return(val) => {
                match val {
                    Some(e) => {
                        let vty = self.check_expr(e, env, ctx, called);
                        self.expect_type(
                            &ctx.return_type,
                            &vty,
                            e.span,
                            "Return value does not match function return type.",
                        );
                        if is_err_constructor_expr(e) {
                            self.check_forbidden_effects_on_err(expr.span, ctx, called);
                        }
                    }
                    None => {
                        self.expect_type(
                            &ctx.return_type,
                            &Ty::Unit,
                            expr.span,
                            "Bare `return` requires function return type `Unit`.",
                        );
                    }
                }
                Ty::Never
            }
            ExprKind::Todo(msg) => {
                let detail = match msg {
                    Some(m) => format!("Unimplemented `todo({:?})` skeleton stub.", m),
                    None => "Unimplemented `todo` skeleton stub.".to_string(),
                };
                self.emit(
                    Diagnostic::warning("W0701_TODO_STUB", expr.span, detail)
                        .with_fix("Replace the function body using `tessera_replace_core` or `tessera edit-core`."),
                );
                Ty::Never
            }
        }
    }

    fn check_call(
        &mut self,
        callee: &Expr,
        args: &[CallArg],
        span: Span,
        env: &mut HashMap<String, Ty>,
        ctx: &FnCheckContext,
        called: &mut HashSet<(String, String)>,
    ) -> Ty {
        // Built-in contract trace predicates: `called(Eff.op)`, `call_count(Eff.op)`
        if let ExprKind::Ident(name) = &callee.kind {
            if matches!(name.as_str(), "called" | "call_count") {
                if !ctx.in_contract {
                    self.emit(Diagnostic::error(
                        "E0403_CONTRACT_ONLY_BUILTIN",
                        span,
                        format!("`{}(...)` may only be used inside `ensures` clauses.", name),
                    ));
                }
                if args.len() != 1 {
                    self.emit(Diagnostic::error(
                        "E0206_INVALID_ARGUMENTS",
                        span,
                        format!("`{}` expects exactly 1 argument (`Effect.op`).", name),
                    ));
                } else if let ExprKind::FieldAccess { target, field } = &args[0].value.kind {
                    if let ExprKind::Ident(eff) = &target.kind {
                        self.check_effect_exists(eff, field, args[0].span);
                    }
                } else {
                    self.emit(Diagnostic::error(
                        "E0206_INVALID_ARGUMENTS",
                        args[0].span,
                        format!("`{}` expects an effect operation like `Db.record_refund`.", name),
                    ));
                }
                return if name == "called" { Ty::Bool } else { Ty::Int };
            }

            // Built-in Result / Option constructors
            match name.as_str() {
                "Ok" => {
                    if args.len() != 1 {
                        self.emit(Diagnostic::error("E0206_INVALID_ARGUMENTS", span, "`Ok` expects 1 argument."));
                        return Ty::Error;
                    }
                    let t = self.check_expr(&args[0].value, env, ctx, called);
                    return Ty::Result(Box::new(t), Box::new(Ty::Unknown));
                }
                "Err" => {
                    if args.len() != 1 {
                        self.emit(Diagnostic::error("E0206_INVALID_ARGUMENTS", span, "`Err` expects 1 argument."));
                        return Ty::Error;
                    }
                    let e = self.check_expr(&args[0].value, env, ctx, called);
                    return Ty::Result(Box::new(Ty::Unknown), Box::new(e));
                }
                "Some" => {
                    if args.len() != 1 {
                        self.emit(Diagnostic::error("E0206_INVALID_ARGUMENTS", span, "`Some` expects 1 argument."));
                        return Ty::Error;
                    }
                    let t = self.check_expr(&args[0].value, env, ctx, called);
                    return Ty::Option(Box::new(t));
                }
                "len" => {
                    if args.len() != 1 {
                        self.emit(Diagnostic::error("E0206_INVALID_ARGUMENTS", span, "`len` expects 1 argument."));
                        return Ty::Int;
                    }
                    let t = self.check_expr(&args[0].value, env, ctx, called);
                    if !matches!(t, Ty::String | Ty::List(_) | Ty::Error) {
                        self.emit(Diagnostic::error(
                            "E0201_TYPE_MISMATCH",
                            args[0].span,
                            format!("`len` expects `String` or `List<T>`, found `{}`.", t.display()),
                        ));
                    }
                    return Ty::Int;
                }
                "min" | "max" => {
                    let params = vec![("a".to_string(), Ty::Int), ("b".to_string(), Ty::Int)];
                    self.check_named_args(name, &params, args, span, env, ctx, called);
                    return Ty::Int;
                }
                "clamp" => {
                    let params = vec![
                        ("value".to_string(), Ty::Int),
                        ("low".to_string(), Ty::Int),
                        ("high".to_string(), Ty::Int),
                    ];
                    self.check_named_args("clamp", &params, args, span, env, ctx, called);
                    return Ty::Int;
                }
                _ => {}
            }

            // Newtype constructor: `OrderId("ord_1")`
            if let Some(td) = self.types.get(name).copied() {
                if let TypeDef::Newtype { base, .. } = &td.def {
                    let base_ty = self.resolve_type_ref(base, &td.type_params);
                    let params = vec![("value".to_string(), base_ty)];
                    self.check_named_args(name, &params, args, span, env, ctx, called);
                    return Ty::Named(name.clone(), Vec::new());
                }
            }

            // Local closure / function variable call: `f(x)`
            if let Some(Ty::Fn { params, ret }) = env.get(name).cloned() {
                if args.len() != params.len() {
                    self.emit(Diagnostic::error(
                        "E0206_INVALID_ARGUMENTS",
                        span,
                        format!(
                            "Closure `{}` expects {} argument(s), found {}.",
                            name,
                            params.len(),
                            args.len()
                        ),
                    ));
                    return *ret;
                }
                for (arg, expected_p) in args.iter().zip(params.iter()) {
                    let actual = self.check_expr(&arg.value, env, ctx, called);
                    self.expect_type(
                        expected_p,
                        &actual,
                        arg.span,
                        &format!("Argument type mismatch calling closure `{}`.", name),
                    );
                }
                return *ret;
            }

            // Module function call (with full generic type parameter instantiation!)
            if let Some(target_fn) = self.fns.get(name).copied() {
                let raw_params: Vec<(String, Ty)> = target_fn
                    .params
                    .iter()
                    .map(|p| (p.name.clone(), self.resolve_type_ref(&p.ty, &target_fn.type_params)))
                    .collect();
                let mut subst: HashMap<String, Ty> = HashMap::new();
                if !target_fn.type_params.is_empty() {
                    // First pass: infer type parameter bindings from non-lambda arguments
                    for (i, arg) in args.iter().enumerate() {
                        let template = arg
                            .name
                            .as_deref()
                            .and_then(|an| raw_params.iter().find(|(pn, _)| pn == an).map(|(_, t)| t))
                            .or_else(|| raw_params.get(i).map(|(_, t)| t));
                        if let Some(tpl) = template {
                            if !matches!(arg.value.kind, ExprKind::Lambda { .. }) {
                                let aty = self.check_expr(&arg.value, env, ctx, called);
                                infer_type_bindings(tpl, &aty, &mut subst);
                            }
                        }
                    }
                    // Second pass: infer remaining type params from lambdas (e.g. `U` in `Fn(T) -> U`)
                    for (i, arg) in args.iter().enumerate() {
                        if let ExprKind::Lambda { params, return_type, body } = &arg.value.kind {
                            let template = arg
                                .name
                                .as_deref()
                                .and_then(|an| raw_params.iter().find(|(pn, _)| pn == an).map(|(_, t)| t))
                                .or_else(|| raw_params.get(i).map(|(_, t)| t));
                            if let Some(tpl) = template {
                                let inst = subst_ty(tpl, &subst);
                                let (expected_ps, expected_ret) = match &inst {
                                    Ty::Fn { params: ps, ret } => {
                                        let er = if matches!(ret.as_ref(), Ty::TypeParam(_)) {
                                            None
                                        } else {
                                            Some(ret.as_ref())
                                        };
                                        (ps.clone(), er)
                                    }
                                    _ => (Vec::new(), None),
                                };
                                let lty = self.check_lambda(
                                    params,
                                    return_type.as_ref(),
                                    body,
                                    &expected_ps,
                                    expected_ret,
                                    &ctx.type_params,
                                    env,
                                );
                                infer_type_bindings(tpl, &lty, &mut subst);
                            }
                        }
                    }
                }
                let param_specs: Vec<(String, Ty)> = raw_params
                    .iter()
                    .map(|(n, t)| (n.clone(), subst_ty(t, &subst)))
                    .collect();
                self.check_named_args(name, &param_specs, args, span, env, ctx, called);

                // Effect propagation check
                for eff_ref in &target_fn.uses {
                    match &eff_ref.op {
                        Some(op) => {
                            self.verify_effect_allowed(&eff_ref.effect, op, span, ctx);
                            called.insert((eff_ref.effect.clone(), op.clone()));
                        }
                        None => {
                            if let Some(et) = self.effects.get(&eff_ref.effect).copied() {
                                for o in &et.ops {
                                    self.verify_effect_allowed(&eff_ref.effect, &o.name, span, ctx);
                                    called.insert((eff_ref.effect.clone(), o.name.clone()));
                                }
                            }
                        }
                    }
                }
                let raw_ret = self.resolve_type_ref(&target_fn.return_type, &target_fn.type_params);
                return subst_ty(&raw_ret, &subst);
            }
        }

        // Qualified calls: `List.*`, `String.*`, `Int.*`, `Option.*`, `Result.*`, `Effect.op(...)`, `Enum.Variant(...)`
        if let ExprKind::FieldAccess { target, field } = &callee.kind {
            if let ExprKind::Ident(ns) = &target.kind {
                if let Some(ty) = self.check_stdlib_call(ns, field, args, span, env, ctx, called) {
                    return ty;
                }
                // Effect op call
                if let Some(eff_tile) = self.effects.get(ns).copied() {
                    let Some(op_decl) = eff_tile.ops.iter().find(|o| &o.name == field) else {
                        self.emit(Diagnostic::error(
                            "E0302_UNKNOWN_EFFECT",
                            span,
                            format!("Effect `{}` has no operation `{}`.", ns, field),
                        ));
                        return Ty::Error;
                    };
                    let param_specs: Vec<(String, Ty)> = op_decl
                        .params
                        .iter()
                        .map(|p| (p.name.clone(), self.resolve_type_ref(&p.ty, &[])))
                        .collect();
                    let full_name = format!("{}.{}", ns, field);
                    self.check_named_args(&full_name, &param_specs, args, span, env, ctx, called);
                    self.verify_effect_allowed(ns, field, span, ctx);
                    called.insert((ns.clone(), field.clone()));
                    return self.resolve_type_ref(&op_decl.return_type, &[]);
                }

                // Enum variant constructor call (with generic type inference!)
                if let Some(td) = self.types.get(ns).copied() {
                    if let TypeDef::Enum { variants } = &td.def {
                        let Some(v) = variants.iter().find(|v| &v.name == field) else {
                            self.emit(Diagnostic::error(
                                "E0204_UNKNOWN_VARIANT",
                                span,
                                format!("Enum `{}` has no variant `{}`.", ns, field),
                            ));
                            return Ty::Error;
                        };
                        let raw_params: Vec<(String, Ty)> = v
                            .fields
                            .iter()
                            .map(|f| (f.name.clone(), self.resolve_type_ref(&f.ty, &td.type_params)))
                            .collect();
                        let mut subst = HashMap::new();
                        if !td.type_params.is_empty() {
                            for (i, arg) in args.iter().enumerate() {
                                let tpl = arg
                                    .name
                                    .as_deref()
                                    .and_then(|an| raw_params.iter().find(|(pn, _)| pn == an).map(|(_, t)| t))
                                    .or_else(|| raw_params.get(i).map(|(_, t)| t));
                                if let Some(tpl) = tpl {
                                    let aty = self.check_expr(&arg.value, env, ctx, called);
                                    infer_type_bindings(tpl, &aty, &mut subst);
                                }
                            }
                        }
                        let param_specs: Vec<(String, Ty)> = raw_params
                            .iter()
                            .map(|(n, t)| (n.clone(), subst_ty(t, &subst)))
                            .collect();
                        let full_name = format!("{}.{}", ns, field);
                        self.check_named_args(&full_name, &param_specs, args, span, env, ctx, called);
                        let targs: Vec<Ty> = td
                            .type_params
                            .iter()
                            .map(|tp| subst.get(tp).cloned().unwrap_or(Ty::Unknown))
                            .collect();
                        return Ty::Named(ns.clone(), targs);
                    }
                }
            }
        }

        // General callable expression: e.g. `make_adder(5)(3)` or `rec.callback(x)`
        if !matches!(&callee.kind, ExprKind::Ident(_)) {
            let callee_ty = self.check_expr(callee, env, ctx, called);
            if let Ty::Fn { params, ret } = callee_ty {
                if args.len() != params.len() {
                    self.emit(Diagnostic::error(
                        "E0206_INVALID_ARGUMENTS",
                        span,
                        format!(
                            "Callable expects {} argument(s), found {}.",
                            params.len(),
                            args.len()
                        ),
                    ));
                    return *ret;
                }
                for (arg, expected_p) in args.iter().zip(params.iter()) {
                    let actual = self.check_arg_with_expected(&arg.value, expected_p, env, ctx, called);
                    self.expect_type(
                        expected_p,
                        &actual,
                        arg.span,
                        "Argument type mismatch calling function value.",
                    );
                }
                return *ret;
            }
            if callee_ty == Ty::Error {
                return Ty::Error;
            }
        }

        self.emit(Diagnostic::error(
            "E0203_UNKNOWN_CALLEE",
            callee.span,
            "Unknown function, effect operation, or constructor in call expression.",
        ));
        Ty::Error
    }

    fn check_lambda(
        &mut self,
        params: &[LambdaParam],
        return_type: Option<&TypeRef>,
        body: &Expr,
        expected_param_tys: &[Ty],
        expected_ret: Option<&Ty>,
        type_params: &[String],
        env: &HashMap<String, Ty>,
    ) -> Ty {
        let mut lambda_env = env.clone();
        let mut param_tys = Vec::with_capacity(params.len());
        for (i, p) in params.iter().enumerate() {
            let pty = match &p.ty {
                Some(tr) => self.resolve_type_ref(tr, type_params),
                None => expected_param_tys.get(i).cloned().unwrap_or(Ty::Unknown),
            };
            lambda_env.insert(p.name.clone(), pty.clone());
            param_tys.push(pty);
        }
        let declared_ret = return_type.map(|r| self.resolve_type_ref(r, type_params));
        let effective_ret = declared_ret
            .clone()
            .or_else(|| expected_ret.cloned())
            .unwrap_or(Ty::Unknown);
        let pure_ctx = FnCheckContext {
            fn_name: "<lambda>".to_string(),
            type_params: type_params.to_vec(),
            return_type: effective_ret.clone(),
            allowed_effects: Vec::new(),
            in_contract: false,
            in_test: false,
            forbidden_on_err: Vec::new(),
        };
        let body_ty = self.check_arg_with_expected(
            body,
            &effective_ret,
            &mut lambda_env,
            &pure_ctx,
            &mut HashSet::new(),
        );
        let ret_ty = if let Some(dr) = declared_ret {
            self.expect_type(&dr, &body_ty, body.span, "Lambda return type mismatch.");
            dr
        } else {
            body_ty
        };
        Ty::Fn {
            params: param_tys,
            ret: Box::new(ret_ty),
        }
    }

    fn check_callable_arg(
        &mut self,
        arg: &CallArg,
        expected_params: &[Ty],
        expected_ret: Option<&Ty>,
        env: &mut HashMap<String, Ty>,
        ctx: &FnCheckContext,
        called: &mut HashSet<(String, String)>,
    ) -> Ty {
        let fn_ty = match &arg.value.kind {
            ExprKind::Lambda {
                params,
                return_type,
                body,
            } => {
                if params.len() != expected_params.len() {
                    self.emit(Diagnostic::error(
                        "E0206_INVALID_ARGUMENTS",
                        arg.span,
                        format!(
                            "Lambda expects {} parameter(s), found {}.",
                            expected_params.len(),
                            params.len()
                        ),
                    ));
                }
                self.check_lambda(
                    params,
                    return_type.as_ref(),
                    body,
                    expected_params,
                    expected_ret,
                    &ctx.type_params,
                    env,
                )
            }
            _ => self.check_expr(&arg.value, env, ctx, called),
        };
        match fn_ty {
            Ty::Fn { ret, .. } => {
                if let Some(er) = expected_ret {
                    self.expect_type(er, &ret, arg.span, "Callback return type mismatch.");
                }
                *ret
            }
            Ty::Error => Ty::Error,
            other => {
                self.emit(Diagnostic::error(
                    "E0201_TYPE_MISMATCH",
                    arg.span,
                    format!("Expected a function/lambda `fn(...) => ...`, found `{}`.", other.display()),
                ));
                Ty::Error
            }
        }
    }

    fn check_stdlib_call(
        &mut self,
        ns: &str,
        op: &str,
        args: &[CallArg],
        span: Span,
        env: &mut HashMap<String, Ty>,
        ctx: &FnCheckContext,
        called: &mut HashSet<(String, String)>,
    ) -> Option<Ty> {
        let full = format!("{}.{}", ns, op);
        match (ns, op) {
            ("List", "len") => {
                let params = vec![("items".into(), Ty::List(Box::new(Ty::Unknown)))];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                Some(Ty::Int)
            }
            ("List", "is_empty") => {
                let params = vec![("items".into(), Ty::List(Box::new(Ty::Unknown)))];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                Some(Ty::Bool)
            }
            ("List", "push") => {
                let params = vec![
                    ("list".into(), Ty::List(Box::new(Ty::Unknown))),
                    ("item".into(), Ty::Unknown),
                ];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                let item_ty = args
                    .iter()
                    .find(|a| a.name.as_deref() == Some("item"))
                    .map(|a| self.check_expr(&a.value, env, ctx, called))
                    .unwrap_or(Ty::Unknown);
                Some(Ty::List(Box::new(item_ty)))
            }
            ("List", "get") => {
                let params = vec![
                    ("list".into(), Ty::List(Box::new(Ty::Unknown))),
                    ("index".into(), Ty::Int),
                ];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                let elem = args
                    .iter()
                    .find(|a| a.name.as_deref() == Some("list"))
                    .and_then(|a| match self.check_expr(&a.value, env, ctx, called) {
                        Ty::List(inner) => Some(*inner),
                        _ => None,
                    })
                    .unwrap_or(Ty::Unknown);
                Some(Ty::Option(Box::new(elem)))
            }
            ("List", "contains") => {
                let params = vec![
                    ("list".into(), Ty::List(Box::new(Ty::Unknown))),
                    ("item".into(), Ty::Unknown),
                ];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                Some(Ty::Bool)
            }
            ("List", "concat") => {
                let params = vec![
                    ("a".into(), Ty::List(Box::new(Ty::Unknown))),
                    ("b".into(), Ty::List(Box::new(Ty::Unknown))),
                ];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                let elem = args
                    .iter()
                    .find(|a| a.name.as_deref() == Some("a"))
                    .and_then(|a| match self.check_expr(&a.value, env, ctx, called) {
                        Ty::List(inner) => Some(*inner),
                        _ => None,
                    })
                    .unwrap_or(Ty::Unknown);
                Some(Ty::List(Box::new(elem)))
            }
            ("List", "join") => {
                let params = vec![
                    ("items".into(), Ty::List(Box::new(Ty::String))),
                    ("sep".into(), Ty::String),
                ];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                Some(Ty::String)
            }
            ("List", "slice") => {
                let params = vec![
                    ("list".into(), Ty::List(Box::new(Ty::Unknown))),
                    ("start".into(), Ty::Int),
                    ("end".into(), Ty::Int),
                ];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                let elem = args
                    .iter()
                    .find(|a| a.name.as_deref() == Some("list"))
                    .and_then(|a| match self.check_expr(&a.value, env, ctx, called) {
                        Ty::List(inner) => Some(*inner),
                        _ => None,
                    })
                    .unwrap_or(Ty::Unknown);
                Some(Ty::List(Box::new(elem)))
            }
            ("List", "reverse") => {
                let params = vec![("items".into(), Ty::List(Box::new(Ty::Unknown)))];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                let elem = args
                    .first()
                    .and_then(|a| match self.check_expr(&a.value, env, ctx, called) {
                        Ty::List(inner) => Some(*inner),
                        _ => None,
                    })
                    .unwrap_or(Ty::Unknown);
                Some(Ty::List(Box::new(elem)))
            }
            ("List", "range") => {
                let params = vec![("start".into(), Ty::Int), ("end".into(), Ty::Int)];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                Some(Ty::List(Box::new(Ty::Int)))
            }
            ("List", "map") => {
                self.require_named_names(&full, &["items", "f"], args, span);
                let Some(items_arg) = args.iter().find(|a| a.name.as_deref() == Some("items")) else {
                    return Some(Ty::Error);
                };
                let Some(f_arg) = args.iter().find(|a| a.name.as_deref() == Some("f")) else {
                    return Some(Ty::Error);
                };
                let elem_ty = match self.check_expr(&items_arg.value, env, ctx, called) {
                    Ty::List(inner) => *inner,
                    Ty::Error => Ty::Error,
                    other => {
                        self.emit(Diagnostic::error("E0201_TYPE_MISMATCH", items_arg.span, format!("`List.map` expects `List<T>`, found `{}`.", other.display())));
                        Ty::Error
                    }
                };
                let mapped = self.check_callable_arg(f_arg, &[elem_ty], None, env, ctx, called);
                Some(Ty::List(Box::new(mapped)))
            }
            ("List", "filter" | "any" | "all" | "find") => {
                self.require_named_names(&full, &["items", "pred"], args, span);
                let Some(items_arg) = args.iter().find(|a| a.name.as_deref() == Some("items")) else {
                    return Some(Ty::Error);
                };
                let Some(pred_arg) = args.iter().find(|a| a.name.as_deref() == Some("pred")) else {
                    return Some(Ty::Error);
                };
                let elem_ty = match self.check_expr(&items_arg.value, env, ctx, called) {
                    Ty::List(inner) => *inner,
                    Ty::Error => Ty::Error,
                    other => {
                        self.emit(Diagnostic::error("E0201_TYPE_MISMATCH", items_arg.span, format!("`{}` expects `List<T>`, found `{}`.", full, other.display())));
                        Ty::Error
                    }
                };
                let _ = self.check_callable_arg(pred_arg, &[elem_ty.clone()], Some(&Ty::Bool), env, ctx, called);
                match op {
                    "filter" => Some(Ty::List(Box::new(elem_ty))),
                    "find" => Some(Ty::Option(Box::new(elem_ty))),
                    _ => Some(Ty::Bool),
                }
            }
            ("List", "fold") => {
                self.require_named_names(&full, &["items", "init", "f"], args, span);
                let Some(items_arg) = args.iter().find(|a| a.name.as_deref() == Some("items")) else {
                    return Some(Ty::Error);
                };
                let Some(init_arg) = args.iter().find(|a| a.name.as_deref() == Some("init")) else {
                    return Some(Ty::Error);
                };
                let Some(f_arg) = args.iter().find(|a| a.name.as_deref() == Some("f")) else {
                    return Some(Ty::Error);
                };
                let elem_ty = match self.check_expr(&items_arg.value, env, ctx, called) {
                    Ty::List(inner) => *inner,
                    Ty::Error => Ty::Error,
                    other => {
                        self.emit(Diagnostic::error("E0201_TYPE_MISMATCH", items_arg.span, format!("`List.fold` expects `List<T>`, found `{}`.", other.display())));
                        Ty::Error
                    }
                };
                let acc_ty = self.check_expr(&init_arg.value, env, ctx, called);
                let res_ty = self.check_callable_arg(f_arg, &[acc_ty.clone(), elem_ty], Some(&acc_ty), env, ctx, called);
                Some(unify(&acc_ty, &res_ty).unwrap_or(acc_ty))
            }
            ("Map", "empty") => {
                if !args.is_empty() {
                    self.emit(Diagnostic::error("E0206_INVALID_ARGUMENTS", span, "`Map.empty()` takes 0 arguments."));
                }
                Some(Ty::Map(Box::new(Ty::Unknown), Box::new(Ty::Unknown)))
            }
            ("Map", "len") => {
                let params = vec![("map".into(), Ty::Map(Box::new(Ty::Unknown), Box::new(Ty::Unknown)))];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                Some(Ty::Int)
            }
            ("Map", "keys") => {
                let params = vec![("map".into(), Ty::Map(Box::new(Ty::Unknown), Box::new(Ty::Unknown)))];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                let k = args
                    .first()
                    .and_then(|a| match self.check_expr(&a.value, env, ctx, called) {
                        Ty::Map(k, _) => Some(*k),
                        _ => None,
                    })
                    .unwrap_or(Ty::Unknown);
                Some(Ty::List(Box::new(k)))
            }
            ("Map", "values") => {
                let params = vec![("map".into(), Ty::Map(Box::new(Ty::Unknown), Box::new(Ty::Unknown)))];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                let v = args
                    .first()
                    .and_then(|a| match self.check_expr(&a.value, env, ctx, called) {
                        Ty::Map(_, v) => Some(*v),
                        _ => None,
                    })
                    .unwrap_or(Ty::Unknown);
                Some(Ty::List(Box::new(v)))
            }
            ("Map", "set") => {
                self.require_named_names(&full, &["map", "key", "value"], args, span);
                let (Some(m_arg), Some(k_arg), Some(v_arg)) = (
                    args.iter().find(|a| a.name.as_deref() == Some("map")),
                    args.iter().find(|a| a.name.as_deref() == Some("key")),
                    args.iter().find(|a| a.name.as_deref() == Some("value")),
                ) else {
                    return Some(Ty::Error);
                };
                let mty = self.check_expr(&m_arg.value, env, ctx, called);
                let kty = self.check_expr(&k_arg.value, env, ctx, called);
                let vty = self.check_expr(&v_arg.value, env, ctx, called);
                match mty {
                    Ty::Map(mk, mv) => {
                        let uk = unify(&mk, &kty).unwrap_or_else(|| {
                            self.expect_type(&mk, &kty, k_arg.span, "Map key type mismatch.");
                            Ty::Error
                        });
                        let uv = unify(&mv, &vty).unwrap_or_else(|| {
                            self.expect_type(&mv, &vty, v_arg.span, "Map value type mismatch.");
                            Ty::Error
                        });
                        Some(Ty::Map(Box::new(uk), Box::new(uv)))
                    }
                    Ty::Error => Some(Ty::Error),
                    other => {
                        self.emit(Diagnostic::error("E0201_TYPE_MISMATCH", m_arg.span, format!("`Map.set` expects `Map<K, V>`, found `{}`.", other.display())));
                        Some(Ty::Error)
                    }
                }
            }
            ("Map", "get" | "has" | "remove") => {
                self.require_named_names(&full, &["map", "key"], args, span);
                let (Some(m_arg), Some(k_arg)) = (
                    args.iter().find(|a| a.name.as_deref() == Some("map")),
                    args.iter().find(|a| a.name.as_deref() == Some("key")),
                ) else {
                    return Some(Ty::Error);
                };
                let mty = self.check_expr(&m_arg.value, env, ctx, called);
                let kty = self.check_expr(&k_arg.value, env, ctx, called);
                match mty {
                    Ty::Map(mk, mv) => {
                        self.expect_type(&mk, &kty, k_arg.span, "Map key type mismatch.");
                        match op {
                            "get" => Some(Ty::Option(mv)),
                            "has" => Some(Ty::Bool),
                            _ => Some(Ty::Map(mk, mv)),
                        }
                    }
                    Ty::Error => Some(Ty::Error),
                    other => {
                        self.emit(Diagnostic::error("E0201_TYPE_MISMATCH", m_arg.span, format!("`{}` expects `Map<K, V>`, found `{}`.", full, other.display())));
                        Some(Ty::Error)
                    }
                }
            }
            ("String", "len") => {
                let params = vec![("text".into(), Ty::String)];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                Some(Ty::Int)
            }
            ("String", "is_empty") => {
                let params = vec![("text".into(), Ty::String)];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                Some(Ty::Bool)
            }
            ("String", "trim" | "to_upper" | "to_lower") => {
                let params = vec![("text".into(), Ty::String)];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                Some(Ty::String)
            }
            ("String", "contains") => {
                let params = vec![("text".into(), Ty::String), ("sub".into(), Ty::String)];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                Some(Ty::Bool)
            }
            ("String", "starts_with") => {
                let params = vec![("text".into(), Ty::String), ("prefix".into(), Ty::String)];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                Some(Ty::Bool)
            }
            ("String", "split") => {
                let params = vec![("text".into(), Ty::String), ("sep".into(), Ty::String)];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                Some(Ty::List(Box::new(Ty::String)))
            }
            ("String", "chars") => {
                let params = vec![("text".into(), Ty::String)];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                Some(Ty::List(Box::new(Ty::String)))
            }
            ("String", "parse_int") => {
                let params = vec![("text".into(), Ty::String)];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                Some(Ty::Option(Box::new(Ty::Int)))
            }
            ("Int", "to_string") => {
                let params = vec![("value".into(), Ty::Int)];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                Some(Ty::String)
            }
            ("Int", "abs") => {
                let params = vec![("value".into(), Ty::Int)];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                Some(Ty::Int)
            }
            ("Option", "is_some" | "is_none") => {
                let params = vec![("opt".into(), Ty::Option(Box::new(Ty::Unknown)))];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                Some(Ty::Bool)
            }
            ("Option", "unwrap_or") => {
                let params = vec![
                    ("opt".into(), Ty::Option(Box::new(Ty::Unknown))),
                    ("default".into(), Ty::Unknown),
                ];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                let def_ty = args
                    .iter()
                    .find(|a| a.name.as_deref() == Some("default"))
                    .map(|a| self.check_expr(&a.value, env, ctx, called))
                    .unwrap_or(Ty::Unknown);
                Some(def_ty)
            }
            ("Option", "map") => {
                self.require_named_names(&full, &["opt", "f"], args, span);
                let (Some(o_arg), Some(f_arg)) = (
                    args.iter().find(|a| a.name.as_deref() == Some("opt")),
                    args.iter().find(|a| a.name.as_deref() == Some("f")),
                ) else {
                    return Some(Ty::Error);
                };
                let inner = match self.check_expr(&o_arg.value, env, ctx, called) {
                    Ty::Option(t) => *t,
                    Ty::Error => Ty::Error,
                    other => {
                        self.emit(Diagnostic::error("E0201_TYPE_MISMATCH", o_arg.span, format!("`Option.map` expects `Option<T>`, found `{}`.", other.display())));
                        Ty::Error
                    }
                };
                let mapped = self.check_callable_arg(f_arg, &[inner], None, env, ctx, called);
                Some(Ty::Option(Box::new(mapped)))
            }
            ("Result", "is_ok" | "is_err") => {
                let params = vec![(
                    "res".into(),
                    Ty::Result(Box::new(Ty::Unknown), Box::new(Ty::Unknown)),
                )];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                Some(Ty::Bool)
            }
            ("Result", "unwrap_or") => {
                let params = vec![
                    (
                        "res".into(),
                        Ty::Result(Box::new(Ty::Unknown), Box::new(Ty::Unknown)),
                    ),
                    ("default".into(), Ty::Unknown),
                ];
                self.check_named_args(&full, &params, args, span, env, ctx, called);
                let def_ty = args
                    .iter()
                    .find(|a| a.name.as_deref() == Some("default"))
                    .map(|a| self.check_expr(&a.value, env, ctx, called))
                    .unwrap_or(Ty::Unknown);
                Some(def_ty)
            }
            ("Result", "map") => {
                self.require_named_names(&full, &["res", "f"], args, span);
                let (Some(r_arg), Some(f_arg)) = (
                    args.iter().find(|a| a.name.as_deref() == Some("res")),
                    args.iter().find(|a| a.name.as_deref() == Some("f")),
                ) else {
                    return Some(Ty::Error);
                };
                let (ok_ty, err_ty) = match self.check_expr(&r_arg.value, env, ctx, called) {
                    Ty::Result(o, e) => (*o, *e),
                    Ty::Error => (Ty::Error, Ty::Error),
                    other => {
                        self.emit(Diagnostic::error("E0201_TYPE_MISMATCH", r_arg.span, format!("`Result.map` expects `Result<T, E>`, found `{}`.", other.display())));
                        (Ty::Error, Ty::Error)
                    }
                };
                let mapped = self.check_callable_arg(f_arg, &[ok_ty], None, env, ctx, called);
                Some(Ty::Result(Box::new(mapped), Box::new(err_ty)))
            }
            ("Result", "map_err") => {
                self.require_named_names(&full, &["res", "f"], args, span);
                let (Some(r_arg), Some(f_arg)) = (
                    args.iter().find(|a| a.name.as_deref() == Some("res")),
                    args.iter().find(|a| a.name.as_deref() == Some("f")),
                ) else {
                    return Some(Ty::Error);
                };
                let (ok_ty, err_ty) = match self.check_expr(&r_arg.value, env, ctx, called) {
                    Ty::Result(o, e) => (*o, *e),
                    Ty::Error => (Ty::Error, Ty::Error),
                    other => {
                        self.emit(Diagnostic::error("E0201_TYPE_MISMATCH", r_arg.span, format!("`Result.map_err` expects `Result<T, E>`, found `{}`.", other.display())));
                        (Ty::Error, Ty::Error)
                    }
                };
                let mapped_err = self.check_callable_arg(f_arg, &[err_ty], None, env, ctx, called);
                Some(Ty::Result(Box::new(ok_ty), Box::new(mapped_err)))
            }
            _ => None,
        }
    }

    fn require_named_names(&mut self, callee: &str, expected: &[&str], args: &[CallArg], span: Span) {
        let sig = expected
            .iter()
            .map(|n| format!("{}: ...", n))
            .collect::<Vec<_>>()
            .join(", ");
        for a in args {
            if a.name.is_none() {
                self.emit(
                    Diagnostic::error(
                        "E0205_NAMED_ARG_REQUIRED",
                        a.span,
                        format!("Calls to `{}` require explicit named arguments.", callee),
                    )
                    .with_fix(format!("Use `{}({})`.", callee, sig)),
                );
            }
        }
        if args.len() != expected.len() {
            self.emit(Diagnostic::error(
                "E0206_INVALID_ARGUMENTS",
                span,
                format!("`{}` expects {} named argument(s): ({}).", callee, expected.len(), sig),
            ));
        }
    }

    fn check_named_args(
        &mut self,
        callee_name: &str,
        params: &[(String, Ty)],
        args: &[CallArg],
        call_span: Span,
        env: &mut HashMap<String, Ty>,
        ctx: &FnCheckContext,
        called: &mut HashSet<(String, String)>,
    ) {
        let example_sig: String = params
            .iter()
            .map(|(n, t)| format!("{}: <{}>", n, t.display()))
            .collect::<Vec<_>>()
            .join(", ");

        // Core AI-native rule: >= 2 arguments MUST all be named!
        if params.len() >= 2 {
            let mut has_positional = false;
            for arg in args {
                if arg.name.is_none() {
                    has_positional = true;
                    self.emit(
                        Diagnostic::error(
                            "E0205_NAMED_ARG_REQUIRED",
                            arg.span,
                            format!(
                                "Calls to `{}` ({} parameters) require explicit named arguments to prevent argument-swap hallucinations.",
                                callee_name,
                                params.len()
                            ),
                        )
                        .with_expected_found(format!("{}({})", callee_name, example_sig), "positional argument")
                        .with_fix(format!("Rewrite call with named arguments: `{}({})`.", callee_name, example_sig)),
                    );
                }
            }
            if has_positional {
                for arg in args {
                    let _ = self.check_expr(&arg.value, env, ctx, called);
                }
                return;
            }
        }

        if args.len() != params.len() {
            self.emit(
                Diagnostic::error(
                    "E0206_INVALID_ARGUMENTS",
                    call_span,
                    format!(
                        "`{}` expects {} argument(s), found {}.",
                        callee_name,
                        params.len(),
                        args.len()
                    ),
                )
                .with_expected_found(format!("{}({})", callee_name, example_sig), format!("{} args", args.len())),
            );
            for arg in args {
                let _ = self.check_expr(&arg.value, env, ctx, called);
            }
            return;
        }

        if params.len() == 1 && args[0].name.is_none() {
            let actual = self.check_arg_with_expected(&args[0].value, &params[0].1, env, ctx, called);
            self.expect_type(
                &params[0].1,
                &actual,
                args[0].span,
                &format!("Argument `{}` of `{}` has wrong type.", params[0].0, callee_name),
            );
            return;
        }

        let mut seen = HashSet::new();
        for arg in args {
            let aname = arg.name.as_deref().unwrap_or("");
            if !seen.insert(aname.to_string()) {
                self.emit(Diagnostic::error(
                    "E0206_INVALID_ARGUMENTS",
                    arg.span,
                    format!("Duplicate argument `{}` in call to `{}`.", aname, callee_name),
                ));
            }
            if let Some((_, expected_ty)) = params.iter().find(|(n, _)| n == aname) {
                let actual = self.check_arg_with_expected(&arg.value, expected_ty, env, ctx, called);
                self.expect_type(
                    expected_ty,
                    &actual,
                    arg.span,
                    &format!("Argument `{}` of `{}` has wrong type.", aname, callee_name),
                );
            } else {
                let _ = self.check_expr(&arg.value, env, ctx, called);
                let valid: Vec<&str> = params.iter().map(|(n, _)| n.as_str()).collect();
                self.emit(
                    Diagnostic::error(
                        "E0206_INVALID_ARGUMENTS",
                        arg.span,
                        format!("Unknown argument name `{}` in call to `{}`.", aname, callee_name),
                    )
                    .with_expected_found(format!("one of [{}]", valid.join(", ")), aname),
                );
            }
        }
    }

    fn check_arg_with_expected(
        &mut self,
        expr: &Expr,
        expected_ty: &Ty,
        env: &mut HashMap<String, Ty>,
        ctx: &FnCheckContext,
        called: &mut HashSet<(String, String)>,
    ) -> Ty {
        if let (
            ExprKind::Lambda {
                params,
                return_type,
                body,
            },
            Ty::Fn {
                params: expected_ps,
                ret: expected_ret,
            },
        ) = (&expr.kind, expected_ty)
        {
            return self.check_lambda(
                params,
                return_type.as_ref(),
                body,
                expected_ps,
                Some(expected_ret.as_ref()),
                &ctx.type_params,
                env,
            );
        }
        self.check_expr(expr, env, ctx, called)
    }

    fn verify_effect_allowed(&mut self, effect: &str, op: &str, span: Span, ctx: &FnCheckContext) {
        if ctx.in_test {
            return;
        }
        let allowed = ctx.allowed_effects.iter().any(|(e, o)| {
            e == effect && (o.is_none() || o.as_deref() == Some(op))
        });
        if !allowed {
            let fix = if ctx.allowed_effects.is_empty() {
                format!("Add `uses [{}.{}]` to `fn {}`, or keep `{}` pure.", effect, op, ctx.fn_name, ctx.fn_name)
            } else {
                format!("Add `{}.{}` to the `uses [...]` clause of `fn {}`.", effect, op, ctx.fn_name)
            };
            self.emit(
                Diagnostic::error(
                    "E0301_UNDECLARED_EFFECT",
                    span,
                    format!(
                        "Effect `{}.{}` is called inside `{}` without being declared in `uses [...]`.",
                        effect, op, ctx.fn_name
                    ),
                )
                .with_expected_found(format!("uses [..., {}.{}]", effect, op), "not declared")
                .with_fix(fix),
            );
        }
    }

    fn check_match_exhaustiveness(&mut self, scrutinee_ty: &Ty, arms: &[MatchArm], span: Span) {
        let has_catchall = arms
            .iter()
            .any(|a| matches!(a.pattern, Pattern::Wildcard(_) | Pattern::Ident(_, _)));
        if has_catchall {
            return;
        }

        match scrutinee_ty {
            Ty::Error | Ty::Unknown | Ty::Never => {}
            Ty::Bool => {
                let mut has_true = false;
                let mut has_false = false;
                for a in arms {
                    match a.pattern {
                        Pattern::BoolLit(true, _) => has_true = true,
                        Pattern::BoolLit(false, _) => has_false = true,
                        _ => {}
                    }
                }
                let mut missing = Vec::new();
                if !has_true {
                    missing.push("true");
                }
                if !has_false {
                    missing.push("false");
                }
                if !missing.is_empty() {
                    self.emit(
                        Diagnostic::error(
                            "E0208_NON_EXHAUSTIVE_MATCH",
                            span,
                            format!("Non-exhaustive `match` on `Bool`: missing [{}].", missing.join(", ")),
                        )
                        .with_fix(format!("Add missing arm(s): {}.", missing.join(", "))),
                    );
                }
            }
            Ty::Option(_) => {
                let mut has_some = false;
                let mut has_none = false;
                for a in arms {
                    if let Pattern::Variant { path, .. } = &a.pattern {
                        match path.last().map(|s| s.as_str()) {
                            Some("Some") => has_some = true,
                            Some("None") => has_none = true,
                            _ => {}
                        }
                    }
                }
                let mut missing = Vec::new();
                if !has_some {
                    missing.push("Some(_)");
                }
                if !has_none {
                    missing.push("None");
                }
                if !missing.is_empty() {
                    self.emit(
                        Diagnostic::error(
                            "E0208_NON_EXHAUSTIVE_MATCH",
                            span,
                            format!("Non-exhaustive `match` on `Option`: missing [{}].", missing.join(", ")),
                        )
                        .with_fix(format!("Add missing arm(s): {}.", missing.join(", "))),
                    );
                }
            }
            Ty::Result(_, _) => {
                let mut has_ok = false;
                let mut has_err = false;
                for a in arms {
                    if let Pattern::Variant { path, .. } = &a.pattern {
                        match path.last().map(|s| s.as_str()) {
                            Some("Ok") => has_ok = true,
                            Some("Err") => has_err = true,
                            _ => {}
                        }
                    }
                }
                let mut missing = Vec::new();
                if !has_ok {
                    missing.push("Ok(_)");
                }
                if !has_err {
                    missing.push("Err(_)");
                }
                if !missing.is_empty() {
                    self.emit(
                        Diagnostic::error(
                            "E0208_NON_EXHAUSTIVE_MATCH",
                            span,
                            format!("Non-exhaustive `match` on `Result`: missing [{}].", missing.join(", ")),
                        )
                        .with_fix(format!("Add missing arm(s): {}.", missing.join(", "))),
                    );
                }
            }
            Ty::Named(ename, _) => {
                if let Some(td) = self.types.get(ename).copied() {
                    if let TypeDef::Enum { variants } = &td.def {
                        let mut covered = HashSet::new();
                        for a in arms {
                            if let Pattern::Variant { path, .. } = &a.pattern {
                                if let Some(vname) = path.last() {
                                    covered.insert(vname.clone());
                                }
                            }
                        }
                        let missing: Vec<String> = variants
                            .iter()
                            .filter(|v| !covered.contains(&v.name))
                            .map(|v| format!("{}.{}", ename, v.name))
                            .collect();
                        if !missing.is_empty() {
                            self.emit(
                                Diagnostic::error(
                                    "E0208_NON_EXHAUSTIVE_MATCH",
                                    span,
                                    format!(
                                        "Non-exhaustive `match` on enum `{}`: missing variant(s) [{}].",
                                        ename,
                                        missing.join(", ")
                                    ),
                                )
                                .with_expected_found(format!("cover all variants of `{}`", ename), format!("missing [{}]", missing.join(", ")))
                                .with_fix(format!(
                                    "Add missing arm(s): {}.",
                                    missing
                                        .iter()
                                        .map(|m| format!("`{} => ...`", m))
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                )),
                            );
                        }
                    }
                }
            }
            other => {
                self.emit(
                    Diagnostic::error(
                        "E0208_NON_EXHAUSTIVE_MATCH",
                        span,
                        format!(
                            "`match` on infinite domain `{}` must include a wildcard `_` arm.",
                            other.display()
                        ),
                    )
                    .with_fix("Add a catch-all arm `_ => ...`."),
                );
            }
        }
    }

    fn bind_pattern(&mut self, pat: &Pattern, expected_ty: &Ty, env: &mut HashMap<String, Ty>) {
        match pat {
            Pattern::Wildcard(_) => {}
            Pattern::Ident(name, _) => {
                env.insert(name.clone(), expected_ty.clone());
            }
            Pattern::IntLit(_, span) => {
                self.expect_type(&Ty::Int, expected_ty, *span, "Integer pattern does not match scrutinee type.");
            }
            Pattern::BoolLit(_, span) => {
                self.expect_type(&Ty::Bool, expected_ty, *span, "Bool pattern does not match scrutinee type.");
            }
            Pattern::StringLit(_, span) => {
                self.expect_type(&Ty::String, expected_ty, *span, "String pattern does not match scrutinee type.");
            }
            Pattern::Unit(span) => {
                self.expect_type(&Ty::Unit, expected_ty, *span, "Unit pattern does not match scrutinee type.");
            }
            Pattern::Variant { path, args, span } => {
                let vname = path.last().map(|s| s.as_str()).unwrap_or("");
                match expected_ty {
                    Ty::Result(ok, err) => match vname {
                        "Ok" if args.len() == 1 => self.bind_pattern(&args[0].pattern, ok, env),
                        "Err" if args.len() == 1 => self.bind_pattern(&args[0].pattern, err, env),
                        _ => self.emit(Diagnostic::error(
                            "E0201_TYPE_MISMATCH",
                            *span,
                            format!("Invalid `Result` pattern `{}`.", path.join(".")),
                        )),
                    },
                    Ty::Option(inner) => match vname {
                        "Some" if args.len() == 1 => self.bind_pattern(&args[0].pattern, inner, env),
                        "None" if args.is_empty() => {}
                        _ => self.emit(Diagnostic::error(
                            "E0201_TYPE_MISMATCH",
                            *span,
                            format!("Invalid `Option` pattern `{}`.", path.join(".")),
                        )),
                    },
                    Ty::Named(ename, targs) => {
                        let Some(td) = self.types.get(ename).copied() else {
                            return;
                        };
                        let subst = make_subst(&td.type_params, targs);
                        let TypeDef::Enum { variants } = &td.def else {
                            self.emit(Diagnostic::error(
                                "E0201_TYPE_MISMATCH",
                                *span,
                                format!("Cannot match variant pattern against non-enum `{}`.", ename),
                            ));
                            return;
                        };
                        let Some(v) = variants.iter().find(|v| v.name == vname) else {
                            self.emit(Diagnostic::error(
                                "E0204_UNKNOWN_VARIANT",
                                *span,
                                format!("Enum `{}` has no variant `{}`.", ename, vname),
                            ));
                            return;
                        };
                        if args.len() != v.fields.len() {
                            self.emit(Diagnostic::error(
                                "E0206_INVALID_ARGUMENTS",
                                *span,
                                format!(
                                    "Variant `{}.{}` expects {} field(s), pattern binds {}.",
                                    ename,
                                    vname,
                                    v.fields.len(),
                                    args.len()
                                ),
                            ));
                            return;
                        }
                        for (i, parg) in args.iter().enumerate() {
                            let fdecl = if let Some(fname) = &parg.name {
                                match v.fields.iter().find(|f| &f.name == fname) {
                                    Some(fd) => fd,
                                    None => {
                                        self.emit(Diagnostic::error(
                                            "E0204_UNKNOWN_FIELD",
                                            parg.span,
                                            format!("Variant `{}.{}` has no field `{}`.", ename, vname, fname),
                                        ));
                                        continue;
                                    }
                                }
                            } else {
                                &v.fields[i]
                            };
                            let raw_fty = self.resolve_type_ref(&fdecl.ty, &td.type_params);
                            let fty = subst_ty(&raw_fty, &subst);
                            self.bind_pattern(&parg.pattern, &fty, env);
                        }
                    }
                    Ty::Error | Ty::Unknown => {
                        for parg in args {
                            self.bind_pattern(&parg.pattern, &Ty::Error, env);
                        }
                    }
                    other => {
                        self.emit(Diagnostic::error(
                            "E0201_TYPE_MISMATCH",
                            pattern_span(pat),
                            format!(
                                "Cannot match variant `{}` against value of type `{}`.",
                                path.join("."),
                                other.display()
                            ),
                        ));
                    }
                }
            }
        }
    }

    fn expect_type(&mut self, expected: &Ty, actual: &Ty, span: Span, msg: &str) {
        if unify(expected, actual).is_none() {
            self.emit(
                Diagnostic::error("E0201_TYPE_MISMATCH", span, msg)
                    .with_expected_found(expected.display(), actual.display()),
            );
        }
    }
}

fn make_subst(type_params: &[String], type_args: &[Ty]) -> HashMap<String, Ty> {
    let mut map = HashMap::new();
    for (tp, ta) in type_params.iter().zip(type_args.iter()) {
        map.insert(tp.clone(), ta.clone());
    }
    map
}

fn subst_ty(ty: &Ty, map: &HashMap<String, Ty>) -> Ty {
    if map.is_empty() {
        return ty.clone();
    }
    match ty {
        Ty::TypeParam(p) => map.get(p).cloned().unwrap_or_else(|| Ty::TypeParam(p.clone())),
        Ty::List(inner) => Ty::List(Box::new(subst_ty(inner, map))),
        Ty::Option(inner) => Ty::Option(Box::new(subst_ty(inner, map))),
        Ty::Map(k, v) => Ty::Map(Box::new(subst_ty(k, map)), Box::new(subst_ty(v, map))),
        Ty::Result(ok, err) => Ty::Result(Box::new(subst_ty(ok, map)), Box::new(subst_ty(err, map))),
        Ty::Named(n, args) => Ty::Named(n.clone(), args.iter().map(|a| subst_ty(a, map)).collect()),
        Ty::Fn { params, ret } => Ty::Fn {
            params: params.iter().map(|p| subst_ty(p, map)).collect(),
            ret: Box::new(subst_ty(ret, map)),
        },
        other => other.clone(),
    }
}

fn infer_type_bindings(template: &Ty, actual: &Ty, bindings: &mut HashMap<String, Ty>) {
    match (template, actual) {
        (Ty::TypeParam(p), act) if !matches!(act, Ty::Unknown | Ty::Error | Ty::Never) => {
            if let Some(prev) = bindings.get(p).cloned() {
                if let Some(u) = unify(&prev, act) {
                    bindings.insert(p.clone(), u);
                }
            } else {
                bindings.insert(p.clone(), act.clone());
            }
        }
        (Ty::List(a), Ty::List(b)) | (Ty::Option(a), Ty::Option(b)) => {
            infer_type_bindings(a, b, bindings);
        }
        (Ty::Map(k1, v1), Ty::Map(k2, v2)) => {
            infer_type_bindings(k1, k2, bindings);
            infer_type_bindings(v1, v2, bindings);
        }
        (Ty::Result(o1, e1), Ty::Result(o2, e2)) => {
            infer_type_bindings(o1, o2, bindings);
            infer_type_bindings(e1, e2, bindings);
        }
        (Ty::Named(n1, a1), Ty::Named(n2, a2)) if n1 == n2 && a1.len() == a2.len() => {
            for (x, y) in a1.iter().zip(a2.iter()) {
                infer_type_bindings(x, y, bindings);
            }
        }
        (Ty::Fn { params: p1, ret: r1 }, Ty::Fn { params: p2, ret: r2 }) if p1.len() == p2.len() => {
            for (x, y) in p1.iter().zip(p2.iter()) {
                infer_type_bindings(x, y, bindings);
            }
            infer_type_bindings(r1, r2, bindings);
        }
        _ => {}
    }
}

fn unify(a: &Ty, b: &Ty) -> Option<Ty> {
    if a == b {
        return Some(a.clone());
    }
    match (a, b) {
        (Ty::Error, _) | (_, Ty::Error) => Some(Ty::Error),
        (Ty::Never, other) | (other, Ty::Never) => Some(other.clone()),
        (Ty::Unknown, other) | (other, Ty::Unknown) => Some(other.clone()),
        (Ty::List(x), Ty::List(y)) => Some(Ty::List(Box::new(unify(x, y)?))),
        (Ty::Option(x), Ty::Option(y)) => Some(Ty::Option(Box::new(unify(x, y)?))),
        (Ty::Result(ok1, err1), Ty::Result(ok2, err2)) => Some(Ty::Result(
            Box::new(unify(ok1, ok2)?),
            Box::new(unify(err1, err2)?),
        )),
        (Ty::Map(k1, v1), Ty::Map(k2, v2)) => Some(Ty::Map(
            Box::new(unify(k1, k2)?),
            Box::new(unify(v1, v2)?),
        )),
        (Ty::Named(n1, a1), Ty::Named(n2, a2)) if n1 == n2 && a1.len() == a2.len() => {
            let mut merged = Vec::with_capacity(a1.len());
            for (x, y) in a1.iter().zip(a2.iter()) {
                merged.push(unify(x, y)?);
            }
            Some(Ty::Named(n1.clone(), merged))
        }
        (Ty::Fn { params: p1, ret: r1 }, Ty::Fn { params: p2, ret: r2 }) if p1.len() == p2.len() => {
            let mut merged = Vec::with_capacity(p1.len());
            for (x, y) in p1.iter().zip(p2.iter()) {
                merged.push(unify(x, y)?);
            }
            Some(Ty::Fn {
                params: merged,
                ret: Box::new(unify(r1, r2)?),
            })
        }
        _ => None,
    }
}

fn is_err_constructor_expr(expr: &Expr) -> bool {
    if let ExprKind::Call { callee, .. } = &expr.kind {
        if let ExprKind::Ident(name) = &callee.kind {
            return name == "Err";
        }
    }
    false
}

/// Extract simple `Err(_) => not called(Effect.op)` clauses from `ensures` for Tier-2 static path checking.
fn extract_forbidden_effects_on_err(ens: &EnsuresClause) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for pred in &ens.predicates {
        if let ExprKind::Match { scrutinee, arms } = &pred.kind {
            if let ExprKind::Ident(id) = &scrutinee.kind {
                if id == &ens.result_binding {
                    for arm in arms {
                        if let Pattern::Variant { path, .. } = &arm.pattern {
                            if path.last().map(|s| s.as_str()) == Some("Err") {
                                collect_not_called(&arm.body, &mut out);
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

fn collect_not_called(expr: &Expr, out: &mut Vec<(String, String)>) {
    match &expr.kind {
        ExprKind::Unary {
            op: UnaryOp::Not,
            expr: inner,
        } => {
            if let ExprKind::Call { callee, args } = &inner.kind {
                if let ExprKind::Ident(name) = &callee.kind {
                    if name == "called" && args.len() == 1 {
                        if let ExprKind::FieldAccess { target, field } = &args[0].value.kind {
                            if let ExprKind::Ident(eff) = &target.kind {
                                out.push((eff.clone(), field.clone()));
                            }
                        }
                    }
                }
            }
        }
        ExprKind::Binary {
            op: BinaryOp::And,
            left,
            right,
        } => {
            collect_not_called(left, out);
            collect_not_called(right, out);
        }
        _ => {}
    }
}

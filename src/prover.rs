use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::checker::ImportedSymbols;
use crate::diagnostic::Diagnostic;
use crate::fmt::format_expr;
use crate::span::Span;

const MIN_I64: i128 = i64::MIN as i128;
const MAX_I64: i128 = i64::MAX as i128;

/// Sound closed integer interval `[lo, hi]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interval {
    pub lo: i128,
    pub hi: i128,
}

impl Interval {
    pub fn top() -> Self {
        Self {
            lo: MIN_I64,
            hi: MAX_I64,
        }
    }

    pub fn exact(v: i64) -> Self {
        Self {
            lo: v as i128,
            hi: v as i128,
        }
    }

    pub fn range(lo: i128, hi: i128) -> Self {
        Self {
            lo: lo.max(MIN_I64),
            hi: hi.min(MAX_I64),
        }
    }

    pub fn contains_zero(&self) -> bool {
        self.lo <= 0 && self.hi >= 0
    }

    pub fn intersect(self, other: Self) -> Self {
        Self {
            lo: self.lo.max(other.lo),
            hi: self.hi.min(other.hi),
        }
    }

    pub fn join(self, other: Self) -> Self {
        Self {
            lo: self.lo.min(other.lo),
            hi: self.hi.max(other.hi),
        }
    }

    pub fn add(self, other: Self) -> Self {
        Self::range(self.lo.saturating_add(other.lo), self.hi.saturating_add(other.hi))
    }

    pub fn sub(self, other: Self) -> Self {
        Self::range(self.lo.saturating_sub(other.hi), self.hi.saturating_sub(other.lo))
    }

    pub fn neg(self) -> Self {
        Self::range(-self.hi, -self.lo)
    }

    pub fn mul(self, other: Self) -> Self {
        let products = [
            self.lo.saturating_mul(other.lo),
            self.lo.saturating_mul(other.hi),
            self.hi.saturating_mul(other.lo),
            self.hi.saturating_mul(other.hi),
        ];
        let lo = *products.iter().min().unwrap();
        let hi = *products.iter().max().unwrap();
        Self::range(lo, hi)
    }

    pub fn div(self, other: Self) -> Self {
        if other.contains_zero() {
            return Self::top();
        }
        let quots = [
            self.lo / other.lo,
            self.lo / other.hi,
            self.hi / other.lo,
            self.hi / other.hi,
        ];
        let lo = *quots.iter().min().unwrap();
        let hi = *quots.iter().max().unwrap();
        Self::range(lo, hi)
    }

    pub fn min_with(self, other: Self) -> Self {
        Self::range(self.lo.min(other.lo), self.hi.min(other.hi))
    }

    pub fn max_with(self, other: Self) -> Self {
        Self::range(self.lo.max(other.lo), self.hi.max(other.hi))
    }

    pub fn display(&self) -> String {
        let lo = if self.lo <= MIN_I64 {
            "-inf".to_string()
        } else {
            self.lo.to_string()
        };
        let hi = if self.hi >= MAX_I64 {
            "+inf".to_string()
        } else {
            self.hi.to_string()
        };
        format!("[{}, {}]", lo, hi)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProofStatus {
    Proven,
    RuntimeGuarded,
    Falsified,
}

impl ProofStatus {
    pub fn label(&self) -> &'static str {
        match self {
            ProofStatus::Proven => "PROVEN",
            ProofStatus::RuntimeGuarded => "RUNTIME_GUARDED",
            ProofStatus::Falsified => "FALSIFIED",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProofObligation {
    pub tile: String,
    pub kind: &'static str,
    pub description: String,
    pub status: ProofStatus,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct ProofReport {
    pub obligations: Vec<ProofObligation>,
    pub diagnostics: Vec<Diagnostic>,
}

impl ProofReport {
    pub fn proven_count(&self) -> usize {
        self.obligations
            .iter()
            .filter(|o| o.status == ProofStatus::Proven)
            .count()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FloatSign {
    Pos,
    Neg,
    NonNeg,
    NonPos,
    Zero,
    NonZero,
    Unknown,
}

impl FloatSign {
    fn is_nonzero(self) -> bool {
        matches!(self, FloatSign::Pos | FloatSign::Neg | FloatSign::NonZero)
    }

    fn join(self, other: Self) -> Self {
        if self == other {
            return self;
        }
        match (self, other) {
            (FloatSign::Pos, FloatSign::Zero | FloatSign::NonNeg)
            | (FloatSign::Zero | FloatSign::NonNeg, FloatSign::Pos) => FloatSign::NonNeg,
            (FloatSign::Neg, FloatSign::Zero | FloatSign::NonPos)
            | (FloatSign::Zero | FloatSign::NonPos, FloatSign::Neg) => FloatSign::NonPos,
            (FloatSign::Pos, FloatSign::Neg | FloatSign::NonZero)
            | (FloatSign::Neg, FloatSign::Pos | FloatSign::NonZero)
            | (FloatSign::NonZero, FloatSign::Pos | FloatSign::Neg) => FloatSign::NonZero,
            _ => FloatSign::Unknown,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct AbstractState {
    intervals: HashMap<String, Interval>,
    /// Relational facts `lhs <= rhs`
    le_facts: HashSet<(String, String)>,
    /// Relational facts `lhs < rhs`
    lt_facts: HashSet<(String, String)>,
    /// Paths statically known to be `!= 0`
    nonzero: HashSet<String>,
    /// Float sign facts for sound non-zero float division proving
    float_signs: HashMap<String, FloatSign>,
}

impl AbstractState {
    fn get_interval(&self, key: &str) -> Interval {
        self.intervals.get(key).copied().unwrap_or_else(Interval::top)
    }

    fn refine_interval(&mut self, key: String, iv: Interval) {
        let merged = match self.intervals.get(&key) {
            Some(&prev) => prev.intersect(iv),
            None => iv,
        };
        if !merged.contains_zero() {
            self.nonzero.insert(key.clone());
        }
        self.intervals.insert(key, merged);
    }

    fn mark_nonzero(&mut self, key: String) {
        self.nonzero.insert(key.clone());
        if let Some(&iv) = self.intervals.get(&key) {
            if iv.lo == 0 {
                self.intervals.insert(key, Interval::range(1, iv.hi));
            } else if iv.hi == 0 {
                self.intervals.insert(key, Interval::range(iv.lo, -1));
            }
        }
    }

    fn is_nonzero(&self, key: &str) -> bool {
        if self.nonzero.contains(key) {
            return true;
        }
        self.intervals.get(key).is_some_and(|iv| !iv.contains_zero())
    }

    fn is_le(&self, a: &str, b: &str) -> bool {
        if a == b || self.le_facts.contains(&(a.to_string(), b.to_string())) || self.lt_facts.contains(&(a.to_string(), b.to_string())) {
            return true;
        }
        self.get_interval(a).hi <= self.get_interval(b).lo
    }

    fn is_lt(&self, a: &str, b: &str) -> bool {
        if self.lt_facts.contains(&(a.to_string(), b.to_string())) {
            return true;
        }
        self.get_interval(a).hi < self.get_interval(b).lo
    }

    fn join(&self, other: &Self) -> Self {
        let mut intervals = HashMap::new();
        for (k, &v1) in &self.intervals {
            if let Some(&v2) = other.intervals.get(k) {
                intervals.insert(k.clone(), v1.join(v2));
            }
        }
        let mut float_signs = HashMap::new();
        for (k, &s1) in &self.float_signs {
            if let Some(&s2) = other.float_signs.get(k) {
                let joined = s1.join(s2);
                if joined != FloatSign::Unknown {
                    float_signs.insert(k.clone(), joined);
                }
            }
        }
        let le_facts = self.le_facts.intersection(&other.le_facts).cloned().collect();
        let lt_facts = self.lt_facts.intersection(&other.lt_facts).cloned().collect();
        let nonzero = self.nonzero.intersection(&other.nonzero).cloned().collect();
        Self {
            intervals,
            le_facts,
            lt_facts,
            nonzero,
            float_signs,
        }
    }

    fn set_float_sign(&mut self, key: String, sign: FloatSign) {
        if sign.is_nonzero() {
            self.nonzero.insert(key.clone());
        }
        self.float_signs.insert(key, sign);
    }

    /// Clear all facts about `name` and any nested `name.*` paths when `name` is shadowed/rebound.
    fn unbind(&mut self, name: &str) {
        let prefix = format!("{}.", name);
        let matches_var = |k: &str| k == name || k.starts_with(&prefix);
        self.intervals.retain(|k, _| !matches_var(k));
        self.nonzero.retain(|k| !matches_var(k));
        self.float_signs.retain(|k, _| !matches_var(k));
        self.le_facts
            .retain(|(a, b)| !matches_var(a) && !matches_var(b));
        self.lt_facts
            .retain(|(a, b)| !matches_var(a) && !matches_var(b));
    }

    fn assume_predicate(&mut self, expr: &Expr, prefix: Option<&str>) {
        match &expr.kind {
            ExprKind::Binary {
                op: BinaryOp::And,
                left,
                right,
            } => {
                self.assume_predicate(left, prefix);
                self.assume_predicate(right, prefix);
            }
            ExprKind::Unary {
                op: UnaryOp::Not,
                expr: inner,
            } => {
                self.assume_negated(inner, prefix);
            }
            ExprKind::Binary { op, left, right } => {
                let lk = expr_path(left, prefix);
                let rk = expr_path(right, prefix);
                let lconst = eval_const(left);
                let rconst = eval_const(right);

                match (op, lk.as_deref(), rconst, rk.as_deref(), lconst) {
                    (BinaryOp::Gt, Some(k), Some(c), _, _) => {
                        self.refine_interval(k.to_string(), Interval::range(c as i128 + 1, MAX_I64));
                    }
                    (BinaryOp::Ge, Some(k), Some(c), _, _) => {
                        self.refine_interval(k.to_string(), Interval::range(c as i128, MAX_I64));
                    }
                    (BinaryOp::Lt, Some(k), Some(c), _, _) => {
                        self.refine_interval(k.to_string(), Interval::range(MIN_I64, c as i128 - 1));
                    }
                    (BinaryOp::Le, Some(k), Some(c), _, _) => {
                        self.refine_interval(k.to_string(), Interval::range(MIN_I64, c as i128));
                    }
                    (BinaryOp::Eq, Some(k), Some(c), _, _) => {
                        self.refine_interval(k.to_string(), Interval::exact(c));
                    }
                    (BinaryOp::Ne, Some(k), Some(0), _, _) => {
                        self.mark_nonzero(k.to_string());
                    }
                    // Symmetric constant on left: `0 < x`
                    (BinaryOp::Lt, _, _, Some(k), Some(c)) => {
                        self.refine_interval(k.to_string(), Interval::range(c as i128 + 1, MAX_I64));
                    }
                    (BinaryOp::Le, _, _, Some(k), Some(c)) => {
                        self.refine_interval(k.to_string(), Interval::range(c as i128, MAX_I64));
                    }
                    (BinaryOp::Gt, _, _, Some(k), Some(c)) => {
                        self.refine_interval(k.to_string(), Interval::range(MIN_I64, c as i128 - 1));
                    }
                    (BinaryOp::Ge, _, _, Some(k), Some(c)) => {
                        self.refine_interval(k.to_string(), Interval::range(MIN_I64, c as i128));
                    }
                    (BinaryOp::Ne, _, _, Some(k), Some(0)) => {
                        self.mark_nonzero(k.to_string());
                    }
                    // Relational facts between two variables/paths
                    (BinaryOp::Le, Some(a), None, Some(b), None) => {
                        self.le_facts.insert((a.to_string(), b.to_string()));
                    }
                    (BinaryOp::Lt, Some(a), None, Some(b), None) => {
                        self.lt_facts.insert((a.to_string(), b.to_string()));
                        self.le_facts.insert((a.to_string(), b.to_string()));
                    }
                    (BinaryOp::Ge, Some(a), None, Some(b), None) => {
                        self.le_facts.insert((b.to_string(), a.to_string()));
                    }
                    (BinaryOp::Gt, Some(a), None, Some(b), None) => {
                        self.lt_facts.insert((b.to_string(), a.to_string()));
                        self.le_facts.insert((b.to_string(), a.to_string()));
                    }
                    (BinaryOp::Eq, Some(a), None, Some(b), None) => {
                        self.le_facts.insert((a.to_string(), b.to_string()));
                        self.le_facts.insert((b.to_string(), a.to_string()));
                    }
                    _ => {}
                }

                // Float comparison facts (e.g., `guess > 0.0`, `x != 0.0`, `0.0 < x`)
                let lfconst = eval_float_const(left);
                let rfconst = eval_float_const(right);
                match (op, lk.as_deref(), rfconst, rk.as_deref(), lfconst) {
                    (BinaryOp::Gt, Some(k), Some(c), _, _) if c >= 0.0 => {
                        self.set_float_sign(k.to_string(), FloatSign::Pos);
                    }
                    (BinaryOp::Ge, Some(k), Some(c), _, _) if c > 0.0 => {
                        self.set_float_sign(k.to_string(), FloatSign::Pos);
                    }
                    (BinaryOp::Ge, Some(k), Some(c), _, _) if c == 0.0 => {
                        self.set_float_sign(k.to_string(), FloatSign::NonNeg);
                    }
                    (BinaryOp::Lt, Some(k), Some(c), _, _) if c <= 0.0 => {
                        self.set_float_sign(k.to_string(), FloatSign::Neg);
                    }
                    (BinaryOp::Le, Some(k), Some(c), _, _) if c < 0.0 => {
                        self.set_float_sign(k.to_string(), FloatSign::Neg);
                    }
                    (BinaryOp::Le, Some(k), Some(c), _, _) if c == 0.0 => {
                        self.set_float_sign(k.to_string(), FloatSign::NonPos);
                    }
                    (BinaryOp::Ne, Some(k), Some(c), _, _) if c == 0.0 => {
                        self.set_float_sign(k.to_string(), FloatSign::NonZero);
                    }
                    (BinaryOp::Eq, Some(k), Some(c), _, _) => {
                        let s = if c > 0.0 {
                            FloatSign::Pos
                        } else if c < 0.0 {
                            FloatSign::Neg
                        } else {
                            FloatSign::Zero
                        };
                        self.set_float_sign(k.to_string(), s);
                    }
                    // Symmetric: float constant on left
                    (BinaryOp::Lt, _, _, Some(k), Some(c)) if c >= 0.0 => {
                        self.set_float_sign(k.to_string(), FloatSign::Pos);
                    }
                    (BinaryOp::Le, _, _, Some(k), Some(c)) if c > 0.0 => {
                        self.set_float_sign(k.to_string(), FloatSign::Pos);
                    }
                    (BinaryOp::Le, _, _, Some(k), Some(c)) if c == 0.0 => {
                        self.set_float_sign(k.to_string(), FloatSign::NonNeg);
                    }
                    (BinaryOp::Gt, _, _, Some(k), Some(c)) if c <= 0.0 => {
                        self.set_float_sign(k.to_string(), FloatSign::Neg);
                    }
                    (BinaryOp::Ge, _, _, Some(k), Some(c)) if c < 0.0 => {
                        self.set_float_sign(k.to_string(), FloatSign::Neg);
                    }
                    (BinaryOp::Ge, _, _, Some(k), Some(c)) if c == 0.0 => {
                        self.set_float_sign(k.to_string(), FloatSign::NonPos);
                    }
                    (BinaryOp::Ne, _, _, Some(k), Some(c)) if c == 0.0 => {
                        self.set_float_sign(k.to_string(), FloatSign::NonZero);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn assume_negated(&mut self, expr: &Expr, prefix: Option<&str>) {
        match &expr.kind {
            ExprKind::Unary {
                op: UnaryOp::Not,
                expr: inner,
            } => {
                self.assume_predicate(inner, prefix);
            }
            ExprKind::Binary {
                op: BinaryOp::Or,
                left,
                right,
            } => {
                // De Morgan: `not (a or b)` == `(not a) and (not b)`
                self.assume_negated(left, prefix);
                self.assume_negated(right, prefix);
            }
            ExprKind::Binary { op, left, right } => {
                let flipped = match op {
                    BinaryOp::Eq => Some(BinaryOp::Ne),
                    BinaryOp::Ne => Some(BinaryOp::Eq),
                    BinaryOp::Lt => Some(BinaryOp::Ge),
                    BinaryOp::Le => Some(BinaryOp::Gt),
                    BinaryOp::Gt => Some(BinaryOp::Le),
                    BinaryOp::Ge => Some(BinaryOp::Lt),
                    _ => None,
                };
                if let Some(fop) = flipped {
                    let neg_expr = Expr {
                        kind: ExprKind::Binary {
                            op: fop,
                            left: left.clone(),
                            right: right.clone(),
                        },
                        span: expr.span,
                    };
                    self.assume_predicate(&neg_expr, prefix);
                }
            }
            _ => {}
        }
    }
}

pub fn prove_module(module: &ModuleFile) -> ProofReport {
    prove_module_with_imports(module, &ImportedSymbols::default())
}

pub fn prove_module_with_imports<'a>(
    module: &'a ModuleFile,
    imports: &ImportedSymbols<'a>,
) -> ProofReport {
    let mut prover = Prover::new(module, imports);
    prover.run();
    ProofReport {
        obligations: prover.obligations,
        diagnostics: prover.diagnostics,
    }
}

struct Prover<'a> {
    module: &'a ModuleFile,
    module_name: String,
    types: HashMap<String, &'a TypeTile>,
    fns: HashMap<String, &'a FnTile>,
    obligations: Vec<ProofObligation>,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Prover<'a> {
    fn new(module: &'a ModuleFile, imports: &ImportedSymbols<'a>) -> Self {
        let mut types = imports.types.clone();
        let mut fns = imports.fns.clone();
        for t in &module.tiles {
            match &t.kind {
                TileKind::Type(td) => {
                    types.insert(td.name.clone(), td);
                }
                TileKind::Fn(f) => {
                    fns.insert(f.name.clone(), f);
                }
                TileKind::Effect(_) => {}
            }
        }
        Self {
            module,
            module_name: module.module_path.join("."),
            types,
            fns,
            obligations: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    fn run(&mut self) {
        for tile in &self.module.tiles {
            if let TileKind::Fn(f) = &tile.kind {
                self.prove_fn(f);
            }
        }
    }

    fn seed_record_invariants(&self, var_name: &str, type_name: &str, state: &mut AbstractState) {
        if let Some(td) = self.types.get(type_name).copied() {
            match &td.def {
                TypeDef::Record {
                    invariant: Some(inv),
                    ..
                } => {
                    state.assume_predicate(inv, Some(var_name));
                }
                TypeDef::Newtype {
                    refinement: Some(pred),
                    ..
                } => {
                    // Seed `var_name.value` from `self` predicate
                    let mut tmp = AbstractState::default();
                    tmp.assume_predicate(pred, None);
                    if let Some(&iv) = tmp.intervals.get("self") {
                        state.refine_interval(format!("{}.value", var_name), iv);
                        state.refine_interval(var_name.to_string(), iv);
                    }
                }
                _ => {}
            }
        }
    }

    fn prove_fn(&mut self, f: &FnTile) {
        let tile_id = format!("{}::{}", self.module_name, f.name);
        let mut state = AbstractState::default();

        for p in &f.params {
            self.seed_record_invariants(&p.name, &p.ty.name, &mut state);
            if let Some(pred) = &p.refinement {
                state.assume_predicate(pred, None);
            }
        }
        for req in &f.requires {
            state.assume_predicate(req, None);
        }

        let initial_state = state.clone();
        let mut return_intervals: Vec<(Interval, Span)> = Vec::new();
        let _ = self.analyze_block(&f.body, &mut state, &tile_id, &mut return_intervals);

        // Verify simple scalar `ensures(res)` predicates statically when returning `Int`
        // NOTE: `ensures` references the function's input parameters (`initial_state`),
        // never local variables that may have shadowed a parameter inside the body.
        let has_todo = block_contains_todo(&f.body);
        if let Some(ens) = &f.ensures {
            if f.return_type.name == "Int" && !return_intervals.is_empty() {
                let mut combined = return_intervals[0].0;
                for (iv, _) in return_intervals.iter().skip(1) {
                    combined = combined.join(*iv);
                }
                if has_todo {
                    // Unimplemented `todo` branch may return anything once implemented;
                    // never emit a false `PROVEN` certificate on a partial stub.
                    combined = Interval::top();
                }
                for pred in &ens.predicates {
                    self.check_ensures_pred(
                        &tile_id,
                        &ens.result_binding,
                        combined,
                        pred,
                        &initial_state,
                    );
                }
            }
        }
    }

    fn check_ensures_pred(
        &mut self,
        tile_id: &str,
        res_name: &str,
        res_iv: Interval,
        pred: &Expr,
        state: &AbstractState,
    ) {
        match &pred.kind {
            ExprKind::Binary {
                op: BinaryOp::And,
                left,
                right,
            } => {
                self.check_ensures_pred(tile_id, res_name, res_iv, left, state);
                self.check_ensures_pred(tile_id, res_name, res_iv, right, state);
            }
            ExprKind::Binary { op, left, right } => {
                if let ExprKind::Ident(id) = &left.kind {
                    if id == res_name {
                        let rhs_iv = self.eval_interval(right, state);
                        let desc = format_expr(pred, 0);
                        let status = match op {
                            BinaryOp::Ge => {
                                if res_iv.lo >= rhs_iv.hi {
                                    ProofStatus::Proven
                                } else if res_iv.hi < rhs_iv.lo {
                                    ProofStatus::Falsified
                                } else {
                                    ProofStatus::RuntimeGuarded
                                }
                            }
                            BinaryOp::Gt => {
                                if res_iv.lo > rhs_iv.hi {
                                    ProofStatus::Proven
                                } else if res_iv.hi <= rhs_iv.lo {
                                    ProofStatus::Falsified
                                } else {
                                    ProofStatus::RuntimeGuarded
                                }
                            }
                            BinaryOp::Le => {
                                if res_iv.hi <= rhs_iv.lo {
                                    ProofStatus::Proven
                                } else if res_iv.lo > rhs_iv.hi {
                                    ProofStatus::Falsified
                                } else {
                                    ProofStatus::RuntimeGuarded
                                }
                            }
                            BinaryOp::Lt => {
                                if res_iv.hi < rhs_iv.lo {
                                    ProofStatus::Proven
                                } else if res_iv.lo >= rhs_iv.hi {
                                    ProofStatus::Falsified
                                } else {
                                    ProofStatus::RuntimeGuarded
                                }
                            }
                            _ => ProofStatus::RuntimeGuarded,
                        };

                        let detail = format!(
                            "{} in {}, rhs in {}",
                            res_name,
                            res_iv.display(),
                            rhs_iv.display()
                        );
                        if status == ProofStatus::Falsified {
                            self.diagnostics.push(
                                Diagnostic::error(
                                    "E0411_STATIC_CONTRACT_FALSIFIED",
                                    pred.span,
                                    format!(
                                        "Static prover falsified `ensures` clause `{}` ({}).",
                                        desc, detail
                                    ),
                                )
                                .with_tile(tile_id)
                                .with_clause(desc.clone())
                                .with_fix("Fix the return expression so it satisfies the postcondition interval."),
                            );
                        }
                        self.obligations.push(ProofObligation {
                            tile: tile_id.to_string(),
                            kind: "ensures",
                            description: desc,
                            status,
                            detail,
                        });
                    }
                }
            }
            _ => {}
        }
    }

    /// Returns `true` if the block definitely returns on all paths.
    fn analyze_block(
        &mut self,
        block: &Block,
        state: &mut AbstractState,
        tile_id: &str,
        return_intervals: &mut Vec<(Interval, Span)>,
    ) -> bool {
        let mut always_returns = false;
        for stmt in &block.stmts {
            match stmt {
                Stmt::Let { name, ty, value, .. } => {
                    // Evaluate RHS facts under the PRE-shadow state (e.g. `let x = x + 1`).
                    let iv = self.analyze_expr(value, state, tile_id, return_intervals);
                    let fsign = eval_float_sign(value, state);
                    let sub_rel = if let ExprKind::Binary {
                        op: BinaryOp::Sub,
                        left,
                        right,
                    } = &value.kind
                    {
                        if let (Some(a), Some(b)) = (expr_path(left, None), expr_path(right, None)) {
                            (state.is_le(&b, &a), state.is_lt(&b, &a))
                        } else {
                            (false, false)
                        }
                    } else {
                        (false, false)
                    };

                    // Unbind stale facts before introducing the shadowed binding!
                    state.unbind(name);

                    state.intervals.insert(name.clone(), iv);
                    if !iv.contains_zero() {
                        state.nonzero.insert(name.clone());
                    }
                    if fsign != FloatSign::Unknown {
                        state.set_float_sign(name.clone(), fsign);
                    }
                    // If the RHS comes from a record literal / known record type / fn returning record, seed invariants!
                    if let Some(tref) = ty {
                        self.seed_record_invariants(name, &tref.name, state);
                    } else if let Some(rec_ty) = self.infer_record_type_name(value) {
                        self.seed_record_invariants(name, &rec_ty, state);
                    }
                    // If `let x = a - b` and `b <= a`, `x >= 0`!
                    if sub_rel.0 {
                        state.refine_interval(name.clone(), Interval::range(0, MAX_I64));
                    }
                    if sub_rel.1 {
                        state.refine_interval(name.clone(), Interval::range(1, MAX_I64));
                    }
                }
                Stmt::Return { value, span } => {
                    always_returns = true;
                    if let Some(v) = value {
                        let iv = self.analyze_expr(v, state, tile_id, return_intervals);
                        return_intervals.push((iv, *span));
                    }
                }
                Stmt::For { var, iter, body, .. } => {
                    let _ = self.analyze_expr(iter, state, tile_id, return_intervals);
                    let mut loop_state = state.clone();
                    loop_state.unbind(var);
                    let _ = self.analyze_block(body, &mut loop_state, tile_id, return_intervals);
                }
                Stmt::Expr { expr, .. } => {
                    if self.analyze_stmt_expr(expr, state, tile_id, return_intervals) {
                        always_returns = true;
                    }
                }
            }
        }
        if let Some(tail) = &block.tail {
            let _ = self.analyze_expr(tail, state, tile_id, return_intervals);
            if matches!(tail.kind, ExprKind::Return(_) | ExprKind::Todo(_)) {
                always_returns = true;
            }
        }
        always_returns
    }

    /// Analyze a statement-position expression (notably `if cond { return ... }` path-refining fall-through!).
    fn analyze_stmt_expr(
        &mut self,
        expr: &Expr,
        state: &mut AbstractState,
        tile_id: &str,
        return_intervals: &mut Vec<(Interval, Span)>,
    ) -> bool {
        if let ExprKind::If {
            cond,
            then_block,
            else_branch,
        } = &expr.kind
        {
            let _ = self.analyze_expr(cond, state, tile_id, return_intervals);
            let mut then_state = state.clone();
            then_state.assume_predicate(cond, None);
            let then_returns = self.analyze_block(then_block, &mut then_state, tile_id, return_intervals);

            let mut else_state = state.clone();
            else_state.assume_negated(cond, None);
            let else_returns = if let Some(eb) = else_branch {
                match &eb.kind {
                    ExprKind::Block(blk) => {
                        self.analyze_block(blk, &mut else_state, tile_id, return_intervals)
                    }
                    _ => self.analyze_stmt_expr(eb, &mut else_state, tile_id, return_intervals),
                }
            } else {
                false
            };

            match (then_returns, else_returns) {
                (true, true) => return true,
                (true, false) => {
                    // Guard pattern `if bad_cond { return ... }`: refine fall-through with `not bad_cond`!
                    *state = else_state;
                    return false;
                }
                (false, true) => {
                    *state = then_state;
                    return false;
                }
                (false, false) => {
                    *state = then_state.join(&else_state);
                    return false;
                }
            }
        }

        let _ = self.analyze_expr(expr, state, tile_id, return_intervals);
        matches!(expr.kind, ExprKind::Return(_) | ExprKind::Todo(_))
    }

    fn analyze_expr(
        &mut self,
        expr: &Expr,
        state: &mut AbstractState,
        tile_id: &str,
        return_intervals: &mut Vec<(Interval, Span)>,
    ) -> Interval {
        match &expr.kind {
            ExprKind::IntLit(n) => Interval::exact(*n),
            ExprKind::Ident(name) => state.get_interval(name),
            ExprKind::FieldAccess { .. } => {
                if let Some(p) = expr_path(expr, None) {
                    state.get_interval(&p)
                } else {
                    Interval::top()
                }
            }
            ExprKind::Unary {
                op: UnaryOp::Neg,
                expr: inner,
            } => self.analyze_expr(inner, state, tile_id, return_intervals).neg(),
            ExprKind::Unary { expr: inner, .. } => {
                let _ = self.analyze_expr(inner, state, tile_id, return_intervals);
                Interval::top()
            }
            ExprKind::Binary { op, left, right } => {
                let lv = self.analyze_expr(left, state, tile_id, return_intervals);
                let rv = self.analyze_expr(right, state, tile_id, return_intervals);
                match op {
                    BinaryOp::Add => lv.add(rv),
                    BinaryOp::Sub => {
                        let mut iv = lv.sub(rv);
                        if let (Some(a), Some(b)) = (expr_path(left, None), expr_path(right, None)) {
                            if state.is_le(&b, &a) {
                                iv = iv.intersect(Interval::range(0, MAX_I64));
                            }
                            if state.is_lt(&b, &a) {
                                iv = iv.intersect(Interval::range(1, MAX_I64));
                            }
                        }
                        iv
                    }
                    BinaryOp::Mul => lv.mul(rv),
                    BinaryOp::Div | BinaryOp::Mod => {
                        let rhs_path = expr_path(right, None);
                        let proven_nonzero = !rv.contains_zero()
                            || rhs_path.as_deref().is_some_and(|p| state.is_nonzero(p))
                            || eval_float_sign(right, state).is_nonzero();
                        let expr_txt = format_expr(expr, 0);
                        if proven_nonzero {
                            self.obligations.push(ProofObligation {
                                tile: tile_id.to_string(),
                                kind: "div_nonzero",
                                description: format!("divisor non-zero in `{}`", expr_txt),
                                status: ProofStatus::Proven,
                                detail: format!("divisor in {}", rv.display()),
                            });
                        } else {
                            self.obligations.push(ProofObligation {
                                tile: tile_id.to_string(),
                                kind: "div_nonzero",
                                description: format!("divisor non-zero in `{}`", expr_txt),
                                status: ProofStatus::Falsified,
                                detail: format!("divisor may be 0 (interval {})", rv.display()),
                            });
                            self.diagnostics.push(
                                Diagnostic::error(
                                    "E0410_POSSIBLE_DIV_BY_ZERO",
                                    expr.span,
                                    format!(
                                        "Static prover cannot rule out division/modulo by zero in `{}` (divisor interval {}).",
                                        expr_txt,
                                        rv.display()
                                    ),
                                )
                                .with_tile(tile_id)
                                .with_expected_found("divisor != 0", format!("interval {}", rv.display()))
                                .with_fix("Guard with `if divisor == 0 { ... }` or add a `where divisor > 0` refinement."),
                            );
                        }
                        if *op == BinaryOp::Div {
                            lv.div(rv)
                        } else {
                            Interval::top()
                        }
                    }
                    _ => Interval::top(),
                }
            }
            ExprKind::Call { callee, args } => {
                let mut arg_ivs = Vec::new();
                for a in args {
                    arg_ivs.push((
                        a.name.clone(),
                        self.analyze_expr(&a.value, state, tile_id, return_intervals),
                    ));
                }
                if let ExprKind::Ident(name) = &callee.kind {
                    match name.as_str() {
                        "min" if arg_ivs.len() == 2 => return arg_ivs[0].1.min_with(arg_ivs[1].1),
                        "max" if arg_ivs.len() == 2 => return arg_ivs[0].1.max_with(arg_ivs[1].1),
                        "clamp" if arg_ivs.len() == 3 => {
                            let v = arg_ivs.iter().find(|(n, _)| n.as_deref() == Some("value")).map(|x| x.1).unwrap_or(arg_ivs[0].1);
                            let lo = arg_ivs.iter().find(|(n, _)| n.as_deref() == Some("low")).map(|x| x.1).unwrap_or(arg_ivs[1].1);
                            let hi = arg_ivs.iter().find(|(n, _)| n.as_deref() == Some("high")).map(|x| x.1).unwrap_or(arg_ivs[2].1);
                            return v.max_with(lo).min_with(hi);
                        }
                        "len" => return Interval::range(0, MAX_I64),
                        _ => {}
                    }
                }
                if let ExprKind::FieldAccess { target, field } = &callee.kind {
                    if let ExprKind::Ident(ns) = &target.kind {
                        if ns == "Int" && field == "abs" {
                            return Interval::range(0, MAX_I64);
                        }
                        if matches!(ns.as_str(), "List" | "String") && field == "len" {
                            return Interval::range(0, MAX_I64);
                        }
                    }
                }
                Interval::top()
            }
            ExprKind::If {
                cond,
                then_block,
                else_branch,
            } => {
                let _ = self.analyze_expr(cond, state, tile_id, return_intervals);
                let mut then_state = state.clone();
                then_state.assume_predicate(cond, None);
                let _ = self.analyze_block(then_block, &mut then_state, tile_id, return_intervals);
                let then_iv = then_block
                    .tail
                    .as_ref()
                    .map(|t| self.eval_interval(t, &then_state))
                    .unwrap_or_else(Interval::top);

                if let Some(eb) = else_branch {
                    let mut else_state = state.clone();
                    else_state.assume_negated(cond, None);
                    let else_iv = self.analyze_expr(eb, &mut else_state, tile_id, return_intervals);
                    then_iv.join(else_iv)
                } else {
                    then_iv
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                let _ = self.analyze_expr(scrutinee, state, tile_id, return_intervals);
                let mut out: Option<Interval> = None;
                for arm in arms {
                    let mut arm_state = state.clone();
                    unbind_pattern_vars(&arm.pattern, &mut arm_state);
                    let aiv = self.analyze_expr(&arm.body, &mut arm_state, tile_id, return_intervals);
                    if !matches!(arm.body.kind, ExprKind::Return(_)) {
                        out = Some(match out {
                            None => aiv,
                            Some(prev) => prev.join(aiv),
                        });
                    }
                }
                out.unwrap_or_else(Interval::top)
            }
            ExprKind::Block(blk) => {
                let mut inner_state = state.clone();
                let _ = self.analyze_block(blk, &mut inner_state, tile_id, return_intervals);
                blk.tail
                    .as_ref()
                    .map(|t| self.eval_interval(t, &inner_state))
                    .unwrap_or_else(Interval::top)
            }
            ExprKind::RecordLit { fields, .. } => {
                for (_, fexpr, _) in fields {
                    let _ = self.analyze_expr(fexpr, state, tile_id, return_intervals);
                }
                Interval::top()
            }
            ExprKind::Lambda { params, body, .. } => {
                let mut lam_state = state.clone();
                for p in params {
                    lam_state.unbind(&p.name);
                }
                let mut lam_returns = Vec::new();
                let _ = self.analyze_expr(body, &mut lam_state, tile_id, &mut lam_returns);
                Interval::top()
            }
            ExprKind::RecordUpdate { base, updates } => {
                let _ = self.analyze_expr(base, state, tile_id, return_intervals);
                for (_, uexpr, _) in updates {
                    let _ = self.analyze_expr(uexpr, state, tile_id, return_intervals);
                }
                Interval::top()
            }
            ExprKind::Parallel { branches } => {
                for (_, bexpr, _) in branches {
                    let _ = self.analyze_expr(bexpr, state, tile_id, return_intervals);
                }
                Interval::top()
            }
            ExprKind::Try(inner) => self.analyze_expr(inner, state, tile_id, return_intervals),
            ExprKind::ListLit(xs) => {
                for x in xs {
                    let _ = self.analyze_expr(x, state, tile_id, return_intervals);
                }
                Interval::top()
            }
            ExprKind::Return(val) => {
                if let Some(v) = val {
                    let iv = self.analyze_expr(v, state, tile_id, return_intervals);
                    return_intervals.push((iv, expr.span));
                }
                Interval::top()
            }
            _ => Interval::top(),
        }
    }

    fn eval_interval(&self, expr: &Expr, state: &AbstractState) -> Interval {
        match &expr.kind {
            ExprKind::IntLit(n) => Interval::exact(*n),
            ExprKind::Ident(name) => state.get_interval(name),
            ExprKind::FieldAccess { .. } => expr_path(expr, None)
                .map(|p| state.get_interval(&p))
                .unwrap_or_else(Interval::top),
            ExprKind::Unary {
                op: UnaryOp::Neg,
                expr: inner,
            } => self.eval_interval(inner, state).neg(),
            ExprKind::Binary { op, left, right } => {
                let l = self.eval_interval(left, state);
                let r = self.eval_interval(right, state);
                match op {
                    BinaryOp::Add => l.add(r),
                    BinaryOp::Sub => l.sub(r),
                    BinaryOp::Mul => l.mul(r),
                    BinaryOp::Div => l.div(r),
                    _ => Interval::top(),
                }
            }
            _ => Interval::top(),
        }
    }

    fn infer_record_type_name(&self, expr: &Expr) -> Option<String> {
        match &expr.kind {
            ExprKind::RecordLit { type_name, .. } => Some(type_name.clone()),
            ExprKind::Call { callee, .. } => {
                if let ExprKind::Ident(fn_name) = &callee.kind {
                    if let Some(f) = self.fns.get(fn_name) {
                        return Some(f.return_type.name.clone());
                    }
                }
                None
            }
            ExprKind::Match { arms, .. } => {
                for arm in arms {
                    if let ExprKind::Ident(_) = &arm.body.kind {
                        // Look for `Ok(o) => o` after `Db.get_order(...)`
                    }
                }
                None
            }
            _ => None,
        }
    }
}

fn unbind_pattern_vars(pat: &Pattern, state: &mut AbstractState) {
    match pat {
        Pattern::Ident(name, _) => state.unbind(name),
        Pattern::Variant { args, .. } => {
            for a in args {
                unbind_pattern_vars(&a.pattern, state);
            }
        }
        _ => {}
    }
}

fn expr_path(expr: &Expr, prefix: Option<&str>) -> Option<String> {
    match &expr.kind {
        ExprKind::Ident(name) => Some(match prefix {
            Some(p) => format!("{}.{}", p, name),
            None => name.clone(),
        }),
        ExprKind::FieldAccess { target, field } => {
            let base = expr_path(target, prefix)?;
            Some(format!("{}.{}", base, field))
        }
        _ => None,
    }
}

fn eval_const(expr: &Expr) -> Option<i64> {
    match &expr.kind {
        ExprKind::IntLit(n) => Some(*n),
        ExprKind::Unary {
            op: UnaryOp::Neg,
            expr: inner,
        } => eval_const(inner).and_then(|n| n.checked_neg()),
        _ => None,
    }
}

fn eval_float_const(expr: &Expr) -> Option<f64> {
    match &expr.kind {
        ExprKind::FloatLit(v) => Some(*v),
        ExprKind::Unary {
            op: UnaryOp::Neg,
            expr: inner,
        } => eval_float_const(inner).map(|v| -v),
        _ => None,
    }
}

fn eval_float_sign(expr: &Expr, state: &AbstractState) -> FloatSign {
    match &expr.kind {
        ExprKind::FloatLit(v) => {
            if *v > 0.0 {
                FloatSign::Pos
            } else if *v < 0.0 {
                FloatSign::Neg
            } else {
                FloatSign::Zero
            }
        }
        ExprKind::Ident(name) => {
            if let Some(&s) = state.float_signs.get(name) {
                s
            } else if state.nonzero.contains(name) {
                FloatSign::NonZero
            } else {
                FloatSign::Unknown
            }
        }
        ExprKind::FieldAccess { .. } => {
            if let Some(p) = expr_path(expr, None) {
                if let Some(&s) = state.float_signs.get(&p) {
                    s
                } else if state.nonzero.contains(&p) {
                    FloatSign::NonZero
                } else {
                    FloatSign::Unknown
                }
            } else {
                FloatSign::Unknown
            }
        }
        ExprKind::Unary {
            op: UnaryOp::Neg,
            expr: inner,
        } => match eval_float_sign(inner, state) {
            FloatSign::Pos => FloatSign::Neg,
            FloatSign::Neg => FloatSign::Pos,
            FloatSign::NonNeg => FloatSign::NonPos,
            FloatSign::NonPos => FloatSign::NonNeg,
            other => other,
        },
        ExprKind::Binary { op, left, right } => {
            let ls = eval_float_sign(left, state);
            let rs = eval_float_sign(right, state);
            match op {
                BinaryOp::Add => match (ls, rs) {
                    (FloatSign::Pos, FloatSign::Pos | FloatSign::NonNeg | FloatSign::Zero)
                    | (FloatSign::NonNeg | FloatSign::Zero, FloatSign::Pos) => FloatSign::Pos,
                    (FloatSign::Neg, FloatSign::Neg | FloatSign::NonPos | FloatSign::Zero)
                    | (FloatSign::NonPos | FloatSign::Zero, FloatSign::Neg) => FloatSign::Neg,
                    (FloatSign::NonNeg, FloatSign::NonNeg | FloatSign::Zero)
                    | (FloatSign::Zero, FloatSign::NonNeg) => FloatSign::NonNeg,
                    (FloatSign::NonPos, FloatSign::NonPos | FloatSign::Zero)
                    | (FloatSign::Zero, FloatSign::NonPos) => FloatSign::NonPos,
                    _ => FloatSign::Unknown,
                },
                BinaryOp::Mul | BinaryOp::Div => match (ls, rs) {
                    (FloatSign::Pos, FloatSign::Pos) | (FloatSign::Neg, FloatSign::Neg) => {
                        FloatSign::Pos
                    }
                    (FloatSign::Pos, FloatSign::Neg) | (FloatSign::Neg, FloatSign::Pos) => {
                        FloatSign::Neg
                    }
                    (a, b) if a.is_nonzero() && b.is_nonzero() => FloatSign::NonZero,
                    _ => FloatSign::Unknown,
                },
                _ => FloatSign::Unknown,
            }
        }
        _ => FloatSign::Unknown,
    }
}

use std::collections::{BTreeMap, HashMap};
use std::fmt;

use crate::ast::*;
use crate::checker::ImportedSymbols;
use crate::diagnostic::{Counterexample, Diagnostic};
use crate::span::Span;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum MapKey {
    Int(i64),
    Bool(bool),
    String(String),
    Newtype {
        type_name: String,
        inner: Box<MapKey>,
    },
}

impl MapKey {
    pub fn from_value(v: &Value) -> Option<Self> {
        match v {
            Value::Int(n) => Some(MapKey::Int(*n)),
            Value::Bool(b) => Some(MapKey::Bool(*b)),
            Value::String(s) => Some(MapKey::String(s.clone())),
            Value::Newtype { type_name, inner } => Some(MapKey::Newtype {
                type_name: type_name.clone(),
                inner: Box::new(MapKey::from_value(inner)?),
            }),
            _ => None,
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            MapKey::Int(n) => Value::Int(*n),
            MapKey::Bool(b) => Value::Bool(*b),
            MapKey::String(s) => Value::String(s.clone()),
            MapKey::Newtype { type_name, inner } => Value::Newtype {
                type_name: type_name.clone(),
                inner: Box::new(inner.to_value()),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClosureData {
    pub params: Vec<String>,
    pub body: Expr,
    pub captured_env: HashMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Int(i64),
    Float(f64),
    Bool(bool),
    String(String),
    Unit,
    List(Vec<Value>),
    Map(Box<BTreeMap<MapKey, Value>>),
    Option(Option<Box<Value>>),
    Result(Result<Box<Value>, Box<Value>>),
    Newtype {
        type_name: String,
        inner: Box<Value>,
    },
    Record {
        type_name: String,
        fields: Box<BTreeMap<String, Value>>,
    },
    Enum {
        type_name: String,
        variant: String,
        fields: Vec<(String, Value)>,
    },
    AnonRecord(Box<BTreeMap<String, Value>>),
    Closure(Box<ClosureData>),
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Int(v) => write!(f, "{}", v),
            Value::Float(v) => write!(f, "{}", v),
            Value::Bool(v) => write!(f, "{}", v),
            Value::String(s) => write!(f, "{:?}", s),
            Value::Unit => write!(f, "()"),
            Value::List(items) => {
                let parts: Vec<String> = items.iter().map(|v| v.to_string()).collect();
                write!(f, "[{}]", parts.join(", "))
            }
            Value::Map(entries) => {
                let parts: Vec<String> = entries
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k.to_value(), v))
                    .collect();
                write!(f, "Map {{ {} }}", parts.join(", "))
            }
            Value::Option(Some(v)) => write!(f, "Some({})", v),
            Value::Option(None) => write!(f, "None"),
            Value::Result(Ok(v)) => write!(f, "Ok({})", v),
            Value::Result(Err(e)) => write!(f, "Err({})", e),
            Value::Newtype { type_name, inner } => write!(f, "{}({})", type_name, inner),
            Value::Record { type_name, fields } => {
                let parts: Vec<String> = fields
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k, v))
                    .collect();
                write!(f, "{} {{ {} }}", type_name, parts.join(", "))
            }
            Value::Enum {
                type_name,
                variant,
                fields,
            } => {
                if fields.is_empty() {
                    write!(f, "{}.{}", type_name, variant)
                } else if fields.len() == 1 {
                    write!(f, "{}.{}({})", type_name, variant, fields[0].1)
                } else {
                    let parts: Vec<String> = fields
                        .iter()
                        .map(|(k, v)| format!("{}: {}", k, v))
                        .collect();
                    write!(f, "{}.{}({})", type_name, variant, parts.join(", "))
                }
            }
            Value::AnonRecord(fields) => {
                let parts: Vec<String> = fields
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k, v))
                    .collect();
                write!(f, "{{ {} }}", parts.join(", "))
            }
            Value::Closure(c) => write!(f, "fn({})", c.params.join(", ")),
        }
    }
}

#[derive(Debug, Clone)]
pub struct TestCaseResult {
    pub tile: String,
    pub name: String,
    pub kind: &'static str,
    pub passed: bool,
    pub iterations: usize,
}

#[derive(Debug, Clone)]
pub struct TestReport {
    pub results: Vec<TestCaseResult>,
    pub diagnostics: Vec<Diagnostic>,
}

impl TestReport {
    pub fn passed_count(&self) -> usize {
        self.results.iter().filter(|r| r.passed).count()
    }

    pub fn failed_count(&self) -> usize {
        self.results.iter().filter(|r| !r.passed).count()
    }
}

#[derive(Clone)]
struct MockHandler {
    params: Vec<String>,
    return_expr: Expr,
    captured_env: HashMap<String, Value>,
}

#[derive(Debug, Clone)]
struct TraceEntry {
    effect: String,
    op: String,
    args_summary: String,
    result_summary: String,
}

impl TraceEntry {
    fn format(&self) -> String {
        format!(
            "{}.{}({}) -> {}",
            self.effect, self.op, self.args_summary, self.result_summary
        )
    }
}

const MAX_RECURSION_DEPTH: usize = 512;

enum EvalFlow {
    Value(Value),
    Return(Value),
    Error(Box<Diagnostic>),
}

impl EvalFlow {
    #[cold]
    #[inline(never)]
    fn err(d: Diagnostic) -> Self {
        EvalFlow::Error(Box::new(d))
    }

    #[cold]
    #[inline(never)]
    fn runtime_err(code: &'static str, span: Span, msg: String) -> Self {
        EvalFlow::Error(Box::new(Diagnostic::error(code, span, msg)))
    }
}

pub fn run_module_tests(module: &ModuleFile) -> TestReport {
    run_module_tests_with_imports(module, &ImportedSymbols::default())
}

pub fn run_module_tests_with_imports<'a>(
    module: &'a ModuleFile,
    imports: &ImportedSymbols<'a>,
) -> TestReport {
    // Run sandbox on a 16 MB scoped stack thread so deep legitimate recursion works
    // identically in debug and release builds on Windows.
    std::thread::scope(|s| {
        let builder = std::thread::Builder::new()
            .name("tessera-sandbox".into())
            .stack_size(16 * 1024 * 1024);
        match builder.spawn_scoped(s, || {
            let mut runner = Sandbox::new(module, imports);
            runner.run_all_tests();
            TestReport {
                results: runner.results,
                diagnostics: runner.diagnostics,
            }
        }) {
            Ok(handle) => handle.join().unwrap_or_else(|_| TestReport {
                results: Vec::new(),
                diagnostics: vec![Diagnostic::error(
                    "E0409_SANDBOX_PANIC",
                    Span::default(),
                    "Sandbox worker thread panicked unexpectedly.",
                )],
            }),
            Err(_) => {
                let mut runner = Sandbox::new(module, imports);
                runner.run_all_tests();
                TestReport {
                    results: runner.results,
                    diagnostics: runner.diagnostics,
                }
            }
        }
    })
}

struct Sandbox<'a> {
    module: &'a ModuleFile,
    module_name: String,
    types: HashMap<String, &'a TypeTile>,
    effects: HashMap<String, &'a EffectTile>,
    fns: HashMap<String, &'a FnTile>,
    mocks: HashMap<(String, String), MockHandler>,
    trace_stack: Vec<Vec<TraceEntry>>,
    results: Vec<TestCaseResult>,
    diagnostics: Vec<Diagnostic>,
    current_tile: Option<String>,
    recursion_depth: usize,
}

impl<'a> Sandbox<'a> {
    fn new(module: &'a ModuleFile, imports: &ImportedSymbols<'a>) -> Self {
        let mut types = imports.types.clone();
        let mut effects = imports.effects.clone();
        let mut fns = imports.fns.clone();
        for tile in &module.tiles {
            match &tile.kind {
                TileKind::Type(t) => {
                    types.insert(t.name.clone(), t);
                }
                TileKind::Effect(e) => {
                    effects.insert(e.name.clone(), e);
                }
                TileKind::Fn(f) => {
                    fns.insert(f.name.clone(), f);
                }
            }
        }
        Self {
            module,
            module_name: module.module_path.join("."),
            types,
            effects,
            fns,
            mocks: HashMap::new(),
            trace_stack: Vec::new(),
            results: Vec::new(),
            diagnostics: Vec::new(),
            current_tile: None,
            recursion_depth: 0,
        }
    }

    fn tile_id(&self, name: &str) -> String {
        format!("{}::{}", self.module_name, name)
    }

    fn push_trace_scope(&mut self) {
        self.trace_stack.push(Vec::new());
    }

    fn pop_trace_scope(&mut self) -> Vec<TraceEntry> {
        self.trace_stack.pop().unwrap_or_default()
    }

    fn record_trace(&mut self, entry: TraceEntry) {
        for scope in &mut self.trace_stack {
            scope.push(entry.clone());
        }
    }

    fn current_trace(&self) -> &[TraceEntry] {
        self.trace_stack.last().map(|v| v.as_slice()).unwrap_or(&[])
    }

    fn run_all_tests(&mut self) {
        for tile in &self.module.tiles {
            if let TileKind::Fn(f) = &tile.kind {
                let tid = self.tile_id(&f.name);
                self.current_tile = Some(tid.clone());
                for item in &f.tests {
                    match item {
                        TestItem::Case { name, stmts, span } => {
                            self.run_case(&tid, name, stmts, *span);
                        }
                        TestItem::Property {
                            name,
                            params,
                            stmts,
                            span,
                        } => {
                            self.run_property(&tid, name, params, stmts, *span);
                        }
                    }
                }
            }
        }
        self.current_tile = None;
    }

    fn run_case(&mut self, tile_id: &str, name: &str, stmts: &[TestStmt], _span: Span) {
        self.mocks.clear();
        self.trace_stack.clear();
        self.push_trace_scope();
        let mut env = HashMap::new();

        match self.exec_test_stmts(stmts, &mut env) {
            Ok(()) => {
                self.results.push(TestCaseResult {
                    tile: tile_id.to_string(),
                    name: name.to_string(),
                    kind: "case",
                    passed: true,
                    iterations: 1,
                });
            }
            Err(mut diag) => {
                if diag.tile.is_none() {
                    diag.tile = Some(tile_id.to_string());
                }
                diag.message = format!("Test case `{}` failed: {}", name, diag.message);
                self.diagnostics.push(diag);
                self.results.push(TestCaseResult {
                    tile: tile_id.to_string(),
                    name: name.to_string(),
                    kind: "case",
                    passed: false,
                    iterations: 1,
                });
            }
        }
    }

    fn run_property(
        &mut self,
        tile_id: &str,
        name: &str,
        params: &[ParamDecl],
        stmts: &[TestStmt],
        span: Span,
    ) {
        const TARGET_ITERS: usize = 64;
        let mut rng = SplitMix64::new(0x7E55_E2A0_2026_0001u64 ^ hash_str(name));
        let bounds: Vec<(i64, i64)> = params
            .iter()
            .map(|p| extract_int_bounds(&p.name, p.refinement.as_ref()))
            .collect();

        let mut executed = 0usize;
        let mut attempts = 0usize;
        let max_attempts = TARGET_ITERS * 20;

        while executed < TARGET_ITERS && attempts < max_attempts {
            attempts += 1;
            let mut candidate: Vec<(String, Value)> = Vec::new();
            for (i, p) in params.iter().enumerate() {
                let (lo, hi) = bounds[i];
                let val = generate_param_value(&p.ty.name, lo, hi, executed, &mut rng);
                candidate.push((p.name.clone(), val));
            }

            // Check parameter `where` refinements
            let mut env: HashMap<String, Value> = candidate.iter().cloned().collect();
            let mut valid = true;
            for p in params {
                if let Some(pred) = &p.refinement {
                    match self.eval_expr(pred, &env, None) {
                        EvalFlow::Value(Value::Bool(true)) => {}
                        _ => {
                            valid = false;
                            break;
                        }
                    }
                }
            }
            if !valid {
                continue;
            }

            executed += 1;
            self.mocks.clear();
            self.trace_stack.clear();
            self.push_trace_scope();

            if let Err(diag) = self.exec_test_stmts(stmts, &mut env) {
                // Shrink integer parameters to find a minimal counterexample!
                let shrunk = self.shrink_counterexample(params, stmts, candidate, &bounds);
                // Re-run once on the minimal counterexample so output & effect_trace match it!
                let mut shrunk_env: HashMap<String, Value> = shrunk.iter().cloned().collect();
                self.mocks.clear();
                self.trace_stack.clear();
                self.push_trace_scope();
                let final_diag = self.exec_test_stmts(stmts, &mut shrunk_env).err().unwrap_or(diag);
                let cx = Counterexample {
                    inputs: shrunk
                        .iter()
                        .map(|(k, v)| (k.clone(), v.to_string()))
                        .collect(),
                    output: final_diag.counterexample.as_ref().and_then(|c| c.output.clone()),
                    effect_trace: self.current_trace().iter().map(|t| t.format()).collect(),
                };
                self.diagnostics.push(
                    Diagnostic::error(
                        "E0502_PROPERTY_COUNTEREXAMPLE",
                        span,
                        format!(
                            "Property `{}` falsified after {} iteration(s): {}",
                            name, executed, final_diag.message
                        ),
                    )
                    .with_tile(tile_id)
                    .with_counterexample(cx)
                    .with_fix("Inspect the minimal counterexample inputs and tighten guards or fix the implementation."),
                );
                self.results.push(TestCaseResult {
                    tile: tile_id.to_string(),
                    name: name.to_string(),
                    kind: "property",
                    passed: false,
                    iterations: executed,
                });
                return;
            }
        }

        self.results.push(TestCaseResult {
            tile: tile_id.to_string(),
            name: name.to_string(),
            kind: "property",
            passed: true,
            iterations: executed,
        });
    }

    fn shrink_counterexample(
        &mut self,
        params: &[ParamDecl],
        stmts: &[TestStmt],
        mut best: Vec<(String, Value)>,
        bounds: &[(i64, i64)],
    ) -> Vec<(String, Value)> {
        for _round in 0..8 {
            let mut improved = false;
            for i in 0..best.len() {
                let Value::Int(cur) = best[i].1 else {
                    continue;
                };
                let (lo, _) = bounds[i];
                let target = if lo > 0 { lo } else { 0 };
                if cur == target {
                    continue;
                }
                let mid = target + (cur - target) / 2;
                let trials = [target, mid, cur - (cur - target).signum()];
                for next_v in trials {
                    if next_v == cur {
                        continue;
                    }
                    let mut cand = best.clone();
                    cand[i].1 = Value::Int(next_v);
                    let mut env: HashMap<String, Value> = cand.iter().cloned().collect();
                    let mut ok_ref = true;
                    for p in params {
                        if let Some(pred) = &p.refinement {
                            if !matches!(self.eval_expr(pred, &env, None), EvalFlow::Value(Value::Bool(true))) {
                                ok_ref = false;
                                break;
                            }
                        }
                    }
                    if !ok_ref {
                        continue;
                    }
                    self.mocks.clear();
                    self.trace_stack.clear();
                    self.push_trace_scope();
                    if self.exec_test_stmts(stmts, &mut env).is_err() {
                        best = cand;
                        improved = true;
                        break;
                    }
                }
            }
            if !improved {
                break;
            }
        }
        best
    }

    fn exec_test_stmts(
        &mut self,
        stmts: &[TestStmt],
        env: &mut HashMap<String, Value>,
    ) -> Result<(), Diagnostic> {
        for stmt in stmts {
            match stmt {
                TestStmt::Let { name, value, .. } => match self.eval_expr(value, env, None) {
                    EvalFlow::Value(v) => {
                        env.insert(name.clone(), v);
                    }
                    EvalFlow::Return(_) => {}
                    EvalFlow::Error(d) => return Err(*d),
                },
                TestStmt::Mock {
                    effect,
                    op,
                    params,
                    return_expr,
                    ..
                } => {
                    self.mocks.insert(
                        (effect.clone(), op.clone()),
                        MockHandler {
                            params: params.clone(),
                            return_expr: return_expr.clone(),
                            captured_env: env.clone(),
                        },
                    );
                }
                TestStmt::Expect { expr, span } => {
                    // For `expect lhs == rhs`, print both sides when failing for maximum clarity!
                    if let ExprKind::Binary {
                        op: BinaryOp::Eq,
                        left,
                        right,
                    } = &expr.kind
                    {
                        let lv = match self.eval_expr(left, env, None) {
                            EvalFlow::Value(v) => v,
                            EvalFlow::Return(v) => v,
                            EvalFlow::Error(d) => return Err(*d),
                        };
                        let rv = match self.eval_expr(right, env, None) {
                            EvalFlow::Value(v) => v,
                            EvalFlow::Return(v) => v,
                            EvalFlow::Error(d) => return Err(*d),
                        };
                        if lv != rv {
                            return Err(Diagnostic::error(
                                "E0501_TEST_FAILED",
                                *span,
                                "Assertion failed: left and right values are not equal.",
                            )
                            .with_expected_found(rv.to_string(), lv.to_string()));
                        }
                    } else {
                        match self.eval_expr(expr, env, None) {
                            EvalFlow::Value(Value::Bool(true)) => {}
                            EvalFlow::Value(other) => {
                                return Err(Diagnostic::error(
                                    "E0501_TEST_FAILED",
                                    *span,
                                    "Assertion `expect` evaluated to false.",
                                )
                                .with_expected_found("true", other.to_string()));
                            }
                            EvalFlow::Return(_) => {}
                            EvalFlow::Error(d) => return Err(*d),
                        }
                    }
                }
                TestStmt::ExpectCalled {
                    effect,
                    op,
                    times,
                    span,
                } => {
                    let count = self
                        .current_trace()
                        .iter()
                        .filter(|t| t.effect == *effect && t.op == *op)
                        .count() as i64;
                    if let Some(texpr) = times {
                        let expected = match self.eval_expr(texpr, env, None) {
                            EvalFlow::Value(Value::Int(n)) => n,
                            EvalFlow::Error(d) => return Err(*d),
                            _ => {
                                return Err(Diagnostic::error(
                                    "E0501_TEST_FAILED",
                                    *span,
                                    "`times` did not evaluate to `Int`.",
                                ))
                            }
                        };
                        if count != expected {
                            return Err(Diagnostic::error(
                                "E0501_TEST_FAILED",
                                *span,
                                format!(
                                    "Expected `{}.{}` to be called {} time(s), but it was called {} time(s).",
                                    effect, op, expected, count
                                ),
                            )
                            .with_expected_found(format!("{} calls", expected), format!("{} calls", count)));
                        }
                    } else if count == 0 {
                        return Err(Diagnostic::error(
                            "E0501_TEST_FAILED",
                            *span,
                            format!("Expected `{}.{}` to be called at least once, but it was never called.", effect, op),
                        ));
                    }
                }
                TestStmt::ExpectNotCalled { effect, op, span } => {
                    let count = self
                        .current_trace()
                        .iter()
                        .filter(|t| t.effect == *effect && t.op == *op)
                        .count();
                    if count > 0 {
                        let cx = Counterexample {
                            inputs: Vec::new(),
                            output: None,
                            effect_trace: self.current_trace().iter().map(|t| t.format()).collect(),
                        };
                        return Err(Diagnostic::error(
                            "E0501_TEST_FAILED",
                            *span,
                            format!(
                                "Expected `{}.{}` NOT to be called, but it was called {} time(s).",
                                effect, op, count
                            ),
                        )
                        .with_counterexample(cx));
                    }
                }
                TestStmt::Expr { expr, .. } => match self.eval_expr(expr, env, None) {
                    EvalFlow::Value(_) | EvalFlow::Return(_) => {}
                    EvalFlow::Error(d) => return Err(*d),
                },
            }
        }
        Ok(())
    }

    fn eval_block(
        &mut self,
        block: &Block,
        env: &HashMap<String, Value>,
        contract_trace: Option<&[TraceEntry]>,
    ) -> EvalFlow {
        let mut local = env.clone();
        for stmt in &block.stmts {
            match stmt {
                Stmt::Let { name, value, .. } => match self.eval_expr(value, &local, contract_trace) {
                    EvalFlow::Value(v) => {
                        local.insert(name.clone(), v);
                    }
                    other => return other,
                },
                Stmt::Return { value, .. } => match value {
                    Some(e) => match self.eval_expr(e, &local, contract_trace) {
                        EvalFlow::Value(v) => return EvalFlow::Return(v),
                        other => return other,
                    },
                    None => return EvalFlow::Return(Value::Unit),
                },
                Stmt::For { var, iter, body, span } => {
                    let list_val = match self.eval_expr(iter, &local, contract_trace) {
                        EvalFlow::Value(Value::List(items)) => items,
                        EvalFlow::Value(other) => {
                            return EvalFlow::runtime_err(
                                "E0407_RUNTIME_ERROR",
                                *span,
                                format!("`for` expected `List`, found `{}`.", other),
                            )
                        }
                        other => return other,
                    };
                    for item in list_val {
                        let mut iter_env = local.clone();
                        iter_env.insert(var.clone(), item);
                        match self.eval_block(body, &iter_env, contract_trace) {
                            EvalFlow::Value(_) => {}
                            other => return other,
                        }
                    }
                }
                Stmt::Expr { expr, .. } => match self.eval_expr(expr, &local, contract_trace) {
                    EvalFlow::Value(_) => {}
                    other => return other,
                },
            }
        }
        if let Some(tail) = &block.tail {
            self.eval_expr(tail, &local, contract_trace)
        } else {
            EvalFlow::Value(Value::Unit)
        }
    }

    fn eval_expr(
        &mut self,
        expr: &Expr,
        env: &HashMap<String, Value>,
        contract_trace: Option<&[TraceEntry]>,
    ) -> EvalFlow {
        match &expr.kind {
            ExprKind::IntLit(v) => EvalFlow::Value(Value::Int(*v)),
            ExprKind::FloatLit(v) => EvalFlow::Value(Value::Float(*v)),
            ExprKind::BoolLit(v) => EvalFlow::Value(Value::Bool(*v)),
            ExprKind::StringLit(s) => EvalFlow::Value(Value::String(s.clone())),
            ExprKind::UnitLit => EvalFlow::Value(Value::Unit),
            ExprKind::ListLit(elems) => {
                let mut out = Vec::with_capacity(elems.len());
                for e in elems {
                    match self.eval_expr(e, env, contract_trace) {
                        EvalFlow::Value(v) => out.push(v),
                        other => return other,
                    }
                }
                EvalFlow::Value(Value::List(out))
            }
            ExprKind::Ident(name) => {
                if let Some(v) = env.get(name) {
                    return EvalFlow::Value(v.clone());
                }
                if name == "None" {
                    return EvalFlow::Value(Value::Option(None));
                }
                EvalFlow::runtime_err(
                    "E0407_RUNTIME_ERROR",
                    expr.span,
                    format!("Undefined variable `{}` at runtime.", name),
                )
            }
            ExprKind::FieldAccess { target, field } => {
                // Unit enum variant access: `OrderStatus.Paid`
                if let ExprKind::Ident(ename) = &target.kind {
                    if let Some(td) = self.types.get(ename).copied() {
                        if let TypeDef::Enum { variants } = &td.def {
                            if let Some(v) = variants.iter().find(|v| &v.name == field) {
                                if v.fields.is_empty() {
                                    return EvalFlow::Value(Value::Enum {
                                        type_name: ename.clone(),
                                        variant: field.clone(),
                                        fields: Vec::new(),
                                    });
                                }
                            }
                        }
                    }
                }
                let tval = match self.eval_expr(target, env, contract_trace) {
                    EvalFlow::Value(v) => v,
                    other => return other,
                };
                match tval {
                    Value::Record { fields, .. } | Value::AnonRecord(fields) => {
                        if let Some(v) = fields.get(field) {
                            EvalFlow::Value(v.clone())
                        } else {
                            EvalFlow::runtime_err(
                                "E0407_RUNTIME_ERROR",
                                expr.span,
                                format!("Missing field `{}` on record.", field),
                            )
                        }
                    }
                    Value::Newtype { inner, .. } if field == "value" => EvalFlow::Value(*inner),
                    other => EvalFlow::runtime_err(
                        "E0407_RUNTIME_ERROR",
                        expr.span,
                        format!("Cannot access field `.{}` on `{}`.", field, other),
                    ),
                }
            }
            ExprKind::Call { callee, args } => {
                self.eval_call(callee, args, expr.span, env, contract_trace)
            }
            ExprKind::RecordLit {
                type_name, fields, ..
            } => {
                let mut map = BTreeMap::new();
                for (fname, fexpr, _) in fields {
                    match self.eval_expr(fexpr, env, contract_trace) {
                        EvalFlow::Value(v) => {
                            map.insert(fname.clone(), v);
                        }
                        other => return other,
                    }
                }
                if let Err(d) = self.check_record_invariant(type_name, &map, expr.span) {
                    return EvalFlow::err(d);
                }
                EvalFlow::Value(Value::Record {
                    type_name: type_name.clone(),
                    fields: Box::new(map),
                })
            }
            ExprKind::Lambda { params, body, .. } => EvalFlow::Value(Value::Closure(Box::new(ClosureData {
                params: params.iter().map(|p| p.name.clone()).collect(),
                body: (**body).clone(),
                captured_env: env.clone(),
            }))),
            ExprKind::RecordUpdate { base, updates } => {
                let bval = match self.eval_expr(base, env, contract_trace) {
                    EvalFlow::Value(v) => v,
                    other => return other,
                };
                let Value::Record {
                    type_name,
                    mut fields,
                } = bval
                else {
                    return EvalFlow::runtime_err(
                        "E0407_RUNTIME_ERROR",
                        base.span,
                        "`with { ... }` requires a record value.".to_string(),
                    );
                };
                for (fname, fexpr, _) in updates {
                    match self.eval_expr(fexpr, env, contract_trace) {
                        EvalFlow::Value(v) => {
                            fields.insert(fname.clone(), v);
                        }
                        other => return other,
                    }
                }
                if let Err(d) = self.check_record_invariant(&type_name, &fields, expr.span) {
                    return EvalFlow::err(d);
                }
                EvalFlow::Value(Value::Record { type_name, fields })
            }
            ExprKind::Unary { op, expr: inner } => {
                let iv = match self.eval_expr(inner, env, contract_trace) {
                    EvalFlow::Value(v) => v,
                    other => return other,
                };
                match (op, iv) {
                    (UnaryOp::Neg, Value::Int(n)) => match n.checked_neg() {
                        Some(r) => EvalFlow::Value(Value::Int(r)),
                        None => EvalFlow::runtime_err(
                            "E0405_ARITHMETIC_OVERFLOW",
                            expr.span,
                            "Integer negation overflow.".to_string(),
                        ),
                    },
                    (UnaryOp::Neg, Value::Float(n)) => EvalFlow::Value(Value::Float(-n)),
                    (UnaryOp::Not, Value::Bool(b)) => EvalFlow::Value(Value::Bool(!b)),
                    (_, other) => EvalFlow::runtime_err(
                        "E0407_RUNTIME_ERROR",
                        expr.span,
                        format!("Invalid unary operand `{}`.", other),
                    ),
                }
            }
            ExprKind::Binary { op, left, right } => {
                self.eval_binary(*op, left, right, expr.span, env, contract_trace)
            }
            ExprKind::Try(inner) => match self.eval_expr(inner, env, contract_trace) {
                EvalFlow::Value(Value::Result(Ok(v))) => EvalFlow::Value(*v),
                EvalFlow::Value(Value::Result(Err(e))) => EvalFlow::Return(Value::Result(Err(e))),
                EvalFlow::Value(Value::Option(Some(v))) => EvalFlow::Value(*v),
                EvalFlow::Value(Value::Option(None)) => EvalFlow::Return(Value::Option(None)),
                EvalFlow::Value(other) => EvalFlow::runtime_err(
                    "E0407_RUNTIME_ERROR",
                    expr.span,
                    format!("`?` requires `Result` or `Option`, found `{}`.", other),
                ),
                other => other,
            },
            ExprKind::If {
                cond,
                then_block,
                else_branch,
            } => {
                let cv = match self.eval_expr(cond, env, contract_trace) {
                    EvalFlow::Value(Value::Bool(b)) => b,
                    EvalFlow::Value(other) => {
                        return EvalFlow::runtime_err(
                            "E0407_RUNTIME_ERROR",
                            cond.span,
                            format!("`if` condition evaluated to `{}`, expected `Bool`.", other),
                        )
                    }
                    other => return other,
                };
                if cv {
                    self.eval_block(then_block, env, contract_trace)
                } else if let Some(eb) = else_branch {
                    self.eval_expr(eb, env, contract_trace)
                } else {
                    EvalFlow::Value(Value::Unit)
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                let sv = match self.eval_expr(scrutinee, env, contract_trace) {
                    EvalFlow::Value(v) => v,
                    other => return other,
                };
                for arm in arms {
                    let mut arm_env = env.clone();
                    if match_pattern(&arm.pattern, &sv, &mut arm_env) {
                        return self.eval_expr(&arm.body, &arm_env, contract_trace);
                    }
                }
                EvalFlow::runtime_err(
                    "E0407_RUNTIME_ERROR",
                    expr.span,
                    format!("Non-exhaustive match at runtime for value `{}`.", sv),
                )
            }
            ExprKind::Parallel { branches } => {
                // Deterministic sandbox evaluates parallel branches in canonical declaration order
                let mut out = BTreeMap::new();
                for (bname, bexpr, _) in branches {
                    match self.eval_expr(bexpr, env, contract_trace) {
                        EvalFlow::Value(v) => {
                            out.insert(bname.clone(), v);
                        }
                        other => return other,
                    }
                }
                EvalFlow::Value(Value::AnonRecord(Box::new(out)))
            }
            ExprKind::Block(blk) => self.eval_block(blk, env, contract_trace),
            ExprKind::Return(val) => match val {
                Some(e) => match self.eval_expr(e, env, contract_trace) {
                    EvalFlow::Value(v) => EvalFlow::Return(v),
                    other => other,
                },
                None => EvalFlow::Return(Value::Unit),
            },
            ExprKind::Todo(msg) => {
                let text = match msg {
                    Some(m) => format!("Reached unimplemented `todo({:?})` stub.", m),
                    None => "Reached unimplemented `todo` stub.".to_string(),
                };
                EvalFlow::runtime_err("E0503_TODO_UNIMPLEMENTED", expr.span, text)
            }
        }
    }

    #[inline(never)]
    fn eval_binary(
        &mut self,
        op: BinaryOp,
        left: &Expr,
        right: &Expr,
        span: Span,
        env: &HashMap<String, Value>,
        contract_trace: Option<&[TraceEntry]>,
    ) -> EvalFlow {
        // Short-circuit `and` / `or`
        if matches!(op, BinaryOp::And | BinaryOp::Or) {
            let lv = match self.eval_expr(left, env, contract_trace) {
                EvalFlow::Value(Value::Bool(b)) => b,
                EvalFlow::Value(other) => {
                    return EvalFlow::runtime_err(
                        "E0407_RUNTIME_ERROR",
                        left.span,
                        format!("Expected `Bool`, found `{}`.", other),
                    )
                }
                other => return other,
            };
            if op == BinaryOp::And && !lv {
                return EvalFlow::Value(Value::Bool(false));
            }
            if op == BinaryOp::Or && lv {
                return EvalFlow::Value(Value::Bool(true));
            }
            return self.eval_expr(right, env, contract_trace);
        }

        let lv = match self.eval_expr(left, env, contract_trace) {
            EvalFlow::Value(v) => v,
            other => return other,
        };
        let rv = match self.eval_expr(right, env, contract_trace) {
            EvalFlow::Value(v) => v,
            other => return other,
        };
        match (op, lv, rv) {
            (BinaryOp::Add, Value::Int(a), Value::Int(b)) => match a.checked_add(b) {
                Some(r) => EvalFlow::Value(Value::Int(r)),
                None => EvalFlow::runtime_err(
                    "E0405_ARITHMETIC_OVERFLOW",
                    span,
                    format!("Integer addition overflow: {} + {}.", a, b),
                ),
            },
            (BinaryOp::Sub, Value::Int(a), Value::Int(b)) => match a.checked_sub(b) {
                Some(r) => EvalFlow::Value(Value::Int(r)),
                None => EvalFlow::runtime_err(
                    "E0405_ARITHMETIC_OVERFLOW",
                    span,
                    format!("Integer subtraction overflow: {} - {}.", a, b),
                ),
            },
            (BinaryOp::Mul, Value::Int(a), Value::Int(b)) => match a.checked_mul(b) {
                Some(r) => EvalFlow::Value(Value::Int(r)),
                None => EvalFlow::runtime_err(
                    "E0405_ARITHMETIC_OVERFLOW",
                    span,
                    format!("Integer multiplication overflow: {} * {}.", a, b),
                ),
            },
            (BinaryOp::Div, Value::Int(a), Value::Int(b)) => {
                if b == 0 {
                    EvalFlow::runtime_err(
                        "E0406_DIVISION_BY_ZERO",
                        span,
                        "Integer division by zero.".to_string(),
                    )
                } else {
                    match a.checked_div(b) {
                        Some(r) => EvalFlow::Value(Value::Int(r)),
                        None => EvalFlow::runtime_err(
                            "E0405_ARITHMETIC_OVERFLOW",
                            span,
                            "Integer division overflow.".to_string(),
                        ),
                    }
                }
            }
            (BinaryOp::Mod, Value::Int(a), Value::Int(b)) => {
                if b == 0 {
                    EvalFlow::runtime_err(
                        "E0406_DIVISION_BY_ZERO",
                        span,
                        "Integer modulo by zero.".to_string(),
                    )
                } else {
                    match a.checked_rem(b) {
                        Some(r) => EvalFlow::Value(Value::Int(r)),
                        None => EvalFlow::runtime_err(
                            "E0405_ARITHMETIC_OVERFLOW",
                            span,
                            "Integer modulo overflow.".to_string(),
                        ),
                    }
                }
            }
            (BinaryOp::Add, Value::Float(a), Value::Float(b)) => EvalFlow::Value(Value::Float(a + b)),
            (BinaryOp::Sub, Value::Float(a), Value::Float(b)) => EvalFlow::Value(Value::Float(a - b)),
            (BinaryOp::Mul, Value::Float(a), Value::Float(b)) => EvalFlow::Value(Value::Float(a * b)),
            (BinaryOp::Div, Value::Float(a), Value::Float(b)) => {
                if b == 0.0 {
                    EvalFlow::runtime_err(
                        "E0406_DIVISION_BY_ZERO",
                        span,
                        "Float division by zero.".to_string(),
                    )
                } else {
                    EvalFlow::Value(Value::Float(a / b))
                }
            }
            (BinaryOp::Add, Value::String(a), Value::String(b)) => {
                EvalFlow::Value(Value::String(format!("{}{}", a, b)))
            }
            (BinaryOp::Eq, a, b) => EvalFlow::Value(Value::Bool(a == b)),
            (BinaryOp::Ne, a, b) => EvalFlow::Value(Value::Bool(a != b)),
            (BinaryOp::Lt, Value::Int(a), Value::Int(b)) => EvalFlow::Value(Value::Bool(a < b)),
            (BinaryOp::Le, Value::Int(a), Value::Int(b)) => EvalFlow::Value(Value::Bool(a <= b)),
            (BinaryOp::Gt, Value::Int(a), Value::Int(b)) => EvalFlow::Value(Value::Bool(a > b)),
            (BinaryOp::Ge, Value::Int(a), Value::Int(b)) => EvalFlow::Value(Value::Bool(a >= b)),
            (BinaryOp::Lt, Value::Float(a), Value::Float(b)) => EvalFlow::Value(Value::Bool(a < b)),
            (BinaryOp::Le, Value::Float(a), Value::Float(b)) => EvalFlow::Value(Value::Bool(a <= b)),
            (BinaryOp::Gt, Value::Float(a), Value::Float(b)) => EvalFlow::Value(Value::Bool(a > b)),
            (BinaryOp::Ge, Value::Float(a), Value::Float(b)) => EvalFlow::Value(Value::Bool(a >= b)),
            (_, l, r) => EvalFlow::runtime_err(
                "E0407_RUNTIME_ERROR",
                span,
                format!(
                    "Invalid operands for `{}`: `{}` and `{}`.",
                    op.symbol(),
                    l,
                    r
                ),
            ),
        }
    }

    fn eval_call(
        &mut self,
        callee: &Expr,
        args: &[CallArg],
        span: Span,
        env: &HashMap<String, Value>,
        contract_trace: Option<&[TraceEntry]>,
    ) -> EvalFlow {
        // Contract trace predicates: `called(Eff.op)` / `call_count(Eff.op)`
        if let ExprKind::Ident(name) = &callee.kind {
            if matches!(name.as_str(), "called" | "call_count") {
                if let Some(arg) = args.first() {
                    if let ExprKind::FieldAccess { target, field } = &arg.value.kind {
                        if let ExprKind::Ident(eff) = &target.kind {
                            let trace = contract_trace.unwrap_or_else(|| self.current_trace());
                            let count = trace
                                .iter()
                                .filter(|t| t.effect == *eff && t.op == *field)
                                .count() as i64;
                            return if name == "called" {
                                EvalFlow::Value(Value::Bool(count > 0))
                            } else {
                                EvalFlow::Value(Value::Int(count))
                            };
                        }
                    }
                }
            }
        }

        // Evaluate all call arguments first
        let mut eval_args: Vec<(Option<String>, Value)> = Vec::with_capacity(args.len());
        for a in args {
            match self.eval_expr(&a.value, env, contract_trace) {
                EvalFlow::Value(v) => eval_args.push((a.name.clone(), v)),
                other => return other,
            }
        }

        // Unqualified calls: built-ins, newtypes, module functions
        if let ExprKind::Ident(name) = &callee.kind {
            // Fast path: module function call (checked early to keep recursion frames tiny)
            if let Some(target_fn) = self.fns.get(name).copied() {
                return self.invoke_fn(target_fn, &eval_args, span);
            }
            return self.eval_unqualified_builtin_or_closure(name, &eval_args, span, env);
        }

        // Qualified calls: higher-order stdlib, pure stdlib, `Effect.op(...)`, `Enum.Variant(...)`
        if let ExprKind::FieldAccess { target, field } = &callee.kind {
            if let ExprKind::Ident(ns) = &target.kind {
                // Only route namespace calls (`List.*`, `Effect.*`, `Enum.*`); if `ns` is a local record holding a closure field, fall through!
                if matches!(ns.as_str(), "List" | "Map" | "String" | "Int" | "Option" | "Result")
                    || self.effects.contains_key(ns)
                    || self.types.contains_key(ns)
                {
                    return self.eval_qualified_call(ns, field, &eval_args, span);
                }
            }
        }

        // General callable expression: e.g. `make_adder(5)(3)` or `obj.callback(x)`
        if !matches!(&callee.kind, ExprKind::Ident(_)) {
            if let EvalFlow::Value(Value::Closure(c)) = self.eval_expr(callee, env, contract_trace) {
                let arg_vals: Vec<Value> = eval_args.iter().map(|(_, v)| v.clone()).collect();
                return self.invoke_closure(&c.params, &c.body, &c.captured_env, &arg_vals);
            }
        }

        EvalFlow::runtime_err(
            "E0407_RUNTIME_ERROR",
            span,
            "Unable to resolve call target at runtime.".to_string(),
        )
    }

    #[inline(never)]
    fn eval_unqualified_builtin_or_closure(
        &mut self,
        name: &str,
        eval_args: &[(Option<String>, Value)],
        span: Span,
        env: &HashMap<String, Value>,
    ) -> EvalFlow {
        match name {
            "Ok" => return EvalFlow::Value(Value::Result(Ok(Box::new(eval_args[0].1.clone())))),
            "Err" => return EvalFlow::Value(Value::Result(Err(Box::new(eval_args[0].1.clone())))),
            "Some" => return EvalFlow::Value(Value::Option(Some(Box::new(eval_args[0].1.clone())))),
            "len" => {
                return match &eval_args[0].1 {
                    Value::String(s) => EvalFlow::Value(Value::Int(s.chars().count() as i64)),
                    Value::List(l) => EvalFlow::Value(Value::Int(l.len() as i64)),
                    other => EvalFlow::runtime_err(
                        "E0407_RUNTIME_ERROR",
                        span,
                        format!("`len` expected `String` or `List`, found `{}`.", other),
                    ),
                };
            }
            "min" => {
                let a = extract_int(eval_args, "a", 0);
                let b = extract_int(eval_args, "b", 1);
                return EvalFlow::Value(Value::Int(a.min(b)));
            }
            "max" => {
                let a = extract_int(eval_args, "a", 0);
                let b = extract_int(eval_args, "b", 1);
                return EvalFlow::Value(Value::Int(a.max(b)));
            }
            "clamp" => {
                let v = extract_int(eval_args, "value", 0);
                let lo = extract_int(eval_args, "low", 1);
                let hi = extract_int(eval_args, "high", 2);
                return EvalFlow::Value(Value::Int(v.clamp(lo, hi)));
            }
            _ => {}
        }

        // Newtype constructor
        if let Some(td) = self.types.get(name).copied() {
            if let TypeDef::Newtype { refinement, .. } = &td.def {
                let inner = eval_args[0].1.clone();
                if let Some(pred) = refinement {
                    let mut ref_env = HashMap::new();
                    ref_env.insert("self".to_string(), inner.clone());
                    match self.eval_expr(pred, &ref_env, None) {
                        EvalFlow::Value(Value::Bool(true)) => {}
                        EvalFlow::Value(Value::Bool(false)) => {
                            return EvalFlow::err(
                                Diagnostic::error(
                                    "E0404_REFINEMENT_VIOLATION",
                                    span,
                                    format!(
                                        "Newtype `{}` refinement `where` failed for value `{}`.",
                                        name, inner
                                    ),
                                )
                                .with_counterexample(Counterexample {
                                    inputs: vec![("self".to_string(), inner.to_string())],
                                    output: None,
                                    effect_trace: Vec::new(),
                                }),
                            );
                        }
                        other => return other,
                    }
                }
                return EvalFlow::Value(Value::Newtype {
                    type_name: name.to_string(),
                    inner: Box::new(inner),
                });
            }
        }

        // Local closure variable call
        if let Some(Value::Closure(c)) = env.get(name).cloned() {
            let arg_vals: Vec<Value> = eval_args.iter().map(|(_, v)| v.clone()).collect();
            return self.invoke_closure(&c.params, &c.body, &c.captured_env, &arg_vals);
        }

        EvalFlow::runtime_err(
            "E0407_RUNTIME_ERROR",
            span,
            format!("Unable to resolve call target `{}` at runtime.", name),
        )
    }

    #[inline(never)]
    fn eval_qualified_call(
        &mut self,
        ns: &str,
        field: &str,
        eval_args: &[(Option<String>, Value)],
        span: Span,
    ) -> EvalFlow {
        if let Some(flow) = self.eval_higher_order_stdlib(ns, field, eval_args, span) {
            return flow;
        }
        if let Some(flow) = eval_stdlib_call(ns, field, eval_args, span) {
            return flow;
        }
        // Effect operation invocation (via deterministic mock handler)
        if let Some(eff_tile) = self.effects.get(ns).copied() {
            let Some(op_decl) = eff_tile.ops.iter().find(|o| o.name == field) else {
                return EvalFlow::runtime_err(
                    "E0407_RUNTIME_ERROR",
                    span,
                    format!("Unknown effect operation `{}.{}`.", ns, field),
                );
            };
            let Some(handler) = self.mocks.get(&(ns.to_string(), field.to_string())).cloned() else {
                return EvalFlow::err(
                    Diagnostic::error(
                        "E0408_UNMOCKED_EFFECT",
                        span,
                        format!(
                            "Effect `{}.{}` was invoked in deterministic sandbox without a `mock` handler.",
                            ns, field
                        ),
                    )
                    .with_fix(format!("Add `mock {}.{} => <value>` in your test case.", ns, field)),
                );
            };

            let mut mock_env = handler.captured_env.clone();
            let bound = bind_args_to_params(&op_decl.params, eval_args);
            for (i, pname) in handler.params.iter().enumerate() {
                if let Some((_, v)) = bound.get(i) {
                    mock_env.insert(pname.clone(), v.clone());
                }
            }
            let args_summary = bound
                .iter()
                .map(|(k, v)| format!("{}: {}", k, v))
                .collect::<Vec<_>>()
                .join(", ");

            return match self.eval_expr(&handler.return_expr, &mock_env, None) {
                EvalFlow::Value(res) => {
                    self.record_trace(TraceEntry {
                        effect: ns.to_string(),
                        op: field.to_string(),
                        args_summary,
                        result_summary: res.to_string(),
                    });
                    EvalFlow::Value(res)
                }
                other => other,
            };
        }

        // Enum variant constructor
        if let Some(td) = self.types.get(ns).copied() {
            if let TypeDef::Enum { variants } = &td.def {
                if let Some(v) = variants.iter().find(|v| v.name == field) {
                    let mut fields = Vec::with_capacity(v.fields.len());
                    for (i, fdecl) in v.fields.iter().enumerate() {
                        let val = eval_args
                            .iter()
                            .find(|(aname, _)| aname.as_deref() == Some(fdecl.name.as_str()))
                            .map(|(_, val)| val.clone())
                            .unwrap_or_else(|| eval_args[i].1.clone());
                        fields.push((fdecl.name.clone(), val));
                    }
                    return EvalFlow::Value(Value::Enum {
                        type_name: ns.to_string(),
                        variant: field.to_string(),
                        fields,
                    });
                }
            }
        }

        EvalFlow::runtime_err(
            "E0407_RUNTIME_ERROR",
            span,
            format!("Unable to resolve call target `{}.{}` at runtime.", ns, field),
        )
    }

    fn invoke_closure(
        &mut self,
        params: &[String],
        body: &Expr,
        captured_env: &HashMap<String, Value>,
        args: &[Value],
    ) -> EvalFlow {
        let mut call_env = captured_env.clone();
        for (p, v) in params.iter().zip(args.iter()) {
            call_env.insert(p.clone(), v.clone());
        }
        match self.eval_expr(body, &call_env, None) {
            EvalFlow::Value(v) | EvalFlow::Return(v) => EvalFlow::Value(v),
            EvalFlow::Error(d) => EvalFlow::Error(d),
        }
    }

    fn eval_higher_order_stdlib(
        &mut self,
        ns: &str,
        op: &str,
        args: &[(Option<String>, Value)],
        span: Span,
    ) -> Option<EvalFlow> {
        match (ns, op) {
            ("List", "map") => {
                let (Some(Value::List(xs)), Some(Value::Closure(c))) =
                    (get_arg(args, "items", 0), get_arg(args, "f", 1))
                else {
                    return Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`List.map` invalid arguments.")));
                };
                let mut out = Vec::with_capacity(xs.len());
                for item in xs {
                    match self.invoke_closure(&c.params, &c.body, &c.captured_env, std::slice::from_ref(item)) {
                        EvalFlow::Value(v) => out.push(v),
                        other => return Some(other),
                    }
                }
                Some(EvalFlow::Value(Value::List(out)))
            }
            ("List", "filter") => {
                let (Some(Value::List(xs)), Some(Value::Closure(c))) =
                    (get_arg(args, "items", 0), get_arg(args, "pred", 1))
                else {
                    return Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`List.filter` invalid arguments.")));
                };
                let mut out = Vec::new();
                for item in xs {
                    match self.invoke_closure(&c.params, &c.body, &c.captured_env, std::slice::from_ref(item)) {
                        EvalFlow::Value(Value::Bool(true)) => out.push(item.clone()),
                        EvalFlow::Value(Value::Bool(false)) => {}
                        EvalFlow::Error(d) => return Some(EvalFlow::Error(d)),
                        _ => return Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`List.filter` predicate must return Bool."))),
                    }
                }
                Some(EvalFlow::Value(Value::List(out)))
            }
            ("List", "fold") => {
                let (Some(Value::List(xs)), Some(init), Some(Value::Closure(c))) = (
                    get_arg(args, "items", 0),
                    get_arg(args, "init", 1),
                    get_arg(args, "f", 2),
                ) else {
                    return Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`List.fold` invalid arguments.")));
                };
                let mut acc = init.clone();
                for item in xs {
                    let call_args = [acc, item.clone()];
                    match self.invoke_closure(&c.params, &c.body, &c.captured_env, &call_args) {
                        EvalFlow::Value(next) => acc = next,
                        other => return Some(other),
                    }
                }
                Some(EvalFlow::Value(acc))
            }
            ("List", "any") => {
                let (Some(Value::List(xs)), Some(Value::Closure(c))) =
                    (get_arg(args, "items", 0), get_arg(args, "pred", 1))
                else {
                    return Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`List.any` invalid arguments.")));
                };
                for item in xs {
                    match self.invoke_closure(&c.params, &c.body, &c.captured_env, std::slice::from_ref(item)) {
                        EvalFlow::Value(Value::Bool(true)) => return Some(EvalFlow::Value(Value::Bool(true))),
                        EvalFlow::Value(Value::Bool(false)) => {}
                        other => return Some(other),
                    }
                }
                Some(EvalFlow::Value(Value::Bool(false)))
            }
            ("List", "all") => {
                let (Some(Value::List(xs)), Some(Value::Closure(c))) =
                    (get_arg(args, "items", 0), get_arg(args, "pred", 1))
                else {
                    return Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`List.all` invalid arguments.")));
                };
                for item in xs {
                    match self.invoke_closure(&c.params, &c.body, &c.captured_env, std::slice::from_ref(item)) {
                        EvalFlow::Value(Value::Bool(false)) => return Some(EvalFlow::Value(Value::Bool(false))),
                        EvalFlow::Value(Value::Bool(true)) => {}
                        other => return Some(other),
                    }
                }
                Some(EvalFlow::Value(Value::Bool(true)))
            }
            ("List", "find") => {
                let (Some(Value::List(xs)), Some(Value::Closure(c))) =
                    (get_arg(args, "items", 0), get_arg(args, "pred", 1))
                else {
                    return Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`List.find` invalid arguments.")));
                };
                for item in xs {
                    match self.invoke_closure(&c.params, &c.body, &c.captured_env, std::slice::from_ref(item)) {
                        EvalFlow::Value(Value::Bool(true)) => {
                            return Some(EvalFlow::Value(Value::Option(Some(Box::new(item.clone())))))
                        }
                        EvalFlow::Value(Value::Bool(false)) => {}
                        other => return Some(other),
                    }
                }
                Some(EvalFlow::Value(Value::Option(None)))
            }
            ("Option", "map") => {
                let (Some(Value::Option(opt)), Some(Value::Closure(c))) =
                    (get_arg(args, "opt", 0), get_arg(args, "f", 1))
                else {
                    return Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`Option.map` invalid arguments.")));
                };
                match opt {
                    Some(inner) => match self.invoke_closure(&c.params, &c.body, &c.captured_env, std::slice::from_ref(inner.as_ref())) {
                        EvalFlow::Value(v) => Some(EvalFlow::Value(Value::Option(Some(Box::new(v))))),
                        other => Some(other),
                    },
                    None => Some(EvalFlow::Value(Value::Option(None))),
                }
            }
            ("Result", "map") => {
                let (Some(Value::Result(res)), Some(Value::Closure(c))) =
                    (get_arg(args, "res", 0), get_arg(args, "f", 1))
                else {
                    return Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`Result.map` invalid arguments.")));
                };
                match res {
                    Ok(inner) => match self.invoke_closure(&c.params, &c.body, &c.captured_env, std::slice::from_ref(inner.as_ref())) {
                        EvalFlow::Value(v) => Some(EvalFlow::Value(Value::Result(Ok(Box::new(v))))),
                        other => Some(other),
                    },
                    Err(e) => Some(EvalFlow::Value(Value::Result(Err(e.clone())))),
                }
            }
            ("Result", "map_err") => {
                let (Some(Value::Result(res)), Some(Value::Closure(c))) =
                    (get_arg(args, "res", 0), get_arg(args, "f", 1))
                else {
                    return Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`Result.map_err` invalid arguments.")));
                };
                match res {
                    Ok(v) => Some(EvalFlow::Value(Value::Result(Ok(v.clone())))),
                    Err(inner) => match self.invoke_closure(&c.params, &c.body, &c.captured_env, std::slice::from_ref(inner.as_ref())) {
                        EvalFlow::Value(e) => Some(EvalFlow::Value(Value::Result(Err(Box::new(e))))),
                        other => Some(other),
                    },
                }
            }
            _ => None,
        }
    }

    #[cold]
    #[inline(never)]
    fn stack_overflow_err(&self, fn_name: &str, call_span: Span) -> EvalFlow {
        EvalFlow::err(
            Diagnostic::error(
                "E0409_STACK_OVERFLOW",
                call_span,
                format!(
                    "Maximum recursion depth ({}) exceeded calling `{}`.",
                    MAX_RECURSION_DEPTH, fn_name
                ),
            )
            .with_tile(self.tile_id(fn_name))
            .with_fix("Check your recursive base case to ensure termination."),
        )
    }

    #[cold]
    #[inline(never)]
    fn param_refinement_err(
        &self,
        param_name: &str,
        fn_name: &str,
        call_span: Span,
        bound_inputs: &[(String, Value)],
    ) -> EvalFlow {
        EvalFlow::err(
            Diagnostic::error(
                "E0404_REFINEMENT_VIOLATION",
                call_span,
                format!(
                    "Parameter `{}` refinement failed when calling `{}`.",
                    param_name, fn_name
                ),
            )
            .with_tile(self.tile_id(fn_name))
            .with_counterexample(Counterexample {
                inputs: bound_inputs
                    .iter()
                    .map(|(k, v)| (k.clone(), v.to_string()))
                    .collect(),
                output: None,
                effect_trace: Vec::new(),
            }),
        )
    }

    #[cold]
    #[inline(never)]
    fn requires_err(
        &self,
        fn_name: &str,
        req_span: Span,
        bound_inputs: &[(String, Value)],
    ) -> EvalFlow {
        EvalFlow::err(
            Diagnostic::error(
                "E0402_CONTRACT_VIOLATION",
                req_span,
                format!("Precondition `requires` violated when calling `{}`.", fn_name),
            )
            .with_tile(self.tile_id(fn_name))
            .with_counterexample(Counterexample {
                inputs: bound_inputs
                    .iter()
                    .map(|(k, v)| (k.clone(), v.to_string()))
                    .collect(),
                output: None,
                effect_trace: Vec::new(),
            }),
        )
    }

    #[cold]
    #[inline(never)]
    fn ensures_err(
        &self,
        fn_name: &str,
        ens: &EnsuresClause,
        bound_inputs: &[(String, Value)],
        result_val: &Value,
        fn_trace: &[TraceEntry],
    ) -> EvalFlow {
        EvalFlow::err(
            Diagnostic::error(
                "E0402_CONTRACT_VIOLATION",
                ens.span,
                format!(
                    "Postcondition `ensures({})` violated on return from `{}`.",
                    ens.result_binding, fn_name
                ),
            )
            .with_tile(self.tile_id(fn_name))
            .with_clause(format!("ensures({})", ens.result_binding))
            .with_counterexample(Counterexample {
                inputs: bound_inputs
                    .iter()
                    .map(|(k, v)| (k.clone(), v.to_string()))
                    .collect(),
                output: Some(result_val.to_string()),
                effect_trace: fn_trace.iter().map(|t| t.format()).collect(),
            })
            .with_fix(
                "Fix the function implementation or effect ordering so `ensures` holds for all paths.",
            ),
        )
    }

    fn invoke_fn(
        &mut self,
        f: &FnTile,
        eval_args: &[(Option<String>, Value)],
        call_span: Span,
    ) -> EvalFlow {
        if self.recursion_depth >= MAX_RECURSION_DEPTH {
            return self.stack_overflow_err(&f.name, call_span);
        }
        self.recursion_depth += 1;
        let result = self.invoke_fn_inner(f, eval_args, call_span);
        self.recursion_depth -= 1;
        result
    }

    fn invoke_fn_inner(
        &mut self,
        f: &FnTile,
        eval_args: &[(Option<String>, Value)],
        call_span: Span,
    ) -> EvalFlow {
        let bound_inputs = bind_args_to_params(&f.params, eval_args);
        let mut fn_env: HashMap<String, Value> = bound_inputs.iter().cloned().collect();

        // 1. Check parameter `where` refinements
        for p in &f.params {
            if let Some(pred) = &p.refinement {
                match self.eval_expr(pred, &fn_env, None) {
                    EvalFlow::Value(Value::Bool(true)) => {}
                    EvalFlow::Value(Value::Bool(false)) => {
                        return self.param_refinement_err(&p.name, &f.name, call_span, &bound_inputs);
                    }
                    other => return other,
                }
            }
        }

        // 2. Check `requires` preconditions
        for req in &f.requires {
            match self.eval_expr(req, &fn_env, None) {
                EvalFlow::Value(Value::Bool(true)) => {}
                EvalFlow::Value(Value::Bool(false)) => {
                    return self.requires_err(&f.name, req.span, &bound_inputs);
                }
                other => return other,
            }
        }

        // 3. Execute function body inside a scoped effect trace
        self.push_trace_scope();
        let outcome = match self.eval_block(&f.body, &fn_env, None) {
            EvalFlow::Value(v) | EvalFlow::Return(v) => Ok(v),
            EvalFlow::Error(d) => Err(d),
        };
        let fn_trace = self.pop_trace_scope();

        let result_val = match outcome {
            Ok(v) => v,
            Err(d) => return EvalFlow::Error(d),
        };

        // 4. Verify `ensures(res)` postconditions with the function's exact effect trace!
        if let Some(ens) = &f.ensures {
            fn_env.insert(ens.result_binding.clone(), result_val.clone());
            for pred in &ens.predicates {
                match self.eval_expr(pred, &fn_env, Some(&fn_trace)) {
                    EvalFlow::Value(Value::Bool(true)) => {}
                    EvalFlow::Value(Value::Bool(false)) => {
                        return self.ensures_err(&f.name, ens, &bound_inputs, &result_val, &fn_trace);
                    }
                    other => return other,
                }
            }
        }

        EvalFlow::Value(result_val)
    }

    fn check_record_invariant(
        &mut self,
        type_name: &str,
        fields: &BTreeMap<String, Value>,
        span: Span,
    ) -> Result<(), Diagnostic> {
        let Some(td) = self.types.get(type_name).copied() else {
            return Ok(());
        };
        if let TypeDef::Record {
            invariant: Some(inv),
            ..
        } = &td.def
        {
            let env: HashMap<String, Value> =
                fields.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            match self.eval_expr(inv, &env, None) {
                EvalFlow::Value(Value::Bool(true)) => Ok(()),
                EvalFlow::Value(Value::Bool(false)) => Err(Diagnostic::error(
                    "E0404_REFINEMENT_VIOLATION",
                    span,
                    format!("Record `{}` invariant `where` violated.", type_name),
                )
                .with_counterexample(Counterexample {
                    inputs: fields
                        .iter()
                        .map(|(k, v)| (k.clone(), v.to_string()))
                        .collect(),
                    output: None,
                    effect_trace: Vec::new(),
                })),
                EvalFlow::Error(d) => Err(*d),
                _ => Ok(()),
            }
        } else {
            Ok(())
        }
    }
}

fn bind_args_to_params(
    params: &[ParamDecl],
    eval_args: &[(Option<String>, Value)],
) -> Vec<(String, Value)> {
    let mut out = Vec::with_capacity(params.len());
    for (i, p) in params.iter().enumerate() {
        let val = eval_args
            .iter()
            .find(|(aname, _)| aname.as_deref() == Some(p.name.as_str()))
            .map(|(_, v)| v.clone())
            .or_else(|| eval_args.get(i).map(|(_, v)| v.clone()))
            .unwrap_or(Value::Unit);
        out.push((p.name.clone(), val));
    }
    out
}

fn get_arg<'a>(args: &'a [(Option<String>, Value)], name: &str, idx: usize) -> Option<&'a Value> {
    args.iter()
        .find(|(n, _)| n.as_deref() == Some(name))
        .map(|(_, v)| v)
        .or_else(|| args.get(idx).map(|(_, v)| v))
}

fn eval_stdlib_call(
    ns: &str,
    op: &str,
    args: &[(Option<String>, Value)],
    span: Span,
) -> Option<EvalFlow> {
    match (ns, op) {
        ("List", "len") => match get_arg(args, "items", 0) {
            Some(Value::List(xs)) => Some(EvalFlow::Value(Value::Int(xs.len() as i64))),
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`List.len` expected `List`."))),
        },
        ("List", "is_empty") => match get_arg(args, "items", 0) {
            Some(Value::List(xs)) => Some(EvalFlow::Value(Value::Bool(xs.is_empty()))),
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`List.is_empty` expected `List`."))),
        },
        ("List", "push") => match (get_arg(args, "list", 0), get_arg(args, "item", 1)) {
            (Some(Value::List(xs)), Some(item)) => {
                let mut next = xs.clone();
                next.push(item.clone());
                Some(EvalFlow::Value(Value::List(next)))
            }
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`List.push` invalid args."))),
        },
        ("List", "get") => match (get_arg(args, "list", 0), get_arg(args, "index", 1)) {
            (Some(Value::List(xs)), Some(Value::Int(idx))) => {
                let res = if *idx >= 0 {
                    xs.get(*idx as usize).cloned().map(Box::new)
                } else {
                    None
                };
                Some(EvalFlow::Value(Value::Option(res)))
            }
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`List.get` invalid args."))),
        },
        ("List", "contains") => match (get_arg(args, "list", 0), get_arg(args, "item", 1)) {
            (Some(Value::List(xs)), Some(item)) => {
                Some(EvalFlow::Value(Value::Bool(xs.iter().any(|x| x == item))))
            }
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`List.contains` invalid args."))),
        },
        ("List", "concat") => match (get_arg(args, "a", 0), get_arg(args, "b", 1)) {
            (Some(Value::List(a)), Some(Value::List(b))) => {
                let mut next = a.clone();
                next.extend(b.iter().cloned());
                Some(EvalFlow::Value(Value::List(next)))
            }
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`List.concat` invalid args."))),
        },
        ("List", "join") => match (get_arg(args, "items", 0), get_arg(args, "sep", 1)) {
            (Some(Value::List(xs)), Some(Value::String(sep))) => {
                let mut parts = Vec::with_capacity(xs.len());
                for x in xs {
                    match x {
                        Value::String(s) => parts.push(s.as_str()),
                        _ => return Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`List.join` requires `List<String>`."))),
                    }
                }
                Some(EvalFlow::Value(Value::String(parts.join(sep))))
            }
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`List.join` invalid args."))),
        },
        ("List", "slice") => match (
            get_arg(args, "list", 0),
            get_arg(args, "start", 1),
            get_arg(args, "end", 2),
        ) {
            (Some(Value::List(xs)), Some(Value::Int(s)), Some(Value::Int(e))) => {
                let len = xs.len();
                let lo = (*s).max(0).min(len as i64) as usize;
                let hi = (*e).max(0).min(len as i64) as usize;
                let out = if lo >= hi {
                    Vec::new()
                } else {
                    xs[lo..hi].to_vec()
                };
                Some(EvalFlow::Value(Value::List(out)))
            }
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`List.slice` invalid args."))),
        },
        ("List", "reverse") => match get_arg(args, "items", 0) {
            Some(Value::List(xs)) => {
                let mut rev = xs.clone();
                rev.reverse();
                Some(EvalFlow::Value(Value::List(rev)))
            }
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`List.reverse` expected `List`."))),
        },
        ("List", "range") => match (get_arg(args, "start", 0), get_arg(args, "end", 1)) {
            (Some(Value::Int(a)), Some(Value::Int(b))) => {
                let mut out = Vec::new();
                if a < b {
                    let count = (*b - *a).min(100_000);
                    for i in 0..count {
                        out.push(Value::Int(*a + i));
                    }
                }
                Some(EvalFlow::Value(Value::List(out)))
            }
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`List.range` invalid args."))),
        },
        ("Map", "empty") => Some(EvalFlow::Value(Value::Map(Box::new(BTreeMap::new())))),
        ("Map", "len") => match get_arg(args, "map", 0) {
            Some(Value::Map(m)) => Some(EvalFlow::Value(Value::Int(m.len() as i64))),
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`Map.len` expected `Map`."))),
        },
        ("Map", "keys") => match get_arg(args, "map", 0) {
            Some(Value::Map(m)) => Some(EvalFlow::Value(Value::List(m.keys().map(|k| k.to_value()).collect()))),
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`Map.keys` expected `Map`."))),
        },
        ("Map", "values") => match get_arg(args, "map", 0) {
            Some(Value::Map(m)) => Some(EvalFlow::Value(Value::List(m.values().cloned().collect()))),
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`Map.values` expected `Map`."))),
        },
        ("Map", "set") => match (get_arg(args, "map", 0), get_arg(args, "key", 1), get_arg(args, "value", 2)) {
            (Some(Value::Map(m)), Some(k), Some(v)) => {
                let Some(mk) = MapKey::from_value(k) else {
                    return Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "Unsupported Map key type.")));
                };
                let mut next = (**m).clone();
                next.insert(mk, v.clone());
                Some(EvalFlow::Value(Value::Map(Box::new(next))))
            }
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`Map.set` invalid args."))),
        },
        ("Map", "get") => match (get_arg(args, "map", 0), get_arg(args, "key", 1)) {
            (Some(Value::Map(m)), Some(k)) => {
                let res = MapKey::from_value(k).and_then(|mk| m.get(&mk).cloned()).map(Box::new);
                Some(EvalFlow::Value(Value::Option(res)))
            }
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`Map.get` invalid args."))),
        },
        ("Map", "has") => match (get_arg(args, "map", 0), get_arg(args, "key", 1)) {
            (Some(Value::Map(m)), Some(k)) => {
                let has = MapKey::from_value(k).is_some_and(|mk| m.contains_key(&mk));
                Some(EvalFlow::Value(Value::Bool(has)))
            }
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`Map.has` invalid args."))),
        },
        ("Map", "remove") => match (get_arg(args, "map", 0), get_arg(args, "key", 1)) {
            (Some(Value::Map(m)), Some(k)) => {
                let mut next = (**m).clone();
                if let Some(mk) = MapKey::from_value(k) {
                    next.remove(&mk);
                }
                Some(EvalFlow::Value(Value::Map(Box::new(next))))
            }
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`Map.remove` invalid args."))),
        },
        ("String", "split") => match (get_arg(args, "text", 0), get_arg(args, "sep", 1)) {
            (Some(Value::String(s)), Some(Value::String(sep))) => {
                let items = s.split(sep.as_str()).map(|p| Value::String(p.to_string())).collect();
                Some(EvalFlow::Value(Value::List(items)))
            }
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`String.split` invalid args."))),
        },
        ("String", "chars") => match get_arg(args, "text", 0) {
            Some(Value::String(s)) => {
                let items = s.chars().map(|c| Value::String(c.to_string())).collect();
                Some(EvalFlow::Value(Value::List(items)))
            }
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`String.chars` expected `String`."))),
        },
        ("String", "parse_int") => match get_arg(args, "text", 0) {
            Some(Value::String(s)) => {
                let res = s.trim().parse::<i64>().ok().map(|n| Box::new(Value::Int(n)));
                Some(EvalFlow::Value(Value::Option(res)))
            }
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`String.parse_int` expected `String`."))),
        },
        ("String", "len") => match get_arg(args, "text", 0) {
            Some(Value::String(s)) => Some(EvalFlow::Value(Value::Int(s.chars().count() as i64))),
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`String.len` expected `String`."))),
        },
        ("String", "is_empty") => match get_arg(args, "text", 0) {
            Some(Value::String(s)) => Some(EvalFlow::Value(Value::Bool(s.is_empty()))),
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`String.is_empty` expected `String`."))),
        },
        ("String", "trim") => match get_arg(args, "text", 0) {
            Some(Value::String(s)) => Some(EvalFlow::Value(Value::String(s.trim().to_string()))),
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`String.trim` expected `String`."))),
        },
        ("String", "to_upper") => match get_arg(args, "text", 0) {
            Some(Value::String(s)) => Some(EvalFlow::Value(Value::String(s.to_uppercase()))),
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`String.to_upper` expected `String`."))),
        },
        ("String", "to_lower") => match get_arg(args, "text", 0) {
            Some(Value::String(s)) => Some(EvalFlow::Value(Value::String(s.to_lowercase()))),
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`String.to_lower` expected `String`."))),
        },
        ("String", "contains") => match (get_arg(args, "text", 0), get_arg(args, "sub", 1)) {
            (Some(Value::String(s)), Some(Value::String(sub))) => {
                Some(EvalFlow::Value(Value::Bool(s.contains(sub.as_str()))))
            }
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`String.contains` invalid args."))),
        },
        ("String", "starts_with") => match (get_arg(args, "text", 0), get_arg(args, "prefix", 1)) {
            (Some(Value::String(s)), Some(Value::String(p))) => {
                Some(EvalFlow::Value(Value::Bool(s.starts_with(p.as_str()))))
            }
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`String.starts_with` invalid args."))),
        },
        ("Int", "to_string") => match get_arg(args, "value", 0) {
            Some(Value::Int(n)) => Some(EvalFlow::Value(Value::String(n.to_string()))),
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`Int.to_string` expected `Int`."))),
        },
        ("Int", "abs") => match get_arg(args, "value", 0) {
            Some(Value::Int(n)) => match n.checked_abs() {
                Some(a) => Some(EvalFlow::Value(Value::Int(a))),
                None => Some(EvalFlow::err(Diagnostic::error("E0405_ARITHMETIC_OVERFLOW", span, "`Int.abs` overflow."))),
            },
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`Int.abs` expected `Int`."))),
        },
        ("Option", "is_some") => match get_arg(args, "opt", 0) {
            Some(Value::Option(o)) => Some(EvalFlow::Value(Value::Bool(o.is_some()))),
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`Option.is_some` expected `Option`."))),
        },
        ("Option", "is_none") => match get_arg(args, "opt", 0) {
            Some(Value::Option(o)) => Some(EvalFlow::Value(Value::Bool(o.is_none()))),
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`Option.is_none` expected `Option`."))),
        },
        ("Option", "unwrap_or") => match (get_arg(args, "opt", 0), get_arg(args, "default", 1)) {
            (Some(Value::Option(Some(v))), _) => Some(EvalFlow::Value((**v).clone())),
            (Some(Value::Option(None)), Some(d)) => Some(EvalFlow::Value(d.clone())),
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`Option.unwrap_or` invalid args."))),
        },
        ("Result", "is_ok") => match get_arg(args, "res", 0) {
            Some(Value::Result(r)) => Some(EvalFlow::Value(Value::Bool(r.is_ok()))),
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`Result.is_ok` expected `Result`."))),
        },
        ("Result", "is_err") => match get_arg(args, "res", 0) {
            Some(Value::Result(r)) => Some(EvalFlow::Value(Value::Bool(r.is_err()))),
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`Result.is_err` expected `Result`."))),
        },
        ("Result", "unwrap_or") => match (get_arg(args, "res", 0), get_arg(args, "default", 1)) {
            (Some(Value::Result(Ok(v))), _) => Some(EvalFlow::Value((**v).clone())),
            (Some(Value::Result(Err(_))), Some(d)) => Some(EvalFlow::Value(d.clone())),
            _ => Some(EvalFlow::err(Diagnostic::error("E0407_RUNTIME_ERROR", span, "`Result.unwrap_or` invalid args."))),
        },
        _ => None,
    }
}

fn extract_int(args: &[(Option<String>, Value)], name: &str, idx: usize) -> i64 {
    let v = args
        .iter()
        .find(|(n, _)| n.as_deref() == Some(name))
        .map(|(_, v)| v)
        .or_else(|| args.get(idx).map(|(_, v)| v));
    match v {
        Some(Value::Int(n)) => *n,
        _ => 0,
    }
}

fn match_pattern(pat: &Pattern, val: &Value, env: &mut HashMap<String, Value>) -> bool {
    match pat {
        Pattern::Wildcard(_) => true,
        Pattern::Ident(name, _) => {
            env.insert(name.clone(), val.clone());
            true
        }
        Pattern::IntLit(n, _) => matches!(val, Value::Int(v) if v == n),
        Pattern::BoolLit(b, _) => matches!(val, Value::Bool(v) if v == b),
        Pattern::StringLit(s, _) => matches!(val, Value::String(v) if v == s),
        Pattern::Unit(_) => matches!(val, Value::Unit),
        Pattern::Variant { path, args, .. } => {
            let vname = path.last().map(|s| s.as_str()).unwrap_or("");
            match val {
                Value::Result(Ok(inner)) if vname == "Ok" && args.len() == 1 => {
                    match_pattern(&args[0].pattern, inner, env)
                }
                Value::Result(Err(inner)) if vname == "Err" && args.len() == 1 => {
                    match_pattern(&args[0].pattern, inner, env)
                }
                Value::Option(Some(inner)) if vname == "Some" && args.len() == 1 => {
                    match_pattern(&args[0].pattern, inner, env)
                }
                Value::Option(None) if vname == "None" && args.is_empty() => true,
                Value::Enum {
                    variant, fields, ..
                } if variant == vname && args.len() == fields.len() => {
                    for (i, parg) in args.iter().enumerate() {
                        let fval = if let Some(fname) = &parg.name {
                            match fields.iter().find(|(k, _)| k == fname) {
                                Some((_, v)) => v,
                                None => return false,
                            }
                        } else {
                            &fields[i].1
                        };
                        if !match_pattern(&parg.pattern, fval, env) {
                            return false;
                        }
                    }
                    true
                }
                _ => false,
            }
        }
    }
}

/// Deterministic SplitMix64 PRNG for zero-dependency reproducible fuzzing.
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn range_i64(&mut self, lo: i64, hi: i64) -> i64 {
        if lo >= hi {
            return lo;
        }
        let span = (hi as i128 - lo as i128 + 1) as u128;
        let offset = (self.next_u64() as u128 % span) as i128;
        (lo as i128 + offset) as i64
    }
}

fn hash_str(s: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    h
}

/// Extract simple integer bounds from a parameter's `where` clause so fuzzing hits valid values fast.
fn extract_int_bounds(param: &str, pred: Option<&Expr>) -> (i64, i64) {
    let mut lo = -1000i64;
    let mut hi = 1000i64;
    if let Some(e) = pred {
        collect_bounds(param, e, &mut lo, &mut hi);
    }
    if lo > hi {
        (-1000, 1000)
    } else {
        (lo, hi)
    }
}

fn collect_bounds(param: &str, expr: &Expr, lo: &mut i64, hi: &mut i64) {
    match &expr.kind {
        ExprKind::Binary {
            op: BinaryOp::And,
            left,
            right,
        } => {
            collect_bounds(param, left, lo, hi);
            collect_bounds(param, right, lo, hi);
        }
        ExprKind::Binary { op, left, right } => {
            if let (ExprKind::Ident(id), Some(n)) = (&left.kind, eval_const_int(right)) {
                if id == param {
                    match op {
                        BinaryOp::Gt => *lo = (*lo).max(n.saturating_add(1)),
                        BinaryOp::Ge => *lo = (*lo).max(n),
                        BinaryOp::Lt => *hi = (*hi).min(n.saturating_sub(1)),
                        BinaryOp::Le => *hi = (*hi).min(n),
                        _ => {}
                    }
                }
            }
        }
        _ => {}
    }
}

fn eval_const_int(expr: &Expr) -> Option<i64> {
    match &expr.kind {
        ExprKind::IntLit(n) => Some(*n),
        ExprKind::Unary {
            op: UnaryOp::Neg,
            expr,
        } => eval_const_int(expr).and_then(|n| n.checked_neg()),
        _ => None,
    }
}

fn generate_param_value(ty_name: &str, lo: i64, hi: i64, iter: usize, rng: &mut SplitMix64) -> Value {
    match ty_name {
        "Int" => {
            // Try edge cases first on early iterations, then pseudo-random spread
            let v = match iter {
                0 => lo,
                1 => hi,
                2 => if lo <= 0 && hi >= 0 { 0 } else { lo.saturating_add(1).min(hi) },
                3 => if lo <= 1 && hi >= 1 { 1 } else { hi.saturating_sub(1).max(lo) },
                _ => rng.range_i64(lo, hi),
            };
            Value::Int(v)
        }
        "Bool" => Value::Bool(rng.next_u64() & 1 == 1),
        "String" => {
            let samples = ["", "a", "tessera", "edge_case_01", "hello_world"];
            let idx = (rng.next_u64() as usize) % samples.len();
            Value::String(samples[idx].to_string())
        }
        _ => Value::Int(rng.range_i64(lo, hi)),
    }
}

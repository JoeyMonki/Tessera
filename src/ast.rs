use crate::span::Span;

#[derive(Debug, Clone, PartialEq)]
pub struct ModuleFile {
    pub module_path: Vec<String>,
    pub module_span: Span,
    pub imports: Vec<ImportDecl>,
    pub tiles: Vec<Tile>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImportDecl {
    pub path: Vec<String>,
    pub symbols: Vec<String>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Attribute {
    pub name: String,
    pub value: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tile {
    pub attrs: Vec<Attribute>,
    pub is_pub: bool,
    pub kind: TileKind,
    pub span: Span,
}

impl Tile {
    pub fn name(&self) -> &str {
        match &self.kind {
            TileKind::Type(t) => &t.name,
            TileKind::Effect(e) => &e.name,
            TileKind::Fn(f) => &f.name,
        }
    }

    pub fn intent(&self) -> Option<&str> {
        self.attrs
            .iter()
            .find(|a| a.name == "intent")
            .map(|a| a.value.as_str())
    }

    /// Returns `true` if this Tile is a function skeleton whose body contains `todo`.
    pub fn is_stub(&self) -> bool {
        match &self.kind {
            TileKind::Fn(f) => block_contains_todo(&f.body),
            _ => false,
        }
    }
}

pub fn block_contains_todo(b: &Block) -> bool {
    for s in &b.stmts {
        match s {
            Stmt::Let { value, .. } => {
                if expr_contains_todo(value) {
                    return true;
                }
            }
            Stmt::Return { value: Some(v), .. } => {
                if expr_contains_todo(v) {
                    return true;
                }
            }
            Stmt::Return { value: None, .. } => {}
            Stmt::For { iter, body, .. } => {
                if expr_contains_todo(iter) || block_contains_todo(body) {
                    return true;
                }
            }
            Stmt::Expr { expr, .. } => {
                if expr_contains_todo(expr) {
                    return true;
                }
            }
        }
    }
    b.tail.as_deref().is_some_and(expr_contains_todo)
}

pub fn expr_contains_todo(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Todo(_) => true,
        ExprKind::ListLit(xs) => xs.iter().any(expr_contains_todo),
        ExprKind::FieldAccess { target, .. } => expr_contains_todo(target),
        ExprKind::Call { callee, args } => {
            expr_contains_todo(callee) || args.iter().any(|a| expr_contains_todo(&a.value))
        }
        ExprKind::RecordLit { fields, .. } => fields.iter().any(|(_, v, _)| expr_contains_todo(v)),
        ExprKind::RecordUpdate { base, updates } => {
            expr_contains_todo(base) || updates.iter().any(|(_, v, _)| expr_contains_todo(v))
        }
        ExprKind::Lambda { body, .. } => expr_contains_todo(body),
        ExprKind::Unary { expr, .. } | ExprKind::Try(expr) => expr_contains_todo(expr),
        ExprKind::Binary { left, right, .. } => {
            expr_contains_todo(left) || expr_contains_todo(right)
        }
        ExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            expr_contains_todo(cond)
                || block_contains_todo(then_block)
                || else_branch.as_deref().is_some_and(expr_contains_todo)
        }
        ExprKind::Match { scrutinee, arms } => {
            expr_contains_todo(scrutinee) || arms.iter().any(|a| expr_contains_todo(&a.body))
        }
        ExprKind::Parallel { branches } => branches.iter().any(|(_, b, _)| expr_contains_todo(b)),
        ExprKind::Block(blk) => block_contains_todo(blk),
        ExprKind::Return(val) => val.as_deref().is_some_and(expr_contains_todo),
        ExprKind::IntLit(_)
        | ExprKind::FloatLit(_)
        | ExprKind::BoolLit(_)
        | ExprKind::StringLit(_)
        | ExprKind::UnitLit
        | ExprKind::Ident(_) => false,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TileKind {
    Type(TypeTile),
    Effect(EffectTile),
    Fn(FnTile),
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypeTile {
    pub name: String,
    pub type_params: Vec<String>,
    pub def: TypeDef,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeDef {
    Newtype {
        base: TypeRef,
        refinement: Option<Expr>,
    },
    Record {
        fields: Vec<FieldDecl>,
        invariant: Option<Expr>,
    },
    Enum {
        variants: Vec<VariantDecl>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct FieldDecl {
    pub name: String,
    pub ty: TypeRef,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VariantDecl {
    pub name: String,
    pub fields: Vec<FieldDecl>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EffectTile {
    pub name: String,
    pub ops: Vec<EffectOpDecl>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EffectOpDecl {
    pub name: String,
    pub params: Vec<ParamDecl>,
    pub return_type: TypeRef,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParamDecl {
    pub name: String,
    pub ty: TypeRef,
    pub refinement: Option<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EffectRef {
    pub effect: String,
    /// `None` means wildcard `*` (all ops of this effect).
    pub op: Option<String>,
    pub span: Span,
}

impl EffectRef {
    pub fn display_name(&self) -> String {
        match &self.op {
            Some(op) => format!("{}.{}", self.effect, op),
            None => format!("{}.*", self.effect),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnsuresClause {
    pub result_binding: String,
    pub predicates: Vec<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FnTile {
    pub name: String,
    pub type_params: Vec<String>,
    pub params: Vec<ParamDecl>,
    pub return_type: TypeRef,
    pub uses: Vec<EffectRef>,
    pub requires: Vec<Expr>,
    pub ensures: Option<EnsuresClause>,
    pub body: Block,
    pub tests: Vec<TestItem>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypeRef {
    pub name: String,
    pub args: Vec<TypeRef>,
    pub span: Span,
}

impl TypeRef {
    pub fn display_name(&self) -> String {
        if self.name == "Fn" && !self.args.is_empty() {
            let ret = self.args.last().unwrap().display_name();
            let params: Vec<String> = self.args[..self.args.len() - 1]
                .iter()
                .map(|a| a.display_name())
                .collect();
            return format!("Fn({}) -> {}", params.join(", "), ret);
        }
        if self.args.is_empty() {
            self.name.clone()
        } else {
            let args: Vec<String> = self.args.iter().map(|a| a.display_name()).collect();
            format!("{}<{}>", self.name, args.join(", "))
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub tail: Option<Box<Expr>>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    Let {
        name: String,
        ty: Option<TypeRef>,
        value: Expr,
        span: Span,
    },
    Return {
        value: Option<Expr>,
        span: Span,
    },
    For {
        var: String,
        iter: Expr,
        body: Block,
        span: Span,
    },
    Expr {
        expr: Expr,
        span: Span,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct CallArg {
    pub name: Option<String>,
    pub value: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MatchArm {
    pub pattern: Pattern,
    pub body: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Pattern {
    Wildcard(Span),
    Ident(String, Span),
    IntLit(i64, Span),
    BoolLit(bool, Span),
    StringLit(String, Span),
    Unit(Span),
    Variant {
        /// e.g. `["OrderStatus", "Paid"]` or `["Ok"]` or `["None"]`
        path: Vec<String>,
        args: Vec<PatternArg>,
        span: Span,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct PatternArg {
    pub name: Option<String>,
    pub pattern: Pattern,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

impl BinaryOp {
    pub fn symbol(&self) -> &'static str {
        match self {
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            BinaryOp::Mod => "%",
            BinaryOp::Eq => "==",
            BinaryOp::Ne => "!=",
            BinaryOp::Lt => "<",
            BinaryOp::Le => "<=",
            BinaryOp::Gt => ">",
            BinaryOp::Ge => ">=",
            BinaryOp::And => "and",
            BinaryOp::Or => "or",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LambdaParam {
    pub name: String,
    pub ty: Option<TypeRef>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    IntLit(i64),
    FloatLit(f64),
    BoolLit(bool),
    StringLit(String),
    UnitLit,
    ListLit(Vec<Expr>),
    Ident(String),
    FieldAccess {
        target: Box<Expr>,
        field: String,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<CallArg>,
    },
    RecordLit {
        type_name: String,
        type_args: Vec<TypeRef>,
        fields: Vec<(String, Expr, Span)>,
    },
    RecordUpdate {
        base: Box<Expr>,
        updates: Vec<(String, Expr, Span)>,
    },
    Lambda {
        params: Vec<LambdaParam>,
        return_type: Option<TypeRef>,
        body: Box<Expr>,
    },
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Try(Box<Expr>),
    If {
        cond: Box<Expr>,
        then_block: Block,
        else_branch: Option<Box<Expr>>,
    },
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<MatchArm>,
    },
    Parallel {
        branches: Vec<(String, Expr, Span)>,
    },
    Block(Block),
    Return(Option<Box<Expr>>),
    Todo(Option<String>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum TestItem {
    Case {
        name: String,
        stmts: Vec<TestStmt>,
        span: Span,
    },
    Property {
        name: String,
        params: Vec<ParamDecl>,
        stmts: Vec<TestStmt>,
        span: Span,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum TestStmt {
    Let {
        name: String,
        ty: Option<TypeRef>,
        value: Expr,
        span: Span,
    },
    Mock {
        effect: String,
        op: String,
        params: Vec<String>,
        return_expr: Expr,
        span: Span,
    },
    Expect {
        expr: Expr,
        span: Span,
    },
    ExpectCalled {
        effect: String,
        op: String,
        times: Option<Expr>,
        span: Span,
    },
    ExpectNotCalled {
        effect: String,
        op: String,
        span: Span,
    },
    Expr {
        expr: Expr,
        span: Span,
    },
}

use crate::ast::*;

pub fn format_module(module: &ModuleFile) -> String {
    let mut out = String::new();
    out.push_str(&format!("module {}\n", module.module_path.join(".")));
    if !module.imports.is_empty() {
        out.push('\n');
        for imp in &module.imports {
            out.push_str(&format!(
                "import {}.{{ {} }}\n",
                imp.path.join("."),
                imp.symbols.join(", ")
            ));
        }
    }
    for tile in &module.tiles {
        out.push('\n');
        out.push_str(&format_tile(tile, false));
    }
    out
}

/// Format only a Tile's public Shell (omitting function bodies and test implementations).
/// Used by `tessera context` (minimal AI context slices) and `tessera audit` (human contract review).
pub fn format_tile_shell(tile: &Tile) -> String {
    format_tile_with_mode(tile, TileFormatMode::ShellDisplay)
}

/// Format only a Tile's pure contract Shell (independent of body AND test count)
/// so `shell_hash` stays 100% invariant when editing bodies, implementing `todo` stubs, or adding tests.
pub fn format_tile_shell_canonical(tile: &Tile) -> String {
    format_tile_with_mode(tile, TileFormatMode::ShellHash)
}

/// Format only a function Tile's implementation body (empty for type/effect tiles).
pub fn format_tile_body(tile: &Tile) -> String {
    match &tile.kind {
        TileKind::Fn(f) => format_block(&f.body, 0),
        _ => String::new(),
    }
}

/// Format only a function Tile's inline `tests { ... }` block (empty if none or non-fn).
pub fn format_tile_tests(tile: &Tile) -> String {
    match &tile.kind {
        TileKind::Fn(f) if !f.tests.is_empty() => {
            let mut out = String::from("tests {\n");
            for item in &f.tests {
                out.push_str(&format_test_item(item, 1));
            }
            out.push_str("}\n");
            out
        }
        _ => String::new(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TileFormatMode {
    Full,
    ShellDisplay,
    ShellHash,
}

pub fn format_tile(tile: &Tile, shell_only: bool) -> String {
    format_tile_with_mode(
        tile,
        if shell_only {
            TileFormatMode::ShellDisplay
        } else {
            TileFormatMode::Full
        },
    )
}

fn format_tile_with_mode(tile: &Tile, mode: TileFormatMode) -> String {
    let mut out = String::new();
    for attr in &tile.attrs {
        out.push_str(&format!("@{} {:?}\n", attr.name, attr.value));
    }
    let vis = if tile.is_pub { "pub " } else { "" };
    match &tile.kind {
        TileKind::Type(t) => {
            let tparams = format_type_params(&t.type_params);
            match &t.def {
                TypeDef::Newtype { base, refinement } => {
                    out.push_str(&format!(
                        "{}type {}{} = newtype {}",
                        vis,
                        t.name,
                        tparams,
                        base.display_name()
                    ));
                    if let Some(pred) = refinement {
                        out.push_str(&format!(" where {}", format_expr(pred, 0)));
                    }
                    out.push('\n');
                }
                TypeDef::Record { fields, invariant } => {
                    out.push_str(&format!("{}type {}{} = record {{\n", vis, t.name, tparams));
                    for f in fields {
                        out.push_str(&format!("  {}: {},\n", f.name, f.ty.display_name()));
                    }
                    out.push('}');
                    if let Some(inv) = invariant {
                        out.push_str(&format!(" where {}", format_expr(inv, 0)));
                    }
                    out.push('\n');
                }
                TypeDef::Enum { variants } => {
                    out.push_str(&format!("{}type {}{} = enum {{\n", vis, t.name, tparams));
                    for v in variants {
                        if v.fields.is_empty() {
                            out.push_str(&format!("  {},\n", v.name));
                        } else {
                            let fs: Vec<String> = v
                                .fields
                                .iter()
                                .map(|f| format!("{}: {}", f.name, f.ty.display_name()))
                                .collect();
                            out.push_str(&format!("  {}({}),\n", v.name, fs.join(", ")));
                        }
                    }
                    out.push_str("}\n");
                }
            }
        }
        TileKind::Effect(e) => {
            out.push_str(&format!("{}effect {} {{\n", vis, e.name));
            for op in &e.ops {
                let ps: Vec<String> = op
                    .params
                    .iter()
                    .map(|p| format_param(p))
                    .collect();
                out.push_str(&format!(
                    "  {}({}) -> {}\n",
                    op.name,
                    ps.join(", "),
                    op.return_type.display_name()
                ));
            }
            out.push_str("}\n");
        }
        TileKind::Fn(f) => {
            let tparams = format_type_params(&f.type_params);
            let ps: Vec<String> = f.params.iter().map(format_param).collect();
            if ps.len() <= 2 && ps.iter().map(|s| s.len()).sum::<usize>() < 60 {
                out.push_str(&format!(
                    "{}fn {}{}({}) -> {}\n",
                    vis,
                    f.name,
                    tparams,
                    ps.join(", "),
                    f.return_type.display_name()
                ));
            } else {
                out.push_str(&format!("{}fn {}{}(\n", vis, f.name, tparams));
                for p in &ps {
                    out.push_str(&format!("  {},\n", p));
                }
                out.push_str(&format!(") -> {}\n", f.return_type.display_name()));
            }
            if !f.uses.is_empty() {
                let us: Vec<String> = f.uses.iter().map(|u| u.display_name()).collect();
                out.push_str(&format!("  uses [{}]\n", us.join(", ")));
            }
            if !f.requires.is_empty() {
                out.push_str("  requires {\n");
                for req in &f.requires {
                    out.push_str(&format!("    {}\n", format_expr(req, 2)));
                }
                out.push_str("  }\n");
            }
            if let Some(ens) = &f.ensures {
                out.push_str(&format!("  ensures({}) {{\n", ens.result_binding));
                for pred in &ens.predicates {
                    out.push_str(&format!("    {}\n", format_expr(pred, 2)));
                }
                out.push_str("  }\n");
            }
            match mode {
                TileFormatMode::ShellHash => {
                    out.push_str("{ /* shell */ }\n");
                }
                TileFormatMode::ShellDisplay => {
                    let case_count = f.tests.iter().filter(|t| matches!(t, TestItem::Case { .. })).count();
                    let prop_count = f.tests.iter().filter(|t| matches!(t, TestItem::Property { .. })).count();
                    let stub_tag = if tile.is_stub() { "STUB (todo); " } else { "" };
                    out.push_str(&format!(
                        "{{ /* {}implementation elided — {} case(s), {} property(s) */ }}\n",
                        stub_tag, case_count, prop_count
                    ));
                }
                TileFormatMode::Full => {
                    out.push_str(&format!("{}\n", format_block(&f.body, 0)));
                    if !f.tests.is_empty() {
                        out.push_str("tests {\n");
                        for item in &f.tests {
                            out.push_str(&format_test_item(item, 1));
                        }
                        out.push_str("}\n");
                    }
                }
            }
        }
    }
    out
}

fn format_type_params(tp: &[String]) -> String {
    if tp.is_empty() {
        String::new()
    } else {
        format!("<{}>", tp.join(", "))
    }
}

fn format_param(p: &ParamDecl) -> String {
    match &p.refinement {
        Some(pred) => format!("{}: {} where {}", p.name, p.ty.display_name(), format_expr(pred, 0)),
        None => format!("{}: {}", p.name, p.ty.display_name()),
    }
}

fn indent(level: usize) -> String {
    "  ".repeat(level)
}

fn format_block(block: &Block, level: usize) -> String {
    let mut out = String::from("{\n");
    for s in &block.stmts {
        out.push_str(&format_stmt(s, level + 1));
    }
    if let Some(tail) = &block.tail {
        out.push_str(&format!("{}{}\n", indent(level + 1), format_expr(tail, level + 1)));
    }
    out.push_str(&format!("{}}}", indent(level)));
    out
}

fn format_stmt(stmt: &Stmt, level: usize) -> String {
    let pad = indent(level);
    match stmt {
        Stmt::Let { name, ty, value, .. } => match ty {
            Some(t) => format!(
                "{}let {}: {} = {}\n",
                pad,
                name,
                t.display_name(),
                format_expr(value, level)
            ),
            None => format!("{}let {} = {}\n", pad, name, format_expr(value, level)),
        },
        Stmt::Return { value, .. } => match value {
            Some(v) => format!("{}return {}\n", pad, format_expr(v, level)),
            None => format!("{}return\n", pad),
        },
        Stmt::For { var, iter, body, .. } => format!(
            "{}for {} in {} {}\n",
            pad,
            var,
            format_expr(iter, level),
            format_block(body, level)
        ),
        Stmt::Expr { expr, .. } => format!("{}{}\n", pad, format_expr(expr, level)),
    }
}

pub fn format_expr(expr: &Expr, level: usize) -> String {
    match &expr.kind {
        ExprKind::IntLit(v) => v.to_string(),
        ExprKind::FloatLit(v) => {
            let s = format!("{}", v);
            if s.contains('.') || s.contains('e') || s.contains('E') {
                s
            } else {
                format!("{}.0", s)
            }
        }
        ExprKind::BoolLit(b) => b.to_string(),
        ExprKind::StringLit(s) => format!("{:?}", s),
        ExprKind::UnitLit => "()".into(),
        ExprKind::ListLit(elems) => {
            let es: Vec<String> = elems.iter().map(|e| format_expr(e, level)).collect();
            format!("[{}]", es.join(", "))
        }
        ExprKind::Ident(s) => s.clone(),
        ExprKind::FieldAccess { target, field } => {
            format!("{}.{}", format_expr(target, level), field)
        }
        ExprKind::Call { callee, args } => {
            let as_str: Vec<String> = args
                .iter()
                .map(|a| match &a.name {
                    Some(n) => format!("{}: {}", n, format_expr(&a.value, level)),
                    None => format_expr(&a.value, level),
                })
                .collect();
            format!("{}({})", format_expr(callee, level), as_str.join(", "))
        }
        ExprKind::RecordLit {
            type_name,
            type_args,
            fields,
        } => {
            let targs = if type_args.is_empty() {
                String::new()
            } else {
                let s: Vec<String> = type_args.iter().map(|a| a.display_name()).collect();
                format!("<{}>", s.join(", "))
            };
            let fs: Vec<String> = fields
                .iter()
                .map(|(k, v, _)| format!("{}: {}", k, format_expr(v, level)))
                .collect();
            if fs.len() <= 3 && fs.iter().map(|s| s.len()).sum::<usize>() < 60 {
                format!("{}{} {{ {} }}", type_name, targs, fs.join(", "))
            } else {
                let inner_pad = indent(level + 1);
                let mut out = format!("{}{} {{\n", type_name, targs);
                for f in fs {
                    out.push_str(&format!("{}{},\n", inner_pad, f));
                }
                out.push_str(&format!("{}}}", indent(level)));
                out
            }
        }
        ExprKind::Lambda {
            params,
            return_type,
            body,
        } => {
            let ps: Vec<String> = params
                .iter()
                .map(|p| match &p.ty {
                    Some(t) => format!("{}: {}", p.name, t.display_name()),
                    None => p.name.clone(),
                })
                .collect();
            let ret = return_type
                .as_ref()
                .map(|r| format!(" -> {}", r.display_name()))
                .unwrap_or_default();
            match &body.kind {
                ExprKind::Block(blk) => format!("fn({}){} {}", ps.join(", "), ret, format_block(blk, level)),
                _ => format!("fn({}){} => {}", ps.join(", "), ret, format_expr(body, level)),
            }
        }
        ExprKind::RecordUpdate { base, updates } => {
            let us: Vec<String> = updates
                .iter()
                .map(|(k, v, _)| format!("{}: {}", k, format_expr(v, level)))
                .collect();
            format!("{} with {{ {} }}", format_expr(base, level), us.join(", "))
        }
        ExprKind::Unary { op, expr } => {
            let inner = match expr.kind {
                ExprKind::Binary { .. } => format!("({})", format_expr(expr, level)),
                _ => format_expr(expr, level),
            };
            match op {
                UnaryOp::Neg => format!("-{}", inner),
                UnaryOp::Not => format!("not {}", inner),
            }
        }
        ExprKind::Binary { op, left, right } => {
            let prec = bin_prec(*op);
            let l_str = match &left.kind {
                ExprKind::Binary { op: lop, .. } if bin_prec(*lop) < prec => {
                    format!("({})", format_expr(left, level))
                }
                _ => format_expr(left, level),
            };
            let r_str = match &right.kind {
                ExprKind::Binary { op: rop, .. }
                    if bin_prec(*rop) < prec
                        || (bin_prec(*rop) == prec
                            && matches!(op, BinaryOp::Sub | BinaryOp::Div | BinaryOp::Mod)) =>
                {
                    format!("({})", format_expr(right, level))
                }
                _ => format_expr(right, level),
            };
            format!("{} {} {}", l_str, op.symbol(), r_str)
        }
        ExprKind::Try(inner) => format!("{}?", format_expr(inner, level)),
        ExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            let mut out = format!(
                "if {} {}",
                format_expr(cond, level),
                format_block(then_block, level)
            );
            if let Some(eb) = else_branch {
                out.push_str(&format!(" else {}", format_expr(eb, level)));
            }
            out
        }
        ExprKind::Match { scrutinee, arms } => {
            let mut out = format!("match {} {{\n", format_expr(scrutinee, level));
            for arm in arms {
                out.push_str(&format!(
                    "{}{} => {},\n",
                    indent(level + 1),
                    format_pattern(&arm.pattern),
                    format_expr(&arm.body, level + 1)
                ));
            }
            out.push_str(&format!("{}}}", indent(level)));
            out
        }
        ExprKind::Parallel { branches } => {
            let mut out = String::from("parallel {\n");
            for (k, v, _) in branches {
                out.push_str(&format!(
                    "{}{}: {},\n",
                    indent(level + 1),
                    k,
                    format_expr(v, level + 1)
                ));
            }
            out.push_str(&format!("{}}}", indent(level)));
            out
        }
        ExprKind::Block(blk) => format_block(blk, level),
        ExprKind::Return(val) => match val {
            Some(v) => format!("return {}", format_expr(v, level)),
            None => "return".into(),
        },
        ExprKind::Todo(msg) => match msg {
            Some(m) => format!("todo({:?})", m),
            None => "todo".into(),
        },
    }
}

fn bin_prec(op: BinaryOp) -> u8 {
    match op {
        BinaryOp::Or => 1,
        BinaryOp::And => 2,
        BinaryOp::Eq | BinaryOp::Ne => 3,
        BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => 4,
        BinaryOp::Add | BinaryOp::Sub => 5,
        BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => 6,
    }
}

fn format_pattern(pat: &Pattern) -> String {
    match pat {
        Pattern::Wildcard(_) => "_".into(),
        Pattern::Ident(s, _) => s.clone(),
        Pattern::IntLit(n, _) => n.to_string(),
        Pattern::BoolLit(b, _) => b.to_string(),
        Pattern::StringLit(s, _) => format!("{:?}", s),
        Pattern::Unit(_) => "()".into(),
        Pattern::Variant { path, args, .. } => {
            if args.is_empty() {
                path.join(".")
            } else {
                let ps: Vec<String> = args
                    .iter()
                    .map(|a| match &a.name {
                        Some(n) => format!("{}: {}", n, format_pattern(&a.pattern)),
                        None => format_pattern(&a.pattern),
                    })
                    .collect();
                format!("{}({})", path.join("."), ps.join(", "))
            }
        }
    }
}

fn format_test_item(item: &TestItem, level: usize) -> String {
    let pad = indent(level);
    let mut out = String::new();
    match item {
        TestItem::Case { name, stmts, .. } => {
            out.push_str(&format!("{}case {:?} {{\n", pad, name));
            for s in stmts {
                out.push_str(&format_test_stmt(s, level + 1));
            }
            out.push_str(&format!("{}}}\n", pad));
        }
        TestItem::Property {
            name,
            params,
            stmts,
            ..
        } => {
            let ps: Vec<String> = params.iter().map(format_param).collect();
            out.push_str(&format!(
                "{}property {:?} ({}) {{\n",
                pad,
                name,
                ps.join(", ")
            ));
            for s in stmts {
                out.push_str(&format_test_stmt(s, level + 1));
            }
            out.push_str(&format!("{}}}\n", pad));
        }
    }
    out
}

fn format_test_stmt(stmt: &TestStmt, level: usize) -> String {
    let pad = indent(level);
    match stmt {
        TestStmt::Let { name, ty, value, .. } => match ty {
            Some(t) => format!(
                "{}let {}: {} = {}\n",
                pad,
                name,
                t.display_name(),
                format_expr(value, level)
            ),
            None => format!("{}let {} = {}\n", pad, name, format_expr(value, level)),
        },
        TestStmt::Mock {
            effect,
            op,
            params,
            return_expr,
            ..
        } => {
            if params.is_empty() {
                format!(
                    "{}mock {}.{} => {}\n",
                    pad,
                    effect,
                    op,
                    format_expr(return_expr, level)
                )
            } else {
                format!(
                    "{}mock {}.{}({}) => {}\n",
                    pad,
                    effect,
                    op,
                    params.join(", "),
                    format_expr(return_expr, level)
                )
            }
        }
        TestStmt::Expect { expr, .. } => format!("{}expect {}\n", pad, format_expr(expr, level)),
        TestStmt::ExpectCalled {
            effect, op, times, ..
        } => match times {
            Some(t) => format!(
                "{}expect_called({}.{}, times: {})\n",
                pad,
                effect,
                op,
                format_expr(t, level)
            ),
            None => format!("{}expect_called({}.{})\n", pad, effect, op),
        },
        TestStmt::ExpectNotCalled { effect, op, .. } => {
            format!("{}expect_not_called({}.{})\n", pad, effect, op)
        }
        TestStmt::Expr { expr, .. } => format!("{}{}\n", pad, format_expr(expr, level)),
    }
}

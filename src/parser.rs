use crate::ast::*;
use crate::diagnostic::Diagnostic;
use crate::span::Span;
use crate::token::{Token, TokenKind};

const MAX_PARSE_DEPTH: usize = 64;

pub fn parse(tokens: &[Token]) -> (Option<ModuleFile>, Vec<Diagnostic>) {
    let mut parser = Parser {
        tokens,
        pos: 0,
        depth: 0,
        depth_error_emitted: false,
        diagnostics: Vec::new(),
    };
    let module = parser.parse_module();
    (module, parser.diagnostics)
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    depth: usize,
    depth_error_emitted: bool,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Parser<'a> {
    fn with_depth<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T, ()>) -> Result<T, ()> {
        if self.depth >= MAX_PARSE_DEPTH {
            if !self.depth_error_emitted {
                self.depth_error_emitted = true;
                self.diagnostics.push(
                    Diagnostic::error(
                        "E0104_MAX_NESTING_DEPTH",
                        self.current().span,
                        format!(
                            "Maximum syntax nesting depth ({}) exceeded.",
                            MAX_PARSE_DEPTH
                        ),
                    )
                    .with_fix("Reduce nesting depth of expressions, blocks, types, or patterns."),
                );
            }
            return Err(());
        }
        self.depth += 1;
        let res = f(self);
        self.depth -= 1;
        res
    }
    fn current(&self) -> &Token {
        self.tokens
            .get(self.pos)
            .unwrap_or_else(|| self.tokens.last().expect("tokens must end with Eof"))
    }

    fn peek_kind(&self, offset: usize) -> &TokenKind {
        self.tokens
            .get(self.pos + offset)
            .map(|t| &t.kind)
            .unwrap_or(&TokenKind::Eof)
    }

    fn at(&self, kind: &TokenKind) -> bool {
        &self.current().kind == kind
    }

    fn is_eof(&self) -> bool {
        matches!(self.current().kind, TokenKind::Eof)
    }

    fn advance(&mut self) -> Token {
        let tok = self.current().clone();
        if !self.is_eof() {
            self.pos += 1;
        }
        tok
    }

    fn eat(&mut self, kind: &TokenKind) -> bool {
        if self.at(kind) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, expected: TokenKind, label: &str) -> Result<Token, ()> {
        if self.current().kind == expected {
            Ok(self.advance())
        } else {
            let tok = self.current().clone();
            self.diagnostics.push(
                Diagnostic::error(
                    "E0101_SYNTAX",
                    tok.span,
                    format!("Expected {}, found `{:?}`.", label, tok.kind),
                )
                .with_expected_found(label, format!("{:?}", tok.kind)),
            );
            Err(())
        }
    }

    fn expect_ident(&mut self, label: &str) -> Result<(String, Span), ()> {
        let tok = self.current().clone();
        match tok.kind {
            TokenKind::Ident(name) => {
                self.advance();
                Ok((name, tok.span))
            }
            _ => {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E0101_SYNTAX",
                        tok.span,
                        format!("Expected {}, found `{:?}`.", label, tok.kind),
                    )
                    .with_expected_found(label, format!("{:?}", tok.kind)),
                );
                Err(())
            }
        }
    }

    fn expect_string(&mut self, label: &str) -> Result<(String, Span), ()> {
        let tok = self.current().clone();
        match tok.kind {
            TokenKind::StringLit(s) => {
                self.advance();
                Ok((s, tok.span))
            }
            _ => {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E0101_SYNTAX",
                        tok.span,
                        format!("Expected {}, found `{:?}`.", label, tok.kind),
                    )
                    .with_expected_found(label, format!("{:?}", tok.kind)),
                );
                Err(())
            }
        }
    }

    fn synchronize_top_level(&mut self) {
        while !self.is_eof() {
            match self.current().kind {
                TokenKind::Pub
                | TokenKind::Type
                | TokenKind::Effect
                | TokenKind::Fn
                | TokenKind::At
                | TokenKind::Import => break,
                _ => {
                    self.advance();
                }
            }
        }
    }

    fn parse_module(&mut self) -> Option<ModuleFile> {
        let (module_path, module_span) = if self.at(&TokenKind::Module) {
            let start = self.advance().span;
            let (path, end_span) = match self.parse_dotted_path() {
                Ok(p) => p,
                Err(()) => {
                    self.synchronize_top_level();
                    (vec!["unnamed".to_string()], start)
                }
            };
            (path, start.merge(end_span))
        } else {
            let span = self.current().span;
            self.diagnostics.push(
                Diagnostic::error(
                    "E0101_SYNTAX",
                    span,
                    "Every Tessera file must begin with a `module <path>` declaration.",
                )
                .with_fix("Add `module my.module` at the top of the file."),
            );
            (vec!["unnamed".to_string()], span)
        };

        let mut imports = Vec::new();
        while self.at(&TokenKind::Import) {
            if let Ok(imp) = self.parse_import() {
                imports.push(imp);
            } else {
                self.synchronize_top_level();
            }
        }

        let mut tiles = Vec::new();
        while !self.is_eof() {
            if let Ok(tile) = self.parse_tile() {
                tiles.push(tile);
            } else {
                self.synchronize_top_level();
                if !self.is_eof()
                    && !matches!(
                        self.current().kind,
                        TokenKind::Pub
                            | TokenKind::Type
                            | TokenKind::Effect
                            | TokenKind::Fn
                            | TokenKind::At
                    )
                {
                    self.advance();
                }
            }
        }

        Some(ModuleFile {
            module_path,
            module_span,
            imports,
            tiles,
        })
    }

    fn parse_dotted_path(&mut self) -> Result<(Vec<String>, Span), ()> {
        let (first, first_span) = self.expect_ident("module path segment")?;
        let mut parts = vec![first];
        let mut span = first_span;
        while self.at(&TokenKind::Dot) && matches!(self.peek_kind(1), TokenKind::Ident(_)) {
            self.advance();
            let (seg, seg_span) = self.expect_ident("path segment")?;
            parts.push(seg);
            span = span.merge(seg_span);
        }
        Ok((parts, span))
    }

    fn parse_import(&mut self) -> Result<ImportDecl, ()> {
        let start = self.expect(TokenKind::Import, "`import`")?.span;
        let (path, _) = self.parse_dotted_path()?;
        self.expect(TokenKind::Dot, "`.` before import list")?;
        if self.at(&TokenKind::Star) {
            let star_span = self.advance().span;
            self.diagnostics.push(
                Diagnostic::error(
                    "E0103_WILDCARD_IMPORT_FORBIDDEN",
                    star_span,
                    "Wildcard imports (`import foo.*`) are forbidden in Tessera.",
                )
                .with_fix("List imported symbols explicitly: `import foo.{ SymbolA, SymbolB }`."),
            );
            return Err(());
        }
        self.expect(TokenKind::LBrace, "`{`")?;
        let mut symbols = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.is_eof() {
            let (sym, _) = self.expect_ident("imported symbol")?;
            symbols.push(sym);
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        let end = self.expect(TokenKind::RBrace, "`}`")?.span;
        Ok(ImportDecl {
            path,
            symbols,
            span: start.merge(end),
        })
    }

    fn parse_tile(&mut self) -> Result<Tile, ()> {
        let start = self.current().span;
        let mut attrs = Vec::new();
        while self.at(&TokenKind::At) {
            let at_span = self.advance().span;
            let (name, _) = self.expect_ident("attribute name")?;
            let (value, val_span) = self.expect_string("attribute string value")?;
            attrs.push(Attribute {
                name,
                value,
                span: at_span.merge(val_span),
            });
        }
        let is_pub = self.eat(&TokenKind::Pub);
        let kind = match self.current().kind {
            TokenKind::Type => TileKind::Type(self.parse_type_tile()?),
            TokenKind::Effect => TileKind::Effect(self.parse_effect_tile()?),
            TokenKind::Fn => TileKind::Fn(self.parse_fn_tile()?),
            _ => {
                let tok = self.current().clone();
                self.diagnostics.push(Diagnostic::error(
                    "E0101_SYNTAX",
                    tok.span,
                    format!(
                        "Expected top-level tile (`type`, `effect`, or `fn`), found `{:?}`.",
                        tok.kind
                    ),
                ));
                return Err(());
            }
        };
        let end = match &kind {
            TileKind::Type(t) => t.span,
            TileKind::Effect(e) => e.span,
            TileKind::Fn(f) => f.span,
        };
        Ok(Tile {
            attrs,
            is_pub,
            kind,
            span: start.merge(end),
        })
    }

    fn parse_type_params(&mut self) -> Result<Vec<String>, ()> {
        let mut params = Vec::new();
        if self.eat(&TokenKind::Lt) {
            while !self.at(&TokenKind::Gt) && !self.is_eof() {
                let (name, _) = self.expect_ident("type parameter")?;
                params.push(name);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(TokenKind::Gt, "`>`")?;
        }
        Ok(params)
    }

    fn parse_type_tile(&mut self) -> Result<TypeTile, ()> {
        let start = self.expect(TokenKind::Type, "`type`")?.span;
        let (name, _) = self.expect_ident("type name")?;
        let type_params = self.parse_type_params()?;
        self.expect(TokenKind::Eq, "`=`")?;

        let (def, end) = match self.current().kind {
            TokenKind::Newtype => {
                self.advance();
                let base = self.parse_type_ref()?;
                let mut end = base.span;
                let refinement = if self.eat(&TokenKind::Where) {
                    let expr = self.parse_expr(true)?;
                    end = expr.span;
                    Some(expr)
                } else {
                    None
                };
                (TypeDef::Newtype { base, refinement }, end)
            }
            TokenKind::Record => {
                self.advance();
                self.expect(TokenKind::LBrace, "`{`")?;
                let fields = self.parse_field_list()?;
                let mut end = self.expect(TokenKind::RBrace, "`}`")?.span;
                let invariant = if self.eat(&TokenKind::Where) {
                    let expr = self.parse_expr(true)?;
                    end = expr.span;
                    Some(expr)
                } else {
                    None
                };
                (TypeDef::Record { fields, invariant }, end)
            }
            TokenKind::Enum => {
                self.advance();
                self.expect(TokenKind::LBrace, "`{`")?;
                let mut variants = Vec::new();
                while !self.at(&TokenKind::RBrace) && !self.is_eof() {
                    let (vname, vstart) = self.expect_ident("enum variant name")?;
                    let mut vend = vstart;
                    let mut fields = Vec::new();
                    if self.eat(&TokenKind::LParen) {
                        while !self.at(&TokenKind::RParen) && !self.is_eof() {
                            let (fname, fstart) = self.expect_ident("variant field name")?;
                            self.expect(TokenKind::Colon, "`:`")?;
                            let ty = self.parse_type_ref()?;
                            let fspan = fstart.merge(ty.span);
                            fields.push(FieldDecl {
                                name: fname,
                                ty,
                                span: fspan,
                            });
                            if !self.eat(&TokenKind::Comma) {
                                break;
                            }
                        }
                        vend = self.expect(TokenKind::RParen, "`)`")?.span;
                    }
                    variants.push(VariantDecl {
                        name: vname,
                        fields,
                        span: vstart.merge(vend),
                    });
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                let end = self.expect(TokenKind::RBrace, "`}`")?.span;
                (TypeDef::Enum { variants }, end)
            }
            _ => {
                let tok = self.current().clone();
                self.diagnostics.push(Diagnostic::error(
                    "E0101_SYNTAX",
                    tok.span,
                    format!(
                        "Expected `newtype`, `record`, or `enum` after `type {} =`, found `{:?}`.",
                        name, tok.kind
                    ),
                ));
                return Err(());
            }
        };

        Ok(TypeTile {
            name,
            type_params,
            def,
            span: start.merge(end),
        })
    }

    fn parse_field_list(&mut self) -> Result<Vec<FieldDecl>, ()> {
        let mut fields = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.is_eof() {
            let (fname, fstart) = self.expect_ident("field name")?;
            self.expect(TokenKind::Colon, "`:`")?;
            let ty = self.parse_type_ref()?;
            let span = fstart.merge(ty.span);
            fields.push(FieldDecl {
                name: fname,
                ty,
                span,
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        Ok(fields)
    }

    fn parse_effect_tile(&mut self) -> Result<EffectTile, ()> {
        let start = self.expect(TokenKind::Effect, "`effect`")?.span;
        let (name, _) = self.expect_ident("effect name")?;
        self.expect(TokenKind::LBrace, "`{`")?;
        let mut ops = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.is_eof() {
            let (op_name, op_start) = self.expect_ident("effect operation name")?;
            self.expect(TokenKind::LParen, "`(`")?;
            let params = self.parse_param_list()?;
            self.expect(TokenKind::RParen, "`)`")?;
            self.expect(TokenKind::Arrow, "`->`")?;
            let return_type = self.parse_type_ref()?;
            let op_span = op_start.merge(return_type.span);
            ops.push(EffectOpDecl {
                name: op_name,
                params,
                return_type,
                span: op_span,
            });
            self.eat(&TokenKind::Comma);
        }
        let end = self.expect(TokenKind::RBrace, "`}`")?.span;
        Ok(EffectTile {
            name,
            ops,
            span: start.merge(end),
        })
    }

    fn parse_fn_tile(&mut self) -> Result<FnTile, ()> {
        let start = self.expect(TokenKind::Fn, "`fn`")?.span;
        let (name, _) = self.expect_ident("function name")?;
        let type_params = self.parse_type_params()?;
        self.expect(TokenKind::LParen, "`(`")?;
        let params = self.parse_param_list()?;
        self.expect(TokenKind::RParen, "`)`")?;
        self.expect(TokenKind::Arrow, "`->`")?;
        let return_type = self.parse_type_ref()?;

        let uses = if self.eat(&TokenKind::Uses) {
            self.parse_uses_clause()?
        } else {
            Vec::new()
        };

        let requires = if self.eat(&TokenKind::Requires) {
            self.parse_predicate_block()?
        } else {
            Vec::new()
        };

        let ensures = if self.at(&TokenKind::Ensures) {
            Some(self.parse_ensures_clause()?)
        } else {
            None
        };

        let body = self.parse_block()?;
        let mut end = body.span;

        let tests = if self.eat(&TokenKind::Tests) {
            let (items, t_end) = self.parse_tests_block()?;
            end = t_end;
            items
        } else {
            Vec::new()
        };

        Ok(FnTile {
            name,
            type_params,
            params,
            return_type,
            uses,
            requires,
            ensures,
            body,
            tests,
            span: start.merge(end),
        })
    }

    fn parse_param_list(&mut self) -> Result<Vec<ParamDecl>, ()> {
        let mut params = Vec::new();
        while !self.at(&TokenKind::RParen) && !self.is_eof() {
            let (name, pstart) = self.expect_ident("parameter name")?;
            self.expect(TokenKind::Colon, "`:`")?;
            let ty = self.parse_type_ref()?;
            let mut pend = ty.span;
            let refinement = if self.eat(&TokenKind::Where) {
                let pred = self.parse_expr(true)?;
                pend = pred.span;
                Some(pred)
            } else {
                None
            };
            params.push(ParamDecl {
                name,
                ty,
                refinement,
                span: pstart.merge(pend),
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        Ok(params)
    }

    fn parse_uses_clause(&mut self) -> Result<Vec<EffectRef>, ()> {
        self.expect(TokenKind::LBracket, "`[`")?;
        let mut refs = Vec::new();
        while !self.at(&TokenKind::RBracket) && !self.is_eof() {
            let (effect, estart) = self.expect_ident("effect name")?;
            self.expect(TokenKind::Dot, "`.` in effect reference (e.g. `Db.get_order`)")?;
            let (op, eend) = if self.eat(&TokenKind::Star) {
                let s = self.tokens[self.pos - 1].span;
                (None, s)
            } else {
                let (op_name, ospan) = self.expect_ident("effect operation name or `*`")?;
                (Some(op_name), ospan)
            };
            refs.push(EffectRef {
                effect,
                op,
                span: estart.merge(eend),
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(TokenKind::RBracket, "`]`")?;
        Ok(refs)
    }

    fn parse_predicate_block(&mut self) -> Result<Vec<Expr>, ()> {
        self.expect(TokenKind::LBrace, "`{`")?;
        let mut preds = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.is_eof() {
            preds.push(self.parse_expr(true)?);
            self.eat(&TokenKind::Comma);
            self.eat(&TokenKind::Semi);
        }
        self.expect(TokenKind::RBrace, "`}`")?;
        Ok(preds)
    }

    fn parse_ensures_clause(&mut self) -> Result<EnsuresClause, ()> {
        let start = self.expect(TokenKind::Ensures, "`ensures`")?.span;
        self.expect(TokenKind::LParen, "`(`")?;
        let (result_binding, _) = self.expect_ident("result binding name")?;
        self.expect(TokenKind::RParen, "`)`")?;
        self.expect(TokenKind::LBrace, "`{`")?;
        let mut predicates = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.is_eof() {
            predicates.push(self.parse_expr(true)?);
            self.eat(&TokenKind::Comma);
            self.eat(&TokenKind::Semi);
        }
        let end = self.expect(TokenKind::RBrace, "`}`")?.span;
        Ok(EnsuresClause {
            result_binding,
            predicates,
            span: start.merge(end),
        })
    }

    fn parse_tests_block(&mut self) -> Result<(Vec<TestItem>, Span), ()> {
        self.expect(TokenKind::LBrace, "`{`")?;
        let mut items = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.is_eof() {
            if self.at(&TokenKind::Case) {
                let cstart = self.advance().span;
                let (name, _) = self.expect_string("test case name")?;
                let (stmts, cend) = self.parse_test_body()?;
                items.push(TestItem::Case {
                    name,
                    stmts,
                    span: cstart.merge(cend),
                });
            } else if self.at(&TokenKind::Property) {
                let pstart = self.advance().span;
                let (name, _) = self.expect_string("property test name")?;
                self.expect(TokenKind::LParen, "`(`")?;
                let params = self.parse_param_list()?;
                self.expect(TokenKind::RParen, "`)`")?;
                let (stmts, pend) = self.parse_test_body()?;
                items.push(TestItem::Property {
                    name,
                    params,
                    stmts,
                    span: pstart.merge(pend),
                });
            } else {
                let tok = self.current().clone();
                self.diagnostics.push(Diagnostic::error(
                    "E0101_SYNTAX",
                    tok.span,
                    format!("Expected `case` or `property` inside `tests`, found `{:?}`.", tok.kind),
                ));
                return Err(());
            }
        }
        let end = self.expect(TokenKind::RBrace, "`}`")?.span;
        Ok((items, end))
    }

    fn parse_test_body(&mut self) -> Result<(Vec<TestStmt>, Span), ()> {
        self.expect(TokenKind::LBrace, "`{`")?;
        let mut stmts = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.is_eof() {
            match self.current().kind {
                TokenKind::Let => {
                    let start = self.advance().span;
                    let (name, _) = self.expect_ident("variable name")?;
                    let ty = if self.eat(&TokenKind::Colon) {
                        Some(self.parse_type_ref()?)
                    } else {
                        None
                    };
                    self.expect(TokenKind::Eq, "`=`")?;
                    let value = self.parse_expr(true)?;
                    let span = start.merge(value.span);
                    self.eat(&TokenKind::Semi);
                    stmts.push(TestStmt::Let {
                        name,
                        ty,
                        value,
                        span,
                    });
                }
                TokenKind::Mock => {
                    let start = self.advance().span;
                    let (effect, _) = self.expect_ident("effect name")?;
                    self.expect(TokenKind::Dot, "`.`")?;
                    let (op, _) = self.expect_ident("effect operation name")?;
                    let mut params = Vec::new();
                    if self.eat(&TokenKind::LParen) {
                        while !self.at(&TokenKind::RParen) && !self.is_eof() {
                            let (p, _) = self.expect_ident("mock parameter")?;
                            params.push(p);
                            if !self.eat(&TokenKind::Comma) {
                                break;
                            }
                        }
                        self.expect(TokenKind::RParen, "`)`")?;
                    }
                    self.expect(TokenKind::FatArrow, "`=>`")?;
                    let return_expr = self.parse_expr(true)?;
                    let span = start.merge(return_expr.span);
                    self.eat(&TokenKind::Semi);
                    stmts.push(TestStmt::Mock {
                        effect,
                        op,
                        params,
                        return_expr,
                        span,
                    });
                }
                TokenKind::Expect => {
                    let start = self.advance().span;
                    let expr = self.parse_expr(true)?;
                    let span = start.merge(expr.span);
                    self.eat(&TokenKind::Semi);
                    stmts.push(TestStmt::Expect { expr, span });
                }
                TokenKind::ExpectCalled => {
                    let start = self.advance().span;
                    self.expect(TokenKind::LParen, "`(`")?;
                    let (effect, _) = self.expect_ident("effect name")?;
                    self.expect(TokenKind::Dot, "`.`")?;
                    let (op, _) = self.expect_ident("effect operation name")?;
                    let times = if self.eat(&TokenKind::Comma) {
                        let (arg_name, _) = self.expect_ident("`times`")?;
                        if arg_name != "times" {
                            self.diagnostics.push(Diagnostic::error(
                                "E0101_SYNTAX",
                                self.current().span,
                                format!("Expected `times:`, found `{}`.", arg_name),
                            ));
                        }
                        self.expect(TokenKind::Colon, "`:`")?;
                        Some(self.parse_expr(true)?)
                    } else {
                        None
                    };
                    let end = self.expect(TokenKind::RParen, "`)`")?.span;
                    self.eat(&TokenKind::Semi);
                    stmts.push(TestStmt::ExpectCalled {
                        effect,
                        op,
                        times,
                        span: start.merge(end),
                    });
                }
                TokenKind::ExpectNotCalled => {
                    let start = self.advance().span;
                    self.expect(TokenKind::LParen, "`(`")?;
                    let (effect, _) = self.expect_ident("effect name")?;
                    self.expect(TokenKind::Dot, "`.`")?;
                    let (op, _) = self.expect_ident("effect operation name")?;
                    let end = self.expect(TokenKind::RParen, "`)`")?.span;
                    self.eat(&TokenKind::Semi);
                    stmts.push(TestStmt::ExpectNotCalled {
                        effect,
                        op,
                        span: start.merge(end),
                    });
                }
                _ => {
                    let expr = self.parse_expr(true)?;
                    let span = expr.span;
                    self.eat(&TokenKind::Semi);
                    stmts.push(TestStmt::Expr { expr, span });
                }
            }
        }
        let end = self.expect(TokenKind::RBrace, "`}`")?.span;
        Ok((stmts, end))
    }

    fn parse_type_ref(&mut self) -> Result<TypeRef, ()> {
        self.with_depth(|p| p.parse_type_ref_inner())
    }

    fn parse_type_ref_inner(&mut self) -> Result<TypeRef, ()> {
        let (name, start) = self.expect_ident("type name")?;
        let mut end = start;
        let mut args = Vec::new();
        if name == "Fn" && self.eat(&TokenKind::LParen) {
            while !self.at(&TokenKind::RParen) && !self.is_eof() {
                args.push(self.parse_type_ref()?);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(TokenKind::RParen, "`)`")?;
            self.expect(TokenKind::Arrow, "`->`")?;
            let ret = self.parse_type_ref()?;
            end = ret.span;
            args.push(ret);
        } else if self.eat(&TokenKind::Lt) {
            while !self.at(&TokenKind::Gt) && !self.is_eof() {
                args.push(self.parse_type_ref()?);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            end = self.expect(TokenKind::Gt, "`>`")?.span;
        }
        Ok(TypeRef {
            name,
            args,
            span: start.merge(end),
        })
    }

    fn parse_block(&mut self) -> Result<Block, ()> {
        self.with_depth(|p| p.parse_block_inner())
    }

    fn parse_block_inner(&mut self) -> Result<Block, ()> {
        let start = self.expect(TokenKind::LBrace, "`{`")?.span;
        let mut stmts = Vec::new();
        let mut tail = None;
        while !self.at(&TokenKind::RBrace) && !self.is_eof() {
            match self.current().kind {
                TokenKind::Let => {
                    let lstart = self.advance().span;
                    let (name, _) = self.expect_ident("variable name")?;
                    let ty = if self.eat(&TokenKind::Colon) {
                        Some(self.parse_type_ref()?)
                    } else {
                        None
                    };
                    self.expect(TokenKind::Eq, "`=`")?;
                    let value = self.parse_expr(true)?;
                    let span = lstart.merge(value.span);
                    self.eat(&TokenKind::Semi);
                    stmts.push(Stmt::Let {
                        name,
                        ty,
                        value,
                        span,
                    });
                }
                TokenKind::Return => {
                    let rstart = self.advance().span;
                    if self.at(&TokenKind::RBrace) || self.eat(&TokenKind::Semi) {
                        stmts.push(Stmt::Return {
                            value: None,
                            span: rstart,
                        });
                    } else {
                        let value = self.parse_expr(true)?;
                        let span = rstart.merge(value.span);
                        self.eat(&TokenKind::Semi);
                        stmts.push(Stmt::Return {
                            value: Some(value),
                            span,
                        });
                    }
                }
                TokenKind::For => {
                    let fstart = self.advance().span;
                    let (var, _) = self.expect_ident("loop variable")?;
                    self.expect(TokenKind::In, "`in`")?;
                    let iter = self.parse_expr(false)?;
                    let body = self.parse_block()?;
                    let span = fstart.merge(body.span);
                    stmts.push(Stmt::For {
                        var,
                        iter,
                        body,
                        span,
                    });
                }
                _ => {
                    let expr = self.parse_expr(true)?;
                    let had_semi = self.eat(&TokenKind::Semi);
                    if !had_semi && self.at(&TokenKind::RBrace) {
                        tail = Some(Box::new(expr));
                        break;
                    } else {
                        let span = expr.span;
                        stmts.push(Stmt::Expr { expr, span });
                    }
                }
            }
        }
        let end = self.expect(TokenKind::RBrace, "`}`")?.span;
        Ok(Block {
            stmts,
            tail,
            span: start.merge(end),
        })
    }

    // Precedence climbing expression parser:
    // or -> and -> equality -> comparison -> term -> factor -> unary -> postfix -> primary
    fn parse_expr(&mut self, allow_record_lit: bool) -> Result<Expr, ()> {
        self.with_depth(|p| p.parse_or(allow_record_lit))
    }

    fn parse_or(&mut self, allow_record_lit: bool) -> Result<Expr, ()> {
        let mut left = self.parse_and(allow_record_lit)?;
        while self.eat(&TokenKind::Or) {
            let right = self.parse_and(allow_record_lit)?;
            let span = left.span.merge(right.span);
            left = Expr {
                kind: ExprKind::Binary {
                    op: BinaryOp::Or,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                span,
            };
        }
        Ok(left)
    }

    fn parse_and(&mut self, allow_record_lit: bool) -> Result<Expr, ()> {
        let mut left = self.parse_equality(allow_record_lit)?;
        while self.eat(&TokenKind::And) {
            let right = self.parse_equality(allow_record_lit)?;
            let span = left.span.merge(right.span);
            left = Expr {
                kind: ExprKind::Binary {
                    op: BinaryOp::And,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                span,
            };
        }
        Ok(left)
    }

    fn parse_equality(&mut self, allow_record_lit: bool) -> Result<Expr, ()> {
        let mut left = self.parse_comparison(allow_record_lit)?;
        loop {
            let op = match self.current().kind {
                TokenKind::EqEq => BinaryOp::Eq,
                TokenKind::BangEq => BinaryOp::Ne,
                _ => break,
            };
            self.advance();
            let right = self.parse_comparison(allow_record_lit)?;
            let span = left.span.merge(right.span);
            left = Expr {
                kind: ExprKind::Binary {
                    op,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                span,
            };
        }
        Ok(left)
    }

    fn parse_comparison(&mut self, allow_record_lit: bool) -> Result<Expr, ()> {
        let mut left = self.parse_term(allow_record_lit)?;
        loop {
            let op = match self.current().kind {
                TokenKind::Lt => BinaryOp::Lt,
                TokenKind::LtEq => BinaryOp::Le,
                TokenKind::Gt => BinaryOp::Gt,
                TokenKind::GtEq => BinaryOp::Ge,
                _ => break,
            };
            self.advance();
            let right = self.parse_term(allow_record_lit)?;
            let span = left.span.merge(right.span);
            left = Expr {
                kind: ExprKind::Binary {
                    op,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                span,
            };
        }
        Ok(left)
    }

    fn parse_term(&mut self, allow_record_lit: bool) -> Result<Expr, ()> {
        let mut left = self.parse_factor(allow_record_lit)?;
        loop {
            let op = match self.current().kind {
                TokenKind::Plus => BinaryOp::Add,
                TokenKind::Minus => BinaryOp::Sub,
                _ => break,
            };
            self.advance();
            let right = self.parse_factor(allow_record_lit)?;
            let span = left.span.merge(right.span);
            left = Expr {
                kind: ExprKind::Binary {
                    op,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                span,
            };
        }
        Ok(left)
    }

    fn parse_factor(&mut self, allow_record_lit: bool) -> Result<Expr, ()> {
        let mut left = self.parse_unary(allow_record_lit)?;
        loop {
            let op = match self.current().kind {
                TokenKind::Star => BinaryOp::Mul,
                TokenKind::Slash => BinaryOp::Div,
                TokenKind::Percent => BinaryOp::Mod,
                _ => break,
            };
            self.advance();
            let right = self.parse_unary(allow_record_lit)?;
            let span = left.span.merge(right.span);
            left = Expr {
                kind: ExprKind::Binary {
                    op,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                span,
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self, allow_record_lit: bool) -> Result<Expr, ()> {
        match self.current().kind {
            TokenKind::Minus => self.with_depth(|p| {
                let start = p.advance().span;
                let expr = p.parse_unary(allow_record_lit)?;
                let span = start.merge(expr.span);
                Ok(Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Neg,
                        expr: Box::new(expr),
                    },
                    span,
                })
            }),
            TokenKind::Not => self.with_depth(|p| {
                let start = p.advance().span;
                let expr = p.parse_unary(allow_record_lit)?;
                let span = start.merge(expr.span);
                Ok(Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Not,
                        expr: Box::new(expr),
                    },
                    span,
                })
            }),
            _ => self.parse_postfix(allow_record_lit),
        }
    }

    fn parse_postfix(&mut self, allow_record_lit: bool) -> Result<Expr, ()> {
        let mut expr = self.parse_primary(allow_record_lit)?;
        loop {
            if self.eat(&TokenKind::Dot) {
                let (field, fspan) = self.expect_ident("field or operation name")?;
                let span = expr.span.merge(fspan);
                expr = Expr {
                    kind: ExprKind::FieldAccess {
                        target: Box::new(expr),
                        field,
                    },
                    span,
                };
            } else if self.eat(&TokenKind::LParen) {
                let args = self.parse_call_args()?;
                let end = self.expect(TokenKind::RParen, "`)`")?.span;
                let span = expr.span.merge(end);
                expr = Expr {
                    kind: ExprKind::Call {
                        callee: Box::new(expr),
                        args,
                    },
                    span,
                };
            } else if self.eat(&TokenKind::Question) {
                let qspan = self.tokens[self.pos - 1].span;
                let span = expr.span.merge(qspan);
                expr = Expr {
                    kind: ExprKind::Try(Box::new(expr)),
                    span,
                };
            } else if allow_record_lit && self.eat(&TokenKind::With) {
                self.expect(TokenKind::LBrace, "`{` after `with`")?;
                let updates = self.parse_record_field_inits()?;
                let end = self.expect(TokenKind::RBrace, "`}`")?.span;
                let span = expr.span.merge(end);
                expr = Expr {
                    kind: ExprKind::RecordUpdate {
                        base: Box::new(expr),
                        updates,
                    },
                    span,
                };
            } else {
                break;
            }
        }
        Ok(expr)
    }

    fn parse_call_args(&mut self) -> Result<Vec<CallArg>, ()> {
        let mut args = Vec::new();
        while !self.at(&TokenKind::RParen) && !self.is_eof() {
            let start = self.current().span;
            if matches!(self.current().kind, TokenKind::Ident(_))
                && matches!(self.peek_kind(1), TokenKind::Colon)
            {
                let (name, _) = self.expect_ident("argument name")?;
                self.expect(TokenKind::Colon, "`:`")?;
                let value = self.parse_expr(true)?;
                let span = start.merge(value.span);
                args.push(CallArg {
                    name: Some(name),
                    value,
                    span,
                });
            } else {
                let value = self.parse_expr(true)?;
                let span = value.span;
                args.push(CallArg {
                    name: None,
                    value,
                    span,
                });
            }
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        Ok(args)
    }

    fn parse_record_field_inits(&mut self) -> Result<Vec<(String, Expr, Span)>, ()> {
        let mut fields = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.is_eof() {
            let (fname, fstart) = self.expect_ident("field name")?;
            self.expect(TokenKind::Colon, "`:`")?;
            let value = self.parse_expr(true)?;
            let span = fstart.merge(value.span);
            fields.push((fname, value, span));
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        Ok(fields)
    }

    fn parse_primary(&mut self, allow_record_lit: bool) -> Result<Expr, ()> {
        let tok = self.current().clone();
        match tok.kind {
            TokenKind::IntLit(v) => {
                self.advance();
                Ok(Expr {
                    kind: ExprKind::IntLit(v),
                    span: tok.span,
                })
            }
            TokenKind::FloatLit(v) => {
                self.advance();
                Ok(Expr {
                    kind: ExprKind::FloatLit(v),
                    span: tok.span,
                })
            }
            TokenKind::True => {
                self.advance();
                Ok(Expr {
                    kind: ExprKind::BoolLit(true),
                    span: tok.span,
                })
            }
            TokenKind::False => {
                self.advance();
                Ok(Expr {
                    kind: ExprKind::BoolLit(false),
                    span: tok.span,
                })
            }
            TokenKind::StringLit(s) => {
                self.advance();
                Ok(Expr {
                    kind: ExprKind::StringLit(s),
                    span: tok.span,
                })
            }
            TokenKind::LParen => {
                self.advance();
                if self.eat(&TokenKind::RParen) {
                    let end = self.tokens[self.pos - 1].span;
                    return Ok(Expr {
                        kind: ExprKind::UnitLit,
                        span: tok.span.merge(end),
                    });
                }
                let inner = self.parse_expr(true)?;
                let end = self.expect(TokenKind::RParen, "`)`")?.span;
                Ok(Expr {
                    kind: inner.kind,
                    span: tok.span.merge(end),
                })
            }
            TokenKind::LBracket => {
                self.advance();
                let mut elems = Vec::new();
                while !self.at(&TokenKind::RBracket) && !self.is_eof() {
                    elems.push(self.parse_expr(true)?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                let end = self.expect(TokenKind::RBracket, "`]`")?.span;
                Ok(Expr {
                    kind: ExprKind::ListLit(elems),
                    span: tok.span.merge(end),
                })
            }
            TokenKind::Fn => self.parse_lambda_expr(),
            TokenKind::If => self.parse_if_expr(),
            TokenKind::Match => self.parse_match_expr(),
            TokenKind::Parallel => {
                self.advance();
                self.expect(TokenKind::LBrace, "`{` after `parallel`")?;
                let branches = self.parse_record_field_inits()?;
                let end = self.expect(TokenKind::RBrace, "`}`")?.span;
                Ok(Expr {
                    kind: ExprKind::Parallel { branches },
                    span: tok.span.merge(end),
                })
            }
            TokenKind::Todo => {
                self.advance();
                if self.eat(&TokenKind::LParen) {
                    let msg = if self.at(&TokenKind::RParen) {
                        None
                    } else {
                        let (m, _) = self.expect_string("todo message")?;
                        Some(m)
                    };
                    let end = self.expect(TokenKind::RParen, "`)`")?.span;
                    Ok(Expr {
                        kind: ExprKind::Todo(msg),
                        span: tok.span.merge(end),
                    })
                } else {
                    Ok(Expr {
                        kind: ExprKind::Todo(None),
                        span: tok.span,
                    })
                }
            }
            TokenKind::LBrace => {
                let blk = self.parse_block()?;
                let span = blk.span;
                Ok(Expr {
                    kind: ExprKind::Block(blk),
                    span,
                })
            }
            TokenKind::Return => {
                self.advance();
                if self.at(&TokenKind::RBrace)
                    || self.at(&TokenKind::Comma)
                    || self.at(&TokenKind::Semi)
                {
                    Ok(Expr {
                        kind: ExprKind::Return(None),
                        span: tok.span,
                    })
                } else {
                    let val = self.parse_expr(true)?;
                    let span = tok.span.merge(val.span);
                    Ok(Expr {
                        kind: ExprKind::Return(Some(Box::new(val))),
                        span,
                    })
                }
            }
            TokenKind::Ident(name) => {
                self.advance();
                let starts_upper = name.chars().next().is_some_and(|c| c.is_ascii_uppercase());
                if allow_record_lit && starts_upper && self.at(&TokenKind::LBrace) {
                    self.advance();
                    let fields = self.parse_record_field_inits()?;
                    let end = self.expect(TokenKind::RBrace, "`}`")?.span;
                    Ok(Expr {
                        kind: ExprKind::RecordLit {
                            type_name: name,
                            type_args: Vec::new(),
                            fields,
                        },
                        span: tok.span.merge(end),
                    })
                } else if allow_record_lit && starts_upper && self.at(&TokenKind::Lt) {
                    // Speculatively check for generic record literal: `Page<Order> { ... }`
                    let saved_pos = self.pos;
                    let saved_diags = self.diagnostics.len();
                    if let Ok(type_args) = self.try_parse_generic_record_args() {
                        if self.at(&TokenKind::LBrace) {
                            self.advance();
                            let fields = self.parse_record_field_inits()?;
                            let end = self.expect(TokenKind::RBrace, "`}`")?.span;
                            return Ok(Expr {
                                kind: ExprKind::RecordLit {
                                    type_name: name,
                                    type_args,
                                    fields,
                                },
                                span: tok.span.merge(end),
                            });
                        }
                    }
                    self.pos = saved_pos;
                    self.diagnostics.truncate(saved_diags);
                    Ok(Expr {
                        kind: ExprKind::Ident(name),
                        span: tok.span,
                    })
                } else {
                    Ok(Expr {
                        kind: ExprKind::Ident(name),
                        span: tok.span,
                    })
                }
            }
            _ => {
                self.diagnostics.push(Diagnostic::error(
                    "E0101_SYNTAX",
                    tok.span,
                    format!("Expected expression, found `{:?}`.", tok.kind),
                ));
                Err(())
            }
        }
    }

    fn try_parse_generic_record_args(&mut self) -> Result<Vec<TypeRef>, ()> {
        self.expect(TokenKind::Lt, "`<`")?;
        let mut args = Vec::new();
        while !self.at(&TokenKind::Gt) && !self.is_eof() {
            args.push(self.parse_type_ref()?);
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(TokenKind::Gt, "`>`")?;
        Ok(args)
    }

    fn parse_lambda_expr(&mut self) -> Result<Expr, ()> {
        let start = self.expect(TokenKind::Fn, "`fn`")?.span;
        self.expect(TokenKind::LParen, "`(` for lambda parameters")?;
        let mut params = Vec::new();
        while !self.at(&TokenKind::RParen) && !self.is_eof() {
            let (pname, pstart) = self.expect_ident("lambda parameter name")?;
            let mut pend = pstart;
            let ty = if self.eat(&TokenKind::Colon) {
                let tr = self.parse_type_ref()?;
                pend = tr.span;
                Some(tr)
            } else {
                None
            };
            params.push(LambdaParam {
                name: pname,
                ty,
                span: pstart.merge(pend),
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(TokenKind::RParen, "`)`")?;
        let return_type = if self.eat(&TokenKind::Arrow) {
            Some(self.parse_type_ref()?)
        } else {
            None
        };
        let body = if self.eat(&TokenKind::FatArrow) {
            self.parse_expr(true)?
        } else {
            let blk = self.parse_block()?;
            let bspan = blk.span;
            Expr {
                kind: ExprKind::Block(blk),
                span: bspan,
            }
        };
        let end = body.span;
        Ok(Expr {
            kind: ExprKind::Lambda {
                params,
                return_type,
                body: Box::new(body),
            },
            span: start.merge(end),
        })
    }

    fn parse_if_expr(&mut self) -> Result<Expr, ()> {
        self.with_depth(|p| p.parse_if_expr_inner())
    }

    fn parse_if_expr_inner(&mut self) -> Result<Expr, ()> {
        let start = self.expect(TokenKind::If, "`if`")?.span;
        let cond = self.parse_expr(false)?;
        let then_block = self.parse_block()?;
        let mut end = then_block.span;
        let else_branch = if self.eat(&TokenKind::Else) {
            if self.at(&TokenKind::If) {
                let e = self.parse_if_expr()?;
                end = e.span;
                Some(Box::new(e))
            } else {
                let blk = self.parse_block()?;
                end = blk.span;
                let bspan = blk.span;
                Some(Box::new(Expr {
                    kind: ExprKind::Block(blk),
                    span: bspan,
                }))
            }
        } else {
            None
        };
        Ok(Expr {
            kind: ExprKind::If {
                cond: Box::new(cond),
                then_block,
                else_branch,
            },
            span: start.merge(end),
        })
    }

    fn parse_match_expr(&mut self) -> Result<Expr, ()> {
        let start = self.expect(TokenKind::Match, "`match`")?.span;
        let scrutinee = self.parse_expr(false)?;
        self.expect(TokenKind::LBrace, "`{`")?;
        let mut arms = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.is_eof() {
            let pattern = self.parse_pattern()?;
            let pstart = pattern_span(&pattern);
            self.expect(TokenKind::FatArrow, "`=>`")?;
            let body = self.parse_expr(true)?;
            let arm_span = pstart.merge(body.span);
            arms.push(MatchArm {
                pattern,
                body,
                span: arm_span,
            });
            self.eat(&TokenKind::Comma);
        }
        let end = self.expect(TokenKind::RBrace, "`}`")?.span;
        Ok(Expr {
            kind: ExprKind::Match {
                scrutinee: Box::new(scrutinee),
                arms,
            },
            span: start.merge(end),
        })
    }

    fn parse_pattern(&mut self) -> Result<Pattern, ()> {
        self.with_depth(|p| p.parse_pattern_inner())
    }

    fn parse_pattern_inner(&mut self) -> Result<Pattern, ()> {
        let tok = self.current().clone();
        match tok.kind {
            TokenKind::IntLit(v) => {
                self.advance();
                Ok(Pattern::IntLit(v, tok.span))
            }
            TokenKind::Minus => {
                self.advance();
                if let TokenKind::IntLit(v) = self.current().kind {
                    let s = self.advance().span;
                    Ok(Pattern::IntLit(-v, tok.span.merge(s)))
                } else {
                    self.diagnostics.push(Diagnostic::error(
                        "E0101_SYNTAX",
                        tok.span,
                        "Expected integer literal after `-` in pattern.",
                    ));
                    Err(())
                }
            }
            TokenKind::True => {
                self.advance();
                Ok(Pattern::BoolLit(true, tok.span))
            }
            TokenKind::False => {
                self.advance();
                Ok(Pattern::BoolLit(false, tok.span))
            }
            TokenKind::StringLit(s) => {
                self.advance();
                Ok(Pattern::StringLit(s, tok.span))
            }
            TokenKind::LParen => {
                self.advance();
                let end = self.expect(TokenKind::RParen, "`)` for unit pattern")?.span;
                Ok(Pattern::Unit(tok.span.merge(end)))
            }
            TokenKind::Ident(name) => {
                self.advance();
                if name == "_" {
                    return Ok(Pattern::Wildcard(tok.span));
                }
                let mut path = vec![name.clone()];
                let mut span = tok.span;
                while self.eat(&TokenKind::Dot) {
                    let (seg, seg_span) = self.expect_ident("variant name")?;
                    path.push(seg);
                    span = span.merge(seg_span);
                }
                let is_builtin_variant =
                    path.len() == 1 && matches!(name.as_str(), "Ok" | "Err" | "Some" | "None");
                let starts_upper = name.chars().next().is_some_and(|c| c.is_ascii_uppercase());
                if path.len() > 1 || self.at(&TokenKind::LParen) || is_builtin_variant || starts_upper
                {
                    let mut args = Vec::new();
                    if self.eat(&TokenKind::LParen) {
                        while !self.at(&TokenKind::RParen) && !self.is_eof() {
                            let astart = self.current().span;
                            if matches!(self.current().kind, TokenKind::Ident(_))
                                && matches!(self.peek_kind(1), TokenKind::Colon)
                            {
                                let (aname, _) = self.expect_ident("field name")?;
                                self.expect(TokenKind::Colon, "`:`")?;
                                let pat = self.parse_pattern()?;
                                let aspan = astart.merge(pattern_span(&pat));
                                args.push(PatternArg {
                                    name: Some(aname),
                                    pattern: pat,
                                    span: aspan,
                                });
                            } else {
                                let pat = self.parse_pattern()?;
                                let aspan = pattern_span(&pat);
                                args.push(PatternArg {
                                    name: None,
                                    pattern: pat,
                                    span: aspan,
                                });
                            }
                            if !self.eat(&TokenKind::Comma) {
                                break;
                            }
                        }
                        let end = self.expect(TokenKind::RParen, "`)`")?.span;
                        span = span.merge(end);
                    }
                    Ok(Pattern::Variant { path, args, span })
                } else {
                    Ok(Pattern::Ident(name, tok.span))
                }
            }
            _ => {
                self.diagnostics.push(Diagnostic::error(
                    "E0101_SYNTAX",
                    tok.span,
                    format!("Expected match pattern, found `{:?}`.", tok.kind),
                ));
                Err(())
            }
        }
    }
}

pub fn pattern_span(p: &Pattern) -> Span {
    match p {
        Pattern::Wildcard(s)
        | Pattern::Ident(_, s)
        | Pattern::IntLit(_, s)
        | Pattern::BoolLit(_, s)
        | Pattern::StringLit(_, s)
        | Pattern::Unit(s)
        | Pattern::Variant { span: s, .. } => *s,
    }
}

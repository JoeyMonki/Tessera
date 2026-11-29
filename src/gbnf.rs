/// Export Tessera's unambiguous LL(1) grammar in GGML GBNF format for Constrained Decoding
/// (directly usable with llama.cpp, vLLM, Outlines, Guidance, etc. to guarantee 0% syntax errors).
pub fn export_gbnf() -> &'static str {
    r#"# Tessera v1.0 Constrained Decoding Grammar (GGML GBNF)
# Guarantees 100% syntactically valid Tessera output at LLM sampling time.

root         ::= ws module-decl (ws1 import-decl)* (ws1 tile)* ws

module-decl  ::= "module" ws1 dotted-path
import-decl  ::= "import" ws1 dotted-path ".{" ws ident-list ws "}"

tile         ::= attr* ("pub" ws1)? (type-tile | effect-tile | fn-tile)
attr         ::= "@" ident ws1 string-lit ws

type-tile    ::= "type" ws1 type-ident (type-params ws1 | ws) "=" ws type-def
type-def     ::= "newtype" ws1 type-ref (ws1 "where" ws1 expr)?
               | "record" ws "{" ws field-list? ws "}" (ws "where" ws1 expr)?
               | "enum" ws "{" ws variant-list? ws "}"

field-list   ::= field-decl (ws "," ws field-decl)* (ws ",")?
field-decl   ::= ident ws ":" ws type-ref

variant-list ::= variant-decl (ws "," ws variant-decl)* (ws ",")?
variant-decl ::= type-ident ("(" ws field-list? ws ")")?

effect-tile  ::= "effect" ws1 type-ident ws "{" ws (effect-op ((ws "," ws | ws1) effect-op)* (ws ",")?)? ws "}"
effect-op    ::= ident "(" ws param-list? ws ")" ws "->" ws type-ref

fn-tile      ::= "fn" ws1 ident type-params? "(" ws param-list? ws ")" ws "->" ws type-ref
                 uses-clause? requires-clause? ensures-clause? ws block tests-block?

param-list   ::= param-decl (ws "," ws param-decl)* (ws ",")?
param-decl   ::= ident ws ":" ws type-ref (ws1 "where" ws1 expr)?

uses-clause     ::= ws1 "uses" ws "[" ws effect-ref (ws "," ws effect-ref)* (ws ",")? ws "]"
effect-ref      ::= type-ident "." (ident | "*")
requires-clause ::= ws1 "requires" ws "{" ws expr (ws1 expr)* ws "}"
ensures-clause  ::= ws1 "ensures" "(" ws ident ws ")" ws "{" ws expr (ws1 expr)* ws "}"

block        ::= "{" ws (stmt (ws1 stmt)* (ws1 "return")? | "return")? ws "}"
stmt         ::= let-stmt | return-stmt | for-stmt | expr
let-stmt     ::= "let" ws1 ident (ws ":" ws type-ref ws1 | ws) "=" ws expr
return-stmt  ::= "return" ws1 expr
for-stmt     ::= "for" ws1 ident ws1 "in" ws1 cond-expr ws block

expr         ::= or-expr
or-expr      ::= and-expr (ws1 "or" ws1 and-expr)*
and-expr     ::= eq-expr (ws1 "and" ws1 eq-expr)*
eq-expr      ::= cmp-expr (ws ("==" | "!=") ws cmp-expr)*
cmp-expr     ::= term-expr (ws ("<=" | ">=" | "<" | ">") ws term-expr)*
term-expr    ::= factor-expr (ws ("+" | "-") ws factor-expr)*
factor-expr  ::= unary-expr (ws ("*" | "/" | "%") ws unary-expr)*
unary-expr   ::= ("-" ws | "not" ws1) unary-expr | todo-expr | postfix-expr

postfix-expr ::= primary-expr (
                   "." ident
                 | "." type-ident
                 | "(" ws call-args? ws ")"
                 | "?"
                 | ws1 "with" ws "{" ws field-inits? ws "}"
                 )*

cond-expr         ::= cond-or-expr
cond-or-expr      ::= cond-and-expr (ws1 "or" ws1 cond-and-expr)*
cond-and-expr     ::= cond-eq-expr (ws1 "and" ws1 cond-eq-expr)*
cond-eq-expr      ::= cond-cmp-expr (ws ("==" | "!=") ws cond-cmp-expr)*
cond-cmp-expr     ::= cond-term-expr (ws ("<=" | ">=" | "<" | ">") ws cond-term-expr)*
cond-term-expr    ::= cond-factor-expr (ws ("+" | "-") ws cond-factor-expr)*
cond-factor-expr  ::= cond-unary-expr (ws ("*" | "/" | "%") ws cond-unary-expr)*
cond-unary-expr   ::= ("-" ws | "not" ws1) cond-unary-expr | todo-expr | cond-postfix-expr
cond-postfix-expr ::= cond-primary-expr (
                        "." ident
                      | "." type-ident
                      | "(" ws call-args? ws ")"
                      | "?"
                      )*
cond-primary-expr ::= float-lit
                    | int-lit
                    | bool-lit
                    | string-lit
                    | "()"
                    | "(" ws expr ws ")"
                    | "[" ws (expr (ws "," ws expr)* (ws ",")?)? ws "]"
                    | lambda-expr
                    | if-expr
                    | match-expr
                    | parallel-expr
                    | ident
                    | type-ident

call-args    ::= call-arg (ws "," ws call-arg)* (ws ",")?
call-arg     ::= (ident ws ":" ws)? expr

field-inits  ::= field-init (ws "," ws field-init)* (ws ",")?
field-init   ::= ident ws ":" ws expr

primary-expr ::= float-lit
               | int-lit
               | bool-lit
               | string-lit
               | "()"
               | "(" ws expr ws ")"
               | "[" ws (expr (ws "," ws expr)* (ws ",")?)? ws "]"
               | lambda-expr
               | if-expr
               | match-expr
               | parallel-expr
               | "return" ws1 expr
               | block
               | type-ident ("<" ws type-ref (ws "," ws type-ref)* ws ">")? ws "{" ws field-inits? ws "}"
               | ident
               | type-ident

lambda-expr  ::= "fn" "(" ws lambda-params? ws ")" (ws "->" ws type-ref (ws1 "=>" ws expr | ws block) | ws "=>" ws expr | ws block)
lambda-params::= lambda-param (ws "," ws lambda-param)* (ws ",")?
lambda-param ::= ident (ws ":" ws type-ref)?

if-expr      ::= "if" ws1 cond-expr ws block (ws "else" (ws1 if-expr | ws block))?
match-expr   ::= "match" ws1 cond-expr ws "{" ws match-arm (ws "," ws match-arm)* (ws ",")? ws "}"
match-arm    ::= pattern ws "=>" ws expr
parallel-expr::= "parallel" ws "{" ws field-inits? ws "}"
todo-expr    ::= "todo" ("(" ws string-lit? ws ")")?

pattern      ::= "_"
               | "()"
               | bool-lit
               | "-"? int-lit
               | string-lit
               | type-ident ("." type-ident)* ("(" ws pat-args? ws ")")?
               | ident

pat-args     ::= pat-arg (ws "," ws pat-arg)* (ws ",")?
pat-arg      ::= (ident ws ":" ws)? pattern

tests-block  ::= ws "tests" ws "{" ws ((case-item | prop-item) (ws (case-item | prop-item))*)? ws "}"
case-item    ::= "case" ws1 string-lit ws "{" ws (test-stmt (ws1 test-stmt)*)? ws "}"
prop-item    ::= "property" ws1 string-lit ws "(" ws param-list? ws ")" ws "{" ws (test-stmt (ws1 test-stmt)*)? ws "}"
test-stmt    ::= let-stmt
               | "mock" ws1 type-ident "." ident ("(" ws ident-list? ws ")")? ws "=>" ws expr
               | "expect_called" ws "(" ws type-ident "." ident (ws "," ws "times" ws ":" ws expr)? ws ")"
               | "expect_not_called" ws "(" ws type-ident "." ident ws ")"
               | "expect" ws1 expr
               | expr

type-params  ::= "<" ws type-ident (ws "," ws type-ident)* ws ">"
type-ref     ::= "Fn" "(" ws (type-ref (ws "," ws type-ref)* (ws ",")?)? ws ")" ws "->" ws type-ref
               | type-ident ("<" ws type-ref (ws "," ws type-ref)* ws ">")?
dotted-path  ::= ident ("." ident)*
ident-list   ::= (ident | type-ident) (ws "," ws (ident | type-ident))* (ws ",")?

ident        ::= [a-z_][a-zA-Z0-9_]*
type-ident   ::= [A-Z][a-zA-Z0-9_]*
int-lit      ::= [0-9][0-9_]*
float-lit    ::= [0-9][0-9_]* "." [0-9][0-9_]*
bool-lit     ::= "true" | "false"
string-lit   ::= "\"" ([^"\\\n\r] | "\\" ["\\nrt])* "\""
line-comment ::= "//" [^\n]*
block-comment::= "/*" ([^*] | "*" [^/])* "*/"
ws-item      ::= [ \t\r\n] | line-comment | block-comment
ws           ::= ws-item*
ws1          ::= ws-item+
"#
}

/// Export concise EBNF summary for documentation / human reading.
pub fn export_ebnf() -> &'static str {
    r#"File            := ModuleDecl ImportDecl* Tile*
ModuleDecl      := "module" Path
ImportDecl      := "import" Path "." "{" Ident ("," Ident)* ","? "}"
Tile            := Attr* "pub"? (TypeTile | EffectTile | FnTile)
Attr            := "@" Ident StringLit
TypeTile        := "type" TypeIdent TypeParams? "=" (NewtypeDef | RecordDef | EnumDef)
NewtypeDef      := "newtype" TypeRef ("where" Expr)?
RecordDef       := "record" "{" FieldList? "}" ("where" Expr)?
EnumDef         := "enum" "{" VariantList? "}"
EffectTile      := "effect" TypeIdent "{" EffectOp* "}"
FnTile          := "fn" Ident TypeParams? "(" ParamList? ")" "->" TypeRef
                   UsesClause? RequiresClause? EnsuresClause? Block TestsBlock?
UsesClause      := "uses" "[" EffectRef ("," EffectRef)* ","? "]"
RequiresClause  := "requires" "{" Expr+ "}"
EnsuresClause   := "ensures" "(" Ident ")" "{" Expr+ "}"
ParallelExpr    := "parallel" "{" (Ident ":" Expr ","?)* "}"
TestsBlock      := "tests" "{" (CaseItem | PropertyItem)* "}"
"#
}

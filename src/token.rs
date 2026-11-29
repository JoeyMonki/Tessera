use crate::span::Span;

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    // Keywords
    Module,
    Import,
    Pub,
    Type,
    Newtype,
    Record,
    Enum,
    Effect,
    Fn,
    Uses,
    Requires,
    Ensures,
    Where,
    With,
    Tests,
    Case,
    Property,
    Mock,
    Expect,
    ExpectCalled,
    ExpectNotCalled,
    Let,
    Return,
    If,
    Else,
    Match,
    For,
    In,
    Parallel,
    Todo,
    And,
    Or,
    Not,
    True,
    False,

    // Identifiers & Literals
    Ident(String),
    IntLit(i64),
    FloatLit(f64),
    StringLit(String),

    // Punctuation & Operators
    At,        // @
    LParen,    // (
    RParen,    // )
    LBrace,    // {
    RBrace,    // }
    LBracket,  // [
    RBracket,  // ]
    Comma,     // ,
    Dot,       // .
    Colon,     // :
    Semi,      // ;
    Arrow,     // ->
    FatArrow,  // =>
    Question,  // ?
    Eq,        // =
    EqEq,      // ==
    BangEq,    // !=
    Lt,        // <
    LtEq,      // <=
    Gt,        // >
    GtEq,      // >=
    Plus,      // +
    Minus,     // -
    Star,      // *
    Slash,     // /
    Percent,   // %

    Eof,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

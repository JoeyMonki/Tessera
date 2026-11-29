use crate::diagnostic::Diagnostic;
use crate::span::Span;
use crate::token::{Token, TokenKind};

pub fn lex(source: &str) -> (Vec<Token>, Vec<Diagnostic>) {
    let mut lexer = Lexer {
        bytes: source.as_bytes(),
        source,
        pos: 0,
        tokens: Vec::new(),
        diagnostics: Vec::new(),
    };
    lexer.run();
    (lexer.tokens, lexer.diagnostics)
}

struct Lexer<'a> {
    bytes: &'a [u8],
    source: &'a str,
    pos: usize,
    tokens: Vec<Token>,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Lexer<'a> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_next(&self) -> Option<u8> {
        self.bytes.get(self.pos + 1).copied()
    }

    fn advance(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        Some(b)
    }

    fn run(&mut self) {
        // Skip optional UTF-8 BOM (EF BB BF) common on Windows editors/PowerShell
        if self.bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
            self.pos = 3;
        }
        while let Some(b) = self.peek() {
            match b {
                b' ' | b'\t' | b'\r' | b'\n' => {
                    self.pos += 1;
                }
                b'/' if self.peek_next() == Some(b'/') => {
                    self.pos += 2;
                    while let Some(c) = self.peek() {
                        if c == b'\n' {
                            break;
                        }
                        self.pos += 1;
                    }
                }
                b'/' if self.peek_next() == Some(b'*') => {
                    let start = self.pos;
                    self.pos += 2;
                    let mut closed = false;
                    while self.pos + 1 < self.bytes.len() {
                        if self.bytes[self.pos] == b'*' && self.bytes[self.pos + 1] == b'/' {
                            self.pos += 2;
                            closed = true;
                            break;
                        }
                        self.pos += 1;
                    }
                    if !closed {
                        self.pos = self.bytes.len();
                        self.diagnostics.push(
                            Diagnostic::error(
                                "E0101_SYNTAX",
                                Span::new(start, self.pos),
                                "Unterminated block comment `/* ... */`.",
                            )
                            .with_fix("Close the block comment with `*/`."),
                        );
                    }
                }
                b'"' => self.lex_string(),
                b'0'..=b'9' => self.lex_number(),
                c if is_ident_start(c) => self.lex_ident_or_keyword(),
                _ => self.lex_punct(),
            }
        }
        self.tokens.push(Token {
            kind: TokenKind::Eof,
            span: Span::new(self.pos, self.pos),
        });
    }

    fn lex_string(&mut self) {
        let start = self.pos;
        self.pos += 1; // consume opening quote
        let mut value = String::new();
        while let Some(b) = self.peek() {
            match b {
                b'"' => {
                    self.pos += 1;
                    self.tokens.push(Token {
                        kind: TokenKind::StringLit(value),
                        span: Span::new(start, self.pos),
                    });
                    return;
                }
                b'\\' => {
                    let esc_start = self.pos;
                    self.pos += 1;
                    match self.advance() {
                        Some(b'n') => value.push('\n'),
                        Some(b'r') => value.push('\r'),
                        Some(b't') => value.push('\t'),
                        Some(b'"') => value.push('"'),
                        Some(b'\\') => value.push('\\'),
                        Some(other) => {
                            if other >= 0x80 {
                                while self.pos < self.bytes.len()
                                    && (self.bytes[self.pos] & 0xC0) == 0x80
                                {
                                    self.pos += 1;
                                }
                            }
                            let raw_esc = &self.source[esc_start..self.pos];
                            self.diagnostics.push(Diagnostic::error(
                                "E0101_SYNTAX",
                                Span::new(esc_start, self.pos),
                                format!("Unknown escape sequence `{}`.", raw_esc),
                            ));
                        }
                        None => break,
                    }
                }
                b'\n' => {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "E0101_SYNTAX",
                            Span::new(start, self.pos),
                            "Unterminated string literal before newline.",
                        )
                        .with_fix("Close the string literal with `\"` or escape newline as `\\n`."),
                    );
                    return;
                }
                _ => {
                    // Decode UTF-8 char cleanly
                    let rest = &self.source[self.pos..];
                    if let Some(ch) = rest.chars().next() {
                        value.push(ch);
                        self.pos += ch.len_utf8();
                    } else {
                        break;
                    }
                }
            }
        }
        self.diagnostics.push(
            Diagnostic::error(
                "E0101_SYNTAX",
                Span::new(start, self.pos),
                "Unterminated string literal at end of file.",
            )
            .with_fix("Add closing `\"`."),
        );
    }

    fn lex_number(&mut self) {
        let start = self.pos;
        let mut is_float = false;
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() || b == b'_' {
                self.pos += 1;
            } else if b == b'.'
                && !is_float
                && self.peek_next().is_some_and(|n| n.is_ascii_digit())
            {
                is_float = true;
                self.pos += 1;
            } else {
                break;
            }
        }
        let raw = &self.source[start..self.pos];
        let clean: String = raw.chars().filter(|&c| c != '_').collect();
        let span = Span::new(start, self.pos);
        if is_float {
            match clean.parse::<f64>() {
                Ok(v) if v.is_finite() => self.tokens.push(Token {
                    kind: TokenKind::FloatLit(v),
                    span,
                }),
                _ => self.diagnostics.push(Diagnostic::error(
                    "E0101_SYNTAX",
                    span,
                    format!("Invalid or non-finite float literal `{}`.", raw),
                )),
            }
        } else {
            match clean.parse::<i64>() {
                Ok(v) => self.tokens.push(Token {
                    kind: TokenKind::IntLit(v),
                    span,
                }),
                Err(_) => self.diagnostics.push(Diagnostic::error(
                    "E0101_SYNTAX",
                    span,
                    format!("Integer literal `{}` overflows 64-bit signed Int.", raw),
                )),
            }
        }
    }

    fn lex_ident_or_keyword(&mut self) {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if is_ident_continue(b) {
                self.pos += 1;
            } else {
                break;
            }
        }
        let text = &self.source[start..self.pos];
        let kind = match text {
            "module" => TokenKind::Module,
            "import" => TokenKind::Import,
            "pub" => TokenKind::Pub,
            "type" => TokenKind::Type,
            "newtype" => TokenKind::Newtype,
            "record" => TokenKind::Record,
            "enum" => TokenKind::Enum,
            "effect" => TokenKind::Effect,
            "fn" => TokenKind::Fn,
            "uses" => TokenKind::Uses,
            "requires" => TokenKind::Requires,
            "ensures" => TokenKind::Ensures,
            "where" => TokenKind::Where,
            "with" => TokenKind::With,
            "tests" => TokenKind::Tests,
            "case" => TokenKind::Case,
            "property" => TokenKind::Property,
            "mock" => TokenKind::Mock,
            "expect" => TokenKind::Expect,
            "expect_called" => TokenKind::ExpectCalled,
            "expect_not_called" => TokenKind::ExpectNotCalled,
            "let" => TokenKind::Let,
            "return" => TokenKind::Return,
            "if" => TokenKind::If,
            "else" => TokenKind::Else,
            "match" => TokenKind::Match,
            "for" => TokenKind::For,
            "in" => TokenKind::In,
            "parallel" => TokenKind::Parallel,
            "todo" => TokenKind::Todo,
            "and" => TokenKind::And,
            "or" => TokenKind::Or,
            "not" => TokenKind::Not,
            "true" => TokenKind::True,
            "false" => TokenKind::False,
            _ => TokenKind::Ident(text.to_string()),
        };
        self.tokens.push(Token {
            kind,
            span: Span::new(start, self.pos),
        });
    }

    fn lex_punct(&mut self) {
        let start = self.pos;
        let b = self.advance().unwrap();
        let next = self.peek();
        let kind = match (b, next) {
            (b'-', Some(b'>')) => {
                self.pos += 1;
                TokenKind::Arrow
            }
            (b'=', Some(b'>')) => {
                self.pos += 1;
                TokenKind::FatArrow
            }
            (b'=', Some(b'=')) => {
                self.pos += 1;
                TokenKind::EqEq
            }
            (b'!', Some(b'=')) => {
                self.pos += 1;
                TokenKind::BangEq
            }
            (b'<', Some(b'=')) => {
                self.pos += 1;
                TokenKind::LtEq
            }
            (b'>', Some(b'=')) => {
                self.pos += 1;
                TokenKind::GtEq
            }
            (b'&', Some(b'&')) => {
                self.pos += 1;
                self.diagnostics.push(
                    Diagnostic::error(
                        "E0102_FORBIDDEN_OPERATOR",
                        Span::new(start, self.pos),
                        "Operator `&&` is forbidden in Tessera.",
                    )
                    .with_fix("Use the keyword `and` instead of `&&`."),
                );
                TokenKind::And
            }
            (b'|', Some(b'|')) => {
                self.pos += 1;
                self.diagnostics.push(
                    Diagnostic::error(
                        "E0102_FORBIDDEN_OPERATOR",
                        Span::new(start, self.pos),
                        "Operator `||` is forbidden in Tessera.",
                    )
                    .with_fix("Use the keyword `or` instead of `||`."),
                );
                TokenKind::Or
            }
            (b'!', _) => {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E0102_FORBIDDEN_OPERATOR",
                        Span::new(start, self.pos),
                        "Unary operator `!` is forbidden in Tessera.",
                    )
                    .with_fix("Use the keyword `not` instead of `!`."),
                );
                TokenKind::Not
            }
            (b'@', _) => TokenKind::At,
            (b'(', _) => TokenKind::LParen,
            (b')', _) => TokenKind::RParen,
            (b'{', _) => TokenKind::LBrace,
            (b'}', _) => TokenKind::RBrace,
            (b'[', _) => TokenKind::LBracket,
            (b']', _) => TokenKind::RBracket,
            (b',', _) => TokenKind::Comma,
            (b'.', _) => TokenKind::Dot,
            (b':', _) => TokenKind::Colon,
            (b';', _) => TokenKind::Semi,
            (b'?', _) => TokenKind::Question,
            (b'=', _) => TokenKind::Eq,
            (b'<', _) => TokenKind::Lt,
            (b'>', _) => TokenKind::Gt,
            (b'+', _) => TokenKind::Plus,
            (b'-', _) => TokenKind::Minus,
            (b'*', _) => TokenKind::Star,
            (b'/', _) => TokenKind::Slash,
            (b'%', _) => TokenKind::Percent,
            _ => {
                // Skip full UTF-8 character if non-ASCII
                if b >= 0x80 {
                    while self.pos < self.bytes.len() && (self.bytes[self.pos] & 0xC0) == 0x80 {
                        self.pos += 1;
                    }
                }
                let bad = &self.source[start..self.pos];
                self.diagnostics.push(Diagnostic::error(
                    "E0101_SYNTAX",
                    Span::new(start, self.pos),
                    format!("Unexpected character `{}`.", bad),
                ));
                return;
            }
        };
        self.tokens.push(Token {
            kind,
            span: Span::new(start, self.pos),
        });
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

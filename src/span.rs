use std::fmt;

/// Byte-offset span within a source file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    pub fn merge(self, other: Span) -> Span {
        Span {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }
}

/// 1-based line and column location.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineCol {
    pub line: usize,
    pub col: usize,
}

impl fmt::Display for LineCol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.line, self.col)
    }
}

/// Fast byte-offset to (line, col) mapper.
#[derive(Debug, Clone)]
pub struct SourceFile {
    pub name: String,
    pub source: String,
    line_starts: Vec<usize>,
}

impl SourceFile {
    pub fn new(name: impl Into<String>, source: impl Into<String>) -> Self {
        let source = source.into();
        let mut line_starts = vec![0];
        for (idx, b) in source.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(idx + 1);
            }
        }
        Self {
            name: name.into(),
            source,
            line_starts,
        }
    }

    fn snap_char_boundary_floor(&self, offset: usize) -> usize {
        let mut idx = offset.min(self.source.len());
        while idx > 0 && !self.source.is_char_boundary(idx) {
            idx -= 1;
        }
        idx
    }

    /// Advance by one full UTF-8 character from `offset` (clamped to `source.len()`).
    pub fn next_char_boundary(&self, offset: usize) -> usize {
        let start = self.snap_char_boundary_floor(offset);
        if let Some(ch) = self.source[start..].chars().next() {
            (start + ch.len_utf8()).min(self.source.len())
        } else {
            self.source.len()
        }
    }

    pub fn line_col(&self, offset: usize) -> LineCol {
        let clamped = self.snap_char_boundary_floor(offset);
        let line_idx = match self.line_starts.binary_search(&clamped) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        let line_start = self.line_starts[line_idx];
        let col = self.source[line_start..clamped].chars().count() + 1;
        LineCol {
            line: line_idx + 1,
            col,
        }
    }

    /// 0-based `(line, utf16_character)` position per LSP 3.17 specification.
    pub fn line_col_utf16(&self, offset: usize) -> (usize, usize) {
        let clamped = self.snap_char_boundary_floor(offset);
        let line_idx = match self.line_starts.binary_search(&clamped) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        let line_start = self.line_starts[line_idx];
        let utf16_col = self.source[line_start..clamped].encode_utf16().count();
        (line_idx, utf16_col)
    }

    pub fn line_text(&self, line_1based: usize) -> &str {
        if line_1based == 0 || line_1based > self.line_starts.len() {
            return "";
        }
        let start = self.line_starts[line_1based - 1];
        let end = if line_1based < self.line_starts.len() {
            self.line_starts[line_1based].saturating_sub(1)
        } else {
            self.source.len()
        };
        self.source[start..end].trim_end_matches('\r')
    }

    pub fn slice(&self, span: Span) -> &str {
        let s = self.snap_char_boundary_floor(span.start);
        let e = self.snap_char_boundary_floor(span.end).max(s);
        &self.source[s..e]
    }
}

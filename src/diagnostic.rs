use crate::span::{SourceFile, Span};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

impl Severity {
    pub fn as_str(&self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
        }
    }
}

/// Concrete counterexample produced by contract checks or property fuzzing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Counterexample {
    pub inputs: Vec<(String, String)>,
    pub output: Option<String>,
    pub effect_trace: Vec<String>,
}

/// Machine-first diagnostic payload designed for AI agent self-repair loops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub severity: Severity,
    pub tile: Option<String>,
    pub span: Span,
    pub message: String,
    pub expected: Option<String>,
    pub found: Option<String>,
    pub clause: Option<String>,
    pub counterexample: Option<Counterexample>,
    pub suggested_fix: Option<String>,
}

impl Diagnostic {
    pub fn error(code: impl Into<String>, span: Span, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            severity: Severity::Error,
            tile: None,
            span,
            message: message.into(),
            expected: None,
            found: None,
            clause: None,
            counterexample: None,
            suggested_fix: None,
        }
    }

    pub fn warning(code: impl Into<String>, span: Span, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            severity: Severity::Warning,
            tile: None,
            span,
            message: message.into(),
            expected: None,
            found: None,
            clause: None,
            counterexample: None,
            suggested_fix: None,
        }
    }

    pub fn with_tile(mut self, tile: impl Into<String>) -> Self {
        self.tile = Some(tile.into());
        self
    }

    pub fn with_expected_found(
        mut self,
        expected: impl Into<String>,
        found: impl Into<String>,
    ) -> Self {
        self.expected = Some(expected.into());
        self.found = Some(found.into());
        self
    }

    pub fn with_clause(mut self, clause: impl Into<String>) -> Self {
        self.clause = Some(clause.into());
        self
    }

    pub fn with_counterexample(mut self, cx: Counterexample) -> Self {
        self.counterexample = Some(cx);
        self
    }

    pub fn with_fix(mut self, fix: impl Into<String>) -> Self {
        self.suggested_fix = Some(fix.into());
        self
    }

    pub fn render_human(&self, source: &SourceFile) -> String {
        let lc = source.line_col(self.span.start);
        let mut out = String::new();
        out.push_str(&format!(
            "[{}] {} ({}:{})\n",
            self.code,
            self.severity.as_str().to_uppercase(),
            source.name,
            lc
        ));
        if let Some(tile) = &self.tile {
            out.push_str(&format!("  tile: {}\n", tile));
        }
        out.push_str(&format!("  message: {}\n", self.message));
        let line = source.line_text(lc.line);
        if !line.is_empty() {
            out.push_str(&format!("  {:>4} | {}\n", lc.line, line));
            let caret_pad = " ".repeat(lc.col.saturating_sub(1));
            out.push_str(&format!("       | {}^\n", caret_pad));
        }
        if let Some(clause) = &self.clause {
            out.push_str(&format!("  clause: {}\n", clause));
        }
        if let (Some(exp), Some(fnd)) = (&self.expected, &self.found) {
            out.push_str(&format!("  expected: {}\n  found:    {}\n", exp, fnd));
        }
        if let Some(cx) = &self.counterexample {
            out.push_str("  counterexample:\n");
            for (k, v) in &cx.inputs {
                out.push_str(&format!("    input {} = {}\n", k, v));
            }
            if let Some(o) = &cx.output {
                out.push_str(&format!("    output = {}\n", o));
            }
            if !cx.effect_trace.is_empty() {
                out.push_str(&format!(
                    "    effect_trace = [{}]\n",
                    cx.effect_trace.join(" -> ")
                ));
            }
        }
        if let Some(fix) = &self.suggested_fix {
            out.push_str(&format!("  suggested_fix: {}\n", fix));
        }
        out
    }
}

pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn opt_json_str(v: &Option<String>) -> String {
    match v {
        Some(s) => json_escape(s),
        None => "null".to_string(),
    }
}

pub fn render_diagnostics_json(
    source: &SourceFile,
    checked_tiles: usize,
    diagnostics: &[Diagnostic],
) -> String {
    let has_errors = diagnostics.iter().any(|d| d.severity == Severity::Error);
    let status = if has_errors { "failed" } else { "ok" };
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str(&format!("  \"status\": {},\n", json_escape(status)));
    out.push_str(&format!("  \"checked_tiles\": {},\n", checked_tiles));
    out.push_str("  \"diagnostics\": [");
    if !diagnostics.is_empty() {
        out.push('\n');
    }
    for (i, d) in diagnostics.iter().enumerate() {
        let lc = source.line_col(d.span.start);
        out.push_str("    {\n");
        out.push_str(&format!("      \"code\": {},\n", json_escape(&d.code)));
        out.push_str(&format!(
            "      \"severity\": {},\n",
            json_escape(d.severity.as_str())
        ));
        out.push_str(&format!("      \"tile\": {},\n", opt_json_str(&d.tile)));
        out.push_str(&format!(
            "      \"span\": {{ \"file\": {}, \"line\": {}, \"col\": {} }},\n",
            json_escape(&source.name),
            lc.line,
            lc.col
        ));
        out.push_str(&format!("      \"message\": {},\n", json_escape(&d.message)));
        out.push_str(&format!("      \"clause\": {},\n", opt_json_str(&d.clause)));
        out.push_str(&format!(
            "      \"expected\": {},\n",
            opt_json_str(&d.expected)
        ));
        out.push_str(&format!("      \"found\": {},\n", opt_json_str(&d.found)));
        if let Some(cx) = &d.counterexample {
            out.push_str("      \"counterexample\": {\n");
            out.push_str("        \"inputs\": {");
            for (j, (k, v)) in cx.inputs.iter().enumerate() {
                if j > 0 {
                    out.push_str(", ");
                }
                out.push_str(&format!("{}: {}", json_escape(k), json_escape(v)));
            }
            out.push_str("},\n");
            out.push_str(&format!(
                "        \"output\": {},\n",
                opt_json_str(&cx.output)
            ));
            out.push_str("        \"effect_trace\": [");
            for (j, t) in cx.effect_trace.iter().enumerate() {
                if j > 0 {
                    out.push_str(", ");
                }
                out.push_str(&json_escape(t));
            }
            out.push_str("]\n");
            out.push_str("      },\n");
        } else {
            out.push_str("      \"counterexample\": null,\n");
        }
        out.push_str(&format!(
            "      \"suggested_fix\": {}\n",
            opt_json_str(&d.suggested_fix)
        ));
        out.push_str("    }");
        if i + 1 < diagnostics.len() {
            out.push(',');
        }
        out.push('\n');
    }
    if diagnostics.is_empty() {
        out.push_str("]\n}\n");
    } else {
        out.push_str("  ]\n}\n");
    }
    out
}

pub mod ast;
pub mod checker;
pub mod codegen_rust;
pub mod codegen_wasm;
pub mod context;
pub mod diagnostic;
pub mod editor;
pub mod eval;
pub mod fmt;
pub mod gbnf;
pub mod json;
pub mod lexer;
pub mod lsp;
pub mod manifest;
pub mod mcp;
pub mod parser;
pub mod project;
pub mod prover;
pub mod span;
pub mod token;

use crate::ast::ModuleFile;
use crate::diagnostic::{Diagnostic, Severity};
use crate::eval::TestReport;
use crate::span::SourceFile;

pub struct CheckOutcome {
    pub source: SourceFile,
    pub module: Option<ModuleFile>,
    pub diagnostics: Vec<Diagnostic>,
}

impl CheckOutcome {
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
    }

    pub fn tile_count(&self) -> usize {
        self.module.as_ref().map(|m| m.tiles.len()).unwrap_or(0)
    }
}

/// Full static compilation pipeline:
/// Tier 1 (Lex -> Parse -> Type/NamedArgs/Exhaustiveness/Effect Check) + Tier 2 (Static Interval & Contract Prover).
pub fn check_source(file_name: impl Into<String>, src: impl Into<String>) -> CheckOutcome {
    let source = SourceFile::new(file_name, src);
    let (tokens, mut diagnostics) = lexer::lex(&source.source);
    let (module, parse_diags) = parser::parse(&tokens);
    diagnostics.extend(parse_diags);

    if diagnostics.iter().all(|d| d.severity != Severity::Error) {
        if let Some(m) = &module {
            let check_diags = checker::check_module(m);
            diagnostics.extend(check_diags);
            if diagnostics.iter().all(|d| d.severity != Severity::Error) {
                let proof = prover::prove_module(m);
                diagnostics.extend(proof.diagnostics);
            }
        }
    }

    CheckOutcome {
        source,
        module,
        diagnostics,
    }
}

/// Full Tier 1 + Tier 2 + Tier 3 (deterministic sandbox tests & property-fuzzing) pipeline.
pub fn check_and_test_source(
    file_name: impl Into<String>,
    src: impl Into<String>,
) -> (CheckOutcome, Option<TestReport>) {
    let mut outcome = check_source(file_name, src);
    if outcome.has_errors() {
        return (outcome, None);
    }
    if let Some(m) = &outcome.module {
        let report = eval::run_module_tests(m);
        outcome.diagnostics.extend(report.diagnostics.clone());
        return (outcome, Some(report));
    }
    (outcome, None)
}

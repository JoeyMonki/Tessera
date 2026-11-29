use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::ast::*;
use crate::checker::{check_module_with_imports, ImportedSymbols};
use crate::context::{compute_tile_hashes, TileHashes};
use crate::diagnostic::{Diagnostic, Severity};
use crate::eval::run_module_tests_with_imports;
use crate::fmt::format_module;
use crate::json::JsonValue;
use crate::lexer;
use crate::parser;
use crate::project::{parse_loaded_module, Project};
use crate::prover::prove_module_with_imports;
use crate::span::{SourceFile, Span};
use crate::token::TokenKind;

#[derive(Debug, Clone)]
pub struct EditOptions {
    pub allow_add: bool,
    pub atomic: bool,
    pub run_tests: bool,
    /// Optional optimistic concurrency lock on the Tile's current `shell_hash`.
    pub expected_shell_hash: Option<String>,
    /// Optional optimistic concurrency lock on the Tile's current `core_hash`.
    pub expected_core_hash: Option<String>,
}

impl Default for EditOptions {
    fn default() -> Self {
        Self {
            allow_add: true,
            atomic: true,
            run_tests: true,
            expected_shell_hash: None,
            expected_core_hash: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct EditOutcome {
    pub applied: bool,
    pub action: &'static str,
    pub tile_id: String,
    pub old_shell_hash: Option<String>,
    pub new_shell_hash: Option<String>,
    pub old_body_hash: Option<String>,
    pub new_body_hash: Option<String>,
    pub old_tests_hash: Option<String>,
    pub new_tests_hash: Option<String>,
    pub old_core_hash: Option<String>,
    pub new_core_hash: Option<String>,
    pub shell_changed: bool,
    pub body_changed: bool,
    pub tests_changed: bool,
    pub rechecked_modules: Vec<String>,
    pub skipped_downstream_modules: Vec<String>,
    pub tests_passed: usize,
    pub tests_failed: usize,
    pub source_for_diags: SourceFile,
    pub diagnostics: Vec<Diagnostic>,
    pub downstream_diagnostics: Vec<(SourceFile, Diagnostic)>,
}

impl EditOutcome {
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
            || self
                .downstream_diagnostics
                .iter()
                .any(|(_, d)| d.severity == Severity::Error)
    }

    pub fn to_json(&self) -> JsonValue {
        let mut diag_arr = Vec::new();
        for d in &self.diagnostics {
            diag_arr.push(diag_to_json(&self.source_for_diags, d));
        }
        for (src, d) in &self.downstream_diagnostics {
            diag_arr.push(diag_to_json(src, d));
        }

        let opt_str = |v: &Option<String>| {
            v.clone()
                .map(JsonValue::String)
                .unwrap_or(JsonValue::Null)
        };

        JsonValue::obj(vec![
            ("applied", JsonValue::Bool(self.applied)),
            ("action", JsonValue::String(self.action.into())),
            ("tile", JsonValue::String(self.tile_id.clone())),
            ("old_shell_hash", opt_str(&self.old_shell_hash)),
            ("new_shell_hash", opt_str(&self.new_shell_hash)),
            ("old_body_hash", opt_str(&self.old_body_hash)),
            ("new_body_hash", opt_str(&self.new_body_hash)),
            ("old_tests_hash", opt_str(&self.old_tests_hash)),
            ("new_tests_hash", opt_str(&self.new_tests_hash)),
            ("old_core_hash", opt_str(&self.old_core_hash)),
            ("new_core_hash", opt_str(&self.new_core_hash)),
            ("shell_changed", JsonValue::Bool(self.shell_changed)),
            ("body_changed", JsonValue::Bool(self.body_changed)),
            ("tests_changed", JsonValue::Bool(self.tests_changed)),
            ("kv_cache_preserved", JsonValue::Bool(!self.shell_changed)),
            (
                "rechecked_modules",
                JsonValue::Array(
                    self.rechecked_modules
                        .iter()
                        .cloned()
                        .map(JsonValue::String)
                        .collect(),
                ),
            ),
            (
                "skipped_downstream_modules",
                JsonValue::Array(
                    self.skipped_downstream_modules
                        .iter()
                        .cloned()
                        .map(JsonValue::String)
                        .collect(),
                ),
            ),
            ("tests_passed", JsonValue::Int(self.tests_passed as i64)),
            ("tests_failed", JsonValue::Int(self.tests_failed as i64)),
            ("diagnostics", JsonValue::Array(diag_arr)),
        ])
    }
}

#[derive(Debug, Clone)]
pub struct RenameOutcome {
    pub applied: bool,
    pub action: &'static str,
    pub old_tile_id: String,
    pub new_tile_id: String,
    pub modified_files: Vec<String>,
    pub rechecked_modules: Vec<String>,
    pub tests_passed: usize,
    pub tests_failed: usize,
    pub diagnostics: Vec<(SourceFile, Diagnostic)>,
}

impl RenameOutcome {
    pub fn to_json(&self) -> JsonValue {
        let diag_arr: Vec<JsonValue> = self
            .diagnostics
            .iter()
            .map(|(src, d)| diag_to_json(src, d))
            .collect();
        JsonValue::obj(vec![
            ("applied", JsonValue::Bool(self.applied)),
            ("action", JsonValue::String(self.action.into())),
            ("old_tile", JsonValue::String(self.old_tile_id.clone())),
            ("new_tile", JsonValue::String(self.new_tile_id.clone())),
            (
                "modified_files",
                JsonValue::Array(
                    self.modified_files
                        .iter()
                        .cloned()
                        .map(JsonValue::String)
                        .collect(),
                ),
            ),
            (
                "rechecked_modules",
                JsonValue::Array(
                    self.rechecked_modules
                        .iter()
                        .cloned()
                        .map(JsonValue::String)
                        .collect(),
                ),
            ),
            ("tests_passed", JsonValue::Int(self.tests_passed as i64)),
            ("tests_failed", JsonValue::Int(self.tests_failed as i64)),
            ("diagnostics", JsonValue::Array(diag_arr)),
        ])
    }
}

fn diag_to_json(source: &SourceFile, d: &Diagnostic) -> JsonValue {
    let lc = source.line_col(d.span.start);
    JsonValue::obj(vec![
        ("code", JsonValue::String(d.code.clone())),
        ("severity", JsonValue::String(d.severity.as_str().into())),
        (
            "tile",
            d.tile
                .clone()
                .map(JsonValue::String)
                .unwrap_or(JsonValue::Null),
        ),
        (
            "span",
            JsonValue::obj(vec![
                ("file", JsonValue::String(source.name.clone())),
                ("line", JsonValue::Int(lc.line as i64)),
                ("col", JsonValue::Int(lc.col as i64)),
            ]),
        ),
        ("message", JsonValue::String(d.message.clone())),
        (
            "suggested_fix",
            d.suggested_fix
                .clone()
                .map(JsonValue::String)
                .unwrap_or(JsonValue::Null),
        ),
    ])
}

fn rejected_outcome(
    action: &'static str,
    tile_id: String,
    old_hashes: Option<TileHashes>,
    new_hashes: Option<TileHashes>,
    source_for_diags: SourceFile,
    diagnostics: Vec<Diagnostic>,
) -> EditOutcome {
    let shell_changed = match (&old_hashes, &new_hashes) {
        (Some(o), Some(n)) => o.shell_hash != n.shell_hash,
        (None, Some(_)) => true,
        _ => false,
    };
    let body_changed = match (&old_hashes, &new_hashes) {
        (Some(o), Some(n)) => o.body_hash != n.body_hash,
        (None, Some(_)) => true,
        _ => false,
    };
    let tests_changed = match (&old_hashes, &new_hashes) {
        (Some(o), Some(n)) => o.tests_hash != n.tests_hash,
        (None, Some(_)) => true,
        _ => false,
    };
    EditOutcome {
        applied: false,
        action,
        tile_id,
        old_shell_hash: old_hashes.as_ref().map(|h| h.shell_hash.clone()),
        new_shell_hash: new_hashes.as_ref().map(|h| h.shell_hash.clone()),
        old_body_hash: old_hashes.as_ref().map(|h| h.body_hash.clone()),
        new_body_hash: new_hashes.as_ref().map(|h| h.body_hash.clone()),
        old_tests_hash: old_hashes.as_ref().map(|h| h.tests_hash.clone()),
        new_tests_hash: new_hashes.as_ref().map(|h| h.tests_hash.clone()),
        old_core_hash: old_hashes.as_ref().map(|h| h.core_hash.clone()),
        new_core_hash: new_hashes.as_ref().map(|h| h.core_hash.clone()),
        shell_changed,
        body_changed,
        tests_changed,
        rechecked_modules: Vec::new(),
        skipped_downstream_modules: Vec::new(),
        tests_passed: 0,
        tests_failed: 0,
        source_for_diags,
        diagnostics,
        downstream_diagnostics: Vec::new(),
    }
}

fn check_optimistic_lock(
    tile_id: &str,
    old_hashes: Option<&TileHashes>,
    new_hashes: &TileHashes,
    opts: &EditOptions,
    source_for_diags: &SourceFile,
    tile_span: Span,
) -> Option<EditOutcome> {
    if let Some(expected) = &opts.expected_shell_hash {
        let actual = old_hashes.map(|h| h.shell_hash.as_str()).unwrap_or("<none>");
        if actual != expected {
            let diag = Diagnostic::error(
                "E0601_HASH_MISMATCH",
                tile_span,
                format!(
                    "Optimistic lock failed for `{}`: expected `shell_hash` `{}`, found `{}`.",
                    tile_id, expected, actual
                ),
            )
            .with_tile(tile_id)
            .with_expected_found(expected.clone(), actual.to_string())
            .with_fix("Refresh tile state via `tessera_context` or `tessera_index` before retrying.");
            return Some(rejected_outcome(
                "rejected_stale_hash",
                tile_id.to_string(),
                old_hashes.cloned(),
                Some(new_hashes.clone()),
                source_for_diags.clone(),
                vec![diag],
            ));
        }
    }
    if let Some(expected) = &opts.expected_core_hash {
        let actual = old_hashes.map(|h| h.core_hash.as_str()).unwrap_or("<none>");
        if actual != expected {
            let diag = Diagnostic::error(
                "E0601_HASH_MISMATCH",
                tile_span,
                format!(
                    "Optimistic lock failed for `{}`: expected `core_hash` `{}`, found `{}`.",
                    tile_id, expected, actual
                ),
            )
            .with_tile(tile_id)
            .with_expected_found(expected.clone(), actual.to_string())
            .with_fix("Refresh tile state via `tessera_context` or `tessera_index` before retrying.");
            return Some(rejected_outcome(
                "rejected_stale_hash",
                tile_id.to_string(),
                old_hashes.cloned(),
                Some(new_hashes.clone()),
                source_for_diags.clone(),
                vec![diag],
            ));
        }
    }
    None
}

/// Atomically replace or add a semantic Tile in `file_path`, format canonically,
/// run Tier 1 + Tier 2 + Tier 3 verification in memory (including cross-module downstream
/// modules whenever `shell_changed == true`), and commit to disk only if valid (when `atomic`).
pub fn edit_tile_in_file(
    file_path: &Path,
    target_tile_name: &str,
    new_tile_source: &str,
    project_root: Option<&Path>,
    opts: EditOptions,
) -> Result<EditOutcome, String> {
    let orig_text = fs::read_to_string(file_path)
        .map_err(|e| format!("Failed to read `{}`: {}", file_path.display(), e))?;
    let file_name = file_path.to_string_lossy().to_string();

    // 1. Parse the replacement Tile snippet standalone
    let wrapped = format!("module __snippet\n\n{}\n", new_tile_source.trim());
    let snippet_src = SourceFile::new("<tile_snippet>", &wrapped);
    let (snip_tokens, mut snip_diags) = lexer::lex(&wrapped);
    let (snip_mod, parse_diags) = parser::parse(&snip_tokens);
    snip_diags.extend(parse_diags);
    if snip_diags.iter().any(|d| d.severity == Severity::Error) {
        return Ok(rejected_outcome(
            "rejected_syntax",
            target_tile_name.to_string(),
            None,
            None,
            snippet_src,
            snip_diags,
        ));
    }

    let Some(mut sm) = snip_mod else {
        return Err("Failed to parse replacement tile snippet.".into());
    };
    if sm.tiles.len() != 1 {
        return Err(format!(
            "Tile edit snippet must contain exactly 1 top-level tile, found {}.",
            sm.tiles.len()
        ));
    }
    let new_tile = sm.tiles.remove(0);
    let new_hashes = compute_tile_hashes(&new_tile);

    // 2. Parse existing file
    let orig_src = SourceFile::new(&file_name, &orig_text);
    let (orig_tokens, orig_lex_diags) = lexer::lex(&orig_text);
    let (orig_mod_opt, orig_parse_diags) = parser::parse(&orig_tokens);
    let mut orig_diags = orig_lex_diags;
    orig_diags.extend(orig_parse_diags);
    let Some(mut module) = orig_mod_opt else {
        return Ok(rejected_outcome(
            "rejected_existing_parse",
            target_tile_name.to_string(),
            None,
            Some(new_hashes),
            orig_src,
            orig_diags,
        ));
    };

    let mod_name = module.module_path.join(".");
    let new_tile_name = new_tile.name().to_string();
    let tile_id = format!("{}::{}", mod_name, new_tile_name);

    let (action, old_hashes, old_span) = if let Some(pos) = module
        .tiles
        .iter()
        .position(|t| t.name() == target_tile_name)
    {
        let old_h = compute_tile_hashes(&module.tiles[pos]);
        let old_sp = module.tiles[pos].span;
        if let Some(rej) =
            check_optimistic_lock(&tile_id, Some(&old_h), &new_hashes, &opts, &orig_src, old_sp)
        {
            return Ok(rej);
        }
        module.tiles[pos] = new_tile;
        ("replaced", Some(old_h), old_sp)
    } else if opts.allow_add {
        if let Some(rej) = check_optimistic_lock(
            &tile_id,
            None,
            &new_hashes,
            &opts,
            &orig_src,
            Span::default(),
        ) {
            return Ok(rej);
        }
        module.tiles.push(new_tile);
        ("added", None, Span::default())
    } else {
        return Err(format!(
            "Tile `{}` not found in `{}` (and `--add` not enabled).",
            target_tile_name,
            file_path.display()
        ));
    };
    let _ = old_span;

    verify_and_commit_module_edit(
        file_path,
        &mod_name,
        target_tile_name,
        &new_tile_name,
        action,
        &module,
        old_hashes,
        new_hashes,
        project_root,
        opts,
    )
}

/// Semantic-level restricted primitive: replace ONLY a function Tile's implementation body `{ ... }`,
/// physically locking its Shell (`@intent`, signature, `uses`, `requires`, `ensures`) and inline `tests`.
/// Guarantees `shell_changed == false` and `tests_changed == false`.
pub fn replace_tile_core_in_file(
    file_path: &Path,
    tile_name: &str,
    new_body_source: &str,
    project_root: Option<&Path>,
    opts: EditOptions,
) -> Result<EditOutcome, String> {
    let orig_text = fs::read_to_string(file_path)
        .map_err(|e| format!("Failed to read `{}`: {}", file_path.display(), e))?;
    let file_name = file_path.to_string_lossy().to_string();

    // Parse ONLY the replacement body block.
    // If snippet starts with `{`, try parsing directly as a block first (handles `{ ... } // trailing comment`),
    // and fall back to wrapping in `{ ... }` (handles multi-statement snippets like `{ let a = 1 }\nreturn 1`).
    let trimmed = new_body_source.trim();
    let parse_body_candidate = |block_src: &str| {
        let wrapped = format!("module __body_snippet\n\nfn __body() -> Unit {}\n", block_src);
        let snippet_src = SourceFile::new("<core_body_snippet>", &wrapped);
        let (snip_tokens, mut snip_diags) = lexer::lex(&wrapped);
        let (snip_mod, parse_diags) = parser::parse(&snip_tokens);
        snip_diags.extend(parse_diags);
        (snippet_src, snip_mod, snip_diags)
    };
    let (snippet_src, snip_mod, snip_diags) = if trimmed.starts_with('{') {
        let direct = parse_body_candidate(trimmed);
        let direct_ok = direct.2.iter().all(|d| d.severity != Severity::Error)
            && direct.1.as_ref().is_some_and(|m| m.tiles.len() == 1);
        if direct_ok {
            direct
        } else {
            let wrapped = parse_body_candidate(&format!("{{\n{}\n}}", trimmed));
            if wrapped.2.iter().all(|d| d.severity != Severity::Error)
                && wrapped.1.as_ref().is_some_and(|m| m.tiles.len() == 1)
            {
                wrapped
            } else {
                direct
            }
        }
    } else {
        parse_body_candidate(&format!("{{\n{}\n}}", trimmed))
    };
    if snip_diags.iter().any(|d| d.severity == Severity::Error) {
        return Ok(rejected_outcome(
            "rejected_syntax",
            tile_name.to_string(),
            None,
            None,
            snippet_src,
            snip_diags,
        ));
    }
    let Some(mut sm) = snip_mod else {
        return Err("Failed to parse replacement core body snippet.".into());
    };
    if sm.tiles.len() != 1 {
        return Err("Core body snippet must parse as a single block `{ ... }`.".into());
    }
    let new_body = match sm.tiles.remove(0).kind {
        TileKind::Fn(f) => f.body,
        _ => return Err("Core body snippet did not produce a function body block.".into()),
    };

    // Parse existing file and locate target function Tile
    let orig_src = SourceFile::new(&file_name, &orig_text);
    let (orig_tokens, orig_lex_diags) = lexer::lex(&orig_text);
    let (orig_mod_opt, orig_parse_diags) = parser::parse(&orig_tokens);
    let mut orig_diags = orig_lex_diags;
    orig_diags.extend(orig_parse_diags);
    let Some(mut module) = orig_mod_opt else {
        return Ok(rejected_outcome(
            "rejected_existing_parse",
            tile_name.to_string(),
            None,
            None,
            orig_src,
            orig_diags,
        ));
    };

    let mod_name = module.module_path.join(".");
    let tile_id = format!("{}::{}", mod_name, tile_name);
    let Some(pos) = module.tiles.iter().position(|t| t.name() == tile_name) else {
        return Err(format!(
            "Function tile `{}` not found in `{}`.",
            tile_name,
            file_path.display()
        ));
    };

    let old_hashes = compute_tile_hashes(&module.tiles[pos]);
    let old_span = module.tiles[pos].span;
    match &mut module.tiles[pos].kind {
        TileKind::Fn(f) => {
            f.body = new_body;
        }
        _ => {
            return Err(format!(
                "Tile `{}` is not a `fn` tile; `replace_core` only applies to function tiles.",
                tile_id
            ));
        }
    }
    let new_hashes = compute_tile_hashes(&module.tiles[pos]);

    if let Some(rej) =
        check_optimistic_lock(&tile_id, Some(&old_hashes), &new_hashes, &opts, &orig_src, old_span)
    {
        return Ok(rej);
    }

    verify_and_commit_module_edit(
        file_path,
        &mod_name,
        tile_name,
        tile_name,
        "core_replaced",
        &module,
        Some(old_hashes),
        new_hashes,
        project_root,
        opts,
    )
}

/// Semantic-level restricted primitive: add (or replace by name) a `case` or `property` test
/// inside a function Tile's inline `tests { ... }` block while physically locking Shell and Body.
pub fn add_test_to_tile_in_file(
    file_path: &Path,
    tile_name: &str,
    test_snippet: &str,
    project_root: Option<&Path>,
    opts: EditOptions,
) -> Result<EditOutcome, String> {
    let orig_text = fs::read_to_string(file_path)
        .map_err(|e| format!("Failed to read `{}`: {}", file_path.display(), e))?;
    let file_name = file_path.to_string_lossy().to_string();

    let trimmed_test = test_snippet.trim();
    let has_tests_wrapper = trimmed_test
        .strip_prefix("tests")
        .is_some_and(|rest| rest.trim_start().starts_with('{'));
    let wrapped = if has_tests_wrapper {
        format!(
            "module __test_snippet\n\nfn __t() -> Unit {{ return () }}\n{}\n",
            trimmed_test
        )
    } else {
        format!(
            "module __test_snippet\n\nfn __t() -> Unit {{ return () }}\ntests {{\n{}\n}}\n",
            trimmed_test
        )
    };
    let snippet_src = SourceFile::new("<test_snippet>", &wrapped);
    let (snip_tokens, mut snip_diags) = lexer::lex(&wrapped);
    let (snip_mod, parse_diags) = parser::parse(&snip_tokens);
    snip_diags.extend(parse_diags);
    if snip_diags.iter().any(|d| d.severity == Severity::Error) {
        return Ok(rejected_outcome(
            "rejected_syntax",
            tile_name.to_string(),
            None,
            None,
            snippet_src,
            snip_diags,
        ));
    }
    let Some(mut sm) = snip_mod else {
        return Err("Failed to parse test item snippet.".into());
    };
    let new_items = match sm.tiles.remove(0).kind {
        TileKind::Fn(f) if !f.tests.is_empty() => f.tests,
        _ => {
            return Err(
                "Test snippet must contain at least one `case \"...\" { ... }` or `property \"...\" (...) { ... }` block."
                    .into(),
            );
        }
    };

    let orig_src = SourceFile::new(&file_name, &orig_text);
    let (orig_tokens, orig_lex_diags) = lexer::lex(&orig_text);
    let (orig_mod_opt, orig_parse_diags) = parser::parse(&orig_tokens);
    let mut orig_diags = orig_lex_diags;
    orig_diags.extend(orig_parse_diags);
    let Some(mut module) = orig_mod_opt else {
        return Ok(rejected_outcome(
            "rejected_existing_parse",
            tile_name.to_string(),
            None,
            None,
            orig_src,
            orig_diags,
        ));
    };

    let mod_name = module.module_path.join(".");
    let tile_id = format!("{}::{}", mod_name, tile_name);
    let Some(pos) = module.tiles.iter().position(|t| t.name() == tile_name) else {
        return Err(format!(
            "Function tile `{}` not found in `{}`.",
            tile_name,
            file_path.display()
        ));
    };

    let old_hashes = compute_tile_hashes(&module.tiles[pos]);
    let old_span = module.tiles[pos].span;
    match &mut module.tiles[pos].kind {
        TileKind::Fn(f) => {
            for item in new_items {
                let item_name = test_item_name(&item).to_string();
                if let Some(existing) = f
                    .tests
                    .iter_mut()
                    .find(|t| test_item_name(t) == item_name)
                {
                    *existing = item;
                } else {
                    f.tests.push(item);
                }
            }
        }
        _ => {
            return Err(format!(
                "Tile `{}` is not a `fn` tile; `add_test` only applies to function tiles.",
                tile_id
            ));
        }
    }
    let new_hashes = compute_tile_hashes(&module.tiles[pos]);

    if let Some(rej) =
        check_optimistic_lock(&tile_id, Some(&old_hashes), &new_hashes, &opts, &orig_src, old_span)
    {
        return Ok(rej);
    }

    verify_and_commit_module_edit(
        file_path,
        &mod_name,
        tile_name,
        tile_name,
        "test_added",
        &module,
        Some(old_hashes),
        new_hashes,
        project_root,
        opts,
    )
}

fn test_item_name(item: &TestItem) -> &str {
    match item {
        TestItem::Case { name, .. } | TestItem::Property { name, .. } => name.as_str(),
    }
}

#[allow(clippy::too_many_arguments)]
fn verify_and_commit_module_edit(
    file_path: &Path,
    mod_name: &str,
    old_tile_name: &str,
    new_tile_name: &str,
    success_action: &'static str,
    candidate_module: &ModuleFile,
    old_hashes: Option<TileHashes>,
    new_hashes: TileHashes,
    project_root: Option<&Path>,
    opts: EditOptions,
) -> Result<EditOutcome, String> {
    let file_name = file_path.to_string_lossy().to_string();
    let tile_id = format!("{}::{}", mod_name, new_tile_name);
    let shell_changed = old_hashes
        .as_ref()
        .map(|h| h.shell_hash != new_hashes.shell_hash)
        .unwrap_or(true);
    let body_changed = old_hashes
        .as_ref()
        .map(|h| h.body_hash != new_hashes.body_hash)
        .unwrap_or(true);
    let tests_changed = old_hashes
        .as_ref()
        .map(|h| h.tests_hash != new_hashes.tests_hash)
        .unwrap_or(true);

    // Re-format canonically and re-parse so spans match exact formatted output
    let candidate_text = format_module(candidate_module);
    let candidate_lm = parse_loaded_module(file_path.to_path_buf(), candidate_text.clone());
    let candidate_src = candidate_lm.source.clone();
    let mut all_diags = candidate_lm.parse_diagnostics.clone();
    let mut downstream_diagnostics: Vec<(SourceFile, Diagnostic)> = Vec::new();
    let mut rechecked_modules: Vec<String> = vec![mod_name.to_string()];
    let mut skipped_downstream_modules: Vec<String> = Vec::new();
    let mut tests_passed = 0usize;
    let mut tests_failed = 0usize;

    let project_opt = project_root.and_then(|r| Project::load(r).ok());

    if all_diags.iter().all(|d| d.severity != Severity::Error) {
        if let Some(orig_proj) = &project_opt {
            if let Some(&midx) = orig_proj.module_index.get(mod_name) {
                let old_downstream =
                    orig_proj.downstream_dependent_modules(mod_name, old_tile_name);
                let candidate_proj = orig_proj.with_replaced_module(midx, candidate_lm);
                let new_downstream =
                    candidate_proj.downstream_dependent_modules(mod_name, new_tile_name);

                let (mod_check, mod_tests) =
                    candidate_proj.check_and_test_module(midx, opts.run_tests);
                all_diags = mod_check.diagnostics;
                tests_passed += mod_tests.iter().filter(|t| t.passed).count();
                tests_failed += mod_tests.iter().filter(|t| !t.passed).count();

                let mut downstream_set: BTreeSet<usize> = BTreeSet::new();
                downstream_set.extend(old_downstream);
                downstream_set.extend(new_downstream);
                downstream_set.remove(&midx);

                if all_diags.iter().all(|d| d.severity != Severity::Error) {
                    if shell_changed || old_tile_name != new_tile_name {
                        // Shell changed: incrementally re-verify all affected downstream modules in memory!
                        for didx in downstream_set {
                            let dname = candidate_proj.modules[didx].module_name.clone();
                            rechecked_modules.push(dname);
                            let (dcheck, dtests) =
                                candidate_proj.check_and_test_module(didx, opts.run_tests);
                            tests_passed += dtests.iter().filter(|t| t.passed).count();
                            tests_failed += dtests.iter().filter(|t| !t.passed).count();
                            for d in dcheck.diagnostics {
                                downstream_diagnostics.push((dcheck.source.clone(), d));
                            }
                        }
                    } else {
                        // Shell unchanged: downstream modules are guaranteed interface-safe and skipped!
                        for didx in downstream_set {
                            skipped_downstream_modules
                                .push(candidate_proj.modules[didx].module_name.clone());
                        }
                    }
                }
            } else if let Some(cmod) = &candidate_lm.module {
                run_standalone_module_verification(
                    cmod,
                    opts.run_tests,
                    &mut all_diags,
                    &mut tests_passed,
                    &mut tests_failed,
                );
            }
        } else if let Some(cmod) = &candidate_lm.module {
            run_standalone_module_verification(
                cmod,
                opts.run_tests,
                &mut all_diags,
                &mut tests_passed,
                &mut tests_failed,
            );
        }
    }

    let has_errors = all_diags.iter().any(|d| d.severity == Severity::Error)
        || downstream_diagnostics
            .iter()
            .any(|(_, d)| d.severity == Severity::Error);
    let should_write = !has_errors || !opts.atomic;
    if should_write {
        fs::write(file_path, &candidate_text)
            .map_err(|e| format!("Failed to write `{}`: {}", file_name, e))?;
    }

    Ok(EditOutcome {
        applied: should_write,
        action: if should_write {
            success_action
        } else {
            "rolled_back"
        },
        tile_id,
        old_shell_hash: old_hashes.as_ref().map(|h| h.shell_hash.clone()),
        new_shell_hash: Some(new_hashes.shell_hash),
        old_body_hash: old_hashes.as_ref().map(|h| h.body_hash.clone()),
        new_body_hash: Some(new_hashes.body_hash),
        old_tests_hash: old_hashes.as_ref().map(|h| h.tests_hash.clone()),
        new_tests_hash: Some(new_hashes.tests_hash),
        old_core_hash: old_hashes.as_ref().map(|h| h.core_hash.clone()),
        new_core_hash: Some(new_hashes.core_hash),
        shell_changed,
        body_changed,
        tests_changed,
        rechecked_modules,
        skipped_downstream_modules,
        tests_passed,
        tests_failed,
        source_for_diags: candidate_src,
        diagnostics: all_diags,
        downstream_diagnostics,
    })
}

fn run_standalone_module_verification(
    cmod: &ModuleFile,
    run_tests: bool,
    all_diags: &mut Vec<Diagnostic>,
    tests_passed: &mut usize,
    tests_failed: &mut usize,
) {
    let empty_imports = ImportedSymbols::default();
    if all_diags.iter().all(|d| d.severity != Severity::Error) {
        all_diags.extend(check_module_with_imports(cmod, &empty_imports));
    }
    if all_diags.iter().all(|d| d.severity != Severity::Error) {
        let proof = prove_module_with_imports(cmod, &empty_imports);
        all_diags.extend(proof.diagnostics);
    }
    if run_tests && all_diags.iter().all(|d| d.severity != Severity::Error) {
        let rep = run_module_tests_with_imports(cmod, &empty_imports);
        *tests_passed += rep.passed_count();
        *tests_failed += rep.failed_count();
        all_diags.extend(rep.diagnostics);
    }
}

/// Safely delete a Tile, refusing if downstream Tiles depend on it unless `force == true`.
pub fn delete_tile_in_file(
    file_path: &Path,
    tile_name: &str,
    project_root: Option<&Path>,
    force: bool,
) -> Result<JsonValue, String> {
    let text = fs::read_to_string(file_path)
        .map_err(|e| format!("Failed to read `{}`: {}", file_path.display(), e))?;
    let (tokens, _) = lexer::lex(&text);
    let (mod_opt, _) = parser::parse(&tokens);
    let mut module = mod_opt.ok_or_else(|| "Failed to parse file.".to_string())?;
    let qualified_id = format!("{}::{}", module.module_path.join("."), tile_name);

    let root = project_root.unwrap_or_else(|| file_path.parent().unwrap_or_else(|| Path::new(".")));
    let proj = Project::load(root)?;
    if !force {
        if let Some(slice) = proj.slice_context(&qualified_id) {
            if !slice.blast_radius.is_empty() {
                return Ok(JsonValue::obj(vec![
                    ("deleted", JsonValue::Bool(false)),
                    ("tile", JsonValue::String(slice.target.id)),
                    (
                        "reason",
                        JsonValue::String(format!(
                            "Refusing to delete `{}`: {} downstream tile(s) depend on it.",
                            tile_name,
                            slice.blast_radius.len()
                        )),
                    ),
                    (
                        "blast_radius",
                        JsonValue::Array(
                            slice
                                .blast_radius
                                .into_iter()
                                .map(JsonValue::String)
                                .collect(),
                        ),
                    ),
                ]));
            }
        }
    }

    let before = module.tiles.len();
    module.tiles.retain(|t| t.name() != tile_name);
    if module.tiles.len() == before {
        return Err(format!(
            "Tile `{}` not found in `{}`.",
            tile_name,
            file_path.display()
        ));
    }
    let formatted = format_module(&module);
    fs::write(file_path, formatted)
        .map_err(|e| format!("Failed to write `{}`: {}", file_path.display(), e))?;

    Ok(JsonValue::obj(vec![
        ("deleted", JsonValue::Bool(true)),
        (
            "tile",
            JsonValue::String(format!("{}::{}", module.module_path.join("."), tile_name)),
        ),
    ]))
}

/// Project-wide scope-aware AST symbol rename (`old_query` can be `"symbol"` or `"mod.path::symbol"`).
/// Updates the declaration, all same-module AST references (respecting shadowing), and all importing
/// modules (`import` clauses + AST references), verifies every affected module in memory, and
/// atomically commits all modified files only if verification passes.
pub fn rename_symbol_in_project(
    project_root: &Path,
    old_query: &str,
    new_name: &str,
    run_tests: bool,
    atomic: bool,
) -> Result<RenameOutcome, String> {
    let proj = Project::load(project_root)?;
    if !old_query.contains("::") {
        let mut matches = Vec::new();
        for lm in &proj.modules {
            if let Some(m) = &lm.module {
                if m.tiles.iter().any(|t| t.name() == old_query) {
                    matches.push(format!("{}::{}", lm.module_name, old_query));
                }
            }
        }
        if matches.len() > 1 {
            return Err(format!(
                "Ambiguous symbol `{}` matches multiple tiles: [{}]. Qualify as `module.path::symbol`.",
                old_query,
                matches.join(", ")
            ));
        }
    }
    let (def_mod_name, old_name, tile_kind_tag) = {
        let Some((lm, tile)) = proj.find_tile(old_query) else {
            return Err(format!(
                "Symbol `{}` not found in `{}`.",
                old_query,
                project_root.display()
            ));
        };
        let tag = match tile.kind {
            TileKind::Type(_) => RenameKind::Type,
            TileKind::Effect(_) => RenameKind::Effect,
            TileKind::Fn(_) => RenameKind::Fn,
        };
        (lm.module_name.clone(), tile.name().to_string(), tag)
    };

    // Validate new identifier syntax & naming convention
    validate_rename_ident(new_name, tile_kind_tag)?;

    let old_tile_id = format!("{}::{}", def_mod_name, old_name);
    let new_tile_id = format!("{}::{}", def_mod_name, new_name);
    if old_name == new_name {
        return Ok(RenameOutcome {
            applied: true,
            action: "noop",
            old_tile_id,
            new_tile_id,
            modified_files: Vec::new(),
            rechecked_modules: Vec::new(),
            tests_passed: 0,
            tests_failed: 0,
            diagnostics: Vec::new(),
        });
    }

    let &def_idx = proj
        .module_index
        .get(&def_mod_name)
        .ok_or_else(|| format!("Module `{}` not found.", def_mod_name))?;

    // Check collisions in defining module
    if let Some(m) = &proj.modules[def_idx].module {
        if m.tiles.iter().any(|t| t.name() == new_name)
            || m.imports
                .iter()
                .any(|imp| imp.symbols.iter().any(|s| s == new_name))
        {
            return Err(format!(
                "Cannot rename `{}` to `{}`: symbol `{}` already exists in module `{}`.",
                old_tile_id, new_name, new_name, def_mod_name
            ));
        }
    }

    // Identify all modules to rewrite: defining module + any module importing `def_mod_name.{ old_name }`
    let mut candidate_proj = proj.clone();
    let mut modified_indices: Vec<usize> = Vec::new();
    let mut pending_writes: Vec<(PathBuf, String)> = Vec::new();

    for (idx, lm) in proj.modules.iter().enumerate() {
        let Some(orig_mod) = &lm.module else {
            continue;
        };
        let is_def = idx == def_idx;
        let imports_old = !is_def
            && orig_mod.imports.iter().any(|imp| {
                imp.path.join(".") == def_mod_name && imp.symbols.iter().any(|s| s == &old_name)
            });
        if !is_def && !imports_old {
            continue;
        }

        // Check collision in importing module
        if imports_old {
            let collides = orig_mod.tiles.iter().any(|t| t.name() == new_name)
                || orig_mod
                    .imports
                    .iter()
                    .any(|imp| imp.symbols.iter().any(|s| s == new_name));
            if collides {
                return Err(format!(
                    "Cannot rename `{}` to `{}`: collision in importing module `{}`.",
                    old_tile_id, new_name, lm.module_name
                ));
            }
        }

        let mut updated = orig_mod.clone();
        if imports_old {
            for imp in &mut updated.imports {
                if imp.path.join(".") == def_mod_name {
                    for s in &mut imp.symbols {
                        if s == &old_name {
                            *s = new_name.to_string();
                        }
                    }
                }
            }
        }
        for tile in &mut updated.tiles {
            if is_def && tile.name() == old_name {
                match &mut tile.kind {
                    TileKind::Type(t) => t.name = new_name.to_string(),
                    TileKind::Effect(e) => e.name = new_name.to_string(),
                    TileKind::Fn(f) => f.name = new_name.to_string(),
                }
            }
            rename_in_tile(tile, &old_name, new_name, tile_kind_tag);
        }

        let formatted = format_module(&updated);
        let new_lm = parse_loaded_module(lm.file_path.clone(), formatted.clone());
        candidate_proj.modules[idx] = new_lm;
        modified_indices.push(idx);
        pending_writes.push((lm.file_path.clone(), formatted));
    }

    // Re-index candidate project and verify all modified modules in memory
    let mut new_mod_index = HashMap::new();
    for (i, lm) in candidate_proj.modules.iter().enumerate() {
        new_mod_index.entry(lm.module_name.clone()).or_insert(i);
    }
    candidate_proj.module_index = new_mod_index;

    let mut rechecked_modules = Vec::new();
    let mut diagnostics: Vec<(SourceFile, Diagnostic)> = Vec::new();
    let mut tests_passed = 0usize;
    let mut tests_failed = 0usize;

    for &idx in &modified_indices {
        rechecked_modules.push(candidate_proj.modules[idx].module_name.clone());
        let (check, tests) = candidate_proj.check_and_test_module(idx, run_tests);
        tests_passed += tests.iter().filter(|t| t.passed).count();
        tests_failed += tests.iter().filter(|t| !t.passed).count();
        for d in check.diagnostics {
            diagnostics.push((check.source.clone(), d));
        }
    }

    let has_errors = diagnostics
        .iter()
        .any(|(_, d)| d.severity == Severity::Error);
    let should_write = !has_errors || !atomic;
    let mut modified_files = Vec::new();
    if should_write {
        for (path, content) in pending_writes {
            fs::write(&path, content)
                .map_err(|e| format!("Failed to write `{}`: {}", path.display(), e))?;
            modified_files.push(path.to_string_lossy().to_string());
        }
    }

    Ok(RenameOutcome {
        applied: should_write,
        action: if should_write {
            "renamed"
        } else {
            "rolled_back"
        },
        old_tile_id,
        new_tile_id,
        modified_files,
        rechecked_modules,
        tests_passed,
        tests_failed,
        diagnostics,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RenameKind {
    Type,
    Effect,
    Fn,
}

fn validate_rename_ident(name: &str, kind: RenameKind) -> Result<(), String> {
    if name.is_empty() {
        return Err("New symbol name cannot be empty.".into());
    }
    let (toks, diags) = lexer::lex(name);
    if !diags.is_empty() || toks.len() != 2 {
        return Err(format!("`{}` is not a valid Tessera identifier.", name));
    }
    match &toks[0].kind {
        TokenKind::Ident(id) if id == name => {}
        _ => {
            return Err(format!(
                "`{}` is a reserved keyword or invalid identifier in Tessera.",
                name
            ));
        }
    }
    let first = name.chars().next().unwrap();
    match kind {
        RenameKind::Type | RenameKind::Effect if !first.is_ascii_uppercase() => {
            return Err(format!(
                "Type/Effect name `{}` must begin with an uppercase ASCII letter.",
                name
            ));
        }
        RenameKind::Fn if !(first.is_ascii_lowercase() || first == '_') => {
            return Err(format!(
                "Function name `{}` must begin with a lowercase ASCII letter or `_`.",
                name
            ));
        }
        _ => {}
    }
    Ok(())
}

fn rename_in_tile(tile: &mut Tile, old: &str, new: &str, kind: RenameKind) {
    match &mut tile.kind {
        TileKind::Type(t) => {
            let tparams: HashSet<String> = t.type_params.iter().cloned().collect();
            match &mut t.def {
                TypeDef::Newtype { base, refinement } => {
                    if kind == RenameKind::Type {
                        rename_in_type_ref(base, old, new, &tparams);
                    }
                    if let Some(e) = refinement {
                        let mut bound = HashSet::new();
                        bound.insert("self".to_string());
                        rename_in_expr(e, old, new, kind, &tparams, &bound);
                    }
                }
                TypeDef::Record { fields, invariant } => {
                    let mut bound = HashSet::new();
                    for f in fields {
                        if kind == RenameKind::Type {
                            rename_in_type_ref(&mut f.ty, old, new, &tparams);
                        }
                        bound.insert(f.name.clone());
                    }
                    if let Some(e) = invariant {
                        rename_in_expr(e, old, new, kind, &tparams, &bound);
                    }
                }
                TypeDef::Enum { variants } => {
                    if kind == RenameKind::Type {
                        for v in variants {
                            for f in &mut v.fields {
                                rename_in_type_ref(&mut f.ty, old, new, &tparams);
                            }
                        }
                    }
                }
            }
        }
        TileKind::Effect(e) => {
            let tparams = HashSet::new();
            if kind == RenameKind::Type {
                for op in &mut e.ops {
                    for p in &mut op.params {
                        rename_in_type_ref(&mut p.ty, old, new, &tparams);
                    }
                    rename_in_type_ref(&mut op.return_type, old, new, &tparams);
                }
            }
        }
        TileKind::Fn(f) => {
            let tparams: HashSet<String> = f.type_params.iter().cloned().collect();
            let mut param_bound = HashSet::new();
            for p in &mut f.params {
                if kind == RenameKind::Type {
                    rename_in_type_ref(&mut p.ty, old, new, &tparams);
                }
                param_bound.insert(p.name.clone());
            }
            for p in &mut f.params {
                if let Some(e) = &mut p.refinement {
                    rename_in_expr(e, old, new, kind, &tparams, &param_bound);
                }
            }
            if kind == RenameKind::Type {
                rename_in_type_ref(&mut f.return_type, old, new, &tparams);
            }
            if kind == RenameKind::Effect {
                for u in &mut f.uses {
                    if u.effect == old {
                        u.effect = new.to_string();
                    }
                }
            }
            for r in &mut f.requires {
                rename_in_expr(r, old, new, kind, &tparams, &param_bound);
            }
            if let Some(ens) = &mut f.ensures {
                let mut ens_bound = param_bound.clone();
                ens_bound.insert(ens.result_binding.clone());
                for p in &mut ens.predicates {
                    rename_in_expr(p, old, new, kind, &tparams, &ens_bound);
                }
            }
            rename_in_block(&mut f.body, old, new, kind, &tparams, &param_bound);
            for item in &mut f.tests {
                rename_in_test_item(item, old, new, kind, &tparams);
            }
        }
    }
}

fn rename_in_type_ref(tr: &mut TypeRef, old: &str, new: &str, tparams: &HashSet<String>) {
    if !tparams.contains(&tr.name) && tr.name == old {
        tr.name = new.to_string();
    }
    for a in &mut tr.args {
        rename_in_type_ref(a, old, new, tparams);
    }
}

fn rename_in_block(
    b: &mut Block,
    old: &str,
    new: &str,
    kind: RenameKind,
    tparams: &HashSet<String>,
    bound: &HashSet<String>,
) {
    let mut local_bound = bound.clone();
    for s in &mut b.stmts {
        match s {
            Stmt::Let {
                name, ty, value, ..
            } => {
                if kind == RenameKind::Type {
                    if let Some(t) = ty {
                        rename_in_type_ref(t, old, new, tparams);
                    }
                }
                rename_in_expr(value, old, new, kind, tparams, &local_bound);
                local_bound.insert(name.clone());
            }
            Stmt::Return { value, .. } => {
                if let Some(e) = value {
                    rename_in_expr(e, old, new, kind, tparams, &local_bound);
                }
            }
            Stmt::For {
                var, iter, body, ..
            } => {
                rename_in_expr(iter, old, new, kind, tparams, &local_bound);
                let mut loop_bound = local_bound.clone();
                loop_bound.insert(var.clone());
                rename_in_block(body, old, new, kind, tparams, &loop_bound);
            }
            Stmt::Expr { expr, .. } => {
                rename_in_expr(expr, old, new, kind, tparams, &local_bound);
            }
        }
    }
    if let Some(tail) = &mut b.tail {
        rename_in_expr(tail, old, new, kind, tparams, &local_bound);
    }
}

fn rename_in_expr(
    e: &mut Expr,
    old: &str,
    new: &str,
    kind: RenameKind,
    tparams: &HashSet<String>,
    bound: &HashSet<String>,
) {
    match &mut e.kind {
        ExprKind::Ident(name) => {
            if !bound.contains(name.as_str()) && name == old {
                *name = new.to_string();
            }
        }
        ExprKind::FieldAccess { target, .. } => {
            rename_in_expr(target, old, new, kind, tparams, bound);
        }
        ExprKind::Call { callee, args } => {
            rename_in_expr(callee, old, new, kind, tparams, bound);
            for a in args {
                rename_in_expr(&mut a.value, old, new, kind, tparams, bound);
            }
        }
        ExprKind::RecordLit {
            type_name,
            type_args,
            fields,
        } => {
            if kind == RenameKind::Type && !tparams.contains(type_name.as_str()) && type_name == old
            {
                *type_name = new.to_string();
            }
            if kind == RenameKind::Type {
                for ta in type_args {
                    rename_in_type_ref(ta, old, new, tparams);
                }
            }
            for (_, v, _) in fields {
                rename_in_expr(v, old, new, kind, tparams, bound);
            }
        }
        ExprKind::Lambda {
            params,
            return_type,
            body,
        } => {
            let mut lam_bound = bound.clone();
            for p in params {
                if kind == RenameKind::Type {
                    if let Some(t) = &mut p.ty {
                        rename_in_type_ref(t, old, new, tparams);
                    }
                }
                lam_bound.insert(p.name.clone());
            }
            if kind == RenameKind::Type {
                if let Some(r) = return_type {
                    rename_in_type_ref(r, old, new, tparams);
                }
            }
            rename_in_expr(body, old, new, kind, tparams, &lam_bound);
        }
        ExprKind::RecordUpdate { base, updates } => {
            rename_in_expr(base, old, new, kind, tparams, bound);
            for (_, v, _) in updates {
                rename_in_expr(v, old, new, kind, tparams, bound);
            }
        }
        ExprKind::ListLit(xs) => {
            for x in xs {
                rename_in_expr(x, old, new, kind, tparams, bound);
            }
        }
        ExprKind::Unary { expr, .. } | ExprKind::Try(expr) => {
            rename_in_expr(expr, old, new, kind, tparams, bound);
        }
        ExprKind::Binary { left, right, .. } => {
            rename_in_expr(left, old, new, kind, tparams, bound);
            rename_in_expr(right, old, new, kind, tparams, bound);
        }
        ExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            rename_in_expr(cond, old, new, kind, tparams, bound);
            rename_in_block(then_block, old, new, kind, tparams, bound);
            if let Some(eb) = else_branch {
                rename_in_expr(eb, old, new, kind, tparams, bound);
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            rename_in_expr(scrutinee, old, new, kind, tparams, bound);
            for arm in arms {
                let mut arm_bound = bound.clone();
                rename_in_pattern(&mut arm.pattern, old, new, kind, &mut arm_bound);
                rename_in_expr(&mut arm.body, old, new, kind, tparams, &arm_bound);
            }
        }
        ExprKind::Parallel { branches } => {
            for (_, b, _) in branches {
                rename_in_expr(b, old, new, kind, tparams, bound);
            }
        }
        ExprKind::Block(blk) => rename_in_block(blk, old, new, kind, tparams, bound),
        ExprKind::Return(val) => {
            if let Some(v) = val {
                rename_in_expr(v, old, new, kind, tparams, bound);
            }
        }
        ExprKind::IntLit(_)
        | ExprKind::FloatLit(_)
        | ExprKind::BoolLit(_)
        | ExprKind::StringLit(_)
        | ExprKind::UnitLit
        | ExprKind::Todo(_) => {}
    }
}

fn rename_in_pattern(
    p: &mut Pattern,
    old: &str,
    new: &str,
    kind: RenameKind,
    bound: &mut HashSet<String>,
) {
    match p {
        Pattern::Ident(name, _) => {
            bound.insert(name.clone());
        }
        Pattern::Variant { path, args, .. } => {
            if kind == RenameKind::Type {
                if let Some(first) = path.first_mut() {
                    if first == old {
                        *first = new.to_string();
                    }
                }
            }
            for a in args {
                rename_in_pattern(&mut a.pattern, old, new, kind, bound);
            }
        }
        _ => {}
    }
}

fn rename_in_test_item(
    item: &mut TestItem,
    old: &str,
    new: &str,
    kind: RenameKind,
    tparams: &HashSet<String>,
) {
    let mut bound = HashSet::new();
    let stmts = match item {
        TestItem::Case { stmts, .. } => stmts,
        TestItem::Property { params, stmts, .. } => {
            for p in params.iter_mut() {
                if kind == RenameKind::Type {
                    rename_in_type_ref(&mut p.ty, old, new, tparams);
                }
                bound.insert(p.name.clone());
            }
            for p in params.iter_mut() {
                if let Some(e) = &mut p.refinement {
                    rename_in_expr(e, old, new, kind, tparams, &bound);
                }
            }
            stmts
        }
    };
    for s in stmts {
        match s {
            TestStmt::Let {
                name, ty, value, ..
            } => {
                if kind == RenameKind::Type {
                    if let Some(t) = ty {
                        rename_in_type_ref(t, old, new, tparams);
                    }
                }
                rename_in_expr(value, old, new, kind, tparams, &bound);
                bound.insert(name.clone());
            }
            TestStmt::Mock {
                effect,
                params,
                return_expr,
                ..
            } => {
                if kind == RenameKind::Effect && effect == old {
                    *effect = new.to_string();
                }
                let mut mock_bound = bound.clone();
                for p in params.iter() {
                    mock_bound.insert(p.clone());
                }
                rename_in_expr(return_expr, old, new, kind, tparams, &mock_bound);
            }
            TestStmt::Expect { expr, .. } | TestStmt::Expr { expr, .. } => {
                rename_in_expr(expr, old, new, kind, tparams, &bound);
            }
            TestStmt::ExpectCalled { effect, times, .. } => {
                if kind == RenameKind::Effect && effect == old {
                    *effect = new.to_string();
                }
                if let Some(t) = times {
                    rename_in_expr(t, old, new, kind, tparams, &bound);
                }
            }
            TestStmt::ExpectNotCalled { effect, .. } => {
                if kind == RenameKind::Effect && effect == old {
                    *effect = new.to_string();
                }
            }
        }
    }
}

use std::fs;
use std::path::Path;

use crate::checker::{check_module_with_imports, ImportedSymbols};
use crate::diagnostic::{Diagnostic, Severity};
use crate::eval::run_module_tests_with_imports;
use crate::fmt::{format_module, format_tile_shell};
use crate::json::JsonValue;
use crate::lexer;
use crate::parser;
use crate::project::Project;
use crate::prover::prove_module_with_imports;
use crate::span::SourceFile;

#[derive(Debug, Clone)]
pub struct EditOptions {
    pub allow_add: bool,
    pub atomic: bool,
    pub run_tests: bool,
}

impl Default for EditOptions {
    fn default() -> Self {
        Self {
            allow_add: true,
            atomic: true,
            run_tests: true,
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
    pub shell_changed: bool,
    pub tests_passed: usize,
    pub tests_failed: usize,
    pub source_for_diags: SourceFile,
    pub diagnostics: Vec<Diagnostic>,
}

impl EditOutcome {
    pub fn to_json(&self) -> JsonValue {
        let mut diag_arr = Vec::new();
        for d in &self.diagnostics {
            let lc = self.source_for_diags.line_col(d.span.start);
            diag_arr.push(JsonValue::obj(vec![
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
                        ("file", JsonValue::String(self.source_for_diags.name.clone())),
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
            ]));
        }

        JsonValue::obj(vec![
            ("applied", JsonValue::Bool(self.applied)),
            ("action", JsonValue::String(self.action.into())),
            ("tile", JsonValue::String(self.tile_id.clone())),
            (
                "old_shell_hash",
                self.old_shell_hash
                    .clone()
                    .map(JsonValue::String)
                    .unwrap_or(JsonValue::Null),
            ),
            (
                "new_shell_hash",
                self.new_shell_hash
                    .clone()
                    .map(JsonValue::String)
                    .unwrap_or(JsonValue::Null),
            ),
            ("shell_changed", JsonValue::Bool(self.shell_changed)),
            ("kv_cache_preserved", JsonValue::Bool(!self.shell_changed)),
            ("tests_passed", JsonValue::Int(self.tests_passed as i64)),
            ("tests_failed", JsonValue::Int(self.tests_failed as i64)),
            ("diagnostics", JsonValue::Array(diag_arr)),
        ])
    }
}

/// Atomically replace or add a semantic Tile in `file_path`, format canonically,
/// run Tier 1 + Tier 2 + Tier 3 verification in memory, and commit to disk only if valid (when `atomic`).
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
        return Ok(EditOutcome {
            applied: false,
            action: "rejected_syntax",
            tile_id: target_tile_name.to_string(),
            old_shell_hash: None,
            new_shell_hash: None,
            shell_changed: false,
            tests_passed: 0,
            tests_failed: 0,
            source_for_diags: snippet_src,
            diagnostics: snip_diags,
        });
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
    let new_shell_hash = fnv1a_hex(&format_tile_shell(&new_tile));

    // 2. Parse existing file
    let (orig_tokens, orig_lex_diags) = lexer::lex(&orig_text);
    let (orig_mod_opt, orig_parse_diags) = parser::parse(&orig_tokens);
    let mut orig_diags = orig_lex_diags;
    orig_diags.extend(orig_parse_diags);
    let Some(mut module) = orig_mod_opt else {
        return Ok(EditOutcome {
            applied: false,
            action: "rejected_existing_parse",
            tile_id: target_tile_name.to_string(),
            old_shell_hash: None,
            new_shell_hash: Some(new_shell_hash),
            shell_changed: true,
            tests_passed: 0,
            tests_failed: 0,
            source_for_diags: SourceFile::new(file_name, orig_text),
            diagnostics: orig_diags,
        });
    };

    let mod_name = module.module_path.join(".");
    let tile_id = format!("{}::{}", mod_name, new_tile.name());

    let (action, old_shell_hash) = if let Some(pos) = module
        .tiles
        .iter()
        .position(|t| t.name() == target_tile_name)
    {
        let old_hash = fnv1a_hex(&format_tile_shell(&module.tiles[pos]));
        module.tiles[pos] = new_tile;
        ("replaced", Some(old_hash))
    } else if opts.allow_add {
        module.tiles.push(new_tile);
        ("added", None)
    } else {
        return Err(format!(
            "Tile `{}` not found in `{}` (and `--add` not enabled).",
            target_tile_name,
            file_path.display()
        ));
    };

    let shell_changed = old_shell_hash.as_deref() != Some(new_shell_hash.as_str());

    // 3. Re-format canonically and re-parse so spans match the exact formatted output
    let candidate_text = format_module(&module);
    let candidate_src = SourceFile::new(&file_name, &candidate_text);
    let (ctokens, mut all_diags) = lexer::lex(&candidate_text);
    let (cmod_opt, cparse) = parser::parse(&ctokens);
    all_diags.extend(cparse);

    // Resolve cross-module imports if inside a multi-file project
    let project_opt = project_root.and_then(|r| Project::load(r).ok());
    let mut tests_passed = 0usize;
    let mut tests_failed = 0usize;

    if all_diags.iter().all(|d| d.severity != Severity::Error) {
        if let Some(cmod) = &cmod_opt {
            let (explicit_imports, runtime_imports) = if let Some(proj) = &project_opt {
                if let Some(&midx) = proj.module_index.get(&mod_name) {
                    let (ei, ediags) = proj.resolve_explicit_imports(midx);
                    all_diags.extend(ediags);
                    let ri = proj.collect_runtime_imports(midx);
                    (ei, ri)
                } else {
                    (ImportedSymbols::default(), ImportedSymbols::default())
                }
            } else {
                (ImportedSymbols::default(), ImportedSymbols::default())
            };

            if all_diags.iter().all(|d| d.severity != Severity::Error) {
                all_diags.extend(check_module_with_imports(cmod, &explicit_imports));
            }
            if all_diags.iter().all(|d| d.severity != Severity::Error) {
                let proof = prove_module_with_imports(cmod, &explicit_imports);
                all_diags.extend(proof.diagnostics);
            }
            if opts.run_tests && all_diags.iter().all(|d| d.severity != Severity::Error) {
                let rep = run_module_tests_with_imports(cmod, &runtime_imports);
                tests_passed = rep.passed_count();
                tests_failed = rep.failed_count();
                all_diags.extend(rep.diagnostics);
            }
        }
    }

    let has_errors = all_diags.iter().any(|d| d.severity == Severity::Error);
    let should_write = !has_errors || !opts.atomic;
    if should_write {
        fs::write(file_path, &candidate_text)
            .map_err(|e| format!("Failed to write `{}`: {}", file_path.display(), e))?;
    }

    Ok(EditOutcome {
        applied: should_write,
        action: if should_write { action } else { "rolled_back" },
        tile_id,
        old_shell_hash,
        new_shell_hash: Some(new_shell_hash),
        shell_changed,
        tests_passed,
        tests_failed,
        source_for_diags: candidate_src,
        diagnostics: all_diags,
    })
}

/// Safely delete a Tile, refusing if downstream Tiles depend on it unless `force == true`.
pub fn delete_tile_in_file(
    file_path: &Path,
    tile_name: &str,
    project_root: Option<&Path>,
    force: bool,
) -> Result<JsonValue, String> {
    let root = project_root.unwrap_or_else(|| file_path.parent().unwrap_or_else(|| Path::new(".")));
    let proj = Project::load(root)?;
    if !force {
        if let Some(slice) = proj.slice_context(tile_name) {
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

    let text = fs::read_to_string(file_path)
        .map_err(|e| format!("Failed to read `{}`: {}", file_path.display(), e))?;
    let (tokens, _) = lexer::lex(&text);
    let (mod_opt, _) = parser::parse(&tokens);
    let mut module = mod_opt.ok_or_else(|| "Failed to parse file.".to_string())?;
    let before = module.tiles.len();
    module.tiles.retain(|t| t.name() != tile_name);
    if module.tiles.len() == before {
        return Err(format!("Tile `{}` not found in `{}`.", tile_name, file_path.display()));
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

fn fnv1a_hex(s: &str) -> String {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    format!("{:016x}", h)
}

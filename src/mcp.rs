use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use crate::checker::ImportedSymbols;
use crate::codegen_rust::{emit_rust_with_concurrency, ConcurrencyMode, RustEmitOptions};
use crate::context::{render_audit_view, render_slice_json};
use crate::editor::{
    add_test_to_tile_in_file, edit_tile_in_file, rename_symbol_in_project,
    replace_tile_core_in_file, EditOptions,
};
use crate::gbnf::export_gbnf;
use crate::json::{parse_json, JsonValue};
use crate::project::{render_project_check_json, CacheStats, ProjectCache};

const EMBEDDED_SPEC: &str = include_str!("../docs/SPEC.md");

/// Stateful Tessera MCP server holding an incremental in-memory `ProjectCache`
/// so repeated tool calls only re-lex/re-parse/re-check files that actually changed on disk.
pub struct McpServer {
    pub default_root: PathBuf,
    pub cache: ProjectCache,
    pub last_cache_stats: CacheStats,
}

impl McpServer {
    pub fn new(default_root: PathBuf) -> Self {
        Self {
            default_root,
            cache: ProjectCache::new(),
            last_cache_stats: CacheStats::default(),
        }
    }

    /// JSON-RPC 2.0 request dispatcher using this server's incremental cache.
    pub fn handle_request(&mut self, req: &JsonValue) -> Option<JsonValue> {
        let id = req.get("id").cloned();
        let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let params = req.get("params");

        // Notifications (no `id`) require no response per JSON-RPC 2.0.
        let Some(req_id) = id else {
            return None;
        };

        match method {
            "initialize" => Some(jsonrpc_ok(
                req_id,
                JsonValue::obj(vec![
                    ("protocolVersion", JsonValue::String("2024-11-05".into())),
                    (
                        "capabilities",
                        JsonValue::obj(vec![("tools", JsonValue::obj(vec![]))]),
                    ),
                    (
                        "serverInfo",
                        JsonValue::obj(vec![
                            ("name", JsonValue::String("tessera-mcp".into())),
                            ("version", JsonValue::String("1.1.0".into())),
                        ]),
                    ),
                ]),
            )),
            "ping" => Some(jsonrpc_ok(req_id, JsonValue::obj(vec![]))),
            "tools/list" => Some(jsonrpc_ok(
                req_id,
                JsonValue::obj(vec![("tools", JsonValue::Array(tool_definitions()))]),
            )),
            "tools/call" => {
                let tool_name = params
                    .and_then(|p| p.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let arguments = params.and_then(|p| p.get("arguments"));
                let (text, is_error) = self.dispatch_tool(tool_name, arguments);
                Some(jsonrpc_ok(
                    req_id,
                    JsonValue::obj(vec![
                        (
                            "content",
                            JsonValue::Array(vec![JsonValue::obj(vec![
                                ("type", JsonValue::String("text".into())),
                                ("text", JsonValue::String(text)),
                            ])]),
                        ),
                        ("isError", JsonValue::Bool(is_error)),
                    ]),
                ))
            }
            other => Some(jsonrpc_error(
                req_id,
                -32601,
                &format!("Method not found: {}", other),
            )),
        }
    }

    fn resolve_path(&self, args: Option<&JsonValue>, key: &str) -> PathBuf {
        match args.and_then(|a| a.get(key)).and_then(|v| v.as_str()) {
            Some(p) => {
                let pb = PathBuf::from(p);
                if pb.is_absolute() {
                    pb
                } else {
                    self.default_root.join(pb)
                }
            }
            None => self.default_root.clone(),
        }
    }

    fn dispatch_tool(&mut self, name: &str, args: Option<&JsonValue>) -> (String, bool) {
        match name {
            "tessera_spec" => {
                let include_gbnf = args
                    .and_then(|a| a.get("include_gbnf"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if include_gbnf {
                    (
                        format!("{}\n\n```gbnf\n{}\n```", EMBEDDED_SPEC, export_gbnf()),
                        false,
                    )
                } else {
                    (EMBEDDED_SPEC.to_string(), false)
                }
            }
            "tessera_index" => {
                let target = self.resolve_path(args, "path");
                let write = args
                    .and_then(|a| a.get("write"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                match self.cache.load_project(&target) {
                    Ok((proj, stats)) => {
                        self.last_cache_stats = stats;
                        if write {
                            let _ = proj.write_graph_index();
                            (proj.build_graph_json().to_pretty_string(), false)
                        } else if let Some(cached_graph) = proj.load_fresh_graph_index() {
                            (cached_graph.to_pretty_string(), false)
                        } else {
                            (proj.build_graph_json().to_pretty_string(), false)
                        }
                    }
                    Err(e) => (e, true),
                }
            }
            "tessera_context" => {
                let target = self.resolve_path(args, "path");
                let Some(symbol) = args.and_then(|a| a.get("symbol")).and_then(|v| v.as_str())
                else {
                    return ("Missing required argument `symbol`.".into(), true);
                };
                match self.cache.load_project(&target) {
                    Ok((proj, stats)) => {
                        self.last_cache_stats = stats;
                        match proj.slice_context(symbol) {
                            Some(slice) => (render_slice_json(&slice), false),
                            None => (
                                format!("Symbol `{}` not found in `{}`.", symbol, target.display()),
                                true,
                            ),
                        }
                    }
                    Err(e) => (e, true),
                }
            }
            "tessera_check" => {
                let target = self.resolve_path(args, "path");
                match self.cache.load_project(&target) {
                    Ok((proj, mut stats)) => {
                        let (rep, check_stats) = self.cache.check_all_incremental(&proj);
                        stats.modules_check_cached = check_stats.modules_check_cached;
                        stats.modules_rechecked = check_stats.modules_rechecked;
                        self.last_cache_stats = stats;
                        let err = rep.has_errors();
                        (render_project_check_json(&rep), err)
                    }
                    Err(e) => (e, true),
                }
            }
            "tessera_test" => {
                let target = self.resolve_path(args, "path");
                match self.cache.load_project(&target) {
                    Ok((proj, stats)) => {
                        self.last_cache_stats = stats;
                        let rep = proj.test_all();
                        let err = rep.has_errors();
                        let diag_json = render_project_check_json(&rep.check);
                        let summary = JsonValue::obj(vec![
                            (
                                "status",
                                JsonValue::String(if err { "failed" } else { "ok" }.into()),
                            ),
                            ("passed", JsonValue::Int(rep.passed_count() as i64)),
                            ("failed", JsonValue::Int(rep.failed_count() as i64)),
                            (
                                "cases",
                                JsonValue::Array(
                                    rep.results
                                        .iter()
                                        .map(|r| {
                                            JsonValue::obj(vec![
                                                ("tile", JsonValue::String(r.tile.clone())),
                                                ("name", JsonValue::String(r.name.clone())),
                                                ("kind", JsonValue::String(r.kind.into())),
                                                ("passed", JsonValue::Bool(r.passed)),
                                                ("iterations", JsonValue::Int(r.iterations as i64)),
                                            ])
                                        })
                                        .collect(),
                                ),
                            ),
                            (
                                "check_report",
                                parse_json(&diag_json).unwrap_or(JsonValue::Null),
                            ),
                        ]);
                        (summary.to_pretty_string(), err)
                    }
                    Err(e) => (e, true),
                }
            }
            "tessera_edit_tile" => {
                let file_path = self.resolve_path(args, "file");
                let Some(tile_name) = args
                    .and_then(|a| a.get("tile_name"))
                    .and_then(|v| v.as_str())
                else {
                    return ("Missing required argument `tile_name`.".into(), true);
                };
                let Some(source) = args.and_then(|a| a.get("source")).and_then(|v| v.as_str())
                else {
                    return ("Missing required argument `source`.".into(), true);
                };
                let (proj_root, opts) = self.extract_edit_opts(args);
                match edit_tile_in_file(
                    &file_path,
                    tile_name,
                    source,
                    proj_root.as_deref().or(Some(&self.default_root)),
                    opts,
                ) {
                    Ok(outcome) => {
                        if outcome.applied {
                            self.cache.invalidate_file(&file_path);
                        }
                        let is_err = !outcome.applied;
                        (outcome.to_json().to_pretty_string(), is_err)
                    }
                    Err(e) => (e, true),
                }
            }
            "tessera_replace_core" => {
                let file_path = self.resolve_path(args, "file");
                let Some(tile_name) = args
                    .and_then(|a| a.get("tile_name"))
                    .and_then(|v| v.as_str())
                else {
                    return ("Missing required argument `tile_name`.".into(), true);
                };
                let Some(body) = args.and_then(|a| a.get("body")).and_then(|v| v.as_str()) else {
                    return ("Missing required argument `body`.".into(), true);
                };
                let (proj_root, opts) = self.extract_edit_opts(args);
                match replace_tile_core_in_file(
                    &file_path,
                    tile_name,
                    body,
                    proj_root.as_deref().or(Some(&self.default_root)),
                    opts,
                ) {
                    Ok(outcome) => {
                        if outcome.applied {
                            self.cache.invalidate_file(&file_path);
                        }
                        let is_err = !outcome.applied;
                        (outcome.to_json().to_pretty_string(), is_err)
                    }
                    Err(e) => (e, true),
                }
            }
            "tessera_add_test" => {
                let file_path = self.resolve_path(args, "file");
                let Some(tile_name) = args
                    .and_then(|a| a.get("tile_name"))
                    .and_then(|v| v.as_str())
                else {
                    return ("Missing required argument `tile_name`.".into(), true);
                };
                let Some(test_source) = args
                    .and_then(|a| a.get("test_source"))
                    .and_then(|v| v.as_str())
                else {
                    return ("Missing required argument `test_source`.".into(), true);
                };
                let (proj_root, opts) = self.extract_edit_opts(args);
                match add_test_to_tile_in_file(
                    &file_path,
                    tile_name,
                    test_source,
                    proj_root.as_deref().or(Some(&self.default_root)),
                    opts,
                ) {
                    Ok(outcome) => {
                        if outcome.applied {
                            self.cache.invalidate_file(&file_path);
                        }
                        let is_err = !outcome.applied;
                        (outcome.to_json().to_pretty_string(), is_err)
                    }
                    Err(e) => (e, true),
                }
            }
            "tessera_rename_symbol" => {
                let target = self.resolve_path(args, "path");
                let Some(symbol) = args.and_then(|a| a.get("symbol")).and_then(|v| v.as_str())
                else {
                    return ("Missing required argument `symbol`.".into(), true);
                };
                let Some(new_name) = args
                    .and_then(|a| a.get("new_name"))
                    .and_then(|v| v.as_str())
                else {
                    return ("Missing required argument `new_name`.".into(), true);
                };
                let force = args
                    .and_then(|a| a.get("force"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let run_tests = args
                    .and_then(|a| a.get("run_tests"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                match rename_symbol_in_project(&target, symbol, new_name, run_tests, !force) {
                    Ok(outcome) => {
                        if outcome.applied {
                            for f in &outcome.modified_files {
                                self.cache.invalidate_file(Path::new(f));
                            }
                        }
                        let is_err = !outcome.applied;
                        (outcome.to_json().to_pretty_string(), is_err)
                    }
                    Err(e) => (e, true),
                }
            }
            "tessera_audit" => {
                let target = self.resolve_path(args, "path");
                match self.cache.load_project(&target) {
                    Ok((proj, stats)) => {
                        self.last_cache_stats = stats;
                        let mut out = String::new();
                        for lm in &proj.modules {
                            if let Some(m) = &lm.module {
                                out.push_str(&render_audit_view(m));
                                out.push('\n');
                            }
                        }
                        (out, false)
                    }
                    Err(e) => (e, true),
                }
            }
            "tessera_build_rust" => {
                let target = self.resolve_path(args, "path");
                let allow_todo = args
                    .and_then(|a| a.get("allow_todo"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let concurrency = match args
                    .and_then(|a| a.get("concurrency"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("threads")
                {
                    "threads" | "os" => ConcurrencyMode::Threads,
                    "sequential" | "seq" => ConcurrencyMode::Sequential,
                    "async" => ConcurrencyMode::Async,
                    other => {
                        return (
                            format!(
                                "Unsupported `concurrency` mode `{}` (expected `threads`, `sequential`, or `async`).",
                                other
                            ),
                            true,
                        );
                    }
                };
                match self.cache.load_project(&target) {
                    Ok((proj, stats)) => {
                        self.last_cache_stats = stats;
                        let check = proj.check_all();
                        if check.has_errors() {
                            return (render_project_check_json(&check), true);
                        }
                        let stubs = proj.stub_tiles();
                        if !allow_todo && !stubs.is_empty() {
                            return (
                                JsonValue::obj(vec![
                                    ("status", JsonValue::String("failed".into())),
                                    (
                                        "error",
                                        JsonValue::String(format!(
                                            "Cannot build production Rust: {} unimplemented `todo` stub(s) remain.",
                                            stubs.len()
                                        )),
                                    ),
                                    (
                                        "stub_tiles",
                                        JsonValue::Array(
                                            stubs.into_iter().map(JsonValue::String).collect(),
                                        ),
                                    ),
                                ])
                                .to_pretty_string(),
                                true,
                            );
                        }
                        if let Some(out_dir_str) =
                            args.and_then(|a| a.get("out_dir")).and_then(|v| v.as_str())
                        {
                            let out_dir = PathBuf::from(out_dir_str);
                            let abs_out = if out_dir.is_absolute() {
                                out_dir
                            } else {
                                self.default_root.join(out_dir)
                            };
                            let opts = RustEmitOptions {
                                emit_contracts: false,
                                standalone: false,
                            };
                            match proj.build_rust_dir_with_concurrency(&abs_out, opts, concurrency) {
                                Ok(files) => {
                                    let arr: Vec<JsonValue> = files
                                        .into_iter()
                                        .map(|p| JsonValue::String(p.to_string_lossy().to_string()))
                                        .collect();
                                    (
                                        JsonValue::obj(vec![
                                            ("status", JsonValue::String("ok".into())),
                                            ("emitted_files", JsonValue::Array(arr)),
                                        ])
                                        .to_pretty_string(),
                                        false,
                                    )
                                }
                                Err(e) => (e, true),
                            }
                        } else if let Some(m) =
                            proj.modules.first().and_then(|lm| lm.module.as_ref())
                        {
                            (
                                emit_rust_with_concurrency(
                                    m,
                                    &ImportedSymbols::default(),
                                    RustEmitOptions::default(),
                                    concurrency,
                                ),
                                false,
                            )
                        } else {
                            ("No Tessera modules found.".into(), true)
                        }
                    }
                    Err(e) => (e, true),
                }
            }
            other => (format!("Unknown Tessera MCP tool `{}`.", other), true),
        }
    }

    fn extract_edit_opts(&self, args: Option<&JsonValue>) -> (Option<PathBuf>, EditOptions) {
        let force = args
            .and_then(|a| a.get("force"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let run_tests = args
            .and_then(|a| a.get("run_tests"))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let expected_shell_hash = args
            .and_then(|a| a.get("expected_shell_hash"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let expected_core_hash = args
            .and_then(|a| a.get("expected_core_hash"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let proj_root = args
            .and_then(|a| a.get("project_root"))
            .and_then(|v| v.as_str())
            .map(|p| {
                let pb = PathBuf::from(p);
                if pb.is_absolute() {
                    pb
                } else {
                    self.default_root.join(pb)
                }
            });
        (
            proj_root,
            EditOptions {
                allow_add: true,
                atomic: !force,
                run_tests,
                expected_shell_hash,
                expected_core_hash,
            },
        )
    }
}

/// Run the Tessera Model Context Protocol (MCP) JSON-RPC 2.0 server over stdio
/// with a persistent incremental workspace cache.
pub fn run_mcp_stdio(default_root: PathBuf) -> io::Result<()> {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    let mut server = McpServer::new(default_root);
    for line_res in stdin.lock().lines() {
        let line = line_res?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let response = match parse_json(trimmed) {
            Ok(req) => server.handle_request(&req),
            Err(err) => Some(jsonrpc_error(
                JsonValue::Null,
                -32700,
                &format!("Parse error: {}", err),
            )),
        };
        if let Some(resp) = response {
            writeln!(stdout, "{}", resp.to_compact_string())?;
            stdout.flush()?;
        }
    }
    Ok(())
}

/// Stateless JSON-RPC 2.0 dispatcher (backward-compatible helper for one-shot requests/tests).
pub fn handle_mcp_request(req: &JsonValue, default_root: &Path) -> Option<JsonValue> {
    let mut server = McpServer::new(default_root.to_path_buf());
    server.handle_request(req)
}

fn tool_definitions() -> Vec<JsonValue> {
    vec![
        tool_schema(
            "tessera_spec",
            "Return the compact (<4,000 token) Tessera AI Driver Manual (and optionally GGML GBNF grammar).",
            vec![("include_gbnf", "boolean", "Also include GGML GBNF grammar for constrained decoding.")],
            vec![],
        ),
        tool_schema(
            "tessera_index",
            "Index a Tessera file or directory into a compiler-accurate AST semantic Tile Graph with shell/body/tests hashes, stub status, dependencies, and cross-file blast_radius.",
            vec![
                ("path", "string", "Path to .tsr file or project directory (defaults to workspace root)."),
                ("write", "boolean", "Write index to .tessera/graph.json."),
            ],
            vec![],
        ),
        tool_schema(
            "tessera_context",
            "Get a KV-cache-friendly Minimal Context Slice for a symbol: target full code + deterministically ordered dependency Shells ONLY (bodies elided) + blast_radius.",
            vec![
                ("path", "string", "Path to .tsr file or project directory."),
                ("symbol", "string", "Tile name or `module.path::tile_name`."),
            ],
            vec!["symbol"],
        ),
        tool_schema(
            "tessera_check",
            "Run incremental Tier 1 (types, named args, exhaustiveness, granular effects) + Tier 2 (static interval & contract prover) verification.",
            vec![("path", "string", "Path to .tsr file or project directory.")],
            vec![],
        ),
        tool_schema(
            "tessera_test",
            "Run deterministic sandbox tests, mock verification, ensures trace contracts, and built-in property fuzzing with minimal counterexample shrinking.",
            vec![("path", "string", "Path to .tsr file or project directory.")],
            vec![],
        ),
        tool_schema(
            "tessera_edit_tile",
            "Atomically replace or add a semantic Tile by name. Verifies the edited module AND any affected cross-module callers when shell_hash changes, rolls back on errors, and supports optimistic hash locks.",
            vec![
                ("file", "string", "Path to the .tsr file containing the tile."),
                ("tile_name", "string", "Name of the tile to replace (or add if absent)."),
                ("source", "string", "Complete Tessera source of the replacement tile."),
                ("project_root", "string", "Optional project directory for cross-module verification."),
                ("expected_shell_hash", "string", "Optional optimistic lock on the tile's current shell_hash."),
                ("expected_core_hash", "string", "Optional optimistic lock on the tile's current core_hash."),
                ("run_tests", "boolean", "Run inline tests before committing (default: true)."),
                ("force", "boolean", "Write even if verification reports errors (default: false)."),
            ],
            vec!["file", "tile_name", "source"],
        ),
        tool_schema(
            "tessera_replace_core",
            "Replace ONLY a function Tile's implementation body `{ ... }` while physically locking its Shell (@intent, signature, uses, requires, ensures) and inline tests. Ideal for filling `todo` stubs without risking contract drift.",
            vec![
                ("file", "string", "Path to the .tsr file containing the function tile."),
                ("tile_name", "string", "Name of the existing `fn` tile whose body will be replaced."),
                ("body", "string", "Replacement Tessera function body block `{ ... }`."),
                ("project_root", "string", "Optional project directory for cross-module verification."),
                ("expected_shell_hash", "string", "Optional optimistic lock on the tile's current shell_hash."),
                ("expected_core_hash", "string", "Optional optimistic lock on the tile's current core_hash."),
                ("run_tests", "boolean", "Run inline tests before committing (default: true)."),
                ("force", "boolean", "Write even if verification reports errors (default: false)."),
            ],
            vec!["file", "tile_name", "body"],
        ),
        tool_schema(
            "tessera_add_test",
            "Add or update a `case` or `property` block inside a function Tile's inline `tests { ... }` without touching its Shell or Core body.",
            vec![
                ("file", "string", "Path to the .tsr file containing the function tile."),
                ("tile_name", "string", "Name of the existing `fn` tile."),
                ("test_source", "string", "One or more Tessera `case \"...\" { ... }` or `property \"...\" (...) { ... }` blocks."),
                ("project_root", "string", "Optional project directory for cross-module verification."),
                ("expected_shell_hash", "string", "Optional optimistic lock on the tile's current shell_hash."),
                ("expected_core_hash", "string", "Optional optimistic lock on the tile's current core_hash."),
                ("run_tests", "boolean", "Run inline tests before committing (default: true)."),
                ("force", "boolean", "Write even if verification reports errors (default: false)."),
            ],
            vec!["file", "tile_name", "test_source"],
        ),
        tool_schema(
            "tessera_rename_symbol",
            "Project-wide scope-aware AST symbol rename across declaration, same-module references, and all importing modules with atomic verification and rollback.",
            vec![
                ("path", "string", "Path to project directory (defaults to workspace root)."),
                ("symbol", "string", "Tile name or `module.path::tile_name` to rename."),
                ("new_name", "string", "New identifier name."),
                ("run_tests", "boolean", "Run inline tests on all modified modules before committing (default: true)."),
                ("force", "boolean", "Write even if verification reports errors (default: false)."),
            ],
            vec!["symbol", "new_name"],
        ),
        tool_schema(
            "tessera_audit",
            "Produce the Human Audit View showing only @intent, signatures, uses effects, and ensures contracts (all AI implementation bodies elided; flags `todo` stubs).",
            vec![("path", "string", "Path to .tsr file or project directory.")],
            vec![],
        ),
        tool_schema(
            "tessera_build_rust",
            "Compile verified Tessera module(s) to clean, zero-dependency Rust with explicit capability traits (supports `threads`, `sequential`, or `async` concurrency lowering; rejects unimplemented `todo` stubs unless `allow_todo: true`).",
            vec![
                ("path", "string", "Path to .tsr file or project directory."),
                ("out_dir", "string", "Optional output directory for multi-file Rust crate build."),
                ("concurrency", "string", "Concurrency lowering mode: `threads` (default), `sequential`, or `async`."),
                ("allow_todo", "boolean", "Allow compiling files containing `todo` stubs (default: false)."),
            ],
            vec![],
        ),
    ]
}

fn tool_schema(
    name: &str,
    description: &str,
    props: Vec<(&str, &str, &str)>,
    required: Vec<&str>,
) -> JsonValue {
    let prop_entries: Vec<(&str, JsonValue)> = props
        .into_iter()
        .map(|(k, ty, desc)| {
            (
                k,
                JsonValue::obj(vec![
                    ("type", JsonValue::String(ty.into())),
                    ("description", JsonValue::String(desc.into())),
                ]),
            )
        })
        .collect();
    JsonValue::obj(vec![
        ("name", JsonValue::String(name.into())),
        ("description", JsonValue::String(description.into())),
        (
            "inputSchema",
            JsonValue::obj(vec![
                ("type", JsonValue::String("object".into())),
                ("properties", JsonValue::obj(prop_entries)),
                (
                    "required",
                    JsonValue::Array(
                        required
                            .into_iter()
                            .map(|r| JsonValue::String(r.into()))
                            .collect(),
                    ),
                ),
            ]),
        ),
    ])
}

fn jsonrpc_ok(id: JsonValue, result: JsonValue) -> JsonValue {
    JsonValue::obj(vec![
        ("jsonrpc", JsonValue::String("2.0".into())),
        ("id", id),
        ("result", result),
    ])
}

fn jsonrpc_error(id: JsonValue, code: i64, message: &str) -> JsonValue {
    JsonValue::obj(vec![
        ("jsonrpc", JsonValue::String("2.0".into())),
        ("id", id),
        (
            "error",
            JsonValue::obj(vec![
                ("code", JsonValue::Int(code)),
                ("message", JsonValue::String(message.into())),
            ]),
        ),
    ])
}

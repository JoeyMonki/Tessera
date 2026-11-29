use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use crate::codegen_ts::emit_typescript;
use crate::context::{render_audit_view, render_slice_json};
use crate::editor::{edit_tile_in_file, EditOptions};
use crate::gbnf::export_gbnf;
use crate::json::{parse_json, JsonValue};
use crate::project::{render_project_check_json, Project};

const EMBEDDED_SPEC: &str = include_str!("../docs/SPEC.md");

/// Run the Tessera Model Context Protocol (MCP) JSON-RPC 2.0 server over stdio.
pub fn run_mcp_stdio(default_root: PathBuf) -> io::Result<()> {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line_res in stdin.lock().lines() {
        let line = line_res?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let response = match parse_json(trimmed) {
            Ok(req) => handle_mcp_request(&req, &default_root),
            Err(err) => Some(jsonrpc_error(JsonValue::Null, -32700, &format!("Parse error: {}", err))),
        };
        if let Some(resp) = response {
            writeln!(stdout, "{}", resp.to_compact_string())?;
            stdout.flush()?;
        }
    }
    Ok(())
}

/// Pure JSON-RPC 2.0 dispatcher (also directly testable in unit/integration tests).
pub fn handle_mcp_request(req: &JsonValue, default_root: &Path) -> Option<JsonValue> {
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
                        ("version", JsonValue::String("1.0.0".into())),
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
            let (text, is_error) = dispatch_tool(tool_name, arguments, default_root);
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

fn dispatch_tool(name: &str, args: Option<&JsonValue>, default_root: &Path) -> (String, bool) {
    let resolve_path = |key: &str| -> PathBuf {
        match args.and_then(|a| a.get(key)).and_then(|v| v.as_str()) {
            Some(p) => {
                let pb = PathBuf::from(p);
                if pb.is_absolute() {
                    pb
                } else {
                    default_root.join(pb)
                }
            }
            None => default_root.to_path_buf(),
        }
    };

    match name {
        "tessera_spec" => {
            let include_gbnf = args
                .and_then(|a| a.get("include_gbnf"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if include_gbnf {
                (format!("{}\n\n```gbnf\n{}\n```", EMBEDDED_SPEC, export_gbnf()), false)
            } else {
                (EMBEDDED_SPEC.to_string(), false)
            }
        }
        "tessera_index" => {
            let target = resolve_path("path");
            let write = args
                .and_then(|a| a.get("write"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            match Project::load(&target) {
                Ok(proj) => {
                    if write {
                        let _ = proj.write_graph_index();
                    }
                    (proj.build_graph_json().to_pretty_string(), false)
                }
                Err(e) => (e, true),
            }
        }
        "tessera_context" => {
            let target = resolve_path("path");
            let Some(symbol) = args.and_then(|a| a.get("symbol")).and_then(|v| v.as_str()) else {
                return ("Missing required argument `symbol`.".into(), true);
            };
            match Project::load(&target) {
                Ok(proj) => match proj.slice_context(symbol) {
                    Some(slice) => (render_slice_json(&slice), false),
                    None => (format!("Symbol `{}` not found in `{}`.", symbol, target.display()), true),
                },
                Err(e) => (e, true),
            }
        }
        "tessera_check" => {
            let target = resolve_path("path");
            match Project::load(&target) {
                Ok(proj) => {
                    let rep = proj.check_all();
                    let err = rep.has_errors();
                    (render_project_check_json(&rep), err)
                }
                Err(e) => (e, true),
            }
        }
        "tessera_test" => {
            let target = resolve_path("path");
            match Project::load(&target) {
                Ok(proj) => {
                    let rep = proj.test_all();
                    let err = rep.has_errors();
                    let diag_json = render_project_check_json(&rep.check);
                    let summary = JsonValue::obj(vec![
                        ("status", JsonValue::String(if err { "failed" } else { "ok" }.into())),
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
            let file_path = resolve_path("file");
            let Some(tile_name) = args.and_then(|a| a.get("tile_name")).and_then(|v| v.as_str()) else {
                return ("Missing required argument `tile_name`.".into(), true);
            };
            let Some(source) = args.and_then(|a| a.get("source")).and_then(|v| v.as_str()) else {
                return ("Missing required argument `source`.".into(), true);
            };
            let force = args
                .and_then(|a| a.get("force"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let run_tests = args
                .and_then(|a| a.get("run_tests"))
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let proj_root = args
                .and_then(|a| a.get("project_root"))
                .and_then(|v| v.as_str())
                .map(|p| {
                    let pb = PathBuf::from(p);
                    if pb.is_absolute() { pb } else { default_root.join(pb) }
                });
            let opts = EditOptions {
                allow_add: true,
                atomic: !force,
                run_tests,
            };
            match edit_tile_in_file(
                &file_path,
                tile_name,
                source,
                proj_root.as_deref().or(Some(default_root)),
                opts,
            ) {
                Ok(outcome) => (!outcome.applied)
                    .then(|| (outcome.to_json().to_pretty_string(), true))
                    .unwrap_or_else(|| (outcome.to_json().to_pretty_string(), false)),
                Err(e) => (e, true),
            }
        }
        "tessera_audit" => {
            let target = resolve_path("path");
            match Project::load(&target) {
                Ok(proj) => {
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
        "tessera_build_ts" => {
            let target = resolve_path("path");
            match Project::load(&target) {
                Ok(proj) => {
                    let check = proj.check_all();
                    if check.has_errors() {
                        return (render_project_check_json(&check), true);
                    }
                    if let Some(out_dir_str) = args.and_then(|a| a.get("out_dir")).and_then(|v| v.as_str()) {
                        let out_dir = PathBuf::from(out_dir_str);
                        let abs_out = if out_dir.is_absolute() {
                            out_dir
                        } else {
                            default_root.join(out_dir)
                        };
                        match proj.build_typescript_dir(&abs_out) {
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
                    } else if let Some(m) = proj.modules.first().and_then(|lm| lm.module.as_ref()) {
                        (emit_typescript(m), false)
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

fn tool_definitions() -> Vec<JsonValue> {
    vec![
        tool_schema(
            "tessera_spec",
            "Return the compact (<4,000 token) Tessera v0.2 AI Driver Manual (and optionally GGML GBNF grammar).",
            vec![("include_gbnf", "boolean", "Also include GGML GBNF grammar for constrained decoding.")],
            vec![],
        ),
        tool_schema(
            "tessera_index",
            "Index a Tessera file or directory into a semantic Tile Graph with shell_hash, uses, dependencies, and cross-file blast_radius.",
            vec![
                ("path", "string", "Path to .tsr file or project directory (defaults to workspace root)."),
                ("write", "boolean", "Write index to .tessera/graph.json."),
            ],
            vec![],
        ),
        tool_schema(
            "tessera_context",
            "Get a KV-cache-friendly Minimal Context Slice for a symbol: target full code + dependency Shells ONLY (bodies elided) + blast_radius.",
            vec![
                ("path", "string", "Path to .tsr file or project directory."),
                ("symbol", "string", "Tile name or `module.path::tile_name`."),
            ],
            vec!["symbol"],
        ),
        tool_schema(
            "tessera_check",
            "Run Tier 1 (types, named args, exhaustiveness, granular effects) + Tier 2 (static interval & contract prover) verification.",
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
            "Atomically replace or add a semantic Tile by name (no fragile line-number diffs). Auto-formats, verifies, rolls back on errors, and reports shell_hash stability.",
            vec![
                ("file", "string", "Path to the .tsr file containing the tile."),
                ("tile_name", "string", "Name of the tile to replace (or add if absent)."),
                ("source", "string", "Complete Tessera source of the replacement tile."),
                ("project_root", "string", "Optional project directory for cross-module verification."),
                ("run_tests", "boolean", "Run inline tests before committing (default: true)."),
                ("force", "boolean", "Write even if verification reports errors (default: false)."),
            ],
            vec!["file", "tile_name", "source"],
        ),
        tool_schema(
            "tessera_audit",
            "Produce the Human Audit View showing only @intent, signatures, uses effects, and ensures contracts (all AI implementation bodies elided).",
            vec![("path", "string", "Path to .tsr file or project directory.")],
            vec![],
        ),
        tool_schema(
            "tessera_build_ts",
            "Compile verified Tessera module(s) to clean, zero-dependency TypeScript ESM with explicit capability injection.",
            vec![
                ("path", "string", "Path to .tsr file or project directory."),
                ("out_dir", "string", "Optional output directory for multi-file ESM build."),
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

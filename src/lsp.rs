use std::collections::HashMap;
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};

use crate::ast::{Tile, TileKind, TypeDef};
use crate::checker::{check_module_with_imports, ImportedSymbols};
use crate::diagnostic::Severity;
use crate::fmt::{format_module, format_tile_shell};
use crate::json::{parse_json, JsonValue};
use crate::project::Project;
use crate::prover::prove_module_with_imports;
use crate::span::SourceFile;
use crate::check_source;

/// Standard Language Server Protocol (LSP 3.17) server over stdio (`Content-Length` framing).
pub struct LspServer {
    pub workspace_root: Option<PathBuf>,
    pub documents: HashMap<String, String>,
    pub shutdown_requested: bool,
}

impl LspServer {
    pub fn new(workspace_root: Option<PathBuf>) -> Self {
        Self {
            workspace_root,
            documents: HashMap::new(),
            shutdown_requested: false,
        }
    }

    /// Pure request/notification handler returning zero or more JSON-RPC messages (responses/notifications).
    pub fn handle_message(&mut self, msg: &JsonValue) -> Vec<JsonValue> {
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let params = msg.get("params");

        match method {
            "initialize" => {
                if let Some(root_uri) = params
                    .and_then(|p| p.get("rootUri"))
                    .and_then(|v| v.as_str())
                {
                    if let Some(pb) = uri_to_path(root_uri) {
                        self.workspace_root = Some(pb);
                    }
                }
                let caps = JsonValue::obj(vec![
                    ("textDocumentSync", JsonValue::Int(1)), // Full document sync
                    ("hoverProvider", JsonValue::Bool(true)),
                    ("definitionProvider", JsonValue::Bool(true)),
                    ("documentSymbolProvider", JsonValue::Bool(true)),
                    ("documentFormattingProvider", JsonValue::Bool(true)),
                ]);
                let result = JsonValue::obj(vec![
                    ("capabilities", caps),
                    (
                        "serverInfo",
                        JsonValue::obj(vec![
                            ("name", JsonValue::String("tessera-lsp".into())),
                            ("version", JsonValue::String("1.0.0".into())),
                        ]),
                    ),
                ]);
                vec![lsp_response(id.unwrap_or(JsonValue::Null), result)]
            }
            "initialized" => Vec::new(),
            "shutdown" => {
                self.shutdown_requested = true;
                vec![lsp_response(id.unwrap_or(JsonValue::Null), JsonValue::Null)]
            }
            "exit" => Vec::new(),
            "textDocument/didOpen" => {
                if let Some(td) = params.and_then(|p| p.get("textDocument")) {
                    if let (Some(uri), Some(text)) = (
                        td.get("uri").and_then(|v| v.as_str()),
                        td.get("text").and_then(|v| v.as_str()),
                    ) {
                        self.documents.insert(uri.to_string(), text.to_string());
                        return vec![self.diagnose_document(uri, text)];
                    }
                }
                Vec::new()
            }
            "textDocument/didChange" => {
                let uri = params
                    .and_then(|p| p.get("textDocument"))
                    .and_then(|t| t.get("uri"))
                    .and_then(|v| v.as_str());
                let text = params
                    .and_then(|p| p.get("contentChanges"))
                    .and_then(|c| match c {
                        JsonValue::Array(arr) => arr.last(),
                        _ => None,
                    })
                    .and_then(|ch| ch.get("text"))
                    .and_then(|v| v.as_str());
                if let (Some(u), Some(t)) = (uri, text) {
                    self.documents.insert(u.to_string(), t.to_string());
                    return vec![self.diagnose_document(u, t)];
                }
                Vec::new()
            }
            "textDocument/didSave" => {
                if let Some(uri) = params
                    .and_then(|p| p.get("textDocument"))
                    .and_then(|t| t.get("uri"))
                    .and_then(|v| v.as_str())
                {
                    if let Some(text) = self.documents.get(uri).cloned() {
                        return vec![self.diagnose_document(uri, &text)];
                    }
                }
                Vec::new()
            }
            "textDocument/didClose" => {
                if let Some(uri) = params
                    .and_then(|p| p.get("textDocument"))
                    .and_then(|t| t.get("uri"))
                    .and_then(|v| v.as_str())
                {
                    self.documents.remove(uri);
                }
                Vec::new()
            }
            "textDocument/hover" => {
                let Some(req_id) = id else { return Vec::new() };
                let result = self.handle_hover(params).unwrap_or(JsonValue::Null);
                vec![lsp_response(req_id, result)]
            }
            "textDocument/definition" => {
                let Some(req_id) = id else { return Vec::new() };
                let result = self.handle_definition(params).unwrap_or(JsonValue::Null);
                vec![lsp_response(req_id, result)]
            }
            "textDocument/documentSymbol" => {
                let Some(req_id) = id else { return Vec::new() };
                let symbols = self.handle_document_symbols(params);
                vec![lsp_response(req_id, JsonValue::Array(symbols))]
            }
            "textDocument/formatting" => {
                let Some(req_id) = id else { return Vec::new() };
                let edits = self.handle_formatting(params);
                vec![lsp_response(req_id, JsonValue::Array(edits))]
            }
            _ => {
                if let Some(req_id) = id {
                    vec![JsonValue::obj(vec![
                        ("jsonrpc", JsonValue::String("2.0".into())),
                        ("id", req_id),
                        (
                            "error",
                            JsonValue::obj(vec![
                                ("code", JsonValue::Int(-32601)),
                                ("message", JsonValue::String(format!("Method not found: {}", method))),
                            ]),
                        ),
                    ])]
                } else {
                    Vec::new()
                }
            }
        }
    }

    fn diagnose_document(&self, uri: &str, text: &str) -> JsonValue {
        let mut outcome = check_source(uri, text);
        // If inside a workspace with imports, resolve cross-module symbols too
        if let (Some(root), Some(m)) = (&self.workspace_root, &outcome.module) {
            if !m.imports.is_empty() {
                if let Ok(proj) = Project::load(root) {
                    let mod_name = m.module_path.join(".");
                    if let Some(&idx) = proj.module_index.get(&mod_name) {
                        let (imports, imp_diags) = proj.resolve_explicit_imports(idx);
                        let mut diags = imp_diags;
                        if diags.iter().all(|d| d.severity != Severity::Error) {
                            diags.extend(check_module_with_imports(m, &imports));
                        }
                        if diags.iter().all(|d| d.severity != Severity::Error) {
                            diags.extend(prove_module_with_imports(m, &imports).diagnostics);
                        }
                        outcome.diagnostics = diags;
                    }
                }
            }
        }

        let lsp_diags: Vec<JsonValue> = outcome
            .diagnostics
            .iter()
            .map(|d| {
                let s = outcome.source.line_col(d.span.start);
                let e = outcome.source.line_col(d.span.end.max(d.span.start + 1));
                let mut msg = d.message.clone();
                if let Some(fix) = &d.suggested_fix {
                    msg.push_str(&format!("\nSuggested fix: {}", fix));
                }
                JsonValue::obj(vec![
                    (
                        "range",
                        lsp_range(
                            s.line.saturating_sub(1),
                            s.col.saturating_sub(1),
                            e.line.saturating_sub(1),
                            e.col.saturating_sub(1),
                        ),
                    ),
                    (
                        "severity",
                        JsonValue::Int(match d.severity {
                            Severity::Error => 1,
                            Severity::Warning => 2,
                        }),
                    ),
                    ("code", JsonValue::String(d.code.clone())),
                    ("source", JsonValue::String("tessera".into())),
                    ("message", JsonValue::String(msg)),
                ])
            })
            .collect();

        JsonValue::obj(vec![
            ("jsonrpc", JsonValue::String("2.0".into())),
            (
                "method",
                JsonValue::String("textDocument/publishDiagnostics".into()),
            ),
            (
                "params",
                JsonValue::obj(vec![
                    ("uri", JsonValue::String(uri.to_string())),
                    ("diagnostics", JsonValue::Array(lsp_diags)),
                ]),
            ),
        ])
    }

    fn handle_hover(&self, params: Option<&JsonValue>) -> Option<JsonValue> {
        let (uri, line, col) = extract_uri_pos(params)?;
        let text = self.documents.get(uri)?;
        let word = word_at_position(text, line, col)?;

        // Check current document first
        let outcome = check_source(uri, text);
        if let Some(m) = &outcome.module {
            if let Some(tile) = m.tiles.iter().find(|t| t.name() == word) {
                return Some(hover_for_tile(tile, &m.module_path.join(".")));
            }
        }

        // Fall back to project-wide lookup
        if let Some(root) = &self.workspace_root {
            if let Ok(proj) = Project::load(root) {
                if let Some((lm, tile)) = proj.find_tile(&word) {
                    return Some(hover_for_tile(tile, &lm.module_name));
                }
            }
        }
        None
    }

    fn handle_definition(&self, params: Option<&JsonValue>) -> Option<JsonValue> {
        let (uri, line, col) = extract_uri_pos(params)?;
        let text = self.documents.get(uri)?;
        let word = word_at_position(text, line, col)?;

        let outcome = check_source(uri, text);
        if let Some(m) = &outcome.module {
            if let Some(tile) = m.tiles.iter().find(|t| t.name() == word) {
                let s = outcome.source.line_col(tile.span.start);
                let e = outcome.source.line_col(tile.span.end);
                return Some(JsonValue::obj(vec![
                    ("uri", JsonValue::String(uri.to_string())),
                    (
                        "range",
                        lsp_range(
                            s.line.saturating_sub(1),
                            s.col.saturating_sub(1),
                            e.line.saturating_sub(1),
                            e.col.saturating_sub(1),
                        ),
                    ),
                ]));
            }
        }

        if let Some(root) = &self.workspace_root {
            if let Ok(proj) = Project::load(root) {
                if let Some((lm, tile)) = proj.find_tile(&word) {
                    let s = lm.source.line_col(tile.span.start);
                    let e = lm.source.line_col(tile.span.end);
                    return Some(JsonValue::obj(vec![
                        ("uri", JsonValue::String(path_to_uri(&lm.file_path))),
                        (
                            "range",
                            lsp_range(
                                s.line.saturating_sub(1),
                                s.col.saturating_sub(1),
                                e.line.saturating_sub(1),
                                e.col.saturating_sub(1),
                            ),
                        ),
                    ]));
                }
            }
        }
        None
    }

    fn handle_document_symbols(&self, params: Option<&JsonValue>) -> Vec<JsonValue> {
        let Some(uri) = params
            .and_then(|p| p.get("textDocument"))
            .and_then(|t| t.get("uri"))
            .and_then(|v| v.as_str())
        else {
            return Vec::new();
        };
        let Some(text) = self.documents.get(uri) else {
            return Vec::new();
        };
        let outcome = check_source(uri, text);
        let Some(m) = &outcome.module else {
            return Vec::new();
        };

        m.tiles
            .iter()
            .map(|tile| {
                let s = outcome.source.line_col(tile.span.start);
                let e = outcome.source.line_col(tile.span.end);
                let range = lsp_range(
                    s.line.saturating_sub(1),
                    s.col.saturating_sub(1),
                    e.line.saturating_sub(1),
                    e.col.saturating_sub(1),
                );
                let kind = match &tile.kind {
                    TileKind::Type(t) => match t.def {
                        TypeDef::Enum { .. } => 10,    // Enum
                        TypeDef::Record { .. } => 23,  // Struct
                        TypeDef::Newtype { .. } => 26, // TypeParameter/Alias
                    },
                    TileKind::Effect(_) => 11, // Interface
                    TileKind::Fn(_) => 12,     // Function
                };
                JsonValue::obj(vec![
                    ("name", JsonValue::String(tile.name().to_string())),
                    (
                        "detail",
                        JsonValue::String(tile.intent().unwrap_or("").to_string()),
                    ),
                    ("kind", JsonValue::Int(kind)),
                    ("range", range.clone()),
                    ("selectionRange", range),
                ])
            })
            .collect()
    }

    fn handle_formatting(&self, params: Option<&JsonValue>) -> Vec<JsonValue> {
        let Some(uri) = params
            .and_then(|p| p.get("textDocument"))
            .and_then(|t| t.get("uri"))
            .and_then(|v| v.as_str())
        else {
            return Vec::new();
        };
        let Some(text) = self.documents.get(uri) else {
            return Vec::new();
        };
        let outcome = check_source(uri, text);
        let Some(m) = &outcome.module else {
            return Vec::new();
        };
        let formatted = format_module(m);
        let sf = SourceFile::new(uri, text);
        let end_lc = sf.line_col(text.len());
        vec![JsonValue::obj(vec![
            (
                "range",
                lsp_range(
                    0,
                    0,
                    end_lc.line.saturating_sub(1),
                    end_lc.col.saturating_sub(1),
                ),
            ),
            ("newText", JsonValue::String(formatted)),
        ])]
    }
}

/// Run the LSP server loop reading `Content-Length:` framed JSON-RPC messages over stdio.
pub fn run_lsp_stdio(default_root: Option<PathBuf>) -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = io::BufReader::new(stdin.lock());
    let mut writer = stdout.lock();
    let mut server = LspServer::new(default_root);

    loop {
        let mut content_length: Option<usize> = None;
        let mut header = String::new();
        loop {
            header.clear();
            let n = reader.read_line(&mut header)?;
            if n == 0 {
                return Ok(());
            }
            let trimmed = header.trim();
            if trimmed.is_empty() {
                break;
            }
            if let Some(rest) = trimmed.strip_prefix("Content-Length:") {
                content_length = rest.trim().parse::<usize>().ok();
            }
        }

        let Some(len) = content_length else {
            continue;
        };
        let mut body = vec![0u8; len];
        reader.read_exact(&mut body)?;
        let text = String::from_utf8_lossy(&body);

        if let Ok(msg) = parse_json(&text) {
            let is_exit = msg.get("method").and_then(|m| m.as_str()) == Some("exit");
            let responses = server.handle_message(&msg);
            for resp in responses {
                let payload = resp.to_compact_string();
                write!(
                    writer,
                    "Content-Length: {}\r\n\r\n{}",
                    payload.len(),
                    payload
                )?;
            }
            writer.flush()?;
            if is_exit {
                return Ok(());
            }
        }
    }
}

fn hover_for_tile(tile: &Tile, module_name: &str) -> JsonValue {
    let shell = format_tile_shell(tile);
    let md = format!(
        "**`{}::{}`**\n\n```tessera\n{}\n```",
        module_name,
        tile.name(),
        shell.trim()
    );
    JsonValue::obj(vec![(
        "contents",
        JsonValue::obj(vec![
            ("kind", JsonValue::String("markdown".into())),
            ("value", JsonValue::String(md)),
        ]),
    )])
}

fn lsp_response(id: JsonValue, result: JsonValue) -> JsonValue {
    JsonValue::obj(vec![
        ("jsonrpc", JsonValue::String("2.0".into())),
        ("id", id),
        ("result", result),
    ])
}

fn lsp_range(sl: usize, sc: usize, el: usize, ec: usize) -> JsonValue {
    JsonValue::obj(vec![
        (
            "start",
            JsonValue::obj(vec![
                ("line", JsonValue::Int(sl as i64)),
                ("character", JsonValue::Int(sc as i64)),
            ]),
        ),
        (
            "end",
            JsonValue::obj(vec![
                ("line", JsonValue::Int(el as i64)),
                ("character", JsonValue::Int(ec as i64)),
            ]),
        ),
    ])
}

fn extract_uri_pos(params: Option<&JsonValue>) -> Option<(&str, usize, usize)> {
    let p = params?;
    let uri = p.get("textDocument")?.get("uri")?.as_str()?;
    let pos = p.get("position")?;
    let line = pos.get("line")?.as_i64()? as usize;
    let col = pos.get("character")?.as_i64()? as usize;
    Some((uri, line, col))
}

fn word_at_position(text: &str, line_0: usize, col_0: usize) -> Option<String> {
    let line = text.lines().nth(line_0)?;
    let chars: Vec<char> = line.chars().collect();
    if chars.is_empty() {
        return None;
    }
    let idx = col_0.min(chars.len().saturating_sub(1));
    let is_w = |c: char| c.is_ascii_alphanumeric() || c == '_';
    if !is_w(chars[idx]) {
        return None;
    }
    let mut start = idx;
    while start > 0 && is_w(chars[start - 1]) {
        start -= 1;
    }
    let mut end = idx + 1;
    while end < chars.len() && is_w(chars[end]) {
        end += 1;
    }
    Some(chars[start..end].iter().collect())
}

fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let clean = if cfg!(windows) && rest.starts_with('/') && rest.as_bytes().get(2) == Some(&b':') {
        &rest[1..]
    } else {
        rest
    };
    Some(PathBuf::from(clean.replace("%20", " ")))
}

fn path_to_uri(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    if s.starts_with('/') {
        format!("file://{}", s)
    } else {
        format!("file:///{}", s)
    }
}

// Keep unused-import warning away when compiling without cross-file imports
#[allow(dead_code)]
fn _unused(_: ImportedSymbols<'_>) {}

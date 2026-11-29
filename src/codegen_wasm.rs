use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::ast::*;
use crate::codegen_rust::{
    compute_boxed_enum_fields, emit_rust_for_wasm, emit_rust_runtime, escape_rust_ident,
    rust_module_ident,
};
use crate::project::Project;

#[derive(Debug, Clone)]
pub struct WasmBuildOptions {
    pub emit_contracts: bool,
    pub package_name: String,
    pub opt_level: String,
}

impl Default for WasmBuildOptions {
    fn default() -> Self {
        Self {
            emit_contracts: true,
            package_name: "tessera_app".to_string(),
            opt_level: "3".to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct WasmExportMeta {
    pub module_ident: String,
    pub module_path: String,
    pub fn_name: String,
    pub export_symbol: String,
    pub u32_export_symbol: Option<String>,
    pub param_names: Vec<String>,
    pub uses_effects: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct WasmBuildReport {
    pub wasm_path: PathBuf,
    pub js_bridge_path: PathBuf,
    pub inline_js_path: PathBuf,
    pub src_dir: PathBuf,
    pub exported_functions: Vec<WasmExportMeta>,
    pub wasm_bytes: usize,
}

/// Zero-dependency Wasm ABI + JSON codec runtime (`tessera_wasm_rt.rs`).
pub fn emit_wasm_runtime() -> &'static str {
    r#"#![allow(unused_variables, dead_code, unused_parens, non_snake_case, non_camel_case_types, unused_imports, unused_mut)]

use std::alloc::{alloc, dealloc, Layout};
use std::sync::{Mutex, Once};

use crate::tessera_rt::{TsrMap, TsrOrd};

#[derive(Debug, Clone, PartialEq)]
pub enum TsrJson {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Arr(Vec<TsrJson>),
    Obj(Vec<(String, TsrJson)>),
}

impl TsrJson {
    pub fn get(&self, key: &str) -> Option<&TsrJson> {
        match self {
            TsrJson::Obj(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn to_json_string(&self) -> String {
        let mut out = String::new();
        self.write_into(&mut out);
        out
    }

    fn write_into(&self, out: &mut String) {
        match self {
            TsrJson::Null => out.push_str("null"),
            TsrJson::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            TsrJson::Int(n) => out.push_str(&n.to_string()),
            TsrJson::Float(f) => {
                if !f.is_finite() {
                    out.push_str("null");
                } else {
                    let s = format!("{}", f);
                    out.push_str(&s);
                }
            }
            TsrJson::Str(s) => write_json_str(s, out),
            TsrJson::Arr(xs) => {
                out.push('[');
                for (i, item) in xs.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write_into(out);
                }
                out.push(']');
            }
            TsrJson::Obj(fields) => {
                out.push('{');
                for (i, (k, v)) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_json_str(k, out);
                    out.push(':');
                    v.write_into(out);
                }
                out.push('}');
            }
        }
    }
}

fn write_json_str(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self, depth: usize) -> Result<TsrJson, String> {
        if depth > 256 {
            return Err("JSON nesting depth exceeded".into());
        }
        self.skip_ws();
        let Some(b) = self.peek() else {
            return Err("Unexpected end of JSON input".into());
        };
        match b {
            b'n' => self.expect_lit(b"null", TsrJson::Null),
            b't' => self.expect_lit(b"true", TsrJson::Bool(true)),
            b'f' => self.expect_lit(b"false", TsrJson::Bool(false)),
            b'"' => self.parse_string().map(TsrJson::Str),
            b'[' => self.parse_array(depth + 1),
            b'{' => self.parse_object(depth + 1),
            b'-' | b'0'..=b'9' => self.parse_number(),
            other => Err(format!("Unexpected byte `{}` at JSON offset {}", other as char, self.pos)),
        }
    }

    fn expect_lit(&mut self, lit: &[u8], val: TsrJson) -> Result<TsrJson, String> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(format!("Invalid JSON literal at offset {}", self.pos))
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err("Expected `\"`".into());
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                if self.pos >= self.bytes.len() {
                    return Err("Unterminated escape in JSON string".into());
                }
                let esc = self.bytes[self.pos];
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if self.bytes[self.pos..].starts_with(b"\\u") {
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if (0xDC00..=0xDFFF).contains(&low) {
                                    let cp = 0x10000
                                        + (((code as u32 - 0xD800) << 10)
                                            | (low as u32 - 0xDC00));
                                    let ch = char::from_u32(cp)
                                        .ok_or_else(|| "Invalid surrogate pair".to_string())?;
                                    out.push(ch);
                                } else {
                                    return Err("Invalid low surrogate in JSON".into());
                                }
                            } else {
                                return Err("Missing low surrogate in JSON".into());
                            }
                        } else {
                            let ch = char::from_u32(code as u32)
                                .ok_or_else(|| "Invalid unicode escape".to_string())?;
                            out.push(ch);
                        }
                    }
                    _ => return Err("Unknown JSON string escape".into()),
                }
            } else {
                let rest = std::str::from_utf8(&self.bytes[self.pos..])
                    .map_err(|_| "Invalid UTF-8 in JSON string".to_string())?;
                let ch = rest.chars().next().unwrap();
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("Unterminated JSON string".into())
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        if self.pos + 4 > self.bytes.len() {
            return Err("Short \\uXXXX escape".into());
        }
        let s = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
            .map_err(|_| "Invalid hex escape".to_string())?;
        self.pos += 4;
        u16::from_str_radix(s, 16).map_err(|_| "Invalid hex digits in \\uXXXX".to_string())
    }

    fn parse_number(&mut self) -> Result<TsrJson, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let mut is_float = false;
        while let Some(b) = self.peek() {
            match b {
                b'0'..=b'9' => self.pos += 1,
                b'.' | b'e' | b'E' => {
                    is_float = true;
                    self.pos += 1;
                    if matches!(b, b'e' | b'E') && matches!(self.peek(), Some(b'+' | b'-')) {
                        self.pos += 1;
                    }
                }
                _ => break,
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "Invalid UTF-8 in number".to_string())?;
        if is_float {
            let f = s.parse::<f64>().map_err(|_| format!("Invalid float `{}`", s))?;
            if !f.is_finite() {
                return Err(format!("Non-finite float `{}`", s));
            }
            Ok(TsrJson::Float(f))
        } else {
            let n = s.parse::<i64>().map_err(|_| format!("Invalid int `{}`", s))?;
            Ok(TsrJson::Int(n))
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<TsrJson, String> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(TsrJson::Arr(items));
        }
        loop {
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(TsrJson::Arr(items));
                }
                _ => return Err(format!("Expected `,` or `]` at JSON offset {}", self.pos)),
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<TsrJson, String> {
        self.pos += 1; // '{'
        let mut fields = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(TsrJson::Obj(fields));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(format!("Expected `:` at JSON offset {}", self.pos));
            }
            self.pos += 1;
            let val = self.parse_value(depth)?;
            fields.push((key, val));
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(TsrJson::Obj(fields));
                }
                _ => return Err(format!("Expected `,` or `}}` at JSON offset {}", self.pos)),
            }
        }
    }
}

pub fn parse_json(src: &str) -> Result<TsrJson, String> {
    let mut p = JsonParser::new(src);
    let val = p.parse_value(0)?;
    p.skip_ws();
    if p.pos != p.bytes.len() {
        return Err(format!("Trailing JSON characters at offset {}", p.pos));
    }
    Ok(val)
}

pub trait TsrToJson {
    fn to_json(&self) -> TsrJson;
}

pub trait TsrFromJson: Sized {
    fn from_json(v: &TsrJson) -> Result<Self, String>;
}

impl TsrToJson for i64 {
    fn to_json(&self) -> TsrJson {
        TsrJson::Int(*self)
    }
}
impl TsrFromJson for i64 {
    fn from_json(v: &TsrJson) -> Result<Self, String> {
        match v {
            TsrJson::Int(n) => Ok(*n),
            TsrJson::Float(f) if f.is_finite() && f.fract() == 0.0 => Ok(*f as i64),
            _ => Err(format!("Expected Int, found {:?}", v)),
        }
    }
}

impl TsrToJson for f64 {
    fn to_json(&self) -> TsrJson {
        TsrJson::Float(*self)
    }
}
impl TsrFromJson for f64 {
    fn from_json(v: &TsrJson) -> Result<Self, String> {
        match v {
            TsrJson::Float(f) if f.is_finite() => Ok(*f),
            TsrJson::Int(n) => Ok(*n as f64),
            _ => Err(format!("Expected finite Float, found {:?}", v)),
        }
    }
}

impl TsrToJson for bool {
    fn to_json(&self) -> TsrJson {
        TsrJson::Bool(*self)
    }
}
impl TsrFromJson for bool {
    fn from_json(v: &TsrJson) -> Result<Self, String> {
        match v {
            TsrJson::Bool(b) => Ok(*b),
            _ => Err(format!("Expected Bool, found {:?}", v)),
        }
    }
}

impl TsrToJson for String {
    fn to_json(&self) -> TsrJson {
        TsrJson::Str(self.clone())
    }
}
impl TsrFromJson for String {
    fn from_json(v: &TsrJson) -> Result<Self, String> {
        match v {
            TsrJson::Str(s) => Ok(s.clone()),
            _ => Err(format!("Expected String, found {:?}", v)),
        }
    }
}

impl TsrToJson for () {
    fn to_json(&self) -> TsrJson {
        TsrJson::Null
    }
}
impl TsrFromJson for () {
    fn from_json(v: &TsrJson) -> Result<Self, String> {
        match v {
            TsrJson::Null => Ok(()),
            _ => Err(format!("Expected Unit (null), found {:?}", v)),
        }
    }
}

impl<T: TsrToJson> TsrToJson for Box<T> {
    fn to_json(&self) -> TsrJson {
        (**self).to_json()
    }
}
impl<T: TsrFromJson> TsrFromJson for Box<T> {
    fn from_json(v: &TsrJson) -> Result<Self, String> {
        T::from_json(v).map(Box::new)
    }
}

impl<T: TsrToJson> TsrToJson for Vec<T> {
    fn to_json(&self) -> TsrJson {
        TsrJson::Arr(self.iter().map(|x| x.to_json()).collect())
    }
}
impl<T: TsrFromJson> TsrFromJson for Vec<T> {
    fn from_json(v: &TsrJson) -> Result<Self, String> {
        match v {
            TsrJson::Arr(xs) => xs.iter().map(T::from_json).collect(),
            _ => Err(format!("Expected List (JSON array), found {:?}", v)),
        }
    }
}

impl<T: TsrToJson> TsrToJson for Option<T> {
    fn to_json(&self) -> TsrJson {
        match self {
            None => TsrJson::Null,
            Some(x) => x.to_json(),
        }
    }
}
impl<T: TsrFromJson> TsrFromJson for Option<T> {
    fn from_json(v: &TsrJson) -> Result<Self, String> {
        match v {
            TsrJson::Null => Ok(None),
            other => T::from_json(other).map(Some),
        }
    }
}

impl<T: TsrToJson, E: TsrToJson> TsrToJson for Result<T, E> {
    fn to_json(&self) -> TsrJson {
        match self {
            Ok(v) => TsrJson::Obj(vec![("ok".into(), v.to_json())]),
            Err(e) => TsrJson::Obj(vec![("err".into(), e.to_json())]),
        }
    }
}
impl<T: TsrFromJson, E: TsrFromJson> TsrFromJson for Result<T, E> {
    fn from_json(v: &TsrJson) -> Result<Self, String> {
        if let Some(ok_v) = v.get("ok") {
            return T::from_json(ok_v).map(Ok);
        }
        if let Some(err_v) = v.get("err") {
            return E::from_json(err_v).map(Err);
        }
        Err(format!("Expected Result (`{{\"ok\": ...}}` or `{{\"err\": ...}}`), found {:?}", v))
    }
}

impl<K: TsrToJson, V: TsrToJson> TsrToJson for TsrMap<K, V> {
    fn to_json(&self) -> TsrJson {
        TsrJson::Arr(
            self.entries
                .iter()
                .map(|(k, v)| TsrJson::Arr(vec![k.0.to_json(), v.to_json()]))
                .collect(),
        )
    }
}
impl<K: TsrFromJson + Clone + TsrOrd, V: TsrFromJson + Clone> TsrFromJson for TsrMap<K, V> {
    fn from_json(v: &TsrJson) -> Result<Self, String> {
        match v {
            TsrJson::Arr(pairs) => {
                let mut m = TsrMap::empty();
                for pair in pairs {
                    match pair {
                        TsrJson::Arr(kv) if kv.len() == 2 => {
                            let k = K::from_json(&kv[0])?;
                            let val = V::from_json(&kv[1])?;
                            m = m.set(k, val);
                        }
                        _ => return Err("Expected [key, value] pair inside Map array".into()),
                    }
                }
                Ok(m)
            }
            TsrJson::Obj(fields) => {
                let mut m = TsrMap::empty();
                for (ks, val_j) in fields {
                    let k = K::from_json(&TsrJson::Str(ks.clone()))?;
                    let val = V::from_json(val_j)?;
                    m = m.set(k, val);
                }
                Ok(m)
            }
            _ => Err(format!("Expected Map (array of [k,v] or JSON object), found {:?}", v)),
        }
    }
}

static LAST_RESULT: Mutex<Vec<u8>> = Mutex::new(Vec::new());
static LAST_ERROR: Mutex<Vec<u8>> = Mutex::new(Vec::new());
static LAST_U32: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static PANIC_HOOK_INIT: Once = Once::new();

#[link(wasm_import_module = "tessera_host")]
extern "C" {
    fn tsr_effect_call(
        eff_ptr: *const u8,
        eff_len: usize,
        op_ptr: *const u8,
        op_len: usize,
        args_ptr: *const u8,
        args_len: usize,
        out_ptr: *mut usize,
        out_len: *mut usize,
    ) -> i32;

    fn tsr_panic_notify(ptr: *const u8, len: usize);
}

pub fn install_panic_hook() {
    PANIC_HOOK_INIT.call_once(|| {
        std::panic::set_hook(Box::new(|info| {
            let msg = info.to_string();
            let bytes = msg.as_bytes();
            unsafe {
                tsr_panic_notify(bytes.as_ptr(), bytes.len());
            }
        }));
    });
}

#[no_mangle]
pub extern "C" fn tsr_alloc(len: usize) -> *mut u8 {
    let size = len.max(1);
    let layout = Layout::from_size_align(size, 8).unwrap();
    unsafe { alloc(layout) }
}

#[no_mangle]
pub extern "C" fn tsr_dealloc(ptr: *mut u8, len: usize) {
    if ptr.is_null() {
        return;
    }
    let size = len.max(1);
    let layout = Layout::from_size_align(size, 8).unwrap();
    unsafe { dealloc(ptr, layout) }
}

#[no_mangle]
pub extern "C" fn tsr_result_ptr() -> *const u8 {
    LAST_RESULT.lock().unwrap().as_ptr()
}

#[no_mangle]
pub extern "C" fn tsr_result_len() -> usize {
    LAST_RESULT.lock().unwrap().len()
}

#[no_mangle]
pub extern "C" fn tsr_error_ptr() -> *const u8 {
    LAST_ERROR.lock().unwrap().as_ptr()
}

#[no_mangle]
pub extern "C" fn tsr_error_len() -> usize {
    LAST_ERROR.lock().unwrap().len()
}

#[no_mangle]
pub extern "C" fn tsr_u32_ptr() -> *const u32 {
    LAST_U32.lock().unwrap().as_ptr()
}

#[no_mangle]
pub extern "C" fn tsr_u32_len() -> usize {
    LAST_U32.lock().unwrap().len()
}

pub fn read_utf8_arg(ptr: *const u8, len: usize) -> Result<String, String> {
    if len == 0 {
        return Ok(String::new());
    }
    if ptr.is_null() {
        return Err("Null pointer passed to Wasm function".into());
    }
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    std::str::from_utf8(slice)
        .map(|s| s.to_string())
        .map_err(|_| "Invalid UTF-8 argument buffer".to_string())
}

pub fn set_result_json(v: &TsrJson) -> i32 {
    let s = v.to_json_string();
    *LAST_RESULT.lock().unwrap() = s.into_bytes();
    1
}

pub fn set_result_u32(vals: Vec<u32>) -> i32 {
    *LAST_U32.lock().unwrap() = vals;
    1
}

pub fn set_error(msg: impl Into<String>) -> i32 {
    *LAST_ERROR.lock().unwrap() = msg.into().into_bytes();
    0
}

pub fn host_effect_call(effect: &str, op: &str, args: Vec<TsrJson>) -> TsrJson {
    let args_json = TsrJson::Arr(args).to_json_string();
    let mut out_ptr: usize = 0;
    let mut out_len: usize = 0;
    let status = unsafe {
        tsr_effect_call(
            effect.as_ptr(),
            effect.len(),
            op.as_ptr(),
            op.len(),
            args_json.as_ptr(),
            args_json.len(),
            &mut out_ptr as *mut usize,
            &mut out_len as *mut usize,
        )
    };
    let text = if out_len > 0 && out_ptr != 0 {
        let slice = unsafe { std::slice::from_raw_parts(out_ptr as *const u8, out_len) };
        let s = std::str::from_utf8(slice).unwrap_or("").to_string();
        tsr_dealloc(out_ptr as *mut u8, out_len);
        s
    } else {
        String::new()
    };
    if status == 0 {
        panic!("Host effect `{}.{}` failed: {}", effect, op, text);
    }
    if text.is_empty() {
        return TsrJson::Null;
    }
    parse_json(&text).unwrap_or_else(|e| {
        panic!(
            "Invalid JSON returned from host effect `{}.{}`: {} (raw: `{}`)",
            effect, op, e, text
        )
    })
}
"#
}

fn type_ref_is_serializable(tr: &TypeRef, known_pub_types: &HashSet<String>, type_params: &[String]) -> bool {
    match tr.name.as_str() {
        "Int" | "Float" | "Bool" | "String" | "Unit" => true,
        "Fn" => false,
        "List" | "Option" => tr
            .args
            .first()
            .is_some_and(|a| type_ref_is_serializable(a, known_pub_types, type_params)),
        "Map" | "Result" => {
            tr.args.len() == 2
                && type_ref_is_serializable(&tr.args[0], known_pub_types, type_params)
                && type_ref_is_serializable(&tr.args[1], known_pub_types, type_params)
        }
        other => {
            if type_params.iter().any(|tp| tp == other) {
                true
            } else {
                known_pub_types.contains(other)
                    && tr
                        .args
                        .iter()
                        .all(|a| type_ref_is_serializable(a, known_pub_types, type_params))
            }
        }
    }
}

fn resolve_qualified_rs_type(
    tr: &TypeRef,
    type_paths: &HashMap<String, String>,
    type_params: &[String],
) -> String {
    match tr.name.as_str() {
        "Int" => "i64".into(),
        "Float" => "f64".into(),
        "Bool" => "bool".into(),
        "String" => "String".into(),
        "Unit" => "()".into(),
        "List" => {
            let inner = tr
                .args
                .first()
                .map(|a| resolve_qualified_rs_type(a, type_paths, type_params))
                .unwrap_or_else(|| "()".into());
            format!("Vec<{}>", inner)
        }
        "Option" => {
            let inner = tr
                .args
                .first()
                .map(|a| resolve_qualified_rs_type(a, type_paths, type_params))
                .unwrap_or_else(|| "()".into());
            format!("Option<{}>", inner)
        }
        "Result" => {
            let ok = tr
                .args
                .first()
                .map(|a| resolve_qualified_rs_type(a, type_paths, type_params))
                .unwrap_or_else(|| "()".into());
            let err = tr
                .args
                .get(1)
                .map(|a| resolve_qualified_rs_type(a, type_paths, type_params))
                .unwrap_or_else(|| "String".into());
            format!("Result<{}, {}>", ok, err)
        }
        "Map" => {
            let k = tr
                .args
                .first()
                .map(|a| resolve_qualified_rs_type(a, type_paths, type_params))
                .unwrap_or_else(|| "String".into());
            let v = tr
                .args
                .get(1)
                .map(|a| resolve_qualified_rs_type(a, type_paths, type_params))
                .unwrap_or_else(|| "()".into());
            format!("crate::tessera_rt::TsrMap<{}, {}>", k, v)
        }
        other => {
            if type_params.iter().any(|tp| tp == other) {
                return escape_rust_ident(other);
            }
            let base = type_paths
                .get(other)
                .cloned()
                .unwrap_or_else(|| escape_rust_ident(other));
            if tr.args.is_empty() {
                base
            } else {
                let args: Vec<String> = tr
                    .args
                    .iter()
                    .map(|a| resolve_qualified_rs_type(a, type_paths, type_params))
                    .collect();
                format!("{}<{}>", base, args.join(", "))
            }
        }
    }
}

fn emit_wasm_bridge(project: &Project) -> (String, Vec<WasmExportMeta>) {
    let mut out = String::from(
        "// Auto-generated by Tessera v1.0 `--target wasm` bridge emitter.\n\
         #![allow(unused_variables, dead_code, unused_parens, non_snake_case, non_camel_case_types, unused_imports, unused_mut)]\n\n\
         use crate::tessera_wasm_rt::*;\n\n",
    );

    let mut exported_fns = Vec::new();
    let mut emitted_effects: HashSet<(String, String)> = HashSet::new();

    // First pass: collect per-module visible public types and effects.
    let mut mod_pub_types: Vec<HashMap<String, String>> = Vec::with_capacity(project.modules.len());
    let mut mod_pub_type_set: Vec<HashSet<String>> = Vec::with_capacity(project.modules.len());
    let mut mod_effects: Vec<HashMap<String, (String, &EffectTile)>> =
        Vec::with_capacity(project.modules.len());
    let mut serializable_types: HashSet<(String, String)> = HashSet::new();

    for (idx, lm) in project.modules.iter().enumerate() {
        let mut tpaths = HashMap::new();
        let mut tset = HashSet::new();
        let mut effs = HashMap::new();
        if let Some(m) = &lm.module {
            let mod_ident = rust_module_ident(&m.module_path);
            for tile in &m.tiles {
                if !tile.is_pub {
                    continue;
                }
                match &tile.kind {
                    TileKind::Type(t) => {
                        tpaths.insert(
                            t.name.clone(),
                            format!("crate::{}::{}", mod_ident, escape_rust_ident(&t.name)),
                        );
                        tset.insert(t.name.clone());
                    }
                    TileKind::Effect(e) => {
                        effs.insert(e.name.clone(), (mod_ident.clone(), e));
                    }
                    TileKind::Fn(_) => {}
                }
            }
            let (imports, _) = project.resolve_explicit_imports(idx);
            for imp in &m.imports {
                let imp_mod_ident = rust_module_ident(&imp.path);
                for sym in &imp.symbols {
                    if imports.types.contains_key(sym) {
                        tpaths.insert(
                            sym.clone(),
                            format!("crate::{}::{}", imp_mod_ident, escape_rust_ident(sym)),
                        );
                        tset.insert(sym.clone());
                    }
                    if let Some(&ef) = imports.effects.get(sym) {
                        effs.insert(sym.clone(), (imp_mod_ident.clone(), ef));
                    }
                }
            }
        }
        mod_pub_types.push(tpaths);
        mod_pub_type_set.push(tset);
        mod_effects.push(effs);
    }

    // Second pass: emit TsrToJson / TsrFromJson for all serializable public types.
    for (idx, lm) in project.modules.iter().enumerate() {
        let Some(m) = &lm.module else {
            continue;
        };
        let mod_ident = rust_module_ident(&m.module_path);
        let (imports, _) = project.resolve_explicit_imports(idx);
        let mut all_visible_types: HashMap<String, &TypeTile> = imports.types.clone();
        for tile in &m.tiles {
            if let TileKind::Type(t) = &tile.kind {
                all_visible_types.insert(t.name.clone(), t);
            }
        }
        let boxed_fields = compute_boxed_enum_fields(&all_visible_types);
        let tpaths = &mod_pub_types[idx];
        let tset = &mod_pub_type_set[idx];

        for tile in &m.tiles {
            if !tile.is_pub {
                continue;
            }
            let TileKind::Type(td) = &tile.kind else {
                continue;
            };
            let is_ser = match &td.def {
                TypeDef::Newtype { base, .. } => type_ref_is_serializable(base, tset, &td.type_params),
                TypeDef::Record { fields, .. } => fields
                    .iter()
                    .all(|f| type_ref_is_serializable(&f.ty, tset, &td.type_params)),
                TypeDef::Enum { variants } => variants.iter().all(|v| {
                    v.fields
                        .iter()
                        .all(|f| type_ref_is_serializable(&f.ty, tset, &td.type_params))
                }),
            };
            if !is_ser {
                continue;
            }
            serializable_types.insert((mod_ident.clone(), td.name.clone()));

            let qtype_base = format!("crate::{}::{}", mod_ident, escape_rust_ident(&td.name));
            let (to_decl, from_decl, tuse) = if td.type_params.is_empty() {
                (String::new(), String::new(), String::new())
            } else {
                let to_b: Vec<String> = td
                    .type_params
                    .iter()
                    .map(|p| {
                        format!(
                            "{}: Clone + PartialEq + crate::tessera_rt::TsrOrd + std::fmt::Debug + Send + Sync + 'static + TsrToJson",
                            escape_rust_ident(p)
                        )
                    })
                    .collect();
                let from_b: Vec<String> = td
                    .type_params
                    .iter()
                    .map(|p| {
                        format!(
                            "{}: Clone + PartialEq + crate::tessera_rt::TsrOrd + std::fmt::Debug + Send + Sync + 'static + TsrFromJson",
                            escape_rust_ident(p)
                        )
                    })
                    .collect();
                let u: Vec<String> = td.type_params.iter().map(|p| escape_rust_ident(p)).collect();
                (
                    format!("<{}>", to_b.join(", ")),
                    format!("<{}>", from_b.join(", ")),
                    format!("<{}>", u.join(", ")),
                )
            };
            let full_ty = format!("{}{}", qtype_base, tuse);

            match &td.def {
                TypeDef::Newtype { base, .. } => {
                    let base_rs = resolve_qualified_rs_type(base, tpaths, &td.type_params);
                    out.push_str(&format!(
                        "impl{} TsrToJson for {} {{\n  fn to_json(&self) -> TsrJson {{\n    self.value.to_json()\n  }}\n}}\n",
                        to_decl, full_ty
                    ));
                    out.push_str(&format!(
                        "impl{} TsrFromJson for {} {{\n  fn from_json(v: &TsrJson) -> Result<Self, String> {{\n    let raw = <{}>::from_json(v)?;\n    Ok({}(raw))\n  }}\n}}\n\n",
                        from_decl, full_ty, base_rs, qtype_base
                    ));
                }
                TypeDef::Record { fields, invariant } => {
                    let mut to_entries = String::new();
                    let mut from_fields = String::new();
                    for f in fields {
                        let fid = escape_rust_ident(&f.name);
                        let frs = resolve_qualified_rs_type(&f.ty, tpaths, &td.type_params);
                        to_entries.push_str(&format!(
                            "      ({:?}.into(), self.{}.to_json()),\n",
                            f.name, fid
                        ));
                        from_fields.push_str(&format!(
                            "      {}: <{}>::from_json(v.get({:?}).ok_or_else(|| format!(\"Missing field `{}` on `{}`\"))?)?,\n",
                            fid, frs, f.name, f.name, td.name
                        ));
                    }
                    out.push_str(&format!(
                        "impl{} TsrToJson for {} {{\n  fn to_json(&self) -> TsrJson {{\n    TsrJson::Obj(vec![\n{}    ])\n  }}\n}}\n",
                        to_decl, full_ty, to_entries
                    ));
                    let check_call = if invariant.is_some() { ".__check()" } else { "" };
                    out.push_str(&format!(
                        "impl{} TsrFromJson for {} {{\n  fn from_json(v: &TsrJson) -> Result<Self, String> {{\n    let rec = {} {{\n{}    }}{};\n    Ok(rec)\n  }}\n}}\n\n",
                        from_decl, full_ty, qtype_base, from_fields, check_call
                    ));
                }
                TypeDef::Enum { variants } => {
                    let mut to_arms = String::new();
                    let mut from_arms = String::new();
                    for v in variants {
                        let vname = escape_rust_ident(&v.name);
                        if v.fields.is_empty() {
                            to_arms.push_str(&format!(
                                "      {}::{} => TsrJson::Obj(vec![(\"variant\".into(), TsrJson::Str({:?}.into()))]),\n",
                                qtype_base, vname, v.name
                            ));
                            from_arms.push_str(&format!(
                                "      {:?} => Ok({}::{}),\n",
                                v.name, qtype_base, vname
                            ));
                        } else {
                            let pat_binds: Vec<String> =
                                v.fields.iter().map(|f| escape_rust_ident(&f.name)).collect();
                            let mut obj_fields = format!(
                                "(\"variant\".into(), TsrJson::Str({:?}.into())), ",
                                v.name
                            );
                            let mut init_fields = String::new();
                            for f in &v.fields {
                                let fid = escape_rust_ident(&f.name);
                                let frs = resolve_qualified_rs_type(&f.ty, tpaths, &td.type_params);
                                obj_fields.push_str(&format!(
                                    "({:?}.into(), {}.to_json()), ",
                                    f.name, fid
                                ));
                                let parsed_expr = format!(
                                    "<{}>::from_json(v.get({:?}).ok_or_else(|| format!(\"Missing field `{}` on `{}.{}`\"))?)?",
                                    frs, f.name, f.name, td.name, v.name
                                );
                                let wrapped = if boxed_fields.contains(&(
                                    td.name.clone(),
                                    v.name.clone(),
                                    f.name.clone(),
                                )) {
                                    format!("Box::new({})", parsed_expr)
                                } else {
                                    parsed_expr
                                };
                                init_fields.push_str(&format!("{}: {}, ", fid, wrapped));
                            }
                            to_arms.push_str(&format!(
                                "      {}::{} {{ {} }} => TsrJson::Obj(vec![{}]),\n",
                                qtype_base,
                                vname,
                                pat_binds.join(", "),
                                obj_fields
                            ));
                            from_arms.push_str(&format!(
                                "      {:?} => Ok({}::{} {{ {} }}),\n",
                                v.name, qtype_base, vname, init_fields
                            ));
                        }
                    }
                    out.push_str(&format!(
                        "impl{} TsrToJson for {} {{\n  fn to_json(&self) -> TsrJson {{\n    match self {{\n{}    }}\n  }}\n}}\n",
                        to_decl, full_ty, to_arms
                    ));
                    out.push_str(&format!(
                        "impl{} TsrFromJson for {} {{\n  fn from_json(v: &TsrJson) -> Result<Self, String> {{\n    let tag = match v {{\n      TsrJson::Str(s) => s.as_str(),\n      TsrJson::Obj(_) => match v.get(\"variant\") {{\n        Some(TsrJson::Str(s)) => s.as_str(),\n        _ => return Err(\"Missing string `variant` tag on enum `{}`\".into()),\n      }},\n      _ => return Err(\"Expected string or object with `variant` for enum `{}`\".into()),\n    }};\n    match tag {{\n{}      other => Err(format!(\"Unknown variant `{{}}` for enum `{}`\", other)),\n    }}\n  }}\n}}\n\n",
                        from_decl, full_ty, td.name, td.name, from_arms, td.name
                    ));
                }
            }
        }
    }

    // Third pass: emit Wasm host effect adapter structs for every public serializable effect.
    for (idx, lm) in project.modules.iter().enumerate() {
        let Some(m) = &lm.module else {
            continue;
        };
        let mod_ident = rust_module_ident(&m.module_path);
        let tpaths = &mod_pub_types[idx];
        let tset = &mod_pub_type_set[idx];
        for tile in &m.tiles {
            if !tile.is_pub {
                continue;
            }
            let TileKind::Effect(ef) = &tile.kind else {
                continue;
            };
            let ops_ok = ef.ops.iter().all(|op| {
                op.params.iter().all(|p| type_ref_is_serializable(&p.ty, tset, &[]))
                    && type_ref_is_serializable(&op.return_type, tset, &[])
            });
            if !ops_ok {
                continue;
            }
            emitted_effects.insert((mod_ident.clone(), ef.name.clone()));
            let adapter = format!("__WasmEff_{}_{}", mod_ident, ef.name);
            out.push_str(&format!("pub struct {};\n", adapter));
            out.push_str(&format!(
                "impl crate::{}::{}Effect for {} {{\n",
                mod_ident, ef.name, adapter
            ));
            for op in &ef.ops {
                let ps: Vec<String> = op
                    .params
                    .iter()
                    .map(|p| {
                        format!(
                            "{}: {}",
                            escape_rust_ident(&p.name),
                            resolve_qualified_rs_type(&p.ty, tpaths, &[])
                        )
                    })
                    .collect();
                let params_str = if ps.is_empty() {
                    "&self".to_string()
                } else {
                    format!("&self, {}", ps.join(", "))
                };
                let ret_rs = resolve_qualified_rs_type(&op.return_type, tpaths, &[]);
                let arg_vals: Vec<String> = op
                    .params
                    .iter()
                    .map(|p| format!("{}.to_json()", escape_rust_ident(&p.name)))
                    .collect();
                out.push_str(&format!(
                    "  fn {}({}) -> {} {{\n    let __raw = host_effect_call({:?}, {:?}, vec![{}]);\n    <{}>::from_json(&__raw).unwrap_or_else(|e| panic!(\"Invalid return value from host effect `{}.{}`: {{}}\", e))\n  }}\n",
                    escape_rust_ident(&op.name),
                    params_str,
                    ret_rs,
                    ef.name,
                    op.name,
                    arg_vals.join(", "),
                    ret_rs,
                    ef.name,
                    op.name
                ));
            }
            out.push_str("}\n\n");
        }
    }

    // Fourth pass: emit `extern "C"` Wasm exports for every non-generic, serializable `pub fn`.
    for (idx, lm) in project.modules.iter().enumerate() {
        let Some(m) = &lm.module else {
            continue;
        };
        let mod_ident = rust_module_ident(&m.module_path);
        let mod_path_str = m.module_path.join(".");
        let tpaths = &mod_pub_types[idx];
        let tset = &mod_pub_type_set[idx];
        let effs = &mod_effects[idx];

        for tile in &m.tiles {
            if !tile.is_pub {
                continue;
            }
            let TileKind::Fn(f) = &tile.kind else {
                continue;
            };
            if !f.type_params.is_empty() {
                continue;
            }
            let sig_ok = f
                .params
                .iter()
                .all(|p| type_ref_is_serializable(&p.ty, tset, &[]))
                && type_ref_is_serializable(&f.return_type, tset, &[]);
            if !sig_ok {
                continue;
            }

            let mut used_effs: BTreeSet<String> = BTreeSet::new();
            for u in &f.uses {
                used_effs.insert(u.effect.clone());
            }
            let mut eff_adapters = Vec::new();
            let mut effs_ready = true;
            for eff_name in &used_effs {
                if let Some((owner_mod, _)) = effs.get(eff_name) {
                    if emitted_effects.contains(&(owner_mod.clone(), eff_name.clone())) {
                        eff_adapters.push(format!("&__WasmEff_{}_{}", owner_mod, eff_name));
                    } else {
                        effs_ready = false;
                    }
                } else {
                    effs_ready = false;
                }
            }
            if !effs_ready {
                continue;
            }

            let export_sym = format!("tsr_fn__{}__{}", mod_ident, f.name);
            let mut decode_stmts = String::new();
            let mut call_args = Vec::new();
            for (i, p) in f.params.iter().enumerate() {
                let prs = resolve_qualified_rs_type(&p.ty, tpaths, &[]);
                let local = format!("__arg_{}", i);
                decode_stmts.push_str(&format!(
                    "  let {}: {} = match __arr.get({}).map(<{}>::from_json) {{\n    Some(Ok(v)) => v,\n    Some(Err(e)) => return set_error(format!(\"Argument `{}` ({}): {{}}\", e)),\n    None => return set_error(\"Missing argument `{}` for `{}.{}`\"),\n  }};\n",
                    local, prs, i, prs, p.name, i, p.name, mod_path_str, f.name
                ));
                call_args.push(local);
            }
            call_args.extend(eff_adapters.clone());

            let fn_call = format!(
                "crate::{}::{}({})",
                mod_ident,
                escape_rust_ident(&f.name),
                call_args.join(", ")
            );

            out.push_str(&format!(
                "#[no_mangle]\npub extern \"C\" fn {}(args_ptr: *const u8, args_len: usize) -> i32 {{\n  install_panic_hook();\n  let __raw = match read_utf8_arg(args_ptr, args_len) {{\n    Ok(s) => s,\n    Err(e) => return set_error(e),\n  }};\n  let __parsed = match parse_json(&__raw) {{\n    Ok(TsrJson::Arr(xs)) => xs,\n    Ok(_) => return set_error(\"Arguments payload must be a JSON array\"),\n    Err(e) => return set_error(format!(\"JSON parse error: {{}}\", e)),\n  }};\n  let __arr = __parsed;\n{}  let __out = {};\n  set_result_json(&__out.to_json())\n}}\n\n",
                export_sym, decode_stmts, fn_call
            ));

            // Zero-copy u32 pixel/integer fast-path for `pub fn ... -> List<Int>`
            let is_list_int = f.return_type.name == "List"
                && f.return_type
                    .args
                    .first()
                    .is_some_and(|a| a.name == "Int");
            let u32_sym = if is_list_int {
                let sym = format!("tsr_u32__{}__{}", mod_ident, f.name);
                out.push_str(&format!(
                    "#[no_mangle]\npub extern \"C\" fn {}(args_ptr: *const u8, args_len: usize) -> i32 {{\n  install_panic_hook();\n  let __raw = match read_utf8_arg(args_ptr, args_len) {{\n    Ok(s) => s,\n    Err(e) => return set_error(e),\n  }};\n  let __parsed = match parse_json(&__raw) {{\n    Ok(TsrJson::Arr(xs)) => xs,\n    Ok(_) => return set_error(\"Arguments payload must be a JSON array\"),\n    Err(e) => return set_error(format!(\"JSON parse error: {{}}\", e)),\n  }};\n  let __arr = __parsed;\n{}  let __out: Vec<i64> = {};\n  let __packed: Vec<u32> = __out.into_iter().map(|v| v as u32).collect();\n  set_result_u32(__packed)\n}}\n\n",
                    sym, decode_stmts, fn_call
                ));
                Some(sym)
            } else {
                None
            };

            exported_fns.push(WasmExportMeta {
                module_ident: mod_ident.clone(),
                module_path: mod_path_str.clone(),
                fn_name: f.name.clone(),
                export_symbol: export_sym,
                u32_export_symbol: u32_sym,
                param_names: f.params.iter().map(|p| p.name.clone()).collect(),
                uses_effects: used_effs.into_iter().collect(),
            });
        }
    }

    let _ = serializable_types;
    (out, exported_fns)
}

/// Emit a zero-dependency ES module (`tessera_wasm.js`) compatible with both Browsers and Node.js.
pub fn emit_wasm_js_bridge(wasm_file_name: &str, exports: &[WasmExportMeta]) -> String {
    let mut manifest_entries = String::new();
    for e in exports {
        let u32_str = match &e.u32_export_symbol {
            Some(s) => format!("{:?}", s),
            None => "null".to_string(),
        };
        let params: Vec<String> = e.param_names.iter().map(|p| format!("{:?}", p)).collect();
        let effs: Vec<String> = e.uses_effects.iter().map(|ef| format!("{:?}", ef)).collect();
        manifest_entries.push_str(&format!(
            "  {{ mod: {:?}, modPath: {:?}, fn: {:?}, sym: {:?}, u32Sym: {}, params: [{}], effects: [{}] }},\n",
            e.module_ident,
            e.module_path,
            e.fn_name,
            e.export_symbol,
            u32_str,
            params.join(", "),
            effs.join(", ")
        ));
    }

    format!(
        r#"// Auto-generated by Tessera v1.0 `--target wasm` (Zero-Dependency Browser + Node ES Module)
const DEFAULT_WASM_FILE = {wasm_file:?};

export const TESSERA_EXPORTS = [
{manifest_entries}];

async function loadWasmBytes(source) {{
  if (source instanceof WebAssembly.Module) {{
    return {{ module: source }};
  }}
  if (source instanceof ArrayBuffer) {{
    return {{ bytes: new Uint8Array(source) }};
  }}
  if (ArrayBuffer.isView(source)) {{
    return {{ bytes: new Uint8Array(source.buffer, source.byteOffset, source.byteLength) }};
  }}
  const urlStr = source instanceof URL ? source.href : String(source);
  if (typeof window !== "undefined" || urlStr.startsWith("http://") || urlStr.startsWith("https://")) {{
    const resp = await fetch(urlStr);
    if (!resp.ok) {{
      throw new Error(`Failed to fetch Tessera Wasm module from ${{urlStr}}: HTTP ${{resp.status}}`);
    }}
    return {{ bytes: new Uint8Array(await resp.arrayBuffer()) }};
  }}
  const fs = await import("node:fs/promises");
  const filePath = source instanceof URL ? source : urlStr;
  const buf = await fs.readFile(filePath);
  return {{ bytes: new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength) }};
}}

/**
 * Instantiate a Tessera-compiled `.wasm` module and bind explicit host effect capabilities.
 * @param {{string|URL|ArrayBuffer|Uint8Array|WebAssembly.Module}} [source]
 * @param {{{{ effects?: Record<string, Record<string, Function>>, onEffect?: Function }}}} [options]
 */
export async function loadTesseraWasm(source = new URL(DEFAULT_WASM_FILE, import.meta.url), options = {{}}) {{
  const effects = options.effects || {{}};
  const onEffect = typeof options.onEffect === "function" ? options.onEffect : null;
  const encoder = new TextEncoder();
  const decoder = new TextDecoder("utf-8");

  let exports = null;
  let lastPanic = null;

  function memU8() {{
    return new Uint8Array(exports.memory.buffer);
  }}

  function readStr(ptr, len) {{
    if (!len) return "";
    return decoder.decode(new Uint8Array(exports.memory.buffer, ptr, len));
  }}

  function writeStr(str) {{
    const bytes = encoder.encode(str);
    const ptr = exports.tsr_alloc(bytes.length);
    memU8().set(bytes, ptr);
    return {{ ptr, len: bytes.length }};
  }}

  const importObject = {{
    tessera_host: {{
      tsr_panic_notify(ptr, len) {{
        lastPanic = readStr(ptr, len);
      }},
      tsr_effect_call(effPtr, effLen, opPtr, opLen, argsPtr, argsLen, outPtrPtr, outLenPtr) {{
        const effName = readStr(effPtr, effLen);
        const opName = readStr(opPtr, opLen);
        const argsRaw = readStr(argsPtr, argsLen);
        const view = new DataView(exports.memory.buffer);
        try {{
          const args = argsRaw ? JSON.parse(argsRaw) : [];
          const effGroup = effects[effName];
          const handler = effGroup && effGroup[opName];
          if (typeof handler !== "function") {{
            throw new Error(`Missing host effect capability handler: ${{effName}}.${{opName}}`);
          }}
          const ret = handler(...args);
          if (onEffect) {{
            try {{ onEffect(effName, opName, args, ret); }} catch (_) {{}}
          }}
          const encoded = JSON.stringify(ret === undefined ? null : ret);
          const {{ ptr, len }} = writeStr(encoded);
          const dv = new DataView(exports.memory.buffer);
          dv.setUint32(outPtrPtr, ptr, true);
          dv.setUint32(outLenPtr, len, true);
          return 1;
        }} catch (err) {{
          const msg = err && err.message ? String(err.message) : String(err);
          const {{ ptr, len }} = writeStr(msg);
          const dv = new DataView(exports.memory.buffer);
          dv.setUint32(outPtrPtr, ptr, true);
          dv.setUint32(outLenPtr, len, true);
          return 0;
        }}
      }},
    }},
  }};

  const loaded = await loadWasmBytes(source);
  const instance = loaded.module
    ? await WebAssembly.instantiate(loaded.module, importObject)
    : (await WebAssembly.instantiate(loaded.bytes, importObject)).instance;
  exports = instance.exports;

  function invokeJson(sym, args) {{
    lastPanic = null;
    const payload = writeStr(JSON.stringify(args));
    let status;
    try {{
      status = exports[sym](payload.ptr, payload.len);
    }} catch (trap) {{
      const detail = lastPanic || (trap && trap.message) || String(trap);
      throw new Error(`Tessera Wasm trap in ${{sym}}: ${{detail}}`);
    }} finally {{
      exports.tsr_dealloc(payload.ptr, payload.len);
    }}
    if (status === 0) {{
      const errMsg = readStr(exports.tsr_error_ptr(), exports.tsr_error_len());
      throw new Error(`Tessera Wasm error in ${{sym}}: ${{errMsg}}`);
    }}
    const outStr = readStr(exports.tsr_result_ptr(), exports.tsr_result_len());
    return outStr ? JSON.parse(outStr) : null;
  }}

  function invokeU32(sym, args, asRgba) {{
    lastPanic = null;
    const payload = writeStr(JSON.stringify(args));
    let status;
    try {{
      status = exports[sym](payload.ptr, payload.len);
    }} catch (trap) {{
      const detail = lastPanic || (trap && trap.message) || String(trap);
      throw new Error(`Tessera Wasm trap in ${{sym}}: ${{detail}}`);
    }} finally {{
      exports.tsr_dealloc(payload.ptr, payload.len);
    }}
    if (status === 0) {{
      const errMsg = readStr(exports.tsr_error_ptr(), exports.tsr_error_len());
      throw new Error(`Tessera Wasm error in ${{sym}}: ${{errMsg}}`);
    }}
    const ptr = exports.tsr_u32_ptr();
    const len = exports.tsr_u32_len();
    if (asRgba) {{
      return new Uint8ClampedArray(exports.memory.buffer, ptr, len * 4).slice();
    }}
    return new Uint32Array(exports.memory.buffer, ptr, len).slice();
  }}

  const modules = {{}};
  const api = {{ memory: exports.memory, exports, modules }};

  for (const meta of TESSERA_EXPORTS) {{
    if (!modules[meta.mod]) {{
      modules[meta.mod] = {{}};
      api[meta.mod] = modules[meta.mod];
    }}
    modules[meta.mod][meta.fn] = (...args) => invokeJson(meta.sym, args);
    if (meta.u32Sym) {{
      modules[meta.mod][`${{meta.fn}}_u32`] = (...args) => invokeU32(meta.u32Sym, args, false);
      modules[meta.mod][`${{meta.fn}}_rgba`] = (...args) => invokeU32(meta.u32Sym, args, true);
    }}
  }}

  return api;
}}
"#,
        wasm_file = wasm_file_name,
        manifest_entries = manifest_entries
    )
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < input.len() {
        let b0 = input[i] as u32;
        let b1 = if i + 1 < input.len() { input[i + 1] as u32 } else { 0 };
        let b2 = if i + 2 < input.len() { input[i + 2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if i + 1 < input.len() {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if i + 2 < input.len() {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}

/// Emit a classic `<script>` bundle (`tessera_wasm_inline.js`) with base64-embedded Wasm bytes
/// so HTML files work directly via double-click (`file://`) without CORS restrictions or any HTTP server.
pub fn emit_wasm_inline_js_bundle(wasm_bytes: &[u8], exports: &[WasmExportMeta]) -> String {
    let mut manifest_entries = String::new();
    for e in exports {
        let u32_str = match &e.u32_export_symbol {
            Some(s) => format!("{:?}", s),
            None => "null".to_string(),
        };
        let params: Vec<String> = e.param_names.iter().map(|p| format!("{:?}", p)).collect();
        let effs: Vec<String> = e.uses_effects.iter().map(|ef| format!("{:?}", ef)).collect();
        manifest_entries.push_str(&format!(
            "    {{ mod: {:?}, modPath: {:?}, fn: {:?}, sym: {:?}, u32Sym: {}, params: [{}], effects: [{}] }},\n",
            e.module_ident,
            e.module_path,
            e.fn_name,
            e.export_symbol,
            u32_str,
            params.join(", "),
            effs.join(", ")
        ));
    }
    let b64 = base64_encode(wasm_bytes);

    format!(
        r#"// Auto-generated by Tessera v1.0 `--target wasm` (Zero-Server `file://` & HTTP Classic Script Bundle)
(function (root) {{
  const TESSERA_WASM_BASE64 = "{b64}";
  const TESSERA_EXPORTS = [
{manifest_entries}  ];

  function decodeBase64ToBytes(b64) {{
    const bin = atob(b64);
    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) {{
      bytes[i] = bin.charCodeAt(i);
    }}
    return bytes;
  }}

  async function loadTesseraWasm(options) {{
    const opts = options || {{}};
    const effects = opts.effects || {{}};
    const onEffect = typeof opts.onEffect === "function" ? opts.onEffect : null;
    const encoder = new TextEncoder();
    const decoder = new TextDecoder("utf-8");

    let exports = null;
    let lastPanic = null;

    function memU8() {{
      return new Uint8Array(exports.memory.buffer);
    }}

    function readStr(ptr, len) {{
      if (!len) return "";
      return decoder.decode(new Uint8Array(exports.memory.buffer, ptr, len));
    }}

    function writeStr(str) {{
      const bytes = encoder.encode(str);
      const ptr = exports.tsr_alloc(bytes.length);
      memU8().set(bytes, ptr);
      return {{ ptr, len: bytes.length }};
    }}

    const importObject = {{
      tessera_host: {{
        tsr_panic_notify(ptr, len) {{
          lastPanic = readStr(ptr, len);
        }},
        tsr_effect_call(effPtr, effLen, opPtr, opLen, argsPtr, argsLen, outPtrPtr, outLenPtr) {{
          const effName = readStr(effPtr, effLen);
          const opName = readStr(opPtr, opLen);
          const argsRaw = readStr(argsPtr, argsLen);
          try {{
            const args = argsRaw ? JSON.parse(argsRaw) : [];
            const effGroup = effects[effName];
            const handler = effGroup && effGroup[opName];
            if (typeof handler !== "function") {{
              throw new Error(`Missing host effect capability handler: ${{effName}}.${{opName}}`);
            }}
            const ret = handler(...args);
            if (onEffect) {{
              try {{ onEffect(effName, opName, args, ret); }} catch (_) {{}}
            }}
            const encoded = JSON.stringify(ret === undefined ? null : ret);
            const {{ ptr, len }} = writeStr(encoded);
            const dv = new DataView(exports.memory.buffer);
            dv.setUint32(outPtrPtr, ptr, true);
            dv.setUint32(outLenPtr, len, true);
            return 1;
          }} catch (err) {{
            const msg = err && err.message ? String(err.message) : String(err);
            const {{ ptr, len }} = writeStr(msg);
            const dv = new DataView(exports.memory.buffer);
            dv.setUint32(outPtrPtr, ptr, true);
            dv.setUint32(outLenPtr, len, true);
            return 0;
          }}
        }},
      }},
    }};

    const wasmBytes = decodeBase64ToBytes(TESSERA_WASM_BASE64);
    const {{ instance }} = await WebAssembly.instantiate(wasmBytes, importObject);
    exports = instance.exports;

    function invokeJson(sym, args) {{
      lastPanic = null;
      const payload = writeStr(JSON.stringify(args));
      let status;
      try {{
        status = exports[sym](payload.ptr, payload.len);
      }} catch (trap) {{
        const detail = lastPanic || (trap && trap.message) || String(trap);
        throw new Error(`Tessera Wasm trap in ${{sym}}: ${{detail}}`);
      }} finally {{
        exports.tsr_dealloc(payload.ptr, payload.len);
      }}
      if (status === 0) {{
        const errMsg = readStr(exports.tsr_error_ptr(), exports.tsr_error_len());
        throw new Error(`Tessera Wasm error in ${{sym}}: ${{errMsg}}`);
      }}
      const outStr = readStr(exports.tsr_result_ptr(), exports.tsr_result_len());
      return outStr ? JSON.parse(outStr) : null;
    }}

    function invokeU32(sym, args, asRgba) {{
      lastPanic = null;
      const payload = writeStr(JSON.stringify(args));
      let status;
      try {{
        status = exports[sym](payload.ptr, payload.len);
      }} catch (trap) {{
        const detail = lastPanic || (trap && trap.message) || String(trap);
        throw new Error(`Tessera Wasm trap in ${{sym}}: ${{detail}}`);
      }} finally {{
        exports.tsr_dealloc(payload.ptr, payload.len);
      }}
      if (status === 0) {{
        const errMsg = readStr(exports.tsr_error_ptr(), exports.tsr_error_len());
        throw new Error(`Tessera Wasm error in ${{sym}}: ${{errMsg}}`);
      }}
      const ptr = exports.tsr_u32_ptr();
      const len = exports.tsr_u32_len();
      if (asRgba) {{
        return new Uint8ClampedArray(exports.memory.buffer, ptr, len * 4).slice();
      }}
      return new Uint32Array(exports.memory.buffer, ptr, len).slice();
    }}

    const modules = {{}};
    const api = {{ memory: exports.memory, exports, modules }};

    for (const meta of TESSERA_EXPORTS) {{
      if (!modules[meta.mod]) {{
        modules[meta.mod] = {{}};
        api[meta.mod] = modules[meta.mod];
      }}
      modules[meta.mod][meta.fn] = (...args) => invokeJson(meta.sym, args);
      if (meta.u32Sym) {{
        modules[meta.mod][`${{meta.fn}}_u32`] = (...args) => invokeU32(meta.u32Sym, args, false);
        modules[meta.mod][`${{meta.fn}}_rgba`] = (...args) => invokeU32(meta.u32Sym, args, true);
      }}
    }}

    return api;
  }}

  root.TESSERA_EXPORTS = TESSERA_EXPORTS;
  root.loadTesseraWasm = loadTesseraWasm;
}})(typeof globalThis !== "undefined" ? globalThis : window);
"#,
        b64 = b64,
        manifest_entries = manifest_entries
    )
}

/// Build an entire Tessera `Project` into a browser-ready WebAssembly bundle:
/// `<out_dir>/<package>.wasm`, `<out_dir>/tessera_wasm.js`, plus generated sources under `<out_dir>/_wasm_src/`.
pub fn build_wasm_project(
    project: &Project,
    out_dir: &Path,
    opts: &WasmBuildOptions,
) -> Result<WasmBuildReport, String> {
    fs::create_dir_all(out_dir)
        .map_err(|e| format!("Failed to create `{}`: {}", out_dir.display(), e))?;
    let src_dir = out_dir.join("_wasm_src");
    fs::create_dir_all(&src_dir)
        .map_err(|e| format!("Failed to create `{}`: {}", src_dir.display(), e))?;

    fs::write(src_dir.join("tessera_rt.rs"), emit_rust_runtime())
        .map_err(|e| format!("Failed to write tessera_rt.rs: {}", e))?;
    fs::write(src_dir.join("tessera_wasm_rt.rs"), emit_wasm_runtime())
        .map_err(|e| format!("Failed to write tessera_wasm_rt.rs: {}", e))?;

    let mut mod_idents = Vec::new();
    for (idx, lm) in project.modules.iter().enumerate() {
        let Some(m) = &lm.module else {
            continue;
        };
        let (imports, _) = project.resolve_explicit_imports(idx);
        let rs = emit_rust_for_wasm(m, &imports, opts.emit_contracts);
        let mod_ident = rust_module_ident(&m.module_path);
        fs::write(src_dir.join(format!("{}.rs", mod_ident)), rs)
            .map_err(|e| format!("Failed to write `{}.rs`: {}", mod_ident, e))?;
        mod_idents.push(mod_ident);
    }

    let (bridge_rs, exported_functions) = emit_wasm_bridge(project);
    fs::write(src_dir.join("wasm_bridge.rs"), bridge_rs)
        .map_err(|e| format!("Failed to write wasm_bridge.rs: {}", e))?;

    let mut lib_rs = String::from(
        "// Auto-generated by Tessera v1.0 `--target wasm` crate root.\n\
         #![allow(unused_variables, dead_code, unused_parens, non_snake_case, non_camel_case_types, unused_imports, unused_mut)]\n\n\
         pub mod tessera_rt;\n\
         pub mod tessera_wasm_rt;\n",
    );
    for mi in &mod_idents {
        lib_rs.push_str(&format!("pub mod {};\n", mi));
    }
    lib_rs.push_str("pub mod wasm_bridge;\n");
    let lib_file = src_dir.join("lib.rs");
    fs::write(&lib_file, lib_rs).map_err(|e| format!("Failed to write lib.rs: {}", e))?;

    let pkg_clean: String = opts
        .package_name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    let wasm_file_name = format!("{}.wasm", if pkg_clean.is_empty() { "tessera_app" } else { &pkg_clean });
    let wasm_path = out_dir.join(&wasm_file_name);

    let comp = Command::new("rustc")
        .args([
            "--edition",
            "2021",
            "--crate-type",
            "cdylib",
            "--target",
            "wasm32-unknown-unknown",
            "-C",
            &format!("opt-level={}", opts.opt_level),
            "-C",
            "lto=thin",
        ])
        .arg(&lib_file)
        .arg("-o")
        .arg(&wasm_path)
        .output()
        .map_err(|e| format!("Failed to invoke `rustc` for wasm32 build: {}", e))?;

    if !comp.status.success() {
        let stderr = String::from_utf8_lossy(&comp.stderr);
        if stderr.contains("can't find crate for `std`") || stderr.contains("wasm32-unknown-unknown") {
            return Err(format!(
                "rustc failed targeting `wasm32-unknown-unknown`. Install the target via:\n  rustup target add wasm32-unknown-unknown\n\nrustc stderr:\n{}",
                stderr
            ));
        }
        return Err(format!("rustc wasm32 compilation failed:\n{}", stderr));
    }

    let js_bridge_path = out_dir.join("tessera_wasm.js");
    let js_code = emit_wasm_js_bridge(&wasm_file_name, &exported_functions);
    fs::write(&js_bridge_path, js_code)
        .map_err(|e| format!("Failed to write tessera_wasm.js: {}", e))?;

    let raw_wasm = fs::read(&wasm_path)
        .map_err(|e| format!("Failed to read compiled `{}`: {}", wasm_path.display(), e))?;
    let wasm_bytes = raw_wasm.len();

    let inline_js_path = out_dir.join("tessera_wasm_inline.js");
    let inline_js = emit_wasm_inline_js_bundle(&raw_wasm, &exported_functions);
    fs::write(&inline_js_path, inline_js)
        .map_err(|e| format!("Failed to write tessera_wasm_inline.js: {}", e))?;

    Ok(WasmBuildReport {
        wasm_path,
        js_bridge_path,
        inline_js_path,
        src_dir,
        exported_functions,
        wasm_bytes,
    })
}

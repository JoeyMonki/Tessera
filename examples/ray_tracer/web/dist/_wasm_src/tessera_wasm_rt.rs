#![allow(unused_variables, dead_code, unused_parens, non_snake_case, non_camel_case_types, unused_imports, unused_mut)]

use std::alloc::{alloc, dealloc, Layout};
use std::sync::{Mutex, Once};

use crate::tessera_rt::TsrMap;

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
                .map(|(k, v)| TsrJson::Arr(vec![k.to_json(), v.to_json()]))
                .collect(),
        )
    }
}
impl<K: TsrFromJson + Clone + PartialEq, V: TsrFromJson + Clone> TsrFromJson for TsrMap<K, V> {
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

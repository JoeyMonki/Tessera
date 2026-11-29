use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};

use crate::ast::*;
use crate::checker::ImportedSymbols;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConcurrencyMode {
    /// Multi-threaded structured concurrency via `std::thread::scope` (default).
    Threads,
    /// Single-threaded sequential evaluation (used for `wasm32-unknown-unknown`).
    Sequential,
    /// Async Rust lowering: effect traits return `TsrFuture<'_, R>`, effectful functions
    /// compile to `async fn`, and `parallel { ... }` polls all branches concurrently on any
    /// Rust async executor (Tokio, async-std, smol, or zero-dep `tsr_block_on`).
    Async,
}

#[derive(Debug, Clone, Copy)]
pub struct RustEmitOptions {
    pub emit_contracts: bool,
    /// When `true` (single-file emit), inline the `tessera_rt` prelude directly into the `.rs` output.
    /// When `false` (multi-file crate emit), import from `crate::tessera_rt::*`.
    pub standalone: bool,
}

impl Default for RustEmitOptions {
    fn default() -> Self {
        Self {
            emit_contracts: false,
            standalone: true,
        }
    }
}

/// Convert a dotted Tessera module path (e.g. `["hub", "models"]`) into a valid Rust module name (`"hub_models"`).
pub fn rust_module_ident(path: &[String]) -> String {
    let raw = path.join("_");
    escape_rust_ident(&raw)
}

/// Zero-dependency Rust runtime prelude shared by all compiled Tessera modules.
pub fn emit_rust_runtime() -> &'static str {
    r#"#![allow(unused_variables, dead_code, unused_parens, non_snake_case, non_camel_case_types, unused_imports, unused_mut)]

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

/// Zero-dependency total ordering trait implemented for every Tessera value type
/// (including finite `f64`, `newtype`, `record`, `enum`, `Vec`, `TsrMap`, and closures),
/// enabling $O(\log n)$ `BTreeMap` indexing with 100% deterministic sandbox parity.
pub trait TsrOrd {
    fn tsr_cmp(&self, other: &Self) -> Ordering;
}

impl TsrOrd for i64 {
    fn tsr_cmp(&self, other: &Self) -> Ordering {
        self.cmp(other)
    }
}
impl TsrOrd for bool {
    fn tsr_cmp(&self, other: &Self) -> Ordering {
        self.cmp(other)
    }
}
impl TsrOrd for String {
    fn tsr_cmp(&self, other: &Self) -> Ordering {
        self.cmp(other)
    }
}
impl TsrOrd for () {
    fn tsr_cmp(&self, _other: &Self) -> Ordering {
        Ordering::Equal
    }
}
impl TsrOrd for f64 {
    fn tsr_cmp(&self, other: &Self) -> Ordering {
        let a = if *self == 0.0 { 0.0 } else { *self };
        let b = if *other == 0.0 { 0.0 } else { *other };
        a.total_cmp(&b)
    }
}
impl<T: TsrOrd> TsrOrd for Box<T> {
    fn tsr_cmp(&self, other: &Self) -> Ordering {
        (**self).tsr_cmp(&**other)
    }
}
impl<T: TsrOrd> TsrOrd for Vec<T> {
    fn tsr_cmp(&self, other: &Self) -> Ordering {
        for (a, b) in self.iter().zip(other.iter()) {
            match a.tsr_cmp(b) {
                Ordering::Equal => {}
                ord => return ord,
            }
        }
        self.len().cmp(&other.len())
    }
}
impl<T: TsrOrd> TsrOrd for Option<T> {
    fn tsr_cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
            (Some(a), Some(b)) => a.tsr_cmp(b),
        }
    }
}
impl<T: TsrOrd, E: TsrOrd> TsrOrd for Result<T, E> {
    fn tsr_cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Ok(a), Ok(b)) => a.tsr_cmp(b),
            (Ok(_), Err(_)) => Ordering::Less,
            (Err(_), Ok(_)) => Ordering::Greater,
            (Err(a), Err(b)) => a.tsr_cmp(b),
        }
    }
}

#[derive(Debug, Clone)]
pub struct TsrKey<K>(pub K);

impl<K: TsrOrd> PartialEq for TsrKey<K> {
    fn eq(&self, other: &Self) -> bool {
        self.0.tsr_cmp(&other.0) == Ordering::Equal
    }
}
impl<K: TsrOrd> Eq for TsrKey<K> {}
impl<K: TsrOrd> PartialOrd for TsrKey<K> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl<K: TsrOrd> Ord for TsrKey<K> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.tsr_cmp(&other.0)
    }
}

/// Immutable value-semantic Map backed by copy-on-write `Arc<BTreeMap<TsrKey<K>, V>>`:
/// O(log n) lookup/update, zero-clone in-place mutation when uniquely owned, and
/// deterministic sorted iteration matching the Tessera sandbox 1:1.
#[derive(Debug, Clone)]
pub struct TsrMap<K, V> {
    pub entries: Arc<BTreeMap<TsrKey<K>, V>>,
}

impl<K, V> TsrMap<K, V> {
    pub fn empty() -> Self {
        Self {
            entries: Arc::new(BTreeMap::new()),
        }
    }

    pub fn len(&self) -> i64 {
        self.entries.len() as i64
    }

    pub fn keys(&self) -> Vec<K>
    where
        K: Clone,
    {
        self.entries.keys().map(|k| k.0.clone()).collect()
    }

    pub fn values(&self) -> Vec<V>
    where
        V: Clone,
    {
        self.entries.values().cloned().collect()
    }
}

impl<K: TsrOrd, V> TsrMap<K, V> {
    pub fn get_ref(&self, key: &K) -> Option<&V>
    where
        K: Clone,
    {
        self.entries.get(&TsrKey(key.clone()))
    }

    pub fn get(&self, key: &K) -> Option<V>
    where
        K: Clone,
        V: Clone,
    {
        self.get_ref(key).cloned()
    }

    pub fn has(&self, key: &K) -> bool
    where
        K: Clone,
    {
        self.entries.contains_key(&TsrKey(key.clone()))
    }

    pub fn set(&self, key: K, value: V) -> Self
    where
        K: Clone,
        V: Clone,
    {
        let mut next = (*self.entries).clone();
        next.insert(TsrKey(key), value);
        Self {
            entries: Arc::new(next),
        }
    }

    /// Copy-on-write owned insert: mutates in place in O(log n) when refcount == 1.
    pub fn into_set(mut self, key: K, value: V) -> Self
    where
        K: Clone,
        V: Clone,
    {
        Arc::make_mut(&mut self.entries).insert(TsrKey(key), value);
        self
    }

    pub fn remove(&self, key: &K) -> Self
    where
        K: Clone,
        V: Clone,
    {
        let mut next = (*self.entries).clone();
        next.remove(&TsrKey(key.clone()));
        Self {
            entries: Arc::new(next),
        }
    }

    /// Copy-on-write owned remove: mutates in place in O(log n) when refcount == 1.
    pub fn into_remove(mut self, key: K) -> Self
    where
        K: Clone,
        V: Clone,
    {
        Arc::make_mut(&mut self.entries).remove(&TsrKey(key));
        self
    }
}

impl<K: TsrOrd, V: PartialEq> PartialEq for TsrMap<K, V> {
    fn eq(&self, other: &Self) -> bool {
        if Arc::ptr_eq(&self.entries, &other.entries) {
            return true;
        }
        *self.entries == *other.entries
    }
}

impl<K: TsrOrd, V: TsrOrd> TsrOrd for TsrMap<K, V> {
    fn tsr_cmp(&self, other: &Self) -> Ordering {
        for ((k1, v1), (k2, v2)) in self.entries.iter().zip(other.entries.iter()) {
            match k1.0.tsr_cmp(&k2.0) {
                Ordering::Equal => {}
                ord => return ord,
            }
            match v1.tsr_cmp(v2) {
                Ordering::Equal => {}
                ord => return ord,
            }
        }
        self.entries.len().cmp(&other.entries.len())
    }
}

/// First-class cloneable, Send+Sync closure wrappers (`Fn(...) -> R`, arities 0..=12).
macro_rules! __tsr_define_fn {
    ($name:ident $(, $T:ident : $p:ident)*) => {
        pub struct $name<$($T,)* R>(pub Arc<dyn Fn($($T),*) -> R + Send + Sync>);
        impl<$($T,)* R> $name<$($T,)* R> {
            pub fn new<F: Fn($($T),*) -> R + Send + Sync + 'static>(f: F) -> Self {
                Self(Arc::new(f))
            }
            pub fn call(&self $(, $p: $T)*) -> R {
                (self.0)($($p),*)
            }
        }
        impl<$($T,)* R> Clone for $name<$($T,)* R> {
            fn clone(&self) -> Self {
                Self(Arc::clone(&self.0))
            }
        }
        impl<$($T,)* R> fmt::Debug for $name<$($T,)* R> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("<fn>")
            }
        }
        impl<$($T,)* R> PartialEq for $name<$($T,)* R> {
            fn eq(&self, other: &Self) -> bool {
                Arc::ptr_eq(&self.0, &other.0)
            }
        }
        impl<$($T,)* R> TsrOrd for $name<$($T,)* R> {
            fn tsr_cmp(&self, other: &Self) -> Ordering {
                (Arc::as_ptr(&self.0) as *const () as usize)
                    .cmp(&(Arc::as_ptr(&other.0) as *const () as usize))
            }
        }
    };
}
__tsr_define_fn!(TsrFn0);
__tsr_define_fn!(TsrFn1, T0: p0);
__tsr_define_fn!(TsrFn2, T0: p0, T1: p1);
__tsr_define_fn!(TsrFn3, T0: p0, T1: p1, T2: p2);
__tsr_define_fn!(TsrFn4, T0: p0, T1: p1, T2: p2, T3: p3);
__tsr_define_fn!(TsrFn5, T0: p0, T1: p1, T2: p2, T3: p3, T4: p4);
__tsr_define_fn!(TsrFn6, T0: p0, T1: p1, T2: p2, T3: p3, T4: p4, T5: p5);
__tsr_define_fn!(TsrFn7, T0: p0, T1: p1, T2: p2, T3: p3, T4: p4, T5: p5, T6: p6);
__tsr_define_fn!(TsrFn8, T0: p0, T1: p1, T2: p2, T3: p3, T4: p4, T5: p5, T6: p6, T7: p7);
__tsr_define_fn!(TsrFn9, T0: p0, T1: p1, T2: p2, T3: p3, T4: p4, T5: p5, T6: p6, T7: p7, T8: p8);
__tsr_define_fn!(TsrFn10, T0: p0, T1: p1, T2: p2, T3: p3, T4: p4, T5: p5, T6: p6, T7: p7, T8: p8, T9: p9);
__tsr_define_fn!(TsrFn11, T0: p0, T1: p1, T2: p2, T3: p3, T4: p4, T5: p5, T6: p6, T7: p7, T8: p8, T9: p9, T10: p10);
__tsr_define_fn!(TsrFn12, T0: p0, T1: p1, T2: p2, T3: p3, T4: p4, T5: p5, T6: p6, T7: p7, T8: p8, T9: p9, T10: p10, T11: p11);

/// Checked arithmetic & string concatenation traits matching Tessera sandbox semantics 1:1.
pub trait TsrAdd {
    fn tsr_add(self, rhs: Self) -> Self;
}
impl TsrAdd for i64 {
    fn tsr_add(self, rhs: Self) -> Self {
        self.checked_add(rhs)
            .expect("E0405_ARITHMETIC_OVERFLOW: Int addition overflow")
    }
}
impl TsrAdd for f64 {
    fn tsr_add(self, rhs: Self) -> Self {
        let r = self + rhs;
        assert!(r.is_finite(), "E0405_ARITHMETIC_OVERFLOW: non-finite Float addition");
        r
    }
}
impl TsrAdd for String {
    fn tsr_add(mut self, rhs: Self) -> Self {
        self.push_str(&rhs);
        self
    }
}

pub trait TsrSub {
    fn tsr_sub(self, rhs: Self) -> Self;
}
impl TsrSub for i64 {
    fn tsr_sub(self, rhs: Self) -> Self {
        self.checked_sub(rhs)
            .expect("E0405_ARITHMETIC_OVERFLOW: Int subtraction overflow")
    }
}
impl TsrSub for f64 {
    fn tsr_sub(self, rhs: Self) -> Self {
        let r = self - rhs;
        assert!(r.is_finite(), "E0405_ARITHMETIC_OVERFLOW: non-finite Float subtraction");
        r
    }
}

pub trait TsrMul {
    fn tsr_mul(self, rhs: Self) -> Self;
}
impl TsrMul for i64 {
    fn tsr_mul(self, rhs: Self) -> Self {
        self.checked_mul(rhs)
            .expect("E0405_ARITHMETIC_OVERFLOW: Int multiplication overflow")
    }
}
impl TsrMul for f64 {
    fn tsr_mul(self, rhs: Self) -> Self {
        let r = self * rhs;
        assert!(r.is_finite(), "E0405_ARITHMETIC_OVERFLOW: non-finite Float multiplication");
        r
    }
}

pub trait TsrDiv {
    fn tsr_div(self, rhs: Self) -> Self;
}
impl TsrDiv for i64 {
    fn tsr_div(self, rhs: Self) -> Self {
        assert!(rhs != 0, "E0405_ARITHMETIC_OVERFLOW: Int division by zero");
        self.checked_div(rhs)
            .expect("E0405_ARITHMETIC_OVERFLOW: Int division overflow")
    }
}
impl TsrDiv for f64 {
    fn tsr_div(self, rhs: Self) -> Self {
        assert!(rhs != 0.0, "E0405_ARITHMETIC_OVERFLOW: Float division by zero");
        let r = self / rhs;
        assert!(r.is_finite(), "E0405_ARITHMETIC_OVERFLOW: non-finite Float division");
        r
    }
}

pub trait TsrMod {
    fn tsr_mod(self, rhs: Self) -> Self;
}
impl TsrMod for i64 {
    fn tsr_mod(self, rhs: Self) -> Self {
        assert!(rhs != 0, "E0405_ARITHMETIC_OVERFLOW: Int modulo by zero");
        self.checked_rem(rhs)
            .expect("E0405_ARITHMETIC_OVERFLOW: Int modulo overflow")
    }
}
impl TsrMod for f64 {
    fn tsr_mod(self, rhs: Self) -> Self {
        assert!(rhs != 0.0, "E0405_ARITHMETIC_OVERFLOW: Float modulo by zero");
        let r = self % rhs;
        assert!(r.is_finite(), "E0405_ARITHMETIC_OVERFLOW: non-finite Float modulo");
        r
    }
}

pub trait TsrNeg {
    fn tsr_neg(self) -> Self;
}
impl TsrNeg for i64 {
    fn tsr_neg(self) -> Self {
        self.checked_neg()
            .expect("E0405_ARITHMETIC_OVERFLOW: Int negation overflow")
    }
}
impl TsrNeg for f64 {
    fn tsr_neg(self) -> Self {
        -self
    }
}

pub trait TsrLen {
    fn tsr_len(&self) -> i64;
}
impl TsrLen for String {
    fn tsr_len(&self) -> i64 {
        self.chars().count() as i64
    }
}
impl<T> TsrLen for Vec<T> {
    fn tsr_len(&self) -> i64 {
        self.len() as i64
    }
}
impl<K, V> TsrLen for TsrMap<K, V> {
    fn tsr_len(&self) -> i64 {
        self.len()
    }
}

pub fn tsr_len<T: TsrLen>(v: &T) -> i64 {
    v.tsr_len()
}
pub fn tsr_min(a: i64, b: i64) -> i64 {
    a.min(b)
}
pub fn tsr_max(a: i64, b: i64) -> i64 {
    a.max(b)
}
pub fn tsr_clamp(v: i64, lo: i64, hi: i64) -> i64 {
    v.max(lo).min(hi)
}

// --- List stdlib ---
pub fn tsr_list_len<T>(items: Vec<T>) -> i64 {
    items.len() as i64
}
pub fn tsr_list_is_empty<T>(items: Vec<T>) -> bool {
    items.is_empty()
}
pub fn tsr_list_push<T>(mut list: Vec<T>, item: T) -> Vec<T> {
    list.push(item);
    list
}
pub fn tsr_list_get<T: Clone>(list: Vec<T>, index: i64) -> Option<T> {
    if index < 0 {
        None
    } else {
        list.get(index as usize).cloned()
    }
}
pub fn tsr_list_contains<T: PartialEq>(list: Vec<T>, item: T) -> bool {
    list.iter().any(|x| *x == item)
}
pub fn tsr_list_concat<T>(mut a: Vec<T>, mut b: Vec<T>) -> Vec<T> {
    a.append(&mut b);
    a
}
pub fn tsr_list_join(items: Vec<String>, sep: String) -> String {
    items.join(&sep)
}
pub fn tsr_list_slice<T: Clone>(list: Vec<T>, start: i64, end: i64) -> Vec<T> {
    let n = list.len();
    let s = start.max(0) as usize;
    let e = (end.max(0) as usize).min(n);
    if s >= e || s >= n {
        Vec::new()
    } else {
        list[s..e].to_vec()
    }
}
pub fn tsr_list_reverse<T>(mut items: Vec<T>) -> Vec<T> {
    items.reverse();
    items
}
pub fn tsr_list_range(start: i64, end: i64) -> Vec<i64> {
    if start < end {
        (start..end).collect()
    } else {
        Vec::new()
    }
}
pub fn tsr_list_map<T, U>(items: Vec<T>, f: impl Fn(T) -> U) -> Vec<U> {
    items.into_iter().map(f).collect()
}
pub fn tsr_list_filter<T: Clone>(items: Vec<T>, pred: impl Fn(T) -> bool) -> Vec<T> {
    items.into_iter().filter(|x| pred(x.clone())).collect()
}
pub fn tsr_list_fold<T, A>(items: Vec<T>, init: A, f: impl Fn(A, T) -> A) -> A {
    items.into_iter().fold(init, f)
}
pub fn tsr_list_any<T>(items: Vec<T>, pred: impl Fn(T) -> bool) -> bool {
    items.into_iter().any(pred)
}
pub fn tsr_list_all<T>(items: Vec<T>, pred: impl Fn(T) -> bool) -> bool {
    items.into_iter().all(pred)
}
pub fn tsr_list_find<T: Clone>(items: Vec<T>, pred: impl Fn(T) -> bool) -> Option<T> {
    items.into_iter().find(|x| pred(x.clone()))
}

// --- Map stdlib ---
pub fn tsr_map_empty<K, V>() -> TsrMap<K, V> {
    TsrMap::empty()
}
pub fn tsr_map_len<K, V>(map: TsrMap<K, V>) -> i64 {
    map.len()
}
pub fn tsr_map_keys<K: Clone, V>(map: TsrMap<K, V>) -> Vec<K> {
    map.keys()
}
pub fn tsr_map_values<K, V: Clone>(map: TsrMap<K, V>) -> Vec<V> {
    map.values()
}
pub fn tsr_map_set<K: Clone + TsrOrd, V: Clone>(map: TsrMap<K, V>, key: K, value: V) -> TsrMap<K, V> {
    map.into_set(key, value)
}
pub fn tsr_map_get<K: TsrOrd, V: Clone>(map: TsrMap<K, V>, key: K) -> Option<V> {
    map.entries.get(&TsrKey(key)).cloned()
}
pub fn tsr_map_has<K: TsrOrd, V>(map: TsrMap<K, V>, key: K) -> bool {
    map.entries.contains_key(&TsrKey(key))
}
pub fn tsr_map_remove<K: Clone + TsrOrd, V: Clone>(map: TsrMap<K, V>, key: K) -> TsrMap<K, V> {
    map.into_remove(key)
}

// --- String / Int / Option / Result stdlib ---
pub fn tsr_string_split(text: String, sep: String) -> Vec<String> {
    text.split(sep.as_str()).map(|s| s.to_string()).collect()
}
pub fn tsr_string_chars(text: String) -> Vec<String> {
    text.chars().map(|c| c.to_string()).collect()
}
pub fn tsr_string_parse_int(text: String) -> Option<i64> {
    text.trim().parse::<i64>().ok()
}
pub fn tsr_string_len(text: String) -> i64 {
    text.chars().count() as i64
}
pub fn tsr_string_is_empty(text: String) -> bool {
    text.is_empty()
}
pub fn tsr_string_trim(text: String) -> String {
    text.trim().to_string()
}
pub fn tsr_string_to_upper(text: String) -> String {
    text.to_uppercase()
}
pub fn tsr_string_to_lower(text: String) -> String {
    text.to_lowercase()
}
pub fn tsr_string_contains(text: String, sub: String) -> bool {
    text.contains(sub.as_str())
}
pub fn tsr_string_starts_with(text: String, prefix: String) -> bool {
    text.starts_with(prefix.as_str())
}
pub fn tsr_int_to_string(value: i64) -> String {
    value.to_string()
}
pub fn tsr_int_abs(value: i64) -> i64 {
    value
        .checked_abs()
        .expect("E0405_ARITHMETIC_OVERFLOW: Int.abs overflow")
}
pub fn tsr_option_is_some<T>(opt: Option<T>) -> bool {
    opt.is_some()
}
pub fn tsr_option_is_none<T>(opt: Option<T>) -> bool {
    opt.is_none()
}
pub fn tsr_option_unwrap_or<T>(opt: Option<T>, default: T) -> T {
    opt.unwrap_or(default)
}
pub fn tsr_option_map<T, U>(opt: Option<T>, f: impl Fn(T) -> U) -> Option<U> {
    opt.map(f)
}
pub fn tsr_result_is_ok<T, E>(res: Result<T, E>) -> bool {
    res.is_ok()
}
pub fn tsr_result_is_err<T, E>(res: Result<T, E>) -> bool {
    res.is_err()
}
pub fn tsr_result_unwrap_or<T, E>(res: Result<T, E>, default: T) -> T {
    res.unwrap_or(default)
}
pub fn tsr_result_map<T, U, E>(res: Result<T, E>, f: impl Fn(T) -> U) -> Result<U, E> {
    res.map(f)
}
pub fn tsr_result_map_err<T, E, F>(res: Result<T, E>, f: impl Fn(E) -> F) -> Result<T, F> {
    res.map_err(f)
}

// --- Zero-dependency Async Runtime Helpers (for `--concurrency async`) ---
pub type TsrFuture<'a, T> =
    std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

pub fn tsr_ready<T: Send + 'static>(val: T) -> TsrFuture<'static, T> {
    Box::pin(async move { val })
}

pub struct TsrPollFn<F>(pub F);

impl<T, F> std::future::Future for TsrPollFn<F>
where
    F: FnMut(&mut std::task::Context<'_>) -> std::task::Poll<T> + Unpin,
{
    type Output = T;
    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<T> {
        (self.0)(cx)
    }
}

pub fn tsr_poll_fn<T, F>(f: F) -> TsrPollFn<F>
where
    F: FnMut(&mut std::task::Context<'_>) -> std::task::Poll<T> + Unpin,
{
    TsrPollFn(f)
}

struct __TsrThreadWaker(std::thread::Thread);

impl std::task::Wake for __TsrThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
    fn wake_by_ref(self: &Arc<Self>) {
        self.0.unpark();
    }
}

/// Zero-dependency, 100%-safe single-future executor for driving async Tessera functions without Tokio.
pub fn tsr_block_on<F: std::future::Future>(fut: F) -> F::Output {
    let mut fut = Box::pin(fut);
    let waker = std::task::Waker::from(Arc::new(__TsrThreadWaker(std::thread::current())));
    let mut cx = std::task::Context::from_waker(&waker);
    loop {
        match fut.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(v) => return v,
            std::task::Poll::Pending => std::thread::park(),
        }
    }
}
"#
}

/// Emit clean, zero-dependency Rust from a verified Tessera module.
pub fn emit_rust(module: &ModuleFile) -> String {
    emit_rust_with_options(module, &ImportedSymbols::default(), RustEmitOptions::default())
}

pub fn emit_rust_with_imports<'a>(
    module: &'a ModuleFile,
    imports: &ImportedSymbols<'a>,
) -> String {
    emit_rust_with_options(module, imports, RustEmitOptions::default())
}

pub fn emit_rust_with_options<'a>(
    module: &'a ModuleFile,
    imports: &ImportedSymbols<'a>,
    opts: RustEmitOptions,
) -> String {
    emit_rust_with_concurrency(module, imports, opts, ConcurrencyMode::Threads)
}

/// Emit Rust source with explicit concurrency lowering (`Threads`, `Sequential`, or `Async`).
pub fn emit_rust_with_concurrency<'a>(
    module: &'a ModuleFile,
    imports: &ImportedSymbols<'a>,
    opts: RustEmitOptions,
    concurrency: ConcurrencyMode,
) -> String {
    let mut emitter = RustEmitter::new(module, imports, opts, concurrency);
    emitter.emit_module()
}

/// Emit Rust source tailored for single-threaded `wasm32-unknown-unknown` targets
/// (lowers `parallel { ... }` blocks to deterministic sequential evaluation without OS threads).
pub fn emit_rust_for_wasm<'a>(
    module: &'a ModuleFile,
    imports: &ImportedSymbols<'a>,
    emit_contracts: bool,
) -> String {
    let opts = RustEmitOptions {
        emit_contracts,
        standalone: false,
    };
    emit_rust_with_concurrency(module, imports, opts, ConcurrencyMode::Sequential)
}

const GENERIC_BOUNDS: &str = "Clone + PartialEq + TsrOrd + std::fmt::Debug + Send + Sync + 'static";

struct RustEmitter<'a> {
    module: &'a ModuleFile,
    types: HashMap<String, &'a TypeTile>,
    effects: HashMap<String, &'a EffectTile>,
    fns: HashMap<String, &'a FnTile>,
    /// Set of `(enum_name, variant_name, field_name)` that must be `Box<T>` to break recursive enum cycles.
    boxed_fields: HashSet<(String, String, String)>,
    opts: RustEmitOptions,
    /// Concurrency lowering strategy (`Threads`, `Sequential`, or `Async`).
    concurrency: ConcurrencyMode,
    /// Whether the currently emitted function is an `async fn`.
    current_fn_is_async: Cell<bool>,
    /// Name of the currently emitted function (for boxing self-recursive async calls).
    current_fn_name: RefCell<String>,
    /// Lexical scopes of active local variables -> optional inferred `TypeRef`.
    scopes: RefCell<Vec<HashMap<String, Option<TypeRef>>>>,
    /// Active function's declared effect names (sorted).
    current_effects: RefCell<BTreeSet<String>>,
    /// Active function's generic type parameter names.
    current_type_params: RefCell<HashSet<String>>,
    temp_seq: Cell<usize>,
}

impl<'a> RustEmitter<'a> {
    fn new(
        module: &'a ModuleFile,
        imports: &ImportedSymbols<'a>,
        opts: RustEmitOptions,
        concurrency: ConcurrencyMode,
    ) -> Self {
        let mut types = imports.types.clone();
        let mut effects = imports.effects.clone();
        let mut fns = imports.fns.clone();
        for t in &module.tiles {
            match &t.kind {
                TileKind::Type(td) => {
                    types.insert(td.name.clone(), td);
                }
                TileKind::Effect(ef) => {
                    effects.insert(ef.name.clone(), ef);
                }
                TileKind::Fn(f) => {
                    fns.insert(f.name.clone(), f);
                }
            }
        }
        let boxed_fields = compute_boxed_enum_fields(&types);
        Self {
            module,
            types,
            effects,
            fns,
            boxed_fields,
            opts,
            concurrency,
            current_fn_is_async: Cell::new(false),
            current_fn_name: RefCell::new(String::new()),
            scopes: RefCell::new(Vec::new()),
            current_effects: RefCell::new(BTreeSet::new()),
            current_type_params: RefCell::new(HashSet::new()),
            temp_seq: Cell::new(0),
        }
    }

    fn next_id(&self) -> usize {
        let id = self.temp_seq.get() + 1;
        self.temp_seq.set(id);
        id
    }

    fn reset_fn_scope(&self, type_params: &[String], effs: BTreeSet<String>) {
        self.scopes.borrow_mut().clear();
        self.scopes.borrow_mut().push(HashMap::new());
        *self.current_effects.borrow_mut() = effs;
        *self.current_type_params.borrow_mut() = type_params.iter().cloned().collect();
        self.temp_seq.set(0);
    }

    fn push_scope(&self) {
        self.scopes.borrow_mut().push(HashMap::new());
    }

    fn pop_scope(&self) {
        self.scopes.borrow_mut().pop();
    }

    fn bind_var(&self, name: &str, ty: Option<TypeRef>) {
        if let Some(top) = self.scopes.borrow_mut().last_mut() {
            top.insert(name.to_string(), ty);
        }
    }

    fn is_local_var(&self, name: &str) -> bool {
        self.scopes
            .borrow()
            .iter()
            .rev()
            .any(|s| s.contains_key(name))
    }

    fn lookup_var_type(&self, name: &str) -> Option<TypeRef> {
        for scope in self.scopes.borrow().iter().rev() {
            if let Some(ty) = scope.get(name) {
                return ty.clone();
            }
        }
        None
    }

    fn all_local_var_names(&self) -> HashSet<String> {
        let mut out = HashSet::new();
        for s in self.scopes.borrow().iter() {
            for k in s.keys() {
                out.insert(k.clone());
            }
        }
        out
    }

    fn is_boxed_field(&self, enum_name: &str, variant: &str, field: &str) -> bool {
        self.boxed_fields.contains(&(
            enum_name.to_string(),
            variant.to_string(),
            field.to_string(),
        ))
    }

    fn emit_module(&mut self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "// Generated by Tessera v1.0 from module `{}`\n",
            self.module.module_path.join(".")
        ));
        out.push_str("// Zero-dependency Rust output with explicit capability injection.\n");
        if self.opts.standalone {
            out.push_str(emit_rust_runtime());
            out.push('\n');
        } else {
            out.push_str("#![allow(unused_variables, dead_code, unused_parens, non_snake_case, non_camel_case_types, unused_imports, unused_mut)]\n");
            out.push_str("use crate::tessera_rt::*;\n\n");
        }

        // Cross-module `use` declarations
        for imp in &self.module.imports {
            let mod_ident = rust_module_ident(&imp.path);
            let mut syms = Vec::new();
            for sym in &imp.symbols {
                if self.effects.contains_key(sym) {
                    syms.push(format!("{}Effect", sym));
                } else {
                    syms.push(escape_rust_ident(sym));
                }
            }
            if !syms.is_empty() {
                out.push_str(&format!(
                    "use crate::{}::{{ {} }};\n",
                    mod_ident,
                    syms.join(", ")
                ));
            }
        }
        if !self.module.imports.is_empty() {
            out.push('\n');
        }

        for tile in &self.module.tiles {
            let vis = if tile.is_pub { "pub " } else { "" };
            if let Some(intent) = tile.intent() {
                out.push_str(&format!("/// @intent {}\n", intent));
            }
            match &tile.kind {
                TileKind::Type(t) => out.push_str(&self.emit_type(t, vis)),
                TileKind::Effect(e) => out.push_str(&self.emit_effect(e, vis)),
                TileKind::Fn(f) => out.push_str(&self.emit_fn(f, vis)),
            }
            out.push('\n');
        }
        out
    }

    fn emit_type_params_decl(&self, params: &[String]) -> String {
        if params.is_empty() {
            String::new()
        } else {
            let ps: Vec<String> = params
                .iter()
                .map(|p| format!("{}: {}", p, GENERIC_BOUNDS))
                .collect();
            format!("<{}>", ps.join(", "))
        }
    }

    fn emit_type_params_use(&self, params: &[String]) -> String {
        if params.is_empty() {
            String::new()
        } else {
            format!("<{}>", params.join(", "))
        }
    }

    fn rs_type(&self, tr: &TypeRef) -> String {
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
                    .map(|a| self.rs_type(a))
                    .unwrap_or_else(|| "()".into());
                format!("Vec<{}>", inner)
            }
            "Map" => {
                let k = tr
                    .args
                    .first()
                    .map(|a| self.rs_type(a))
                    .unwrap_or_else(|| "String".into());
                let v = tr
                    .args
                    .get(1)
                    .map(|a| self.rs_type(a))
                    .unwrap_or_else(|| "()".into());
                format!("TsrMap<{}, {}>", k, v)
            }
            "Option" => {
                let inner = tr
                    .args
                    .first()
                    .map(|a| self.rs_type(a))
                    .unwrap_or_else(|| "()".into());
                format!("Option<{}>", inner)
            }
            "Result" => {
                let ok = tr
                    .args
                    .first()
                    .map(|a| self.rs_type(a))
                    .unwrap_or_else(|| "()".into());
                let err = tr
                    .args
                    .get(1)
                    .map(|a| self.rs_type(a))
                    .unwrap_or_else(|| "String".into());
                format!("Result<{}, {}>", ok, err)
            }
            "Fn" if !tr.args.is_empty() => {
                let ret = self.rs_type(tr.args.last().unwrap());
                let params: Vec<String> = tr.args[..tr.args.len() - 1]
                    .iter()
                    .map(|a| self.rs_type(a))
                    .collect();
                if params.is_empty() {
                    format!("TsrFn0<{}>", ret)
                } else if params.len() <= 12 {
                    format!("TsrFn{}<{}, {}>", params.len(), params.join(", "), ret)
                } else {
                    format!("TsrFn1<({}), {}>", params.join(", "), ret)
                }
            }
            other => {
                if tr.args.is_empty() {
                    escape_rust_ident(other)
                } else {
                    let args: Vec<String> = tr.args.iter().map(|a| self.rs_type(a)).collect();
                    format!("{}<{}>", escape_rust_ident(other), args.join(", "))
                }
            }
        }
    }

    fn emit_type(&self, t: &TypeTile, vis: &str) -> String {
        let tname = escape_rust_ident(&t.name);
        let tparams_decl = self.emit_type_params_decl(&t.type_params);
        let tparams_use = self.emit_type_params_use(&t.type_params);
        match &t.def {
            TypeDef::Newtype { base, refinement } => {
                let base_rs = self.rs_type(base);
                let mut out = format!(
                    "#[derive(Debug, Clone, PartialEq)]\n{}struct {}{} {{\n  pub value: {},\n}}\n",
                    vis, tname, tparams_decl, base_rs
                );
                out.push_str("#[allow(non_snake_case)]\n");
                out.push_str(&format!(
                    "{}fn {}{}(value: {}) -> {}{} {{\n",
                    vis, tname, tparams_decl, base_rs, tname, tparams_use
                ));
                if let Some(pred) = refinement {
                    self.reset_fn_scope(&t.type_params, BTreeSet::new());
                    self.bind_var("self", Some(base.clone()));
                    out.push_str("  let self_ = value.clone();\n");
                    let cond = self.emit_expr(pred, None);
                    out.push_str(&format!(
                        "  assert!({}, \"E0404_REFINEMENT_VIOLATION: refinement failed for newtype `{}`\");\n",
                        cond, t.name
                    ));
                }
                out.push_str(&format!("  {} {{ value }}\n}}\n", tname));
                out.push_str(&format!(
                    "impl{} TsrOrd for {}{} {{\n  fn tsr_cmp(&self, other: &Self) -> std::cmp::Ordering {{\n    self.value.tsr_cmp(&other.value)\n  }}\n}}\n",
                    tparams_decl, tname, tparams_use
                ));
                out
            }
            TypeDef::Record { fields, invariant } => {
                let mut out = format!(
                    "#[derive(Debug, Clone, PartialEq)]\n{}struct {}{} {{\n",
                    vis, tname, tparams_decl
                );
                for f in fields {
                    out.push_str(&format!(
                        "  pub {}: {},\n",
                        escape_rust_ident(&f.name),
                        self.rs_type(&f.ty)
                    ));
                }
                out.push_str("}\n");
                out.push_str(&format!(
                    "impl{} TsrOrd for {}{} {{\n  fn tsr_cmp(&self, other: &Self) -> std::cmp::Ordering {{\n    let _ = other;\n",
                    tparams_decl, tname, tparams_use
                ));
                for f in fields {
                    let fn_id = escape_rust_ident(&f.name);
                    out.push_str(&format!(
                        "    match self.{}.tsr_cmp(&other.{}) {{\n      std::cmp::Ordering::Equal => {{}}\n      ord => return ord,\n    }}\n",
                        fn_id, fn_id
                    ));
                }
                out.push_str("    std::cmp::Ordering::Equal\n  }\n}\n");
                if let Some(inv) = invariant {
                    self.reset_fn_scope(&t.type_params, BTreeSet::new());
                    out.push_str(&format!(
                        "impl{} {}{} {{\n  pub fn __check(self) -> Self {{\n",
                        tparams_decl, tname, tparams_use
                    ));
                    for f in fields {
                        let fn_id = escape_rust_ident(&f.name);
                        self.bind_var(&f.name, Some(f.ty.clone()));
                        out.push_str(&format!("    let {} = self.{}.clone();\n", fn_id, fn_id));
                    }
                    let cond = self.emit_expr(inv, None);
                    out.push_str(&format!(
                        "    assert!({}, \"E0404_REFINEMENT_VIOLATION: invariant failed for record `{}`\");\n",
                        cond, t.name
                    ));
                    out.push_str("    self\n  }\n}\n");
                }
                out
            }
            TypeDef::Enum { variants } => {
                let mut out = format!(
                    "#[derive(Debug, Clone, PartialEq)]\n{}enum {}{} {{\n",
                    vis, tname, tparams_decl
                );
                for v in variants {
                    let vname = escape_rust_ident(&v.name);
                    if v.fields.is_empty() {
                        out.push_str(&format!("  {},\n", vname));
                    } else {
                        let fs: Vec<String> = v
                            .fields
                            .iter()
                            .map(|f| {
                                let ft = self.rs_type(&f.ty);
                                let wrapped = if self.is_boxed_field(&t.name, &v.name, &f.name) {
                                    format!("Box<{}>", ft)
                                } else {
                                    ft
                                };
                                format!("{}: {}", escape_rust_ident(&f.name), wrapped)
                            })
                            .collect();
                        out.push_str(&format!("  {} {{ {} }},\n", vname, fs.join(", ")));
                    }
                }
                out.push_str("}\n");
                out.push_str(&format!(
                    "impl{} TsrOrd for {}{} {{\n  fn tsr_cmp(&self, other: &Self) -> std::cmp::Ordering {{\n",
                    tparams_decl, tname, tparams_use
                ));
                out.push_str("    let __disc = |v: &Self| -> usize {\n      match v {\n");
                for (i, v) in variants.iter().enumerate() {
                    let vname = escape_rust_ident(&v.name);
                    if v.fields.is_empty() {
                        out.push_str(&format!("        {}::{} => {},\n", tname, vname, i));
                    } else {
                        out.push_str(&format!("        {}::{} {{ .. }} => {},\n", tname, vname, i));
                    }
                }
                out.push_str("      }\n    };\n");
                out.push_str("    match __disc(self).cmp(&__disc(other)) {\n      std::cmp::Ordering::Equal => {}\n      ord => return ord,\n    }\n");
                out.push_str("    match (self, other) {\n");
                for v in variants {
                    if v.fields.is_empty() {
                        continue;
                    }
                    let vname = escape_rust_ident(&v.name);
                    let lhs_pats: Vec<String> = v
                        .fields
                        .iter()
                        .enumerate()
                        .map(|(fi, f)| format!("{}: __a_{}", escape_rust_ident(&f.name), fi))
                        .collect();
                    let rhs_pats: Vec<String> = v
                        .fields
                        .iter()
                        .enumerate()
                        .map(|(fi, f)| format!("{}: __b_{}", escape_rust_ident(&f.name), fi))
                        .collect();
                    out.push_str(&format!(
                        "      ({}::{} {{ {} }}, {}::{} {{ {} }}) => {{\n",
                        tname,
                        vname,
                        lhs_pats.join(", "),
                        tname,
                        vname,
                        rhs_pats.join(", ")
                    ));
                    for fi in 0..v.fields.len() {
                        out.push_str(&format!(
                            "        match __a_{}.tsr_cmp(__b_{}) {{\n          std::cmp::Ordering::Equal => {{}}\n          ord => return ord,\n        }}\n",
                            fi, fi
                        ));
                    }
                    out.push_str("        std::cmp::Ordering::Equal\n      }\n");
                }
                out.push_str("      _ => std::cmp::Ordering::Equal,\n    }\n  }\n}\n");
                out
            }
        }
    }

    fn emit_effect(&self, e: &EffectTile, vis: &str) -> String {
        let mut out = format!("{}trait {}Effect: Send + Sync {{\n", vis, e.name);
        for op in &e.ops {
            let ps: Vec<String> = op
                .params
                .iter()
                .map(|p| format!("{}: {}", escape_rust_ident(&p.name), self.rs_type(&p.ty)))
                .collect();
            if self.concurrency == ConcurrencyMode::Async {
                let params_str = if ps.is_empty() {
                    "&'__tsr_a self".to_string()
                } else {
                    format!("&'__tsr_a self, {}", ps.join(", "))
                };
                out.push_str(&format!(
                    "  fn {}<'__tsr_a>({}) -> TsrFuture<'__tsr_a, {}>;\n",
                    escape_rust_ident(&op.name),
                    params_str,
                    self.rs_type(&op.return_type)
                ));
            } else {
                let params_str = if ps.is_empty() {
                    "&self".to_string()
                } else {
                    format!("&self, {}", ps.join(", "))
                };
                out.push_str(&format!(
                    "  fn {}({}) -> {};\n",
                    escape_rust_ident(&op.name),
                    params_str,
                    self.rs_type(&op.return_type)
                ));
            }
        }
        out.push_str("}\n");
        out
    }

    fn emit_fn(&self, f: &FnTile, vis: &str) -> String {
        let mut eff_names: BTreeSet<String> = BTreeSet::new();
        for u in &f.uses {
            eff_names.insert(u.effect.clone());
        }
        let is_async = self.concurrency == ConcurrencyMode::Async && !eff_names.is_empty();
        self.current_fn_is_async.set(is_async);
        *self.current_fn_name.borrow_mut() = f.name.clone();
        self.reset_fn_scope(&f.type_params, eff_names.clone());
        for p in &f.params {
            self.bind_var(&p.name, Some(p.ty.clone()));
        }

        let mut sig_params: Vec<String> = f
            .params
            .iter()
            .map(|p| format!("{}: {}", escape_rust_ident(&p.name), self.rs_type(&p.ty)))
            .collect();
        for eff in &eff_names {
            sig_params.push(format!("cap_{}: &dyn {}Effect", eff, eff));
        }

        let tparams = self.emit_type_params_decl(&f.type_params);
        let ret_rs = self.rs_type(&f.return_type);
        let async_kw = if is_async { "async " } else { "" };

        // Check if we need runtime `ensures` postcondition wrapper
        let pure_ensures: Option<(&str, Vec<&Expr>)> = if self.opts.emit_contracts {
            f.ensures.as_ref().and_then(|ens| {
                let preds: Vec<&Expr> = ens
                    .predicates
                    .iter()
                    .filter(|p| !expr_uses_trace_pred(p))
                    .collect();
                if preds.is_empty() {
                    None
                } else {
                    Some((ens.result_binding.as_str(), preds))
                }
            })
        } else {
            None
        };

        let mut out = String::new();
        if is_async && pure_ensures.is_some() {
            // Emit private async helper so `return` / `?` / `.await` work seamlessly before checking `ensures`!
            let helper_name = format!("__tsr_body_{}", escape_rust_ident(&f.name));
            out.push_str(&format!(
                "async fn {}{}({}) -> {} {{\n",
                helper_name,
                tparams,
                sig_params.join(", "),
                ret_rs
            ));
            out.push_str(&self.emit_block_body(&f.body, 1, Some(&f.return_type)));
            out.push_str("}\n");

            out.push_str(&format!(
                "{}async fn {}{}({}) -> {} {{\n",
                vis,
                escape_rust_ident(&f.name),
                tparams,
                sig_params.join(", "),
                ret_rs
            ));
            for p in &f.params {
                if let Some(pred) = &p.refinement {
                    out.push_str(&format!(
                        "  assert!({}, \"E0404_REFINEMENT_VIOLATION: parameter `{}` refinement failed in `{}`\");\n",
                        self.emit_expr(pred, None),
                        p.name,
                        f.name
                    ));
                }
            }
            for req in &f.requires {
                out.push_str(&format!(
                    "  assert!({}, \"E0402_CONTRACT_VIOLATION: precondition `requires` failed in `{}`\");\n",
                    self.emit_expr(req, None),
                    f.name
                ));
            }
            let (res_binding, pure_preds) = pure_ensures.unwrap();
            let res_ident = escape_rust_ident(res_binding);
            let mut forward_args: Vec<String> = f
                .params
                .iter()
                .map(|p| format!("{}.clone()", escape_rust_ident(&p.name)))
                .collect();
            for eff in &eff_names {
                forward_args.push(format!("cap_{}", eff));
            }
            let turbofish = if f.type_params.is_empty() {
                String::new()
            } else {
                format!("::{}", self.emit_type_params_use(&f.type_params))
            };
            out.push_str(&format!(
                "  let {}: {} = {}{}({}).await;\n",
                res_ident,
                ret_rs,
                helper_name,
                turbofish,
                forward_args.join(", ")
            ));
            self.push_scope();
            self.bind_var(res_binding, Some(f.return_type.clone()));
            for pred in pure_preds {
                out.push_str(&format!(
                    "  assert!({}, \"E0402_CONTRACT_VIOLATION: postcondition `ensures` failed in `{}`\");\n",
                    self.emit_expr(pred, None),
                    f.name
                ));
            }
            self.pop_scope();
            out.push_str(&format!("  {}\n}}\n", res_ident));
            return out;
        }

        out.push_str(&format!(
            "{}{}fn {}{}({}) -> {} {{\n",
            vis,
            async_kw,
            escape_rust_ident(&f.name),
            tparams,
            sig_params.join(", "),
            ret_rs
        ));

        for p in &f.params {
            if let Some(pred) = &p.refinement {
                out.push_str(&format!(
                    "  assert!({}, \"E0404_REFINEMENT_VIOLATION: parameter `{}` refinement failed in `{}`\");\n",
                    self.emit_expr(pred, None),
                    p.name,
                    f.name
                ));
            }
        }
        for req in &f.requires {
            out.push_str(&format!(
                "  assert!({}, \"E0402_CONTRACT_VIOLATION: precondition `requires` failed in `{}`\");\n",
                self.emit_expr(req, None),
                f.name
            ));
        }

        if let Some((res_binding, pure_preds)) = pure_ensures {
            let res_ident = escape_rust_ident(res_binding);
            out.push_str(&format!("  let {}: {} = (|| -> {} {{\n", res_ident, ret_rs, ret_rs));
            out.push_str(&self.emit_block_body(&f.body, 2, Some(&f.return_type)));
            out.push_str("  })();\n");
            self.push_scope();
            self.bind_var(res_binding, Some(f.return_type.clone()));
            for pred in pure_preds {
                out.push_str(&format!(
                    "  assert!({}, \"E0402_CONTRACT_VIOLATION: postcondition `ensures` failed in `{}`\");\n",
                    self.emit_expr(pred, None),
                    f.name
                ));
            }
            self.pop_scope();
            out.push_str(&format!("  {}\n}}\n", res_ident));
            return out;
        }

        out.push_str(&self.emit_block_body(&f.body, 1, Some(&f.return_type)));
        out.push_str("}\n");
        out
    }

    fn emit_block_body(&self, block: &Block, level: usize, fn_ret: Option<&TypeRef>) -> String {
        self.push_scope();
        let pad = "  ".repeat(level);
        let mut out = String::new();
        for stmt in &block.stmts {
            match stmt {
                Stmt::Let { name, ty, value, .. } => {
                    let inferred = ty
                        .clone()
                        .or_else(|| self.infer_expr_type(value));
                    let rhs = self.emit_expr(value, ty.as_ref());
                    let id = escape_rust_ident(name);
                    if let Some(t) = ty {
                        out.push_str(&format!("{}let {}: {} = {};\n", pad, id, self.rs_type(t), rhs));
                    } else {
                        out.push_str(&format!("{}let {} = {};\n", pad, id, rhs));
                    }
                    self.bind_var(name, inferred);
                }
                Stmt::Return { value, .. } => match value {
                    Some(v) => {
                        let emitted = self.emit_expr(v, fn_ret);
                        out.push_str(&format!("{}return {};\n", pad, emitted));
                    }
                    None => out.push_str(&format!("{}return;\n", pad)),
                },
                Stmt::For { var, iter, body, .. } => {
                    let iter_ty = self.infer_expr_type(iter);
                    let elem_ty = iter_ty.and_then(|t| {
                        if t.name == "List" {
                            t.args.first().cloned()
                        } else {
                            None
                        }
                    });
                    let iter_rs = self.emit_expr(iter, None);
                    self.push_scope();
                    self.bind_var(var, elem_ty);
                    out.push_str(&format!(
                        "{}for {} in ({}).into_iter() {{\n",
                        pad,
                        escape_rust_ident(var),
                        iter_rs
                    ));
                    out.push_str(&self.emit_block_body(body, level + 1, fn_ret));
                    out.push_str(&format!("{}}}\n", pad));
                    self.pop_scope();
                }
                Stmt::Expr { expr, .. } => {
                    out.push_str(&format!("{}{};\n", pad, self.emit_expr(expr, fn_ret)));
                }
            }
        }
        if let Some(tail) = &block.tail {
            out.push_str(&format!("{}{}\n", pad, self.emit_expr(tail, fn_ret)));
        }
        self.pop_scope();
        out
    }

    fn emit_expr(&self, expr: &Expr, expected: Option<&TypeRef>) -> String {
        match &expr.kind {
            ExprKind::IntLit(n) => format!("{}i64", n),
            ExprKind::FloatLit(v) => {
                let s = format!("{}", v);
                if s.contains('.') || s.contains('e') || s.contains('E') {
                    format!("{}f64", s)
                } else {
                    format!("{}.0f64", s)
                }
            }
            ExprKind::BoolLit(b) => b.to_string(),
            ExprKind::StringLit(s) => format!("String::from({:?})", s),
            ExprKind::UnitLit => "()".into(),
            ExprKind::ListLit(elems) => {
                if elems.is_empty() {
                    "Vec::new()".into()
                } else {
                    let elem_expected = expected.and_then(|t| {
                        if t.name == "List" {
                            t.args.first()
                        } else {
                            None
                        }
                    });
                    let es: Vec<String> = elems
                        .iter()
                        .map(|e| self.emit_expr(e, elem_expected))
                        .collect();
                    format!("vec![{}]", es.join(", "))
                }
            }
            ExprKind::Ident(name) => {
                if name == "None" && !self.is_local_var("None") {
                    return "None".into();
                }
                format!("{}.clone()", escape_rust_ident(name))
            }
            ExprKind::FieldAccess { target, field } => {
                if let ExprKind::Ident(ns) = &target.kind {
                    if !self.is_local_var(ns) {
                        if let Some(td) = self.types.get(ns) {
                            if matches!(td.def, TypeDef::Enum { .. }) {
                                return format!("{}::{}", escape_rust_ident(ns), escape_rust_ident(field));
                            }
                        }
                    }
                }
                format!(
                    "({}).{}.clone()",
                    self.emit_expr(target, None),
                    escape_rust_ident(field)
                )
            }
            ExprKind::RecordLit {
                type_name,
                type_args,
                fields,
            } => {
                let td_opt = self.types.get(type_name).copied();
                let mut subst: HashMap<String, TypeRef> = HashMap::new();
                if let Some(td) = td_opt {
                    for (tp, ta) in td.type_params.iter().zip(type_args.iter()) {
                        subst.insert(tp.clone(), ta.clone());
                    }
                    if let Some(exp) = expected {
                        if exp.name == *type_name {
                            for (tp, ta) in td.type_params.iter().zip(exp.args.iter()) {
                                subst.entry(tp.clone()).or_insert_with(|| ta.clone());
                            }
                        }
                    }
                }
                let fs: Vec<String> = fields
                    .iter()
                    .map(|(k, v, _)| {
                        let f_expected = td_opt.and_then(|td| {
                            if let TypeDef::Record { fields: decls, .. } = &td.def {
                                decls
                                    .iter()
                                    .find(|d| d.name == *k)
                                    .map(|d| subst_type_ref(&d.ty, &subst))
                            } else {
                                None
                            }
                        });
                        format!(
                            "{}: {}",
                            escape_rust_ident(k),
                            self.emit_expr(v, f_expected.as_ref())
                        )
                    })
                    .collect();
                let has_inv = td_opt.is_some_and(|td| {
                    matches!(td.def, TypeDef::Record { invariant: Some(_), .. })
                });
                let turbo = if type_args.is_empty() {
                    String::new()
                } else {
                    let args: Vec<String> = type_args.iter().map(|a| self.rs_type(a)).collect();
                    format!("::<{}>", args.join(", "))
                };
                let lit = format!("{}{} {{ {} }}", escape_rust_ident(type_name), turbo, fs.join(", "));
                if has_inv {
                    format!("({}).__check()", lit)
                } else {
                    lit
                }
            }
            ExprKind::RecordUpdate { base, updates } => {
                let base_ty_name = self
                    .infer_expr_type(base)
                    .map(|t| t.name)
                    .or_else(|| expected.map(|t| t.name.clone()))
                    .or_else(|| self.find_unique_record_for_fields(updates))
                    .unwrap_or_else(|| "UnknownRecord".into());
                let td_opt = self.types.get(&base_ty_name).copied();
                let has_inv = td_opt.is_some_and(|td| {
                    matches!(td.def, TypeDef::Record { invariant: Some(_), .. })
                });
                let base_rs = self.emit_expr(base, None);
                let us: Vec<String> = updates
                    .iter()
                    .map(|(k, v, _)| format!("{}: {}", escape_rust_ident(k), self.emit_expr(v, None)))
                    .collect();
                let tmp = format!("__base_{}", self.next_id());
                let upd = format!(
                    "{{ let {} = {}; {} {{ {}, ..{} }} }}",
                    tmp,
                    base_rs,
                    escape_rust_ident(&base_ty_name),
                    us.join(", "),
                    tmp
                );
                if has_inv {
                    format!("({}).__check()", upd)
                } else {
                    upd
                }
            }
            ExprKind::Lambda {
                params,
                return_type,
                body,
            } => self.emit_lambda_wrapped(params, return_type.as_ref(), body, expected),
            ExprKind::Unary { op, expr: inner } => match op {
                UnaryOp::Neg => format!("TsrNeg::tsr_neg({})", self.emit_expr(inner, expected)),
                UnaryOp::Not => format!("!({})", self.emit_expr(inner, None)),
            },
            ExprKind::Binary { op, left, right } => {
                let l = self.emit_expr(left, None);
                let r = self.emit_expr(right, None);
                match op {
                    BinaryOp::Add => format!("TsrAdd::tsr_add({}, {})", l, r),
                    BinaryOp::Sub => format!("TsrSub::tsr_sub({}, {})", l, r),
                    BinaryOp::Mul => format!("TsrMul::tsr_mul({}, {})", l, r),
                    BinaryOp::Div => format!("TsrDiv::tsr_div({}, {})", l, r),
                    BinaryOp::Mod => format!("TsrMod::tsr_mod({}, {})", l, r),
                    BinaryOp::Eq => format!("(({}) == ({}))", l, r),
                    BinaryOp::Ne => format!("(({}) != ({}))", l, r),
                    BinaryOp::Lt => format!("(({}) < ({}))", l, r),
                    BinaryOp::Le => format!("(({}) <= ({}))", l, r),
                    BinaryOp::Gt => format!("(({}) > ({}))", l, r),
                    BinaryOp::Ge => format!("(({}) >= ({}))", l, r),
                    BinaryOp::And => format!("(({}) && ({}))", l, r),
                    BinaryOp::Or => format!("(({}) || ({}))", l, r),
                }
            }
            ExprKind::Call { callee, args } => self.emit_call(callee, args, expected),
            ExprKind::If {
                cond,
                then_block,
                else_branch,
            } => {
                let c = self.emit_expr(cond, None);
                let t = format!("{{\n{}}}", self.emit_block_body(then_block, 2, expected));
                if let Some(eb) = else_branch {
                    let e = match &eb.kind {
                        ExprKind::Block(blk) => format!("{{\n{}}}", self.emit_block_body(blk, 2, expected)),
                        _ => self.emit_expr(eb, expected),
                    };
                    format!("if {} {} else {}", c, t, e)
                } else {
                    format!("if {} {}", c, t)
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                let scr_ty = self.infer_expr_type(scrutinee);
                let is_str_match = arms
                    .iter()
                    .any(|a| matches!(a.pattern, Pattern::StringLit(..)));
                let scr_rs = self.emit_expr(scrutinee, None);
                let scr_expr = if is_str_match {
                    format!("({}).as_str()", scr_rs)
                } else {
                    scr_rs
                };
                let mut out = format!("match {} {{\n", scr_expr);
                for arm in arms {
                    self.push_scope();
                    let mut unbox_stmts = Vec::new();
                    let mut guards = Vec::new();
                    let pat_rs = self.emit_pattern(
                        &arm.pattern,
                        scr_ty.as_ref(),
                        is_str_match,
                        &mut unbox_stmts,
                        &mut guards,
                    );
                    let guard_str = if guards.is_empty() {
                        String::new()
                    } else {
                        format!(" if {}", guards.join(" && "))
                    };
                    let body_rs = self.emit_expr(&arm.body, expected);
                    self.pop_scope();
                    if unbox_stmts.is_empty() {
                        out.push_str(&format!("  {}{} => {},\n", pat_rs, guard_str, body_rs));
                    } else {
                        out.push_str(&format!(
                            "  {}{} => {{\n{}\n    {}\n  }},\n",
                            pat_rs,
                            guard_str,
                            unbox_stmts.join("\n"),
                            body_rs
                        ));
                    }
                }
                out.push('}');
                out
            }
            ExprKind::Block(blk) => format!("{{\n{}}}", self.emit_block_body(blk, 2, expected)),
            ExprKind::Try(inner) => format!("({})?", self.emit_expr(inner, None)),
            ExprKind::Return(val) => match val {
                Some(v) => format!("return {}", self.emit_expr(v, expected)),
                None => "return".into(),
            },
            ExprKind::Todo(msg) => match msg {
                Some(m) => format!("todo!({:?})", m),
                None => "todo!()".into(),
            },
            ExprKind::Parallel { branches } => {
                let pid = self.next_id();
                let sname = format!("__Parallel_{}", pid);
                let tparams: Vec<String> = (0..branches.len()).map(|i| format!("T{}", i)).collect();
                let fields: Vec<String> = branches
                    .iter()
                    .enumerate()
                    .map(|(i, (k, _, _))| format!("{}: T{}", escape_rust_ident(k), i))
                    .collect();
                match self.concurrency {
                    ConcurrencyMode::Sequential => {
                        let mut out = format!(
                            "{{\n  #[derive(Debug, Clone, PartialEq)]\n  struct {}<{}> {{ {} }}\n",
                            sname,
                            tparams.join(", "),
                            fields.join(", ")
                        );
                        let mut vars = Vec::new();
                        for (k, bexpr, _) in branches {
                            let v = format!("__v_{}_{}", pid, escape_rust_ident(k));
                            let b_rs = self.emit_expr(bexpr, None);
                            out.push_str(&format!("  let {} = {};\n", v, b_rs));
                            vars.push((k.clone(), v));
                        }
                        let inits: Vec<String> = vars
                            .into_iter()
                            .map(|(k, v)| format!("{}: {}", escape_rust_ident(&k), v))
                            .collect();
                        out.push_str(&format!("  {} {{ {} }}\n}}", sname, inits.join(", ")));
                        out
                    }
                    ConcurrencyMode::Async if self.current_fn_is_async.get() => {
                        let mut out = format!(
                            "{{\n  #[derive(Debug, Clone, PartialEq)]\n  struct {}<{}> {{ {} }}\n",
                            sname,
                            tparams.join(", "),
                            fields.join(", ")
                        );
                        let mut fnames = Vec::new();
                        for (i, (k, bexpr, _)) in branches.iter().enumerate() {
                            let fname = format!("__f_{}_{}", pid, i);
                            let rname = format!("__r_{}_{}", pid, i);
                            let b_rs = self.emit_expr(bexpr, None);
                            out.push_str(&format!(
                                "  let mut {} = Box::pin(async {{ {} }});\n  let mut {} = None;\n",
                                fname, b_rs, rname
                            ));
                            fnames.push((k.clone(), fname, rname));
                        }
                        out.push_str("  tsr_poll_fn(move |__tsr_cx| {\n    let mut __tsr_done = true;\n");
                        for (_, fname, rname) in &fnames {
                            out.push_str(&format!(
                                "    if {}.is_none() {{\n      match std::future::Future::poll({}.as_mut(), __tsr_cx) {{\n        std::task::Poll::Ready(__v) => {} = Some(__v),\n        std::task::Poll::Pending => __tsr_done = false,\n      }}\n    }}\n",
                                rname, fname, rname
                            ));
                        }
                        let inits: Vec<String> = fnames
                            .iter()
                            .map(|(k, _, rname)| {
                                format!("{}: {}.take().unwrap()", escape_rust_ident(k), rname)
                            })
                            .collect();
                        out.push_str(&format!(
                            "    if __tsr_done {{\n      std::task::Poll::Ready({} {{ {} }})\n    }} else {{\n      std::task::Poll::Pending\n    }}\n  }}).await\n}}",
                            sname,
                            inits.join(", ")
                        ));
                        out
                    }
                    ConcurrencyMode::Threads | ConcurrencyMode::Async => {
                        let mut out = format!(
                            "{{\n  #[derive(Debug, Clone, PartialEq)]\n  struct {}<{}> {{ {} }}\n  std::thread::scope(|__tsr_s| {{\n",
                            sname,
                            tparams.join(", "),
                            fields.join(", ")
                        );
                        let mut handles = Vec::new();
                        for (k, bexpr, _) in branches {
                            let h = format!("__h_{}_{}", pid, escape_rust_ident(k));
                            let b_rs = self.emit_expr(bexpr, None);
                            out.push_str(&format!("    let {} = __tsr_s.spawn(|| {});\n", h, b_rs));
                            handles.push((k.clone(), h));
                        }
                        let inits: Vec<String> = handles
                            .into_iter()
                            .map(|(k, h)| format!("{}: {}.join().unwrap()", escape_rust_ident(&k), h))
                            .collect();
                        out.push_str(&format!("    {} {{ {} }}\n  }})\n}}", sname, inits.join(", ")));
                        out
                    }
                }
            }
        }
    }

    /// Emit a bare Rust closure `{ let cap = cap.clone(); move |p1, p2| ... }` for stdlib HOFs
    /// (giving `rustc` full native closure type inference!).
    fn emit_bare_closure(
        &self,
        params: &[LambdaParam],
        return_type: Option<&TypeRef>,
        body: &Expr,
        expected_params: &[TypeRef],
        expected_ret: Option<&TypeRef>,
    ) -> String {
        let outer_locals = self.all_local_var_names();
        let param_names: HashSet<String> = params.iter().map(|p| p.name.clone()).collect();
        let mut free = BTreeSet::new();
        collect_free_vars(body, &param_names, &outer_locals, &mut free);

        self.push_scope();
        let mut ps = Vec::with_capacity(params.len());
        for (i, p) in params.iter().enumerate() {
            let p_ty = p.ty.clone().or_else(|| expected_params.get(i).cloned());
            self.bind_var(&p.name, p_ty.clone());
            let pid = escape_rust_ident(&p.name);
            if let Some(tr) = &p_ty {
                if self.can_emit_concrete_type_ref(tr) {
                    ps.push(format!("{}: {}", pid, self.rs_type(tr)));
                } else {
                    ps.push(pid);
                }
            } else {
                ps.push(pid);
            }
        }
        let body_expected = return_type.or(expected_ret);
        let body_rs = match &body.kind {
            ExprKind::Block(blk) => format!("{{\n{}}}", self.emit_block_body(blk, 2, body_expected)),
            _ => self.emit_expr(body, body_expected),
        };
        self.pop_scope();

        let ret_annot = return_type
            .filter(|r| self.can_emit_concrete_type_ref(r))
            .map(|r| format!(" -> {}", self.rs_type(r)))
            .unwrap_or_default();
        let closure = if ret_annot.is_empty() {
            format!("move |{}| {}", ps.join(", "), body_rs)
        } else {
            format!("move |{}|{} {{ {} }}", ps.join(", "), ret_annot, body_rs)
        };

        if free.is_empty() {
            closure
        } else {
            let clones: Vec<String> = free
                .into_iter()
                .map(|v| {
                    let id = escape_rust_ident(&v);
                    format!("let {} = {}.clone();", id, id)
                })
                .collect();
            format!("{{ {} {} }}", clones.join(" "), closure)
        }
    }

    /// Emit a first-class `TsrFnN::new(...)` value.
    fn emit_lambda_wrapped(
        &self,
        params: &[LambdaParam],
        return_type: Option<&TypeRef>,
        body: &Expr,
        expected: Option<&TypeRef>,
    ) -> String {
        let (exp_ps, exp_ret): (Vec<TypeRef>, Option<TypeRef>) = match expected {
            Some(tr) if tr.name == "Fn" && !tr.args.is_empty() => (
                tr.args[..tr.args.len() - 1].to_vec(),
                tr.args.last().cloned(),
            ),
            _ => (Vec::new(), None),
        };
        let bare = self.emit_bare_closure(params, return_type, body, &exp_ps, exp_ret.as_ref());
        let wrapper = if params.len() <= 12 {
            format!("TsrFn{}::new", params.len())
        } else {
            "TsrFn1::new".to_string()
        };
        format!("{}({})", wrapper, bare)
    }

    fn can_emit_concrete_type_ref(&self, tr: &TypeRef) -> bool {
        if tr.name == "_" || tr.name.is_empty() {
            return false;
        }
        let builtins = ["Int", "Float", "Bool", "String", "Unit", "List", "Map", "Option", "Result", "Fn"];
        let known = builtins.contains(&tr.name.as_str())
            || self.types.contains_key(&tr.name)
            || self.current_type_params.borrow().contains(&tr.name);
        known && tr.args.iter().all(|a| self.can_emit_concrete_type_ref(a))
    }

    fn emit_call(&self, callee: &Expr, args: &[CallArg], expected: Option<&TypeRef>) -> String {
        if let ExprKind::Ident(name) = &callee.kind {
            if self.is_local_var(name) {
                let as_str: Vec<String> = args.iter().map(|a| self.emit_expr(&a.value, None)).collect();
                return format!("({}).call({})", escape_rust_ident(name), as_str.join(", "));
            }
            match name.as_str() {
                "Ok" => {
                    let inner_exp = expected.and_then(|t| if t.name == "Result" { t.args.first() } else { None });
                    return format!("Ok({})", self.emit_expr(&args[0].value, inner_exp));
                }
                "Err" => {
                    let inner_exp = expected.and_then(|t| if t.name == "Result" { t.args.get(1) } else { None });
                    return format!("Err({})", self.emit_expr(&args[0].value, inner_exp));
                }
                "Some" => {
                    let inner_exp = expected.and_then(|t| if t.name == "Option" { t.args.first() } else { None });
                    return format!("Some({})", self.emit_expr(&args[0].value, inner_exp));
                }
                "len" => {
                    return format!("tsr_len(&({}))", self.emit_expr(&args[0].value, None));
                }
                "min" => {
                    return format!(
                        "tsr_min({}, {})",
                        self.find_arg(args, "a", 0, None),
                        self.find_arg(args, "b", 1, None)
                    );
                }
                "max" => {
                    return format!(
                        "tsr_max({}, {})",
                        self.find_arg(args, "a", 0, None),
                        self.find_arg(args, "b", 1, None)
                    );
                }
                "clamp" => {
                    return format!(
                        "tsr_clamp({}, {}, {})",
                        self.find_arg(args, "value", 0, None),
                        self.find_arg(args, "low", 1, None),
                        self.find_arg(args, "high", 2, None)
                    );
                }
                _ => {}
            }
            if self.types.contains_key(name) {
                return format!("{}({})", escape_rust_ident(name), self.emit_expr(&args[0].value, None));
            }
            if let Some(target_fn) = self.fns.get(name).copied() {
                // Infer generic type parameter substitutions from non-lambda args so lambdas get concrete param types!
                let mut subst: HashMap<String, TypeRef> = HashMap::new();
                if !target_fn.type_params.is_empty() {
                    let tp_set: HashSet<&str> = target_fn.type_params.iter().map(|s| s.as_str()).collect();
                    for (i, p) in target_fn.params.iter().enumerate() {
                        if let Some(arg) = find_call_arg(args, &p.name, i) {
                            if !matches!(arg.value.kind, ExprKind::Lambda { .. }) {
                                if let Some(arg_ty) = self.infer_expr_type(&arg.value) {
                                    unify_type_refs(&p.ty, &arg_ty, &tp_set, &mut subst);
                                }
                            }
                        }
                    }
                    if let Some(exp) = expected {
                        unify_type_refs(&target_fn.return_type, exp, &tp_set, &mut subst);
                    }
                }
                let mut call_args: Vec<String> = target_fn
                    .params
                    .iter()
                    .enumerate()
                    .map(|(i, p)| {
                        let exp_param = if subst.is_empty() {
                            p.ty.clone()
                        } else {
                            subst_type_ref(&p.ty, &subst)
                        };
                        self.find_arg(args, &p.name, i, Some(&exp_param))
                    })
                    .collect();
                let mut effs: BTreeSet<String> = BTreeSet::new();
                for u in &target_fn.uses {
                    effs.insert(u.effect.clone());
                }
                for eff in effs {
                    call_args.push(format!("cap_{}", eff));
                }
                let call = format!("{}({})", escape_rust_ident(name), call_args.join(", "));
                if self.concurrency == ConcurrencyMode::Async && !target_fn.uses.is_empty() {
                    if self.current_fn_name.borrow().as_str() == name.as_str() {
                        return format!("Box::pin({}).await", call);
                    }
                    return format!("{}.await", call);
                }
                return call;
            }
        }

        if let ExprKind::FieldAccess { target, field } = &callee.kind {
            if let ExprKind::Ident(ns) = &target.kind {
                if !self.is_local_var(ns) {
                    if let Some(std_rs) = self.emit_stdlib_call(ns, field, args) {
                        return std_rs;
                    }
                    if let Some(eff) = self.effects.get(ns).copied() {
                        let op = eff.ops.iter().find(|o| &o.name == field);
                        let call_args: Vec<String> = op
                            .map(|o| {
                                o.params
                                    .iter()
                                    .enumerate()
                                    .map(|(i, p)| self.find_arg(args, &p.name, i, Some(&p.ty)))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let eff_call = format!(
                            "cap_{}.{}({})",
                            ns,
                            escape_rust_ident(field),
                            call_args.join(", ")
                        );
                        if self.current_fn_is_async.get() {
                            return format!("{}.await", eff_call);
                        }
                        return eff_call;
                    }
                    if let Some(td) = self.types.get(ns).copied() {
                        if let TypeDef::Enum { variants } = &td.def {
                            if let Some(v) = variants.iter().find(|v| &v.name == field) {
                                let mut subst: HashMap<String, TypeRef> = HashMap::new();
                                if let Some(exp) = expected {
                                    if exp.name == *ns {
                                        for (tp, ta) in td.type_params.iter().zip(exp.args.iter()) {
                                            subst.insert(tp.clone(), ta.clone());
                                        }
                                    }
                                }
                                let pairs: Vec<String> = v
                                    .fields
                                    .iter()
                                    .enumerate()
                                    .map(|(i, fd)| {
                                        let exp_fd = subst_type_ref(&fd.ty, &subst);
                                        let val = self.find_arg(args, &fd.name, i, Some(&exp_fd));
                                        let wrapped = if self.is_boxed_field(ns, field, &fd.name) {
                                            format!("Box::new({})", val)
                                        } else {
                                            val
                                        };
                                        format!("{}: {}", escape_rust_ident(&fd.name), wrapped)
                                    })
                                    .collect();
                                return format!(
                                    "{}::{} {{ {} }}",
                                    escape_rust_ident(ns),
                                    escape_rust_ident(field),
                                    pairs.join(", ")
                                );
                            }
                        }
                    }
                }
            }
        }

        // General first-class callable expression (e.g. `make_curried_linear(3)(5)(4)`)
        let callee_rs = self.emit_expr(callee, None);
        let as_str: Vec<String> = args.iter().map(|a| self.emit_expr(&a.value, None)).collect();
        format!("({}).call({})", callee_rs, as_str.join(", "))
    }

    fn emit_stdlib_callable(&self, args: &[CallArg], name: &str, idx: usize, arity: usize) -> String {
        let Some(arg) = find_call_arg(args, name, idx) else {
            return "unreachable!()".into();
        };
        if let ExprKind::Lambda {
            params,
            return_type,
            body,
        } = &arg.value.kind
        {
            return self.emit_bare_closure(params, return_type.as_ref(), body, &[], None);
        }
        // First-class TsrFn value passed to stdlib HOF -> adapt into Rust closure
        let fn_expr = self.emit_expr(&arg.value, None);
        let id = self.next_id();
        match arity {
            1 => format!("{{ let __f_{} = {}; move |__a| __f_{}.call(__a) }}", id, fn_expr, id),
            2 => format!(
                "{{ let __f_{} = {}; move |__a, __b| __f_{}.call(__a, __b) }}",
                id, fn_expr, id
            ),
            _ => format!("{{ let __f_{} = {}; move || __f_{}.call() }}", id, fn_expr, id),
        }
    }

    fn emit_stdlib_call(&self, ns: &str, op: &str, args: &[CallArg]) -> Option<String> {
        match (ns, op) {
            ("List", "len") => Some(format!("tsr_list_len({})", self.find_arg(args, "items", 0, None))),
            ("List", "is_empty") => Some(format!("tsr_list_is_empty({})", self.find_arg(args, "items", 0, None))),
            ("List", "push") => Some(format!(
                "tsr_list_push({}, {})",
                self.find_arg(args, "list", 0, None),
                self.find_arg(args, "item", 1, None)
            )),
            ("List", "get") => Some(format!(
                "tsr_list_get({}, {})",
                self.find_arg(args, "list", 0, None),
                self.find_arg(args, "index", 1, None)
            )),
            ("List", "contains") => Some(format!(
                "tsr_list_contains({}, {})",
                self.find_arg(args, "list", 0, None),
                self.find_arg(args, "item", 1, None)
            )),
            ("List", "concat") => Some(format!(
                "tsr_list_concat({}, {})",
                self.find_arg(args, "a", 0, None),
                self.find_arg(args, "b", 1, None)
            )),
            ("List", "join") => Some(format!(
                "tsr_list_join({}, {})",
                self.find_arg(args, "items", 0, None),
                self.find_arg(args, "sep", 1, None)
            )),
            ("List", "slice") => Some(format!(
                "tsr_list_slice({}, {}, {})",
                self.find_arg(args, "list", 0, None),
                self.find_arg(args, "start", 1, None),
                self.find_arg(args, "end", 2, None)
            )),
            ("List", "reverse") => Some(format!("tsr_list_reverse({})", self.find_arg(args, "items", 0, None))),
            ("List", "range") => Some(format!(
                "tsr_list_range({}, {})",
                self.find_arg(args, "start", 0, None),
                self.find_arg(args, "end", 1, None)
            )),
            ("List", "map") => Some(format!(
                "tsr_list_map({}, {})",
                self.find_arg(args, "items", 0, None),
                self.emit_stdlib_callable(args, "f", 1, 1)
            )),
            ("List", "filter") => Some(format!(
                "tsr_list_filter({}, {})",
                self.find_arg(args, "items", 0, None),
                self.emit_stdlib_callable(args, "pred", 1, 1)
            )),
            ("List", "fold") => Some(format!(
                "tsr_list_fold({}, {}, {})",
                self.find_arg(args, "items", 0, None),
                self.find_arg(args, "init", 1, None),
                self.emit_stdlib_callable(args, "f", 2, 2)
            )),
            ("List", "any") => Some(format!(
                "tsr_list_any({}, {})",
                self.find_arg(args, "items", 0, None),
                self.emit_stdlib_callable(args, "pred", 1, 1)
            )),
            ("List", "all") => Some(format!(
                "tsr_list_all({}, {})",
                self.find_arg(args, "items", 0, None),
                self.emit_stdlib_callable(args, "pred", 1, 1)
            )),
            ("List", "find") => Some(format!(
                "tsr_list_find({}, {})",
                self.find_arg(args, "items", 0, None),
                self.emit_stdlib_callable(args, "pred", 1, 1)
            )),
            ("Map", "empty") => Some("tsr_map_empty()".into()),
            ("Map", "len") => Some(format!("tsr_map_len({})", self.find_arg(args, "map", 0, None))),
            ("Map", "keys") => Some(format!("tsr_map_keys({})", self.find_arg(args, "map", 0, None))),
            ("Map", "values") => Some(format!("tsr_map_values({})", self.find_arg(args, "map", 0, None))),
            ("Map", "set") => Some(format!(
                "tsr_map_set({}, {}, {})",
                self.find_arg(args, "map", 0, None),
                self.find_arg(args, "key", 1, None),
                self.find_arg(args, "value", 2, None)
            )),
            ("Map", "get") => Some(format!(
                "tsr_map_get({}, {})",
                self.find_arg(args, "map", 0, None),
                self.find_arg(args, "key", 1, None)
            )),
            ("Map", "has") => Some(format!(
                "tsr_map_has({}, {})",
                self.find_arg(args, "map", 0, None),
                self.find_arg(args, "key", 1, None)
            )),
            ("Map", "remove") => Some(format!(
                "tsr_map_remove({}, {})",
                self.find_arg(args, "map", 0, None),
                self.find_arg(args, "key", 1, None)
            )),
            ("String", "split") => Some(format!(
                "tsr_string_split({}, {})",
                self.find_arg(args, "text", 0, None),
                self.find_arg(args, "sep", 1, None)
            )),
            ("String", "chars") => Some(format!("tsr_string_chars({})", self.find_arg(args, "text", 0, None))),
            ("String", "parse_int") => Some(format!("tsr_string_parse_int({})", self.find_arg(args, "text", 0, None))),
            ("String", "len") => Some(format!("tsr_string_len({})", self.find_arg(args, "text", 0, None))),
            ("String", "is_empty") => Some(format!("tsr_string_is_empty({})", self.find_arg(args, "text", 0, None))),
            ("String", "trim") => Some(format!("tsr_string_trim({})", self.find_arg(args, "text", 0, None))),
            ("String", "to_upper") => Some(format!("tsr_string_to_upper({})", self.find_arg(args, "text", 0, None))),
            ("String", "to_lower") => Some(format!("tsr_string_to_lower({})", self.find_arg(args, "text", 0, None))),
            ("String", "contains") => Some(format!(
                "tsr_string_contains({}, {})",
                self.find_arg(args, "text", 0, None),
                self.find_arg(args, "sub", 1, None)
            )),
            ("String", "starts_with") => Some(format!(
                "tsr_string_starts_with({}, {})",
                self.find_arg(args, "text", 0, None),
                self.find_arg(args, "prefix", 1, None)
            )),
            ("Int", "to_string") => Some(format!("tsr_int_to_string({})", self.find_arg(args, "value", 0, None))),
            ("Int", "abs") => Some(format!("tsr_int_abs({})", self.find_arg(args, "value", 0, None))),
            ("Option", "is_some") => Some(format!("tsr_option_is_some({})", self.find_arg(args, "opt", 0, None))),
            ("Option", "is_none") => Some(format!("tsr_option_is_none({})", self.find_arg(args, "opt", 0, None))),
            ("Option", "unwrap_or") => Some(format!(
                "tsr_option_unwrap_or({}, {})",
                self.find_arg(args, "opt", 0, None),
                self.find_arg(args, "default", 1, None)
            )),
            ("Option", "map") => Some(format!(
                "tsr_option_map({}, {})",
                self.find_arg(args, "opt", 0, None),
                self.emit_stdlib_callable(args, "f", 1, 1)
            )),
            ("Result", "is_ok") => Some(format!("tsr_result_is_ok({})", self.find_arg(args, "res", 0, None))),
            ("Result", "is_err") => Some(format!("tsr_result_is_err({})", self.find_arg(args, "res", 0, None))),
            ("Result", "unwrap_or") => Some(format!(
                "tsr_result_unwrap_or({}, {})",
                self.find_arg(args, "res", 0, None),
                self.find_arg(args, "default", 1, None)
            )),
            ("Result", "map") => Some(format!(
                "tsr_result_map({}, {})",
                self.find_arg(args, "res", 0, None),
                self.emit_stdlib_callable(args, "f", 1, 1)
            )),
            ("Result", "map_err") => Some(format!(
                "tsr_result_map_err({}, {})",
                self.find_arg(args, "res", 0, None),
                self.emit_stdlib_callable(args, "f", 1, 1)
            )),
            _ => None,
        }
    }

    fn find_arg(&self, args: &[CallArg], name: &str, idx: usize, expected: Option<&TypeRef>) -> String {
        find_call_arg(args, name, idx)
            .map(|a| self.emit_expr(&a.value, expected))
            .unwrap_or_else(|| "()".into())
    }

    fn emit_pattern(
        &self,
        pat: &Pattern,
        scr_ty: Option<&TypeRef>,
        scr_is_str_slice: bool,
        unbox_stmts: &mut Vec<String>,
        guards: &mut Vec<String>,
    ) -> String {
        match pat {
            Pattern::Wildcard(_) => "_".into(),
            Pattern::Unit(_) => "()".into(),
            Pattern::BoolLit(b, _) => b.to_string(),
            Pattern::IntLit(n, _) => format!("{}i64", n),
            Pattern::StringLit(s, _) => {
                if scr_is_str_slice {
                    format!("{:?}", s)
                } else {
                    let tmp = format!("__str_{}", self.next_id());
                    guards.push(format!("{} == {:?}", tmp, s));
                    tmp
                }
            }
            Pattern::Ident(name, _) => {
                let id = escape_rust_ident(name);
                self.bind_var(name, scr_ty.cloned());
                if scr_is_str_slice {
                    let tmp = format!("__s_{}", self.next_id());
                    unbox_stmts.push(format!("    let {} = {}.to_string();", id, tmp));
                    tmp
                } else {
                    id
                }
            }
            Pattern::Variant { path, args, .. } => {
                if path.len() == 1 {
                    match path[0].as_str() {
                        "Ok" => {
                            let inner_ty = scr_ty.and_then(|t| if t.name == "Result" { t.args.first() } else { None });
                            let sub = args
                                .first()
                                .map(|a| self.emit_pattern(&a.pattern, inner_ty, false, unbox_stmts, guards))
                                .unwrap_or_else(|| "_".into());
                            return format!("Ok({})", sub);
                        }
                        "Err" => {
                            let inner_ty = scr_ty.and_then(|t| if t.name == "Result" { t.args.get(1) } else { None });
                            let sub = args
                                .first()
                                .map(|a| self.emit_pattern(&a.pattern, inner_ty, false, unbox_stmts, guards))
                                .unwrap_or_else(|| "_".into());
                            return format!("Err({})", sub);
                        }
                        "Some" => {
                            let inner_ty = scr_ty.and_then(|t| if t.name == "Option" { t.args.first() } else { None });
                            let sub = args
                                .first()
                                .map(|a| self.emit_pattern(&a.pattern, inner_ty, false, unbox_stmts, guards))
                                .unwrap_or_else(|| "_".into());
                            return format!("Some({})", sub);
                        }
                        "None" => return "None".into(),
                        _ => {}
                    }
                }
                let enum_name = &path[0];
                let vname = path.last().unwrap();
                let td_opt = self.types.get(enum_name).copied();
                let mut subst: HashMap<String, TypeRef> = HashMap::new();
                if let (Some(td), Some(st)) = (td_opt, scr_ty) {
                    if st.name == *enum_name {
                        for (tp, ta) in td.type_params.iter().zip(st.args.iter()) {
                            subst.insert(tp.clone(), ta.clone());
                        }
                    }
                }
                let vfields = td_opt.and_then(|td| {
                    if let TypeDef::Enum { variants } = &td.def {
                        variants.iter().find(|v| v.name == *vname).map(|v| &v.fields)
                    } else {
                        None
                    }
                });
                let Some(vfields) = vfields else {
                    return format!("{}::{}", escape_rust_ident(enum_name), escape_rust_ident(vname));
                };
                if vfields.is_empty() {
                    return format!("{}::{}", escape_rust_ident(enum_name), escape_rust_ident(vname));
                }
                let mut field_pats = Vec::new();
                let mut matched_fields = HashSet::new();
                for (i, pa) in args.iter().enumerate() {
                    let fdecl = match &pa.name {
                        Some(n) => vfields.iter().find(|f| f.name == *n),
                        None => vfields.get(i),
                    };
                    let Some(fd) = fdecl else { continue };
                    matched_fields.insert(fd.name.clone());
                    let fty = subst_type_ref(&fd.ty, &subst);
                    let boxed = self.is_boxed_field(enum_name, vname, &fd.name);
                    let fname_rs = escape_rust_ident(&fd.name);
                    if boxed {
                        match &pa.pattern {
                            Pattern::Wildcard(_) => {
                                field_pats.push(format!("{}: _", fname_rs));
                            }
                            Pattern::Ident(var_name, _) => {
                                let tmp = format!("__unbox_{}", self.next_id());
                                self.bind_var(var_name, Some(fty));
                                unbox_stmts.push(format!(
                                    "    let {} = *{};",
                                    escape_rust_ident(var_name),
                                    tmp
                                ));
                                field_pats.push(format!("{}: {}", fname_rs, tmp));
                            }
                            _ => {
                                let tmp = format!("__unbox_{}", self.next_id());
                                let sub = self.emit_pattern(&pa.pattern, Some(&fty), false, unbox_stmts, guards);
                                unbox_stmts.push(format!("    let {} = *{};", sub, tmp));
                                field_pats.push(format!("{}: {}", fname_rs, tmp));
                            }
                        }
                    } else {
                        let sub = self.emit_pattern(&pa.pattern, Some(&fty), false, unbox_stmts, guards);
                        if sub == fname_rs {
                            field_pats.push(fname_rs);
                        } else {
                            field_pats.push(format!("{}: {}", fname_rs, sub));
                        }
                    }
                }
                if matched_fields.len() < vfields.len() {
                    field_pats.push("..".into());
                }
                format!(
                    "{}::{} {{ {} }}",
                    escape_rust_ident(enum_name),
                    escape_rust_ident(vname),
                    field_pats.join(", ")
                )
            }
        }
    }

    fn find_unique_record_for_fields(&self, updates: &[(String, Expr, crate::span::Span)]) -> Option<String> {
        let mut hits = Vec::new();
        for (name, td) in &self.types {
            if let TypeDef::Record { fields, .. } = &td.def {
                if updates
                    .iter()
                    .all(|(uk, _, _)| fields.iter().any(|f| f.name == *uk))
                {
                    hits.push(name.clone());
                }
            }
        }
        if hits.len() == 1 {
            hits.pop()
        } else {
            None
        }
    }

    fn infer_expr_type(&self, expr: &Expr) -> Option<TypeRef> {
        let mk = |name: &str, args: Vec<TypeRef>| TypeRef {
            name: name.into(),
            args,
            span: expr.span,
        };
        match &expr.kind {
            ExprKind::IntLit(_) => Some(mk("Int", vec![])),
            ExprKind::FloatLit(_) => Some(mk("Float", vec![])),
            ExprKind::BoolLit(_) => Some(mk("Bool", vec![])),
            ExprKind::StringLit(_) => Some(mk("String", vec![])),
            ExprKind::UnitLit => Some(mk("Unit", vec![])),
            ExprKind::Ident(name) => self.lookup_var_type(name),
            ExprKind::ListLit(xs) => xs.first().and_then(|x| self.infer_expr_type(x)).map(|t| mk("List", vec![t])),
            ExprKind::RecordLit {
                type_name,
                type_args,
                fields,
            } => {
                if !type_args.is_empty() {
                    return Some(mk(type_name, type_args.clone()));
                }
                if let Some(td) = self.types.get(type_name) {
                    if !td.type_params.is_empty() {
                        if let TypeDef::Record { fields: decls, .. } = &td.def {
                            let tp_set: HashSet<&str> =
                                td.type_params.iter().map(|s| s.as_str()).collect();
                            let mut subst = HashMap::new();
                            for (fname, fexpr, _) in fields {
                                if let Some(d) = decls.iter().find(|d| d.name == *fname) {
                                    if let Some(fty) = self.infer_expr_type(fexpr) {
                                        unify_type_refs(&d.ty, &fty, &tp_set, &mut subst);
                                    }
                                }
                            }
                            let inferred_args: Vec<TypeRef> = td
                                .type_params
                                .iter()
                                .map(|tp| subst.get(tp).cloned().unwrap_or_else(|| mk("_", vec![])))
                                .collect();
                            return Some(mk(type_name, inferred_args));
                        }
                    }
                }
                Some(mk(type_name, vec![]))
            }
            ExprKind::RecordUpdate { base, .. } => self.infer_expr_type(base),
            ExprKind::FieldAccess { target, field } => {
                if let ExprKind::Ident(ns) = &target.kind {
                    if !self.is_local_var(ns) && self.types.contains_key(ns) {
                        return Some(mk(ns, vec![]));
                    }
                }
                let tty = self.infer_expr_type(target)?;
                let td = self.types.get(&tty.name)?;
                let mut subst = HashMap::new();
                for (tp, ta) in td.type_params.iter().zip(tty.args.iter()) {
                    subst.insert(tp.clone(), ta.clone());
                }
                match &td.def {
                    TypeDef::Record { fields, .. } => fields
                        .iter()
                        .find(|f| f.name == *field)
                        .map(|f| subst_type_ref(&f.ty, &subst)),
                    TypeDef::Newtype { base, .. } if field == "value" => {
                        Some(subst_type_ref(base, &subst))
                    }
                    _ => None,
                }
            }
            ExprKind::Call { callee, args } => {
                if let ExprKind::Ident(name) = &callee.kind {
                    if let Some(f) = self.fns.get(name) {
                        if f.type_params.is_empty() {
                            return Some(f.return_type.clone());
                        }
                        let tp_set: HashSet<&str> = f.type_params.iter().map(|s| s.as_str()).collect();
                        let mut subst = HashMap::new();
                        for (i, p) in f.params.iter().enumerate() {
                            if let Some(a) = find_call_arg(args, &p.name, i) {
                                if let Some(aty) = self.infer_expr_type(&a.value) {
                                    unify_type_refs(&p.ty, &aty, &tp_set, &mut subst);
                                }
                            }
                        }
                        return Some(subst_type_ref(&f.return_type, &subst));
                    }
                    if self.types.contains_key(name) {
                        return Some(mk(name, vec![]));
                    }
                    match name.as_str() {
                        "Some" => return args.first().and_then(|a| self.infer_expr_type(&a.value)).map(|t| mk("Option", vec![t])),
                        "len" | "min" | "max" | "clamp" => return Some(mk("Int", vec![])),
                        _ => {}
                    }
                }
                if let ExprKind::FieldAccess { target, field } = &callee.kind {
                    if let ExprKind::Ident(ns) = &target.kind {
                        if let Some(eff) = self.effects.get(ns) {
                            if let Some(op) = eff.ops.iter().find(|o| o.name == *field) {
                                return Some(op.return_type.clone());
                            }
                        }
                        if self.types.contains_key(ns) {
                            return Some(mk(ns, vec![]));
                        }
                        if ns == "Option" && field == "unwrap_or" {
                            if let Some(a) = find_call_arg(args, "default", 1) {
                                return self.infer_expr_type(&a.value);
                            }
                        }
                        if ns == "List" && field == "get" {
                            if let Some(a) = find_call_arg(args, "list", 0) {
                                if let Some(lt) = self.infer_expr_type(&a.value) {
                                    if lt.name == "List" {
                                        return lt.args.first().map(|t| mk("Option", vec![t.clone()]));
                                    }
                                }
                            }
                        }
                        if ns == "List" && matches!(field.as_str(), "filter" | "push" | "slice" | "reverse" | "concat") {
                            if let Some(a) = args.first() {
                                return self.infer_expr_type(&a.value);
                            }
                        }
                    }
                }
                None
            }
            ExprKind::Try(inner) => {
                let it = self.infer_expr_type(inner)?;
                if matches!(it.name.as_str(), "Result" | "Option") {
                    it.args.first().cloned()
                } else {
                    None
                }
            }
            ExprKind::Unary {
                op: UnaryOp::Neg,
                expr: inner,
            } => self.infer_expr_type(inner),
            ExprKind::Unary {
                op: UnaryOp::Not,
                ..
            } => Some(mk("Bool", vec![])),
            ExprKind::Binary { op, left, right } => match op {
                BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => {
                    self.infer_expr_type(left).or_else(|| self.infer_expr_type(right))
                }
                _ => Some(mk("Bool", vec![])),
            },
            ExprKind::If {
                then_block,
                else_branch,
                ..
            } => then_block
                .tail
                .as_ref()
                .and_then(|e| self.infer_expr_type(e))
                .or_else(|| else_branch.as_deref().and_then(|e| self.infer_expr_type(e))),
            ExprKind::Block(blk) => blk.tail.as_ref().and_then(|e| self.infer_expr_type(e)),
            ExprKind::Match { arms, .. } => arms.iter().find_map(|a| self.infer_expr_type(&a.body)),
            _ => None,
        }
    }
}

fn find_call_arg<'a>(args: &'a [CallArg], name: &str, idx: usize) -> Option<&'a CallArg> {
    args.iter()
        .find(|a| a.name.as_deref() == Some(name))
        .or_else(|| args.get(idx))
}

fn subst_type_ref(tr: &TypeRef, subst: &HashMap<String, TypeRef>) -> TypeRef {
    if let Some(rep) = subst.get(&tr.name) {
        return rep.clone();
    }
    TypeRef {
        name: tr.name.clone(),
        args: tr.args.iter().map(|a| subst_type_ref(a, subst)).collect(),
        span: tr.span,
    }
}

fn unify_type_refs(
    template: &TypeRef,
    concrete: &TypeRef,
    type_params: &HashSet<&str>,
    subst: &mut HashMap<String, TypeRef>,
) {
    if type_params.contains(template.name.as_str()) {
        subst.entry(template.name.clone()).or_insert_with(|| concrete.clone());
        return;
    }
    if template.name == concrete.name && template.args.len() == concrete.args.len() {
        for (t, c) in template.args.iter().zip(concrete.args.iter()) {
            unify_type_refs(t, c, type_params, subst);
        }
    }
}

/// Detect every enum variant field that can directly (without `List`/`Map` heap indirection)
/// reach back to its enclosing enum, and mark it to be emitted as `Box<T>`.
pub(crate) fn compute_boxed_enum_fields(types: &HashMap<String, &TypeTile>) -> HashSet<(String, String, String)> {
    let mut boxed = HashSet::new();
    for (ename, td) in types {
        if let TypeDef::Enum { variants } = &td.def {
            for v in variants {
                for f in &v.fields {
                    let mut visited = HashSet::new();
                    if type_ref_reaches(&f.ty, ename, types, &mut visited) {
                        boxed.insert((ename.clone(), v.name.clone(), f.name.clone()));
                    }
                }
            }
        }
    }
    boxed
}

fn type_ref_reaches(
    tr: &TypeRef,
    target: &str,
    types: &HashMap<String, &TypeTile>,
    visited: &mut HashSet<String>,
) -> bool {
    if tr.name == target {
        return true;
    }
    // `List` (`Vec`) and `Map` (`TsrMap` -> `Vec`) and `Fn` (`Arc`) provide heap indirection!
    if matches!(tr.name.as_str(), "List" | "Map" | "Fn") {
        return false;
    }
    if matches!(tr.name.as_str(), "Option" | "Result") {
        return tr
            .args
            .iter()
            .any(|a| type_ref_reaches(a, target, types, visited));
    }
    if !visited.insert(tr.name.clone()) {
        return false;
    }
    if let Some(td) = types.get(&tr.name) {
        match &td.def {
            TypeDef::Newtype { base, .. } => type_ref_reaches(base, target, types, visited),
            TypeDef::Record { fields, .. } => fields
                .iter()
                .any(|f| type_ref_reaches(&f.ty, target, types, visited)),
            TypeDef::Enum { variants } => variants.iter().any(|v| {
                v.fields
                    .iter()
                    .any(|f| type_ref_reaches(&f.ty, target, types, visited))
            }),
        }
    } else {
        false
    }
}

fn collect_free_vars(
    expr: &Expr,
    bound: &HashSet<String>,
    outer: &HashSet<String>,
    out: &mut BTreeSet<String>,
) {
    match &expr.kind {
        ExprKind::Ident(n) => {
            if !bound.contains(n) && outer.contains(n) {
                out.insert(n.clone());
            }
        }
        ExprKind::FieldAccess { target, .. } | ExprKind::Unary { expr: target, .. } | ExprKind::Try(target) => {
            collect_free_vars(target, bound, outer, out);
        }
        ExprKind::Binary { left, right, .. } => {
            collect_free_vars(left, bound, outer, out);
            collect_free_vars(right, bound, outer, out);
        }
        ExprKind::Call { callee, args } => {
            collect_free_vars(callee, bound, outer, out);
            for a in args {
                collect_free_vars(&a.value, bound, outer, out);
            }
        }
        ExprKind::ListLit(xs) => {
            for x in xs {
                collect_free_vars(x, bound, outer, out);
            }
        }
        ExprKind::RecordLit { fields, .. } => {
            for (_, e, _) in fields {
                collect_free_vars(e, bound, outer, out);
            }
        }
        ExprKind::RecordUpdate { base, updates } => {
            collect_free_vars(base, bound, outer, out);
            for (_, e, _) in updates {
                collect_free_vars(e, bound, outer, out);
            }
        }
        ExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            collect_free_vars(cond, bound, outer, out);
            collect_free_vars_block(then_block, bound, outer, out);
            if let Some(eb) = else_branch {
                collect_free_vars(eb, bound, outer, out);
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_free_vars(scrutinee, bound, outer, out);
            for arm in arms {
                let mut inner_bound = bound.clone();
                collect_pattern_bound(&arm.pattern, &mut inner_bound);
                collect_free_vars(&arm.body, &inner_bound, outer, out);
            }
        }
        ExprKind::Block(blk) => collect_free_vars_block(blk, bound, outer, out),
        ExprKind::Lambda { params, body, .. } => {
            let mut inner_bound = bound.clone();
            for p in params {
                inner_bound.insert(p.name.clone());
            }
            collect_free_vars(body, &inner_bound, outer, out);
        }
        ExprKind::Parallel { branches } => {
            for (_, e, _) in branches {
                collect_free_vars(e, bound, outer, out);
            }
        }
        ExprKind::Return(Some(v)) => collect_free_vars(v, bound, outer, out),
        _ => {}
    }
}

fn collect_free_vars_block(
    blk: &Block,
    bound: &HashSet<String>,
    outer: &HashSet<String>,
    out: &mut BTreeSet<String>,
) {
    let mut local_bound = bound.clone();
    for s in &blk.stmts {
        match s {
            Stmt::Let { name, value, .. } => {
                collect_free_vars(value, &local_bound, outer, out);
                local_bound.insert(name.clone());
            }
            Stmt::Return { value: Some(v), .. } => collect_free_vars(v, &local_bound, outer, out),
            Stmt::Return { value: None, .. } => {}
            Stmt::For { var, iter, body, .. } => {
                collect_free_vars(iter, &local_bound, outer, out);
                let mut loop_bound = local_bound.clone();
                loop_bound.insert(var.clone());
                collect_free_vars_block(body, &loop_bound, outer, out);
            }
            Stmt::Expr { expr, .. } => collect_free_vars(expr, &local_bound, outer, out),
        }
    }
    if let Some(tail) = &blk.tail {
        collect_free_vars(tail, &local_bound, outer, out);
    }
}

fn collect_pattern_bound(pat: &Pattern, bound: &mut HashSet<String>) {
    match pat {
        Pattern::Ident(n, _) => {
            bound.insert(n.clone());
        }
        Pattern::Variant { args, .. } => {
            for a in args {
                collect_pattern_bound(&a.pattern, bound);
            }
        }
        _ => {}
    }
}

fn expr_uses_trace_pred(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Call { callee, args } => {
            if let ExprKind::Ident(n) = &callee.kind {
                if matches!(n.as_str(), "called" | "call_count") {
                    return true;
                }
            }
            expr_uses_trace_pred(callee) || args.iter().any(|a| expr_uses_trace_pred(&a.value))
        }
        ExprKind::Binary { left, right, .. } => {
            expr_uses_trace_pred(left) || expr_uses_trace_pred(right)
        }
        ExprKind::Unary { expr, .. } | ExprKind::Try(expr) => expr_uses_trace_pred(expr),
        ExprKind::FieldAccess { target, .. } => expr_uses_trace_pred(target),
        ExprKind::Match { scrutinee, arms } => {
            expr_uses_trace_pred(scrutinee) || arms.iter().any(|a| expr_uses_trace_pred(&a.body))
        }
        ExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            expr_uses_trace_pred(cond)
                || then_block.tail.as_deref().is_some_and(expr_uses_trace_pred)
                || else_branch.as_deref().is_some_and(expr_uses_trace_pred)
        }
        _ => false,
    }
}

/// Escape any Rust keyword safely into a raw identifier (`r#...`) or suffix for `self`/`super`/`crate`.
pub fn escape_rust_ident(name: &str) -> String {
    match name {
        "self" => "self_".into(),
        "Self" => "Self_".into(),
        "super" => "super_".into(),
        "crate" => "crate_".into(),
        "as" | "async" | "await" | "break" | "const" | "continue" | "dyn" | "else" | "enum"
        | "extern" | "false" | "fn" | "for" | "if" | "impl" | "in" | "let" | "loop" | "match"
        | "mod" | "move" | "mut" | "pub" | "ref" | "return" | "static" | "struct" | "trait"
        | "true" | "type" | "unsafe" | "use" | "where" | "while" | "abstract" | "become"
        | "box" | "do" | "final" | "macro" | "override" | "priv" | "try" | "typeof"
        | "unsized" | "virtual" | "yield" | "gen" => format!("r#{}", name),
        _ => name.to_string(),
    }
}

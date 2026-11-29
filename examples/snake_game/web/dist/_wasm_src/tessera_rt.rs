#![allow(unused_variables, dead_code, unused_parens, non_snake_case, non_camel_case_types, unused_imports, unused_mut)]

use std::fmt;
use std::sync::Arc;

/// Immutable value-semantic Map supporting any `Clone + PartialEq` key (including Float, Newtype, Record, Enum).
#[derive(Debug, Clone)]
pub struct TsrMap<K, V> {
    pub entries: Vec<(K, V)>,
}

impl<K, V> TsrMap<K, V> {
    pub fn empty() -> Self {
        Self { entries: Vec::new() }
    }

    pub fn len(&self) -> i64 {
        self.entries.len() as i64
    }

    pub fn keys(&self) -> Vec<K>
    where
        K: Clone,
    {
        self.entries.iter().map(|(k, _)| k.clone()).collect()
    }

    pub fn values(&self) -> Vec<V>
    where
        V: Clone,
    {
        self.entries.iter().map(|(_, v)| v.clone()).collect()
    }
}

impl<K: PartialEq, V> TsrMap<K, V> {
    pub fn get_ref(&self, key: &K) -> Option<&V> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn get(&self, key: &K) -> Option<V>
    where
        V: Clone,
    {
        self.get_ref(key).cloned()
    }

    pub fn has(&self, key: &K) -> bool {
        self.entries.iter().any(|(k, _)| k == key)
    }

    pub fn set(&self, key: K, value: V) -> Self
    where
        K: Clone,
        V: Clone,
    {
        let mut next = self.entries.clone();
        if let Some(slot) = next.iter_mut().find(|(k, _)| *k == key) {
            slot.1 = value;
        } else {
            next.push((key, value));
        }
        Self { entries: next }
    }

    pub fn remove(&self, key: &K) -> Self
    where
        K: Clone,
        V: Clone,
    {
        let next = self
            .entries
            .iter()
            .filter(|(k, _)| k != key)
            .cloned()
            .collect();
        Self { entries: next }
    }
}

impl<K: PartialEq, V: PartialEq> PartialEq for TsrMap<K, V> {
    fn eq(&self, other: &Self) -> bool {
        if self.entries.len() != other.entries.len() {
            return false;
        }
        self.entries
            .iter()
            .all(|(k, v)| other.get_ref(k) == Some(v))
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
pub fn tsr_map_set<K: Clone + PartialEq, V: Clone>(map: TsrMap<K, V>, key: K, value: V) -> TsrMap<K, V> {
    map.set(key, value)
}
pub fn tsr_map_get<K: PartialEq, V: Clone>(map: TsrMap<K, V>, key: K) -> Option<V> {
    map.get(&key)
}
pub fn tsr_map_has<K: PartialEq, V>(map: TsrMap<K, V>, key: K) -> bool {
    map.has(&key)
}
pub fn tsr_map_remove<K: Clone + PartialEq, V: Clone>(map: TsrMap<K, V>, key: K) -> TsrMap<K, V> {
    map.remove(&key)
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

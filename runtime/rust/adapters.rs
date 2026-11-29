//! Tessera v1.0 Official Host Capability Adapters (Zero-Dependency Rust)
//!
//! Wire real-world I/O into Tessera's explicit `&dyn <Effect>Effect` capability traits
//! with zero external dependencies and 100% deterministic testability.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// Wall-clock adapter backed by `std::time::SystemTime`.
pub struct SystemClock;

impl SystemClock {
    pub fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }
}

/// Deterministic controllable clock for tests and replays (thread-safe `Send + Sync`).
pub struct FixedClock {
    current_ms: AtomicI64,
}

impl FixedClock {
    pub fn new(start_ms: i64) -> Self {
        Self {
            current_ms: AtomicI64::new(start_ms),
        }
    }

    pub fn now_ms(&self) -> i64 {
        self.current_ms.load(Ordering::SeqCst)
    }

    pub fn advance(&self, delta_ms: i64) {
        self.current_ms.fetch_add(delta_ms, Ordering::SeqCst);
    }
}

/// Structured console logger adapter.
pub struct ConsoleLogger {
    prefix: String,
}

impl ConsoleLogger {
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    pub fn info(&self, message: &str) {
        println!("{} INFO: {}", self.prefix, message);
    }

    pub fn warn(&self, message: &str) {
        eprintln!("{} WARN: {}", self.prefix, message);
    }

    pub fn error(&self, message: &str) {
        eprintln!("{} ERROR: {}", self.prefix, message);
    }
}

/// Thread-safe in-memory key-value store adapter (deterministic snapshotable state).
pub struct InMemoryKvStore<V> {
    store: Mutex<BTreeMap<String, V>>,
}

impl<V: Clone> InMemoryKvStore<V> {
    pub fn new() -> Self {
        Self {
            store: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn get(&self, key: &str) -> Option<V> {
        self.store.lock().unwrap().get(key).cloned()
    }

    pub fn set(&self, key: String, value: V) -> Result<(), String> {
        self.store.lock().unwrap().insert(key, value);
        Ok(())
    }

    pub fn delete(&self, key: &str) -> Result<(), String> {
        self.store.lock().unwrap().remove(key);
        Ok(())
    }

    pub fn snapshot(&self) -> BTreeMap<String, V> {
        self.store.lock().unwrap().clone()
    }
}

impl<V: Clone> Default for InMemoryKvStore<V> {
    fn default() -> Self {
        Self::new()
    }
}

/// Thread-safe in-memory event bus adapter for auditing emitted events.
pub struct MemoryEventBus<E> {
    events: Mutex<Vec<E>>,
}

impl<E: Clone> MemoryEventBus<E> {
    pub fn new() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
        }
    }

    pub fn publish(&self, event: E) {
        self.events.lock().unwrap().push(event);
    }

    pub fn events(&self) -> Vec<E> {
        self.events.lock().unwrap().clone()
    }
}

impl<E: Clone> Default for MemoryEventBus<E> {
    fn default() -> Self {
        Self::new()
    }
}

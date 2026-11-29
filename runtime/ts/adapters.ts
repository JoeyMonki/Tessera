/**
 * Tessera v1.0 Official Host Capability Adapters (TypeScript / Bun / Node)
 *
 * Wire real-world I/O into Tessera's explicit `caps` capability boundary
 * with zero dependencies and 100% deterministic testability.
 */

export type Result<T, E> =
  | { readonly ok: true; readonly value: T }
  | { readonly ok: false; readonly error: E };

export type Option<T> =
  | { readonly some: true; readonly value: T }
  | { readonly some: false };

export const SystemClock = {
  now_ms: (): number => Date.now(),
};

export function createFixedClock(startMs: number) {
  let current = startMs;
  return {
    now_ms: (): number => current,
    advance: (deltaMs: number) => {
      current += deltaMs;
    },
  };
}

export function createConsoleLogger(prefix = "[tessera]") {
  return {
    info: ({ message }: { message: string }): void => {
      console.log(`${prefix} INFO: ${message}`);
    },
    warn: ({ message }: { message: string }): void => {
      console.warn(`${prefix} WARN: ${message}`);
    },
    error: ({ message }: { message: string }): void => {
      console.error(`${prefix} ERROR: ${message}`);
    },
  };
}

export function createInMemoryKvStore<V>(initial?: Iterable<[string, V]>) {
  const store = new Map<string, V>(initial);
  return {
    get: ({ key }: { key: string | { value: string } }): Option<V> => {
      const k = typeof key === "string" ? key : key.value;
      return store.has(k) ? { some: true, value: store.get(k)! } : { some: false };
    },
    set: ({ key, value }: { key: string | { value: string }; value: V }): Result<void, string> => {
      const k = typeof key === "string" ? key : key.value;
      store.set(k, value);
      return { ok: true, value: undefined };
    },
    delete: ({ key }: { key: string | { value: string } }): Result<void, string> => {
      const k = typeof key === "string" ? key : key.value;
      store.delete(k);
      return { ok: true, value: undefined };
    },
    snapshot: (): ReadonlyMap<string, V> => new Map(store),
  };
}

export function createMemoryEventBus<E>() {
  const events: E[] = [];
  return {
    publish: (ev: E): void => {
      events.push(ev);
    },
    events: (): readonly E[] => [...events],
  };
}

export const FetchHttpClient = {
  get_text: async ({ url }: { url: string }): Promise<Result<string, string>> => {
    try {
      const resp = await fetch(url);
      if (!resp.ok) {
        return { ok: false, error: `HTTP ${resp.status} ${resp.statusText}` };
      }
      return { ok: true, value: await resp.text() };
    } catch (err) {
      return { ok: false, error: String(err) };
    }
  },
  post_json: async ({
    url,
    body,
  }: {
    url: string;
    body: string;
  }): Promise<Result<string, string>> => {
    try {
      const resp = await fetch(url, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body,
      });
      if (!resp.ok) {
        return { ok: false, error: `HTTP ${resp.status} ${resp.statusText}` };
      }
      return { ok: true, value: await resp.text() };
    } catch (err) {
      return { ok: false, error: String(err) };
    }
  },
};

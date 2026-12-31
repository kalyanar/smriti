// One read, one retrieval. The wasm cannot wait for a model in the middle of a call, so a read that asks one (the reranker,
// the answer's chat model) is run again once the reply is in. While such a read is in flight, what its SELECTs returned is
// kept and given again, so the second run reads nothing from storage. Anything that writes, from any request, empties it;
// it is empty whenever no read is in flight.
const WRITES = /^\s*(INSERT|UPDATE|DELETE|REPLACE|CREATE|DROP|ALTER)\b/i;
const READS = /^\s*(SELECT|WITH)\b/i;

export function readMemo(limit = 32 * 1024 * 1024) {
  const kept = new Map();
  let open = 0, bytes = 0;
  const clear = () => { kept.clear(); bytes = 0; };
  return {
    clear,
    /// Runs `fn` with the memo in use.
    async during(fn) {
      open++;
      try { return await fn(); } finally { if (--open === 0) clear(); }
    },
    /// The reply to the statement `q` asked as `key`: the one kept, else `run()`'s `{value, size, written, failed}`.
    sql(key, q, run) {
      if (open && kept.has(key)) return kept.get(key);
      const { value, size = 0, written = 0, failed = false } = run();
      if (written > 0 || WRITES.test(q)) clear();
      else if (open && !failed && READS.test(q) && bytes + size <= limit) { kept.set(key, value); bytes += size; }
      return value;
    },
  };
}

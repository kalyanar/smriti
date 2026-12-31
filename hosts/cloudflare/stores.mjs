// Which store (Durable Object) a call belongs to. One deployment can hold many stores: a trusted front (a gateway that holds the
// static API token) names the store with a header; everyone else, and the OAuth path, gets the one default store.
// The header is read ONLY when the caller proved itself with SMRITI_API_TOKEN, so a client behind that front cannot choose a store:
// the front overwrites the header on every call. A named store is a separate object, so it has its own SQLite; the name is also what its hooks are told (`{store}` in a hook's url).
export const STORE_HEADER = "x-smriti-store";
export const DEFAULT_STORE = "owner";
const NAME = /^[a-z0-9][a-z0-9_-]{0,63}$/;

/// The store's object name, or an error. `trusted`: the caller presented the static API token.
export function storeOf(headers, trusted) {
  const raw = headers.get(STORE_HEADER);
  if (raw === null || !trusted) return { name: DEFAULT_STORE, store: DEFAULT_STORE };
  if (!NAME.test(raw)) return { error: `${STORE_HEADER} must be 1 to 64 characters of a-z, 0-9, _ or -` };
  // "s:" keeps a named store apart from the default object, whatever the caller asks for.
  return { name: `s:${raw}`, store: raw };
}

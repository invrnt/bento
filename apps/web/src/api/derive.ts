// Helpers for deriving the client's API types from the generated OpenAPI types (`./generated/schema`).
// `Pick<Api.X, ...>` keeps only the fields the client reads, and fails to compile when the backend drops or renames
// one; `Narrow` and `Loose` record every deliberate difference from the backend in the type itself.

/** Flattens an intersection into one object type, so editor hovers show plain fields. */
export type Flat<T> = { [K in keyof T]: T[K] };

/** Each override must be assignable to the backend's type for that key, and the key must exist there. */
type NarrowerThan<T, U> = { [K in keyof U]: K extends keyof T ? T[K] : never };

/**
 * `T` with some fields narrowed: a literal union where the backend serializes a `StrEnum` as `str`, or a field the
 * client treats as optional. Widening (adding `null`, a new member or a new key) does not compile; use `Override`.
 */
export type Narrow<T, U extends NarrowerThan<T, U>> = Flat<Omit<T, keyof U> & U>;

/** `T` with `K` optional: fields the client tolerates missing (older backends, error envelopes, test fixtures). */
export type Loose<T, K extends keyof T> = Flat<Omit<T, K> & Partial<Pick<T, K>>>;

/** Unchecked replacement of `T`'s fields. Every use needs a comment saying why it differs from the backend. */
export type Override<T, U> = Flat<Omit<T, keyof U> & U>;

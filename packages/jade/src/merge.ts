// Combining plain data.

/** `T` with every object property optional, recursively. Arrays are replaced whole. */
export type DeepPartial<T> = T extends readonly unknown[]
    ? T
    : T extends object
      ? { [K in keyof T]?: DeepPartial<T[K]> }
      : T;

function isPlainObject(v: unknown): v is Record<string, unknown> {
    return typeof v === "object" && v !== null && !Array.isArray(v);
}

function mergeTwo(base: unknown, patch: unknown, appendArrays: boolean): unknown {
    if (appendArrays && Array.isArray(base) && Array.isArray(patch)) return [...base, ...patch];
    if (!isPlainObject(base) || !isPlainObject(patch)) return patch === undefined ? base : patch;
    const out: Record<string, unknown> = { ...base };
    for (const [k, v] of Object.entries(patch)) {
        if (v !== undefined) out[k] = mergeTwo(base[k], v, appendArrays);
    }
    return out;
}

/**
 * A variation of `base`, which is left alone. Objects merge key by key;
 * arrays, strings and numbers are replaced.
 *
 * ```ts
 * const big = merge(web, { vm: { cores: 8, memory: "16G" } });
 * ```
 */
export function merge<T>(base: T, ...patches: NoInfer<DeepPartial<T>>[]): T {
    return patches.reduce<unknown>((acc, p) => mergeTwo(acc, p, false), base) as T;
}

/** Like {@link merge}, but arrays are joined: adding packages keeps the ones already there. */
export function append<T>(base: T, addition: T): T {
    return mergeTwo(base, addition, true) as T;
}

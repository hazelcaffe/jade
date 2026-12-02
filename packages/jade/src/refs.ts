// `${env:...}` and `${file:...}` references, expanded by the engine when it
// loads a config, so secrets never have to live in your code.

/** A `${env:NAME}` reference. */
export type EnvRef = `\${env:${string}}`;
/** A `${file:PATH}` reference. */
export type FileRef = `\${file:${string}}`;

/** Reference an environment variable; `fallback` is used when it is unset or empty. */
export function env(name: string, fallback?: string): EnvRef {
    if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(name)) throw new TypeError(`invalid environment variable name: ${name}`);
    if (fallback?.includes("}")) throw new TypeError(`env fallback cannot contain "}"`);
    return (fallback === undefined ? `\${env:${name}}` : `\${env:${name}:-${fallback}}`) as EnvRef;
}

/** Reference a local file (relative to `baseDir`); one trailing newline is dropped. */
export function file(path: string): FileRef {
    if (path.includes("}")) throw new TypeError(`file paths cannot contain "}": ${path}`);
    return `\${file:${path}}` as FileRef;
}

// The engine client shared by both API styles: the `Jade` class, result
// types and errors. Every call goes through libjade (Rust) over FFI.

import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { parseEnv } from "node:util";
import { logEvent, logReport } from "./log.js";
import { loadNative, type NativeBinding } from "./native.js";
import type { Config, HostConnection, Os } from "./spec.js";

// ---------------------------------------------------------------------------
// Results
// ---------------------------------------------------------------------------

export type Severity = "error" | "warning";

/** A problem in a config. `path` is a JSON Pointer such as `/vm/disks/0/size`. */
export interface Diagnostic {
    severity: Severity;
    path: string;
    message: string;
    line?: number;
    column?: number;
}

export interface Change {
    key: string;
    from?: string;
    to?: string;
}

export type ActionStatus = "planned" | "done" | "unchanged" | "failed";

export interface Action {
    /** e.g. `pve-vm/120`, `os/users/hazel`. */
    resource: string;
    /** `create`, `update`, `start`, `configure`, `run`, `delete`, ... */
    op: string;
    status: ActionStatus;
    changes?: Change[];
    notes?: string[];
    output?: string;
}

export interface Report {
    target: string;
    mode: "plan" | "apply" | "destroy";
    actions: Action[];
    warnings: string[];
    /** Something changed (apply) or would change (plan). */
    changed: boolean;
    reboot_required: boolean;
    error?: { code: string; message: string };
    duration_ms: number;
}

export interface Validation {
    kind: Config["kind"];
    label: string;
    warnings: Diagnostic[];
}

export type JadeEvent =
    | { type: "begin"; resource: string; op: string }
    | { type: "action"; action: Action }
    | { type: "warning"; message: string }
    | { type: "info"; message: string };

/** Everything a command printed, and its exit code. */
export interface CommandOutput {
    code: number;
    stdout: string;
    stderr: string;
}

/** An error from the engine. */
export class JadeError extends Error {
    override readonly name = "JadeError";
    /** `invalid_config`, `connect`, `command`, `pve`, `timeout`, ... */
    readonly code: string;
    /** For `invalid_config`: what is wrong, and where. */
    declare readonly diagnostics: Diagnostic[];
    /** For failed runs: what happened before the failure. */
    declare readonly report: Report | undefined;
    /** For a failed `run`: what the command printed, and its exit code. */
    declare readonly output: CommandOutput | undefined;

    constructor(
        code: string,
        message: string,
        diagnostics: Diagnostic[] = [],
        { report, output }: { report?: Report | undefined; output?: CommandOutput } = {},
    ) {
        const details = diagnostics.map((d) => `\n  ${d.severity} at ${d.path || "/"}: ${d.message}`).join("");
        super(message + details);
        this.code = code;
        // Not enumerable: the message says what went wrong, and Node prints every other
        // property of an uncaught error below it.
        Object.defineProperty(this, "report", { value: report });
        Object.defineProperty(this, "output", { value: output });
        Object.defineProperty(this, "diagnostics", { value: diagnostics });
    }
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

export interface JadeOptions {
    /** Path to libjade. Defaults: `$JADE_LIBRARY`, the bundled copy, then the repo's `target/`. */
    library?: string;
    /** Directory `${file:...}` and `files[].source` resolve against. Default: `process.cwd()`. */
    baseDir?: string;
    /**
     * Values for `${env:...}`, taking precedence over `process.env`. Names in
     * neither are looked up in a `.env` file next to your script, then in `baseDir`.
     */
    env?: Record<string, string>;
}

/** Options for a single call. */
export interface CallOptions {
    baseDir?: string;
    env?: Record<string, string>;
}

export interface RunOptions extends CallOptions {
    /** Print what happens as it happens. */
    log?: boolean;
    /** Live progress. */
    onEvent?: (event: JadeEvent) => void;
}

/** Options for running one command. */
export interface CommandOptions {
    /** Run as root through `sudo`. Default: the connection's `sudo`, or false. */
    sudo?: boolean;
    /** `"windows"` runs the command in PowerShell. Default: Linux, or Windows over WinRM. */
    family?: Os["family"];
}

export interface ValidateOptions extends CallOptions {
    /** Expand `${env:}` / `${file:}` first. Turn off to validate without the secrets. Default true. */
    interpolate?: boolean;
}

export interface DestroyOptions extends RunOptions {
    /** Actually delete. Without it, destroy only reports what it would delete. */
    confirm?: boolean;
}

/** Config input: a typed object, or JSON/JSONC text. */
export type ConfigInput = Config | string;

type Response<T> =
    | { ok: true; result: T }
    | { ok: false; error: { code: string; message: string; diagnostics?: Diagnostic[]; report?: Report } };

/** A connection to the Jade engine. Cheap to create; the native library is loaded once. */
export class Jade {
    readonly #native: NativeBinding;
    readonly #options: JadeOptions;

    constructor(options: JadeOptions = {}) {
        this.#options = { ...options };
        this.#native = loadNative(options.library);
    }

    /** The engine's version. */
    get version(): string {
        return this.#native.version();
    }

    /** Path of the loaded native library. */
    get libraryPath(): string {
        return this.#native.path;
    }

    /** A client with these options merged over this one's. */
    with(options: JadeOptions): Jade {
        return new Jade({ ...this.#options, ...options, env: { ...this.#options.env, ...options.env } });
    }

    /** The JSON Schema for configs. */
    schema(): Record<string, unknown> {
        return this.#sync<Record<string, unknown>>({ method: "schema" });
    }

    /**
     * Check a config against the schema and Jade's rules, without connecting
     * anywhere. Throws a {@link JadeError} with `diagnostics` if it is invalid.
     */
    validate(config: ConfigInput, options: ValidateOptions = {}): Validation {
        return this.#sync<Validation>(
            this.#request("validate", config, options, { interpolate: options.interpolate ?? true }),
        );
    }

    /** The config with `${env:}` / `${file:}` expanded and defaults filled in. Contains secrets. */
    resolve(config: ConfigInput, options: CallOptions = {}): Config {
        return this.#sync<Config>(this.#request("resolve", config, options));
    }

    /**
     * Run a command and return what it printed to stdout, without the final
     * newline. Throws a {@link JadeError} with `output` if it exits non-zero.
     */
    async run(connection: HostConnection, command: string, options: CommandOptions = {}): Promise<string> {
        const family = options.family ?? (connection.type === "winrm" ? "windows" : "linux");
        const config = { jade: 1, kind: "host", connection, os: { family } } as Config;
        const output = await this.#async<CommandOutput>(
            this.#request("run", config, {}, { command, sudo: options.sudo }),
        );
        if (output.code !== 0) {
            const details = (output.stderr.trim() || output.stdout.trim()).split("\n").slice(-20).join("\n");
            const name = command.trim().split("\n")[0] ?? "";
            throw new JadeError(
                "command",
                `\`${name}\` failed on ${labelOf(config)} (exit ${output.code})${details && `:\n${details}`}`,
                [],
                { output },
            );
        }
        return output.stdout.replace(/(\r?\n)+$/, "");
    }

    /** What `apply` would change. Reads live state; changes nothing. */
    plan(config: ConfigInput, options: RunOptions = {}): Promise<Report> {
        return this.#report(this.#request("plan", config, options), options);
    }

    /** Converge the target to the config. */
    apply(config: ConfigInput, options: RunOptions = {}): Promise<Report> {
        return this.#report(this.#request("apply", config, options), options);
    }

    /**
     * Delete what the config created: a PVE guest with its disks, or a Docker
     * project's containers and networks (named volumes are kept). Without
     * `confirm: true` it only reports what it would delete.
     */
    destroy(config: ConfigInput, options: DestroyOptions = {}): Promise<Report> {
        return this.#report(this.#request("destroy", config, options, { confirm: options.confirm ?? false }), options);
    }

    #request(method: string, config: ConfigInput, options: CallOptions, extra: Record<string, unknown> = {}) {
        const baseDir = options.baseDir ?? this.#options.baseDir ?? process.cwd();
        return {
            method,
            config,
            base_dir: baseDir,
            env: { ...readDotenv(baseDir), ...this.#options.env, ...options.env },
            ...extra,
        };
    }

    #sync<T>(request: object): T {
        return unwrap<T>(this.#native.callSync(JSON.stringify(request)));
    }

    async #report(request: object, { log, onEvent }: RunOptions): Promise<Report> {
        if (!log) return await this.#async<Report>(request, onEvent);
        const report = await this.#async<Report>(request, (e) => {
            logEvent(e);
            onEvent?.(e);
        });
        logReport(report);
        return report;
    }

    async #async<T>(request: object, onEvent?: (e: JadeEvent) => void): Promise<T> {
        const raw = await this.#native.call(
            JSON.stringify(request),
            onEvent && ((json) => onEvent(JSON.parse(json) as JadeEvent)),
        );
        return unwrap<T>(raw);
    }
}

function unwrap<T>(raw: string): T {
    const res = JSON.parse(raw) as Response<T>;
    if (res.ok) return res.result;
    throw new JadeError(res.error.code, res.error.message, res.error.diagnostics ?? [], { report: res.error.report });
}

/** `.env` next to the running script, then in `baseDir`. Variables that are already set win. */
function readDotenv(baseDir: string): Record<string, string> {
    const script = process.argv[1];
    const out: Record<string, string> = {};
    for (const dir of new Set([baseDir, ...(script ? [dirname(script)] : [])])) {
        try {
            Object.assign(out, parseEnv(readFileSync(join(dir, ".env"), "utf8")));
        } catch {
            // No readable file here. If a variable is missing, the engine says which.
        }
    }
    for (const name of Object.keys(out)) if (process.env[name]) delete out[name];
    return out;
}

// ---------------------------------------------------------------------------
// The shared default client
// ---------------------------------------------------------------------------

let defaultOptions: JadeOptions = {};
let defaultClient: Jade | undefined;

/** Set the options of the default client behind both APIs. */
export function configure(options: JadeOptions): void {
    defaultOptions = { ...options };
    defaultClient = undefined;
}

/** The default client (created on first use). */
export function defaultJade(): Jade {
    defaultClient ??= new Jade(defaultOptions);
    return defaultClient;
}

// ---------------------------------------------------------------------------
// Running many configs
// ---------------------------------------------------------------------------

/** The outcome of one config in a batch run. Batch runs never reject. */
export type Outcome<T = Config> =
    | { ok: true; item: T; target: string; report: Report }
    | { ok: false; item: T; target: string; error: JadeError };

export interface BatchOptions extends CallOptions {
    /** How many targets run at once. Default 4. */
    concurrency?: number;
    /** Print what happens as it happens, tagged with the target's label. */
    log?: boolean;
    /** Live progress, tagged with the target's label. */
    onEvent?: (event: JadeEvent, target: string) => void;
}

/**
 * Run `items` with a concurrency limit. Outcomes come back in input order,
 * and a failure never stops the other items.
 */
export async function runBatch<T>(
    items: readonly T[],
    toConfig: (item: T) => Config,
    run: (item: T, config: Config, options: RunOptions) => Promise<Report>,
    options: BatchOptions = {},
): Promise<Outcome<T>[]> {
    const out: Outcome<T>[] = new Array(items.length);
    const limit = Math.max(1, options.concurrency ?? 4);
    let next = 0;
    const { onEvent, log, concurrency: _concurrency, ...call } = options;
    async function worker(): Promise<void> {
        while (next < items.length) {
            const i = next++;
            const item = items[i] as T;
            let target = `#${i}`;
            try {
                const config = toConfig(item);
                target = labelOf(config);
                const listen = (e: JadeEvent): void => {
                    if (log) logEvent(e, target);
                    onEvent?.(e, target);
                };
                const report = await run(item, config, log || onEvent ? { ...call, onEvent: listen } : call);
                if (log) logReport(report, target);
                out[i] = { ok: true, item, target, report };
            } catch (e) {
                const error =
                    e instanceof JadeError ? e : new JadeError("other", e instanceof Error ? e.message : String(e));
                if (log) console.error(`[${target}] ✗ ${error.message}`);
                out[i] = { ok: false, item, target, error };
            }
        }
    }
    await Promise.all(Array.from({ length: Math.min(limit, items.length) }, worker));
    return out;
}

/** A short label for a config, like the engine's (`pve-vm/120 (web-01)`). */
export function labelOf(config: Config): string {
    switch (config.kind) {
        case "host": {
            const c = config.connection;
            switch (c.type) {
                case "local":
                    return "host/local";
                case "docker":
                    return `host/docker:${c.container}`;
                default:
                    return `host/${c.host}`;
            }
        }
        case "pve-vm":
            return `pve-vm/${config.vm.id} (${config.vm.name})`;
        case "pve-lxc":
            return `pve-lxc/${config.lxc.id} (${config.lxc.hostname})`;
        case "docker":
            return `docker/${config.project}`;
    }
}

// The functional API: configs are plain immutable data, built with small
// functions and combined with `pipe` / `merge`; operations are free
// functions that take a config.
//
//   import { pveVm, linux, pipe, patch, plan } from "@jade-iac/sdk/functional";
//
//   const base = pveVm({ pve, vm: { id: 120, name: "web-01", ... } });
//   const big = pipe(base, patch({ vm: { cores: 8, memory: "16G" } }));
//   const report = await plan(big);

import {
    type Action,
    type BatchOptions,
    type CallOptions,
    type ConfigInput,
    type DestroyOptions,
    defaultJade,
    type Jade,
    type Outcome,
    type Report,
    type RunOptions,
    runBatch,
    type ValidateOptions,
    type Validation,
} from "./engine.js";
import type {
    Config,
    DockerConfig,
    DockerService,
    HostConfig,
    HostConnection,
    Os,
    PveLxcConfig,
    PveVmConfig,
} from "./spec.js";

// ---------------------------------------------------------------------------
// Config constructors
// ---------------------------------------------------------------------------

/** The body of a config of a given kind: everything but `kind`, `jade` and `$schema`. */
export type ConfigBody<C extends Config> = Omit<C, "kind" | "jade" | "$schema">;

/** An existing Linux or Windows machine. */
export function host(connection: HostConnection, os: Os): HostConfig {
    return { jade: 1, kind: "host", connection, os };
}

/** A Proxmox VE virtual machine. */
export function pveVm(body: ConfigBody<PveVmConfig>): PveVmConfig {
    return { jade: 1, kind: "pve-vm", ...body };
}

/** A Proxmox VE LXC container. */
export function pveLxc(body: ConfigBody<PveLxcConfig>): PveLxcConfig {
    return { jade: 1, kind: "pve-lxc", ...body };
}

/** A Docker project (Compose-style): services, networks and volumes. */
export function dockerProject(
    project: string,
    services: Record<string, DockerService>,
    rest: Omit<ConfigBody<DockerConfig>, "project" | "services"> = {},
): DockerConfig {
    return { jade: 1, kind: "docker", project, services, ...rest };
}

/** A Docker service (one container). */
export function service(image: string, rest: Omit<DockerService, "image"> = {}): DockerService {
    return { image, ...rest };
}

// ---------------------------------------------------------------------------
// Composition
// ---------------------------------------------------------------------------

/** `T` with every object property optional, recursively. Arrays are replaced whole. */
export type DeepPartial<T> = T extends readonly unknown[]
    ? T
    : T extends object
      ? { [K in keyof T]?: DeepPartial<T[K]> }
      : T;

function isPlainObject(v: unknown): v is Record<string, unknown> {
    return typeof v === "object" && v !== null && !Array.isArray(v);
}

function mergeTwo(base: unknown, patch: unknown): unknown {
    if (!isPlainObject(base) || !isPlainObject(patch)) return patch === undefined ? base : patch;
    const out: Record<string, unknown> = { ...base };
    for (const [k, v] of Object.entries(patch)) {
        if (v !== undefined) out[k] = mergeTwo(base[k], v);
    }
    return out;
}

/**
 * Deep-merge patches into `base` without changing it. Objects merge key by
 * key; arrays, strings and numbers are replaced.
 */
export function merge<T>(base: T, ...patches: NoInfer<DeepPartial<T>>[]): T {
    return patches.reduce<unknown>((acc, p) => mergeTwo(acc, p), base) as T;
}

/** A function that merges `p` into whatever it is given. For `pipe`. */
export function patch<T>(p: DeepPartial<T>): (base: T) => T {
    return (base) => merge(base, p);
}

/** Apply functions left to right: `pipe(x, f, g)` is `g(f(x))`. */
export function pipe<A>(a: A): A;
export function pipe<A, B>(a: A, ab: (a: A) => B): B;
export function pipe<A, B, C>(a: A, ab: (a: A) => B, bc: (b: B) => C): C;
export function pipe<A, B, C, D>(a: A, ab: (a: A) => B, bc: (b: B) => C, cd: (c: C) => D): D;
export function pipe<A, B, C, D, E>(a: A, ab: (a: A) => B, bc: (b: B) => C, cd: (c: C) => D, de: (d: D) => E): E;
export function pipe<A, B, C, D, E, F>(
    a: A,
    ab: (a: A) => B,
    bc: (b: B) => C,
    cd: (c: C) => D,
    de: (d: D) => E,
    ef: (e: E) => F,
): F;
export function pipe(a: unknown, ...fns: ((x: unknown) => unknown)[]): unknown {
    return fns.reduce((acc, f) => f(acc), a);
}

// ---------------------------------------------------------------------------
// Operations
// ---------------------------------------------------------------------------

/** Every operation takes an optional client; the default one otherwise (see `configure`). */
export interface ClientOption {
    jade?: Jade;
}

function split<O extends ClientOption>(options: O): [Jade, Omit<O, "jade">] {
    const { jade, ...rest } = options;
    return [jade ?? defaultJade(), rest];
}

/** Check a config without connecting anywhere. Throws `JadeError` with `diagnostics`. */
export function validate(config: ConfigInput, options: ValidateOptions & ClientOption = {}): Validation {
    const [jade, rest] = split(options);
    return jade.validate(config, rest);
}

/** Whether a config is valid, without throwing. */
export function isValid(config: ConfigInput, options: ValidateOptions & ClientOption = {}): boolean {
    try {
        validate(config, options);
        return true;
    } catch {
        return false;
    }
}

/** The config with references expanded and defaults filled in. Contains secrets. */
export function resolve(config: ConfigInput, options: CallOptions & ClientOption = {}): Config {
    const [jade, rest] = split(options);
    return jade.resolve(config, rest);
}

/** What `apply` would change. */
export function plan(config: ConfigInput, options: RunOptions & ClientOption = {}): Promise<Report> {
    const [jade, rest] = split(options);
    return jade.plan(config, rest);
}

/** Converge the target to the config. */
export function apply(config: ConfigInput, options: RunOptions & ClientOption = {}): Promise<Report> {
    const [jade, rest] = split(options);
    return jade.apply(config, rest);
}

/** Delete what the config created. Needs `confirm: true` to actually delete. */
export function destroy(config: ConfigInput, options: DestroyOptions & ClientOption = {}): Promise<Report> {
    const [jade, rest] = split(options);
    return jade.destroy(config, rest);
}

/** The JSON Schema for configs. */
export function schema(options: ClientOption = {}): Record<string, unknown> {
    return (options.jade ?? defaultJade()).schema();
}

/** Plan many configs, `concurrency` at a time. Never rejects: check each outcome's `ok`. */
export function planAll(configs: readonly Config[], options: BatchOptions & ClientOption = {}): Promise<Outcome[]> {
    const [jade, rest] = split(options);
    return runBatch(
        configs,
        (c) => c,
        (_, c, o) => jade.plan(c, o),
        rest,
    );
}

/** Apply many configs, `concurrency` at a time. Never rejects: check each outcome's `ok`. */
export function applyAll(configs: readonly Config[], options: BatchOptions & ClientOption = {}): Promise<Outcome[]> {
    const [jade, rest] = split(options);
    return runBatch(
        configs,
        (c) => c,
        (_, c, o) => jade.apply(c, o),
        rest,
    );
}

// ---------------------------------------------------------------------------
// Reading reports
// ---------------------------------------------------------------------------

/** Actions that changed (apply) or would change (plan) something. */
export function changes(report: Report): Action[] {
    return report.actions.filter((a) => a.status === "planned" || a.status === "done");
}

/** Actions that failed. */
export function failures(report: Report): Action[] {
    return report.actions.filter((a) => a.status === "failed");
}

/** Split batch outcomes into reports and errors. */
export function partition<T>(outcomes: readonly Outcome<T>[]): {
    ok: Extract<Outcome<T>, { ok: true }>[];
    failed: Extract<Outcome<T>, { ok: false }>[];
} {
    const ok: Extract<Outcome<T>, { ok: true }>[] = [];
    const failed: Extract<Outcome<T>, { ok: false }>[] = [];
    for (const o of outcomes) {
        if (o.ok) ok.push(o);
        else failed.push(o);
    }
    return { ok, failed };
}

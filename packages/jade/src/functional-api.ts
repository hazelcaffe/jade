// The functional API: a connection or a config goes in, a result comes out.
//
//   import { apply, run, ssh } from "@jade-iac/sdk/functional";
//
//   const web = ssh("root@192.168.0.10");
//   console.log(await run(web, "uptime"));
//   await apply(web, { install: ["nginx"], services: ["nginx"] });

import { host } from "./configs.js";
import {
    type BatchOptions,
    type CallOptions,
    type CommandOptions,
    type ConfigInput,
    type DestroyOptions,
    defaultJade,
    type Outcome,
    type Report,
    type RunOptions,
    runBatch,
    type ValidateOptions,
    type Validation,
} from "./engine.js";
import type { LinuxSetup, Setup, WindowsSetup } from "./setup.js";
import type { Config, HostConnection, WinrmConnection } from "./spec.js";

// ---------------------------------------------------------------------------
// Operations
// ---------------------------------------------------------------------------

/**
 * Run a command on a machine and return what it printed. Throws a `JadeError`
 * if it fails.
 */
export function run(connection: HostConnection, command: string, options: CommandOptions = {}): Promise<string> {
    return defaultJade().run(connection, command, options);
}

type AnySetup = LinuxSetup | WindowsSetup;

function perform(
    method: "plan" | "apply",
    target: HostConnection | ConfigInput,
    setupOrOptions: AnySetup | RunOptions | undefined,
    options: RunOptions | undefined,
): Promise<Report> {
    if (typeof target === "object" && "type" in target) {
        if (!setupOrOptions) throw new TypeError(`${method} needs a setup: ${method}(machine, { install: ["nginx"] })`);
        return defaultJade()[method](host(target, setupOrOptions as Setup), options);
    }
    return defaultJade()[method](target, setupOrOptions as RunOptions | undefined);
}

/** Show what `apply` would change, without changing anything. */
export function plan(machine: WinrmConnection, setup: WindowsSetup, options?: RunOptions): Promise<Report>;
export function plan(machine: HostConnection, setup: Setup, options?: RunOptions): Promise<Report>;
export function plan(config: ConfigInput, options?: RunOptions): Promise<Report>;
export function plan(
    target: HostConnection | ConfigInput,
    setup?: AnySetup | RunOptions,
    options?: RunOptions,
): Promise<Report> {
    return perform("plan", target, setup, options);
}

/** Make a machine match its setup, or bring up a VM, container or Docker project. */
export function apply(machine: WinrmConnection, setup: WindowsSetup, options?: RunOptions): Promise<Report>;
export function apply(machine: HostConnection, setup: Setup, options?: RunOptions): Promise<Report>;
export function apply(config: ConfigInput, options?: RunOptions): Promise<Report>;
export function apply(
    target: HostConnection | ConfigInput,
    setup?: AnySetup | RunOptions,
    options?: RunOptions,
): Promise<Report> {
    return perform("apply", target, setup, options);
}

/** Delete a VM, container or Docker project. Only reports what it would delete without `confirm: true`. */
export function destroy(config: ConfigInput, options: DestroyOptions = {}): Promise<Report> {
    return defaultJade().destroy(config, options);
}

/** Check a config without connecting anywhere. Throws `JadeError` with `diagnostics`. */
export function validate(config: ConfigInput, options: ValidateOptions = {}): Validation {
    return defaultJade().validate(config, options);
}

/** The config with references expanded and defaults filled in. Contains secrets. */
export function resolve(config: ConfigInput, options: CallOptions = {}): Config {
    return defaultJade().resolve(config, options);
}

/** The JSON Schema for configs. */
export function schema(): Record<string, unknown> {
    return defaultJade().schema();
}

/** Plan many configs, `concurrency` at a time. Never rejects: check each outcome's `ok`. */
export function planAll(configs: readonly Config[], options: BatchOptions = {}): Promise<Outcome[]> {
    return runBatch(
        configs,
        (c) => c,
        (_, c, o) => defaultJade().plan(c, o),
        options,
    );
}

/** Apply many configs, `concurrency` at a time. Never rejects: check each outcome's `ok`. */
export function applyAll(configs: readonly Config[], options: BatchOptions = {}): Promise<Outcome[]> {
    return runBatch(
        configs,
        (c) => c,
        (_, c, o) => defaultJade().apply(c, o),
        options,
    );
}

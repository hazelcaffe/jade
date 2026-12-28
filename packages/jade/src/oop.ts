// @jade-iac/sdk/oop: machines, VMs, containers and Docker projects as objects.

export * from "./builders.js";
export type { LxcInput, VmInput } from "./configs.js";
export {
    type Action,
    type BatchOptions,
    type CallOptions,
    type CommandOptions,
    type CommandOutput,
    configure,
    type DestroyOptions,
    type Diagnostic,
    Jade,
    JadeError,
    type JadeEvent,
    type JadeOptions,
    type Outcome,
    type Report,
    type RunOptions,
    type ValidateOptions,
    type Validation,
} from "./engine.js";
export * from "./oop-api.js";
export * from "./refs.js";
export { type LinuxSetup, linux, type ServiceInput, type WindowsSetup, windows } from "./setup.js";
export type * from "./spec.js";

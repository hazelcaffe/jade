// @jade-iac/sdk/functional: connections and configs as plain data, operations as functions.

export * from "./builders.js";
export * from "./configs.js";
export {
    type Action,
    type BatchOptions,
    type CallOptions,
    type CommandOptions,
    type CommandOutput,
    type ConfigInput,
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
export * from "./functional-api.js";
export { type DeepPartial, merge } from "./merge.js";
export * from "./refs.js";
export { type LinuxSetup, linux, type ServiceInput, type Setup, type WindowsSetup, windows } from "./setup.js";
export type * from "./spec.js";

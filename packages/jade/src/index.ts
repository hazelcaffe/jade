// @jade-iac/sdk: typed infrastructure as code, run by the Jade engine (Rust, over FFI).
//
// Two API styles over the same engine; use either, or mix them:
//
//   Functional: plain data and free functions      `@jade-iac/sdk/functional`
//   Object-oriented: deployment classes, builders  `@jade-iac/sdk/oop`
//
// This entry exports both.

export * from "./builders.js";
export * from "./engine.js";
export * from "./functional-api.js";
export { libraryCandidates } from "./native.js";
export * from "./oop-api.js";
export * from "./refs.js";
export type * from "./spec.js";

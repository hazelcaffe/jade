# Contributing

Bug reports, ideas and pull requests are all welcome.

## Setup
You need Rust (stable) and Node 20.12+.
```sh
cargo test          # Rust tests
npm install
npm run build       # builds the native library and the SDK
npm test            # SDK tests
```

## Before you open a pull request
```sh
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test
npm run check       # Biome: lint and format check for JS/TS
npm run typecheck
```
CI runs the same things.

## Things to know
- The Rust types in `crates/jade-core/src/spec` are the source of truth. The
  JSON Schema and the TypeScript types are generated from them, so if you
  change the spec, regenerate both:
  ```sh
  cargo run -p jade-cli -- schema -o schema/jade.schema.json
  cargo run -p jade-cli -- typescript -o packages/jade/src/spec.ts
  ```
  The tests fail if you forget.
- Everything Jade does to a machine has to be safe to run twice. Provisioning
  steps check before they change anything, and `plan` must never change anything.
- JS/TS uses Biome: 4 spaces, double quotes, semicolons. `npm run format`
  fixes most of it.
- If you add a feature to the SDK, add it to both the functional and the
  object-oriented API.

## Testing against real machines
Most tests run without any infrastructure. The Docker test in the SDK runs
when Docker is available. For Proxmox, use a test host and guest IDs you
don't care about. `jade destroy` cleans up what a config created.

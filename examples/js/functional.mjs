// @ts-check
// The functional API from plain JavaScript. `// @ts-check` gives the same
// completions and type errors as TypeScript, from the SDK's types.
//
//   node examples/js/functional.mjs

import { dockerProject, host, linux, local, merge, plan, service, validate } from "@jade-iac/sdk/functional";

// This machine: make sure a directory and a file exist.
const workstation = host(
    local({ sudo: false }),
    linux({
        files: [
            { path: "/tmp/jade-demo", type: "directory", mode: "0755" },
            { path: "/tmp/jade-demo/hello.txt", content: "hello from jade\n" },
        ],
    }),
);

// A one-service Docker project, and a variant with a pinned image.
const cache = dockerProject("cache", { redis: service("redis:7-alpine", { memory: "256M" }) });
const pinned = merge(cache, { services: { redis: { image: "redis:7.4-alpine" } } });

for (const config of [workstation, cache, pinned]) {
    const { label } = validate(config);
    const report = await plan(config);
    console.log(`${label}: ${report.changed ? "would change" : "up to date"}`);
    for (const a of report.actions) console.log(`  ${a.status} ${a.op} ${a.resource}`);
}

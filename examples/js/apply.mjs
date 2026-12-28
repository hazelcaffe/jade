// @ts-check
// Set up this machine: a directory and a file. Run it twice, and the second
// time there is nothing to change.
//
//   node examples/js/apply.mjs

import { apply, local } from "@jade-iac/sdk";

await apply(
    local({ sudo: false }),
    {
        files: {
            "/tmp/jade-demo": { type: "directory", mode: "0755" },
            "/tmp/jade-demo/hello.txt": "hello from jade\n",
        },
    },
    { log: true },
);

// @ts-check
// Plain JavaScript works too. The `// @ts-check` line and JSDoc type below
// give you the same editor completions and errors as TypeScript.
//
//   node examples/js/plan.mjs examples/json/pve-lxc_host.jsonc
//   node examples/js/plan.mjs          # plans the inline config below

import { readFileSync } from "node:fs";
import { dirname } from "node:path";

import { env, Jade, JadeError } from "@jade-iac/sdk";

/** @type {import("@jade-iac/sdk").Config} */
const inline = {
    jade: 1,
    kind: "pve-lxc",
    pve: {
        via: "api",
        url: "https://192.168.0.5:8006",
        auth: { type: "token", id: "root@pam!jade", secret: env("PVE_TOKEN_SECRET") },
        verify_tls: false,
    },
    lxc: {
        id: 210,
        hostname: "js-demo",
        template: "local:vztmpl/debian-13-standard_13.1-2_amd64.tar.zst",
        memory: "1G",
        rootfs: { storage: "local-lvm", size: "8G" },
        network: [{ bridge: "vmbr0", ip: "dhcp" }],
    },
};

const path = process.argv[2];
const jade = new Jade({ baseDir: path ? dirname(path) : process.cwd() });

try {
    // A path: send the JSONC text as-is; the engine parses comments and all.
    const config = path ? readFileSync(path, "utf8") : inline;
    const report = await jade.plan(config, {
        onEvent: (e) => e.type === "info" && console.log(e.message),
    });
    for (const a of report.actions) {
        console.log(`${a.status.padEnd(9)} ${a.op.padEnd(9)} ${a.resource}`);
        for (const c of a.changes ?? []) console.log(`            ${c.key}: ${c.from ?? ""} -> ${c.to ?? ""}`);
    }
} catch (e) {
    if (e instanceof JadeError) {
        console.error(e.message);
        process.exitCode = 1;
    } else {
        throw e;
    }
}

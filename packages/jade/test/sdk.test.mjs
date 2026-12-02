import assert from "node:assert/strict";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { defineConfig, env, file, Jade, JadeError, linux, local } from "../dist/index.js";

const jade = new Jade();

test("loads the engine", () => {
    assert.match(jade.version, /^\d+\.\d+\.\d+/);
    const schema = jade.schema();
    assert.deepEqual(schema.properties.kind.enum, ["host", "pve-vm", "pve-lxc", "docker"]);
});

test("validates typed configs and JSONC text", () => {
    const cfg = defineConfig({ jade: 1, kind: "host", connection: local({ sudo: false }), os: linux() });
    assert.equal(jade.validate(cfg).kind, "host");

    const text = `// comments and trailing commas are fine
  { "jade": 1, "kind": "host", "connection": { "type": "local" }, "os": { "family": "linux", }, }`;
    assert.equal(jade.validate(text).label, "host/local");
});

test("reports diagnostics with JSON pointers", () => {
    const bad = {
        jade: 1,
        kind: "pve-vm",
        pve: { via: "api", url: "https://pve:8006", auth: { type: "token", id: "root@pam!jade", secret: "x" } },
        vm: {
            id: 5,
            name: "x",
            memory: "4G",
            source: { type: "empty" },
            disks: [{ storage: "local-lvm", size: "8G" }],
        },
    };
    assert.throws(
        () => jade.validate(bad),
        (e) => {
            assert.ok(e instanceof JadeError);
            assert.equal(e.code, "invalid_config");
            assert.ok(
                e.diagnostics.some((d) => d.path === "/vm/id"),
                JSON.stringify(e.diagnostics),
            );
            return true;
        },
    );
});

test("expands env and file references in the engine", () => {
    const dir = mkdtempSync(join(tmpdir(), "jade-sdk-"));
    writeFileSync(join(dir, "key.pub"), "ssh-ed25519 AAAA test\n");
    const cfg = defineConfig({
        jade: 1,
        kind: "host",
        connection: { type: "ssh", host: env("JADE_TEST_HOST") },
        os: linux({ users: { root: { ssh_keys: [file("./key.pub")] } } }),
    });
    const resolved = jade.resolve(cfg, { baseDir: dir, env: { JADE_TEST_HOST: "10.1.2.3" } });
    assert.equal(resolved.connection.host, "10.1.2.3");
    assert.deepEqual(resolved.os.users.root.ssh_keys, ["ssh-ed25519 AAAA test"]);
    assert.equal(resolved.connection.port, 22, "defaults are filled in");
});

test("plans asynchronously with live events", async () => {
    const dir = mkdtempSync(join(tmpdir(), "jade-sdk-"));
    const target = join(dir, "hello.txt");
    const cfg = defineConfig({
        jade: 1,
        kind: "host",
        connection: local({ sudo: false }),
        os: linux({ files: [{ path: target, content: "hi\n" }] }),
    });
    const events = [];
    const report = await jade.plan(cfg, { onEvent: (e) => events.push(e) });
    assert.equal(report.mode, "plan");
    assert.equal(report.changed, true);
    const action = report.actions.find((a) => a.resource === `os/files[${target}]`);
    assert.equal(action.status, "planned");
    assert.ok(
        events.some((e) => e.type === "action"),
        "got action events",
    );
    assert.ok(
        events.some((e) => e.type === "begin"),
        "got begin events",
    );

    const applied = await jade.apply(cfg);
    assert.equal(applied.actions[0].status, "done");
    const again = await jade.apply(cfg);
    assert.equal(again.changed, false, "second apply changes nothing");
});

test("failed runs reject with the partial report", async () => {
    const cfg = defineConfig({
        jade: 1,
        kind: "host",
        connection: local({ sudo: false }),
        os: linux({ exec: ["echo before", "exit 7"] }),
    });
    await assert.rejects(jade.apply(cfg), (e) => {
        assert.ok(e instanceof JadeError);
        assert.equal(e.code, "command");
        assert.equal(e.report.actions.length, 2);
        assert.equal(e.report.actions[1].status, "failed");
        return true;
    });
});

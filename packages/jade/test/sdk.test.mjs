import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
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

/** Run a script the way a user would: `node script.mjs`, from another directory. */
function script(body, { dotenv, env } = {}) {
    const dir = mkdtempSync(join(tmpdir(), "jade-script-"));
    if (dotenv) writeFileSync(join(dir, ".env"), dotenv);
    const sdk = JSON.stringify(new URL("../dist/index.js", import.meta.url).href);
    writeFileSync(join(dir, "script.mjs"), `import * as jade from ${sdk};\n${body}`);
    return execFileSync(process.execPath, [join(dir, "script.mjs")], {
        cwd: tmpdir(),
        env: { ...process.env, ...env },
        encoding: "utf8",
        stdio: "pipe",
    });
}

test("env() reads .env next to the script; the real environment wins", () => {
    const body = `console.log(jade.resolve(jade.host(jade.ssh("nas", { password: jade.env("JADE_T") }), {})).connection.password);`;
    const dotenv = "JADE_T='from file'\n";
    assert.equal(script(body, { dotenv }), "from file\n");
    assert.equal(script(body, { dotenv, env: { JADE_T: "from env" } }), "from env\n");
    assert.throws(() => script(body), /JADE_T/, "a missing variable is named");
});

test("log prints progress", () => {
    const body = `
        const here = jade.local({ sudo: false });
        const setup = { files: { [process.argv[1] + ".out"]: "x" }, exec: { run: "echo hello", creates: process.argv[1] + ".done" } };
        await jade.apply(here, setup, { log: true });
        console.log("--");
        await jade.applyAll([jade.host(here, { files: setup.files })], { log: true });`;
    const [first, second] = script(body).split("--\n");
    assert.match(first, /✓ os\/files\[.*\]: /);
    assert.match(first, /✓ os\/exec\/0: run: echo hello\n {4}hello\n/);
    assert.match(second, /\[host\/local\] ✓ nothing to change\n$/);
});

test("an uncaught error is short", () => {
    assert.throws(
        () => script(`await jade.run(jade.local(), "echo nope >&2; exit 2");`),
        (e) =>
            /JadeError: .*failed on host\/local \(exit 2\):\nnope/.test(e.stderr) && !e.stderr.includes("diagnostics"),
    );
});

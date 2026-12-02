import assert from "node:assert/strict";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import {
    apply,
    applyAll,
    changes,
    dockerProject,
    host,
    isValid,
    linux,
    local,
    merge,
    partition,
    patch,
    pipe,
    plan,
    pveApi,
    pveVm,
    service,
    validate,
} from "../dist/functional.js";

const pve = pveApi("https://pve:8006", { id: "root@pam!jade", secret: "s" });
const base = pveVm({
    pve,
    vm: {
        id: 120,
        name: "web-01",
        memory: "2G",
        source: { type: "clone", template: 9000 },
        disks: [{ storage: "local-lvm", size: "16G" }],
    },
});

test("constructors fill in kind and jade", () => {
    assert.equal(base.kind, "pve-vm");
    assert.equal(base.jade, 1);
    assert.equal(validate(base).label, "pve-vm/120 (web-01)");
});

test("merge and pipe never mutate their input", () => {
    const big = pipe(base, patch({ vm: { memory: "16G", cores: 8 } }), patch({ vm: { name: "web-big" } }));
    assert.equal(big.vm.memory, "16G");
    assert.equal(big.vm.cores, 8);
    assert.equal(big.vm.name, "web-big");
    assert.equal(big.vm.disks.length, 1, "untouched keys survive");
    assert.equal(base.vm.memory, "2G", "the base is unchanged");

    const replaced = merge(base, { vm: { disks: [{ storage: "fast", size: "8G" }] } });
    assert.deepEqual(replaced.vm.disks, [{ storage: "fast", size: "8G" }], "arrays are replaced");
});

test("isValid reports without throwing", () => {
    assert.equal(isValid(base), true);
    assert.equal(isValid(merge(base, { vm: { id: 5 } })), false);
});

test("plan and apply many configs", async () => {
    const dir = mkdtempSync(join(tmpdir(), "jade-fp-"));
    const configs = ["a", "b", "c"].map((n) =>
        host(local({ sudo: false }), linux({ files: [{ path: join(dir, n), content: `${n}\n` }] })),
    );
    const planned = await Promise.all(configs.map((c) => plan(c)));
    assert.ok(planned.every((r) => changes(r).length === 1));

    const outcomes = await applyAll([...configs, host(local({ sudo: false }), linux({ exec: ["exit 3"] }))], {
        concurrency: 2,
    });
    const { ok, failed } = partition(outcomes);
    assert.equal(ok.length, 3);
    assert.equal(failed.length, 1);
    assert.equal(failed[0].error.code, "command");

    const again = await apply(configs[0]);
    assert.equal(again.changed, false);
});

test("docker projects are plain data too", () => {
    const stack = dockerProject("demo", {
        db: service("postgres:17"),
        web: service("nginx", { depends_on: ["db"], ports: [{ container: 80, host: 8080 }] }),
    });
    assert.equal(validate(stack).label, "docker/demo");
});

// Runs against the local Docker engine; skipped when there is none.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { test } from "node:test";

import { DockerProject } from "../dist/oop.js";

function dockerAvailable() {
    try {
        execFileSync("docker", ["version", "--format", "{{.Server.Version}}"], { stdio: "pipe" });
        return true;
    } catch {
        return false;
    }
}

const project = `jadesdk${process.pid}`;

test("docker project lifecycle", { skip: !dockerAvailable() && "no Docker engine" }, async (t) => {
    const stack = new DockerProject(project)
        .service("cache", {
            image: "redis:alpine",
            volumes: ["data:/data"],
            memory: "128M",
        })
        .service("app", {
            image: "alpine:3",
            command: ["sleep", "infinity"],
            init: true,
            depends_on: ["cache"],
            env: { CACHE_URL: "redis://cache:6379" },
            os: { files: { "/etc/jade-test": "ok\n" } },
        });
    t.after(async () => {
        await stack.destroy({ confirm: true });
        execFileSync("docker", ["volume", "rm", "-f", `${project}_data`], { stdio: "pipe" });
    });

    const first = await stack.apply();
    assert.equal(first.error, undefined);
    const created = first.actions.filter((a) => a.op === "create").map((a) => a.resource);
    assert.deepEqual(created, [`network/${project}_default`, `volume/${project}_data`, "service/cache", "service/app"]);
    assert.ok(first.actions.some((a) => a.resource === "service/app/os/files[/etc/jade-test]" && a.status === "done"));

    // Service names resolve on the project network.
    const ping = execFileSync("docker", ["exec", `${project}-app`, "getent", "hosts", "cache"], { encoding: "utf8" });
    assert.match(ping, /cache/);

    const again = await stack.apply();
    assert.equal(again.changed, false, "a second apply changes nothing");

    stack.service("app", {
        image: "alpine:3",
        command: ["sleep", "infinity"],
        init: true,
        env: { CACHE_URL: "changed" },
    });
    const plan = await stack.plan();
    const replace = plan.actions.find((a) => a.resource === "service/app");
    assert.equal(replace.op, "replace");
    assert.deepEqual(
        replace.changes.map((c) => c.key),
        ["env.CACHE_URL"],
    );
});

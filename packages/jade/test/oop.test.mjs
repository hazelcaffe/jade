import assert from "node:assert/strict";
import { mkdtempSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import {
    DockerProject,
    Fleet,
    Host,
    JadeError,
    linux,
    local,
    PveLxc,
    PveVm,
    ssh,
    windowsInstall,
    winrm,
} from "../dist/oop.js";

const here = () => new Host(local({ sudo: false }));
const vmSettings = {
    id: 120,
    name: "web-01",
    memory: "2G",
    source: { type: "clone", template: 9000 },
    disks: [{ storage: "local-lvm", size: "16G" }],
};

test("a host is an address", () => {
    const { connection, os } = new Host("hazel@nas:2222", { password: "pw" }).toConfig();
    assert.deepEqual(connection, { type: "ssh", host: "nas", user: "hazel", port: 2222, password: "pw" });
    assert.deepEqual(os, { family: "linux" });
});

test("methods add to the setup", () => {
    const base = linux({ install: ["curl"], users: { hazel: { admin: true } } });
    const web = new Host("web")
        .linux(base)
        .hostname("web-01")
        .install("nginx")
        .user("deploy")
        .file("/etc/motd", "hi\n")
        .directory("/srv/www", { mode: "0755" })
        .service("nginx")
        .service("cron", { enabled: false })
        .exec("echo one")
        .exec("echo two");
    assert.deepEqual(web.toConfig().os, {
        family: "linux",
        packages: { install: ["curl", "nginx"] },
        users: { hazel: { admin: true }, deploy: {} },
        hostname: "web-01",
        files: [
            { path: "/etc/motd", content: "hi\n" },
            { path: "/srv/www", type: "directory", mode: "0755" },
        ],
        services: { nginx: { enabled: true, state: "running" }, cron: { enabled: false } },
        exec: ["echo one", "echo two"],
    });
    assert.deepEqual(base.packages.install, ["curl"], "a shared baseline is left alone");
    web.validate();
});

test("windows machines", () => {
    const win = new Host(winrm("Administrator@10.0.0.9", { password: "pw" }))
        .install("Git.Git")
        .windows({ features: ["Web-Server"], rdp: { enabled: true } });
    const { os } = win.toConfig();
    assert.equal(os.family, "windows");
    assert.deepEqual(os.packages.install, ["Git.Git"]);
    assert.deepEqual(os.features, ["Web-Server"]);
    win.validate();
});

test("unattended Windows installs", () => {
    const vm = new PveVm(ssh("root@192.168.0.5"), {
        ...vmSettings,
        name: "dc-01",
        source: { type: "iso", file: "local:iso/server2025.iso" },
        install: windowsInstall("Windows Server 2025 ServerStandard", "pw", "local:iso/virtio-win.iso"),
    }).windows({ hostname: "DC-01" });
    assert.deepEqual(vm.toConfig().vm.install.admin, { password: "pw" });
    assert.deepEqual(vm.validate().warnings, []);
});

test("virtual machines and containers", () => {
    const vm = new PveVm(ssh("root@pve"), vmSettings).set({ cores: 4 }).install("nginx");
    assert.equal(vm.validate().label, "pve-vm/120 (web-01)");
    assert.equal(vm.toConfig().vm.cores, 4);
    assert.deepEqual(vm.toConfig().os.packages.install, ["nginx"]);
    assert.equal(new PveVm(ssh("root@pve"), vmSettings).toConfig().os, undefined, "no OS unless asked");

    const lxc = new PveLxc(ssh("root@pve"), {
        id: 5,
        hostname: "ct",
        template: "local:vztmpl/x.tar.zst",
        memory: "1G",
        rootfs: { storage: "local-lvm", size: "8G" },
    });
    assert.throws(
        () => lxc.validate(),
        (e) => e instanceof JadeError && e.diagnostics.some((d) => d.path === "/lxc/id"),
    );
});

test("run a command", async () => {
    assert.equal(await here().run("echo hello"), "hello");
    await assert.rejects(here().run("exit 4"), (e) => e instanceof JadeError && e.output.code === 4);
});

test("a fleet runs members and reports each outcome", async () => {
    const dir = mkdtempSync(join(tmpdir(), "jade-oop-"));
    const one = here().file(join(dir, "one"), "1\n");
    const two = here().file(join(dir, "two"), "2\n");
    const events = [];
    const outcomes = await new Fleet(one, two).add(here().exec("exit 9")).apply({
        concurrency: 3,
        onEvent: (_e, target) => events.push(target),
    });
    assert.deepEqual(
        outcomes.map((o) => o.ok),
        [true, true, false],
    );
    assert.equal(outcomes[2].error.code, "command");
    assert.equal(outcomes[0].item, one, "outcomes carry the deployment");
    assert.equal(readFileSync(join(dir, "two"), "utf8"), "2\n");
    assert.ok(events.includes("host/local"));
});

test("docker projects", () => {
    const stack = new DockerProject("blog", ssh("root@nas"))
        .network("backend", { internal: true })
        .volume("db", { external: true })
        .service("db", {
            image: "postgres:17",
            networks: ["backend"],
            volumes: ["db:/var/lib/postgresql/data", "logs:/var/log"],
        })
        .service("web", "nginx");
    assert.equal(stack.validate().label, "docker/blog");
    assert.deepEqual(stack.toConfig().volumes, { db: { external: true }, logs: {} });
    assert.equal(stack.toConfig().docker.via, "host");
});

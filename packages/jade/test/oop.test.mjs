import assert from "node:assert/strict";
import { mkdtempSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import {
    DockerProject,
    deployment,
    Fleet,
    Host,
    JadeError,
    LinuxSystem,
    local,
    PveLxc,
    PveVm,
    pveHost,
    ssh,
    WindowsSystem,
    windowsInstall,
    winrm,
} from "../dist/oop.js";

test("fluent OS builders produce spec objects", () => {
    const os = new LinuxSystem()
        .hostname("web-01")
        .install("nginx", "curl")
        .user("hazel", { admin: true })
        .file("/etc/motd", "hi\n")
        .service("nginx")
        .build();
    assert.deepEqual(os, {
        family: "linux",
        hostname: "web-01",
        packages: { install: ["nginx", "curl"] },
        users: { hazel: { admin: true } },
        files: [{ path: "/etc/motd", content: "hi\n" }],
        services: { nginx: { enabled: true, state: "running" } },
    });

    const win = new WindowsSystem().feature("Web-Server").registry("HKLM:\\SOFTWARE\\Jade", "Role", "web").build();
    assert.equal(win.family, "windows");
    assert.equal(win.registry[0].value, "web");
});

test("unattended Windows installs", () => {
    const vm = new PveVm(pveHost(ssh("192.168.0.5")), {
        id: 140,
        name: "dc-01",
        memory: "8G",
        source: { type: "iso", file: "local:iso/server2025.iso" },
        disks: [{ storage: "local-lvm", size: "64G" }],
    })
        .install(
            windowsInstall("Windows Server 2025 ServerStandard", "pw", "local:iso/virtio-win.iso", {
                timezone: "UTC",
            }),
        )
        .windows((os) => os.hostname("DC-01"));
    const config = vm.toConfig();
    assert.deepEqual(config.vm.install, {
        type: "windows",
        image: "Windows Server 2025 ServerStandard",
        admin: { password: "pw" },
        drivers: "local:iso/virtio-win.iso",
        timezone: "UTC",
    });
    assert.deepEqual(vm.validate().warnings, []);

    vm.set({ name: "this-name-is-far-too-long" }).windows();
    assert.throws(
        () => vm.validate(),
        (e) => e instanceof JadeError && e.diagnostics.some((d) => d.path === "/vm/name"),
        "the computer name falls back to the VM name, which must fit Windows' 15 characters",
    );
});

test("deployments validate, serialize and wrap plain configs", () => {
    const vm = new PveVm(pveHost(ssh("192.168.0.5")), {
        id: 120,
        name: "web-01",
        memory: "2G",
        source: { type: "clone", template: 9000 },
        disks: [{ storage: "local-lvm", size: "16G" }],
    })
        .set({ cores: 4 })
        .linux((os) => os.install("nginx"));
    assert.equal(vm.validate().label, "pve-vm/120 (web-01)");
    assert.equal(vm.toConfig().vm.cores, 4);
    assert.equal(JSON.parse(vm.toString()).os.packages.install[0], "nginx");

    const win = new Host(winrm("10.0.0.9", "Administrator", "pw"));
    assert.equal(win.toConfig().os.family, "windows", "WinRM hosts start as Windows");

    const lxc = new PveLxc(pveHost(ssh("192.168.0.5")), {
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

    const wrapped = deployment(win.toConfig());
    assert.equal(wrapped.label, "host/10.0.0.9");
});

test("a fleet runs members and reports each outcome", async () => {
    const dir = mkdtempSync(join(tmpdir(), "jade-oop-"));
    const one = new Host(local({ sudo: false })).linux((os) => os.file(join(dir, "one"), "1\n"));
    const two = new Host(local({ sudo: false })).linux(new LinuxSystem().file(join(dir, "two"), "2\n"));
    const bad = new Host(local({ sudo: false })).linux({ exec: ["exit 9"] });
    const fleet = new Fleet(one, two).add(bad);
    assert.equal(fleet.size, 3);

    const events = [];
    const outcomes = await fleet.apply({ concurrency: 3, onEvent: (_e, target) => events.push(target) });
    assert.deepEqual(
        outcomes.map((o) => o.ok),
        [true, true, false],
    );
    assert.equal(outcomes[2].error.code, "command");
    assert.equal(outcomes[0].item, one, "outcomes carry the deployment");
    assert.equal(readFileSync(join(dir, "two"), "utf8"), "2\n");
    assert.ok(events.includes("host/local"));
});

test("docker projects build with services, networks and volumes", () => {
    const stack = new DockerProject("blog")
        .network("backend", { internal: true })
        .volume("db")
        .service("db", "postgres:17", {
            networks: ["backend"],
            volumes: [{ type: "volume", source: "db", target: "/var/lib/postgresql/data" }],
        })
        .service("web", "nginx", {
            depends_on: ["db"],
            networks: ["default", "backend"],
            os: (os) => os.file("/usr/share/nginx/html/index.html", "hi\n"),
        });
    assert.equal(stack.validate().label, "docker/blog");
    assert.equal(stack.toConfig().services.web.os.family, "linux");
});

import assert from "node:assert/strict";
import { mkdtempSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import {
    apply,
    applyAll,
    container,
    dockerProject,
    host,
    JadeError,
    linux,
    local,
    merge,
    plan,
    pveApi,
    pveLxc,
    pveVm,
    run,
    ssh,
    validate,
    windows,
    winrm,
} from "../dist/functional.js";

const here = local({ sudo: false });
const web = pveVm(pveApi("pve", { id: "root@pam!jade", secret: "s" }), {
    id: 120,
    name: "web-01",
    memory: "2G",
    source: { type: "clone", template: 9000 },
    disks: [{ storage: "local-lvm", size: "16G" }],
    os: { install: "nginx" },
});

test("ssh targets", () => {
    assert.deepEqual(ssh("nas"), { type: "ssh", host: "nas" });
    assert.deepEqual(ssh("hazel@nas:2222"), { type: "ssh", host: "nas", user: "hazel", port: 2222 });
    assert.deepEqual(ssh("root@[fe80::1]:22"), { type: "ssh", host: "fe80::1", user: "root", port: 22 });
    assert.deepEqual(ssh("fe80::1"), { type: "ssh", host: "fe80::1" });
    // biome-ignore lint/suspicious/noTemplateCurlyInString: a Jade reference
    assert.equal(ssh("root@${env:HOST}").host, "${env:HOST}");
    assert.equal(ssh("root@nas", { user: "hazel" }).user, "hazel", "options win");
    for (const bad of ["", "root@", "@nas", "nas:ssh"]) {
        if (bad === "nas:ssh") assert.equal(ssh(bad).host, bad);
        else assert.throws(() => ssh(bad), TypeError);
    }
});

test("winrm needs a user", () => {
    const c = winrm("CORP\\admin@10.0.0.9", { password: "pw" });
    assert.deepEqual(c, { type: "winrm", host: "10.0.0.9", user: "CORP\\admin", password: "pw" });
    assert.throws(() => winrm("10.0.0.9", { password: "pw" }), /needs a user/);
});

test("proxmox addresses", () => {
    const token = { id: "root@pam!jade", secret: "s" };
    assert.equal(pveApi("192.168.0.5", token).url, "https://192.168.0.5:8006");
    assert.equal(pveApi("pve:443", token).url, "https://pve:443");
    assert.equal(pveApi("https://pve.example.com", token).url, "https://pve.example.com");
    const lxc = pveLxc(ssh("root@pve"), {
        id: 201,
        hostname: "ct",
        template: "local:vztmpl/x.tar.zst",
        memory: "1G",
        rootfs: { storage: "local-lvm", size: "8G" },
    });
    assert.equal(lxc.pve.via, "host");
    assert.equal(validate(lxc).label, "pve-lxc/201 (ct)");
});

test("short forms become the full spec", () => {
    const os = linux({
        packages: { manager: "apt", install: ["curl"] },
        install: ["nginx"],
        remove: "apache2",
        upgrade: true,
        files: { "/etc/motd": "hi\n", "/srv": { type: "directory", mode: "0755" } },
        services: ["nginx"],
        exec: "echo hi",
    });
    assert.deepEqual(os, {
        family: "linux",
        packages: { manager: "apt", install: ["curl", "nginx"], remove: ["apache2"], upgrade: true },
        files: [
            { path: "/etc/motd", content: "hi\n" },
            { path: "/srv", type: "directory", mode: "0755" },
        ],
        services: { nginx: { enabled: true, state: "running" } },
        exec: ["echo hi"],
    });
    assert.deepEqual(linux(os), os, "the full form passes through");
    assert.deepEqual(linux(), { family: "linux" });
    validate(host(here, os));
});

test("the OS family follows the connection", () => {
    assert.equal(host(winrm("a@b", { password: "pw" }), { install: "Git.Git" }).os.family, "windows");
    assert.equal(host(ssh("b"), windows({ install: "Git.Git" })).os.family, "windows");
    assert.equal(host(ssh("b"), {}).os.family, "linux");
});

test("merge makes variations", () => {
    const big = merge(web, { vm: { memory: "16G", cores: 8 } }, { vm: { name: "web-big" } });
    assert.equal(validate(big).label, "pve-vm/120 (web-big)");
    assert.equal(big.vm.cores, 8);
    assert.equal(big.vm.disks.length, 1, "untouched keys survive");
    assert.equal(web.vm.memory, "2G", "the base is unchanged");
    const moved = merge(web, { vm: { disks: [{ storage: "fast", size: "8G" }] } });
    assert.deepEqual(moved.vm.disks, [{ storage: "fast", size: "8G" }], "arrays are replaced");
});

test("run returns everything a command printed", async () => {
    assert.equal(await run(here, "echo hello"), "hello");
    assert.equal((await run(here, "seq 1000")).split("\n").length, 1000);
    assert.equal(await run(here, "printf '  a\\n\\n'"), "  a", "only trailing newlines go");
    // biome-ignore lint/suspicious/noTemplateCurlyInString: shell syntax, which Jade must leave alone
    assert.equal(await run(here, 'A=1; echo "${A}"'), "1");
});

test("run throws when the command fails", async () => {
    await assert.rejects(run(here, "echo out; echo broken >&2; exit 3"), (e) => {
        assert.ok(e instanceof JadeError);
        assert.equal(e.code, "command");
        assert.match(e.message, /failed on host\/local \(exit 3\):\nbroken/);
        assert.deepEqual(e.output, { code: 3, stdout: "out\n", stderr: "broken\n" });
        return true;
    });
});

test("plan and apply a machine directly", async () => {
    const path = join(mkdtempSync(join(tmpdir(), "jade-fp-")), "hello.txt");
    const setup = { files: { [path]: "hello\n" } };
    assert.equal((await plan(here, setup)).changed, true);
    assert.equal((await apply(here, setup)).changed, true);
    assert.equal(readFileSync(path, "utf8"), "hello\n");
    assert.equal((await apply(here, setup)).changed, false, "a second apply changes nothing");
    assert.throws(() => apply(here), /apply needs a setup/);
});

test("applyAll reports each outcome", async () => {
    const dir = mkdtempSync(join(tmpdir(), "jade-fp-"));
    const good = ["a", "b"].map((n) => host(here, { files: { [join(dir, n)]: n } }));
    const outcomes = await applyAll([...good, host(here, { exec: "exit 3" })], { concurrency: 2 });
    assert.deepEqual(
        outcomes.map((o) => o.ok),
        [true, true, false],
    );
    assert.equal(outcomes[2].error.code, "command");
});

test("docker services take Compose-style ports and volumes", () => {
    const stack = dockerProject(
        "demo",
        {
            cache: "redis:7-alpine",
            db: { image: "postgres:17", volumes: ["db:/var/lib/postgresql/data"] },
            web: {
                image: "nginx",
                ports: [443, "8080:80", "127.0.0.1:9000:90", "[::1]:53:53/udp"],
                volumes: ["/srv/www:/www:ro"],
                os: { files: { "/etc/motd": "hi\n" } },
            },
        },
        { docker: ssh("root@nas") },
    );
    assert.equal(validate(stack).label, "docker/demo");
    assert.deepEqual(stack.docker, { via: "host", connection: { type: "ssh", host: "nas", user: "root" } });
    assert.deepEqual(stack.services.cache, { image: "redis:7-alpine" });
    assert.deepEqual(stack.volumes, { db: {} }, "named volumes declare themselves");
    assert.deepEqual(stack.services.web.ports, [
        { container: 443 },
        { container: 80, host: 8080 },
        { container: 90, host: 9000, ip: "127.0.0.1" },
        { container: 53, host: 53, ip: "::1", protocol: "udp" },
    ]);
    assert.deepEqual(stack.services.web.volumes, [
        { type: "bind", source: "/srv/www", target: "/www", read_only: true },
    ]);
    assert.throws(() => dockerProject("x", { a: { image: "a", ports: ["80-90:80"] } }), /bad port/);
    assert.throws(() => dockerProject("x", { a: { image: "a", volumes: ["./data:/data"] } }), /absolute/);
    assert.deepEqual(container("web", ssh("nas")).docker.via, "host");
});

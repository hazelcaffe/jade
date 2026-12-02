// A homelab in the functional style: configs are plain data, built with small
// functions and combined with `pipe` / `patch`. Nothing is mutated.
//
//   npm install && npm run build                  # once, from the repo root
//   node examples/ts/functional.ts plan           # Node 23.6+ runs .ts directly
//   node examples/ts/functional.ts apply

import {
    applyAll,
    changes,
    configure,
    dockerProject,
    env,
    file,
    guestSsh,
    host,
    type JadeEvent,
    type LinuxUser,
    linux,
    type PveVmConfig,
    partition,
    patch,
    pipe,
    planAll,
    pveApi,
    pveHost,
    pveLxc,
    pveVm,
    service,
    ssh,
    validate,
} from "@jade-iac/sdk/functional";

configure({ baseDir: new URL(".", import.meta.url).pathname });

// --- Shared pieces ----------------------------------------------------------

const pve = pveApi(
    "https://192.168.0.5:8006",
    { id: "root@pam!jade", secret: env("PVE_TOKEN_SECRET") },
    { node: "pve", verify_tls: false },
);
const myKey = file("../json/keys/hazel.pub");
const hazel: LinuxUser = { admin: true, shell: "/bin/bash", ssh_keys: [myKey] };
const hardened = linux({
    users: { hazel },
    ssh_server: { password_auth: false, root_login: "prohibit-password" },
});

// --- A VM template, and variations of it --------------------------------------

const webVm = (id: number, name: string, ip: string): PveVmConfig =>
    pveVm({
        pve,
        vm: {
            id,
            name,
            tags: ["jade", "web"],
            source: { type: "clone", template: 9000 },
            cores: 2,
            memory: "4G",
            disks: [{ storage: "local-lvm", size: "32G", ssd: true }],
            network: [{ bridge: "vmbr0", ip: `${ip}/24`, gateway: "192.168.0.1" }],
            cloud_init: { user: "debian", ssh_keys: [myKey] },
            start_on_boot: true,
        },
        connection: guestSsh({ user: "debian", private_key: "~/.ssh/id_ed25519" }),
        os: { ...hardened, packages: { install: ["nginx"] }, services: { nginx: { enabled: true, state: "running" } } },
    });

// Three identical web servers, and one beefier one derived from the template.
const webs = [1, 2, 3].map((n) => webVm(120 + n, `web-0${n}`, `192.168.0.5${n}`));
const bigWeb = pipe(
    webVm(129, "web-big", "192.168.0.59"),
    patch<PveVmConfig>({ vm: { cores: 8, memory: "16G", tags: ["jade", "web", "big"] } }),
);

// --- Everything else --------------------------------------------------------

const dockerCt = pveLxc({
    pve: pveHost(ssh("192.168.0.5", { private_key: "~/.ssh/id_ed25519" })),
    lxc: {
        id: 201,
        hostname: "docker",
        template: "local:vztmpl/debian-13-standard_13.1-2_amd64.tar.zst",
        download_template: true,
        features: { nesting: true, keyctl: true },
        cores: 4,
        memory: "4G",
        rootfs: { storage: "local-lvm", size: "32G" },
        network: [{ bridge: "vmbr0", ip: "192.168.0.40/24", gateway: "192.168.0.1" }],
    },
    os: {
        ...hardened,
        exec: [{ run: "curl -fsSL https://get.docker.com | sh", creates: "/usr/bin/docker" }],
    },
});

// A Compose-style stack on the Docker host above.
const monitoring = dockerProject(
    "monitoring",
    {
        prometheus: service("prom/prometheus:v3.5.0", {
            volumes: [{ type: "volume", source: "prometheus", target: "/prometheus" }],
        }),
        grafana: service("grafana/grafana:12.1.0", {
            depends_on: ["prometheus"],
            ports: [{ container: 3000 }],
            env: { GF_SECURITY_ADMIN_PASSWORD: env("GRAFANA_ADMIN_PASSWORD") },
            volumes: [{ type: "volume", source: "grafana", target: "/var/lib/grafana" }],
        }),
    },
    {
        docker: { via: "host", connection: ssh("192.168.0.40", { user: "hazel" }) },
        volumes: { prometheus: {}, grafana: {} },
    },
);

const nas = host(ssh("192.168.0.2", { user: "admin", sudo_password: env("NAS_SUDO_PASSWORD") }), {
    ...hardened,
    timezone: "Europe/London",
    packages: { upgrade: true, install: ["smartmontools"] },
});

const fleet = [...webs, bigWeb, dockerCt, monitoring, nas];

// --- Run --------------------------------------------------------------------

const show = (e: JadeEvent, target: string): void => {
    if (e.type === "action" && e.action.status !== "unchanged") {
        console.log(`${target}: ${e.action.status} ${e.action.op} ${e.action.resource}`);
    } else if (e.type === "warning") {
        console.warn(`${target}: warning: ${e.message}`);
    }
};

const mode = process.argv[2] ?? "plan";
if (mode !== "plan" && mode !== "apply") throw new Error("usage: functional.ts plan|apply");

// Validate everything before touching anything.
for (const c of fleet) validate(c);

const outcomes = await (mode === "plan" ? planAll : applyAll)(fleet, { concurrency: 3, onEvent: show });
const { ok, failed } = partition(outcomes);
for (const o of ok) console.log(`✓ ${o.target}: ${changes(o.report).length} change(s)`);
for (const o of failed) console.error(`✗ ${o.target}: ${o.error.message}`);
process.exitCode = failed.length ? 1 : 0;

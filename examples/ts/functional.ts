// A homelab in the functional style: configs are plain data, and operations
// are functions.
//
//   npm install && npm run build                  # once, from the repo root
//   node examples/ts/functional.ts plan           # Node 23.6+ runs .ts directly
//   node examples/ts/functional.ts apply

import {
    applyAll,
    configure,
    dockerProject,
    env,
    file,
    guestSsh,
    host,
    linux,
    merge,
    planAll,
    pveApi,
    pveLxc,
    pveVm,
    ssh,
} from "@jade-iac/sdk/functional";

configure({ baseDir: import.meta.dirname });

const pve = pveApi("192.168.0.5", { id: "root@pam!jade", secret: env("PVE_TOKEN_SECRET") }, { verify_tls: false });
const myKey = file("../json/keys/hazel.pub");

/** What every Linux machine starts from. */
const baseline = linux({
    users: { hazel: { admin: true, shell: "/bin/bash", ssh_keys: [myKey] } },
    ssh_server: { password_auth: false, root_login: "prohibit-password" },
});

const webVm = (id: number, name: string, ip: string) =>
    pveVm(pve, {
        id,
        name,
        source: { type: "clone", template: 9000 },
        cores: 2,
        memory: "4G",
        disks: [{ storage: "local-lvm", size: "32G", ssd: true }],
        network: [{ bridge: "vmbr0", ip: `${ip}/24`, gateway: "192.168.0.1" }],
        cloud_init: { user: "debian", ssh_keys: [myKey] },
        connection: guestSsh({ user: "debian" }),
        os: { ...baseline, install: ["nginx"], services: ["nginx"] },
    });

// Three identical web servers, and a bigger one.
const webs = [1, 2, 3].map((n) => webVm(120 + n, `web-0${n}`, `192.168.0.5${n}`));
const bigWeb = merge(webVm(129, "web-big", "192.168.0.59"), { vm: { cores: 8, memory: "16G" } });

// Reaching Proxmox over SSH lets Jade set up containers from the outside.
const dockerCt = pveLxc(ssh("root@192.168.0.5"), {
    id: 201,
    hostname: "docker",
    template: "local:vztmpl/debian-13-standard_13.1-2_amd64.tar.zst",
    download_template: true,
    features: { nesting: true, keyctl: true },
    cores: 4,
    memory: "4G",
    rootfs: { storage: "local-lvm", size: "32G" },
    network: [{ bridge: "vmbr0", ip: "192.168.0.40/24", gateway: "192.168.0.1" }],
    os: { ...baseline, exec: { run: "curl -fsSL https://get.docker.com | sh", creates: "/usr/bin/docker" } },
});

const monitoring = dockerProject(
    "monitoring",
    {
        prometheus: { image: "prom/prometheus:v3.5.0", volumes: ["prometheus:/prometheus"] },
        grafana: {
            image: "grafana/grafana:12.1.0",
            depends_on: ["prometheus"],
            ports: [3000],
            env: { GF_SECURITY_ADMIN_PASSWORD: env("GRAFANA_ADMIN_PASSWORD") },
            volumes: ["grafana:/var/lib/grafana"],
        },
    },
    { docker: ssh("hazel@192.168.0.40") },
);

const nas = host(ssh("admin@192.168.0.2", { sudo_password: env("NAS_SUDO_PASSWORD") }), {
    ...baseline,
    timezone: "Europe/London",
    upgrade: true,
    install: ["smartmontools"],
});

const run = process.argv[2] === "apply" ? applyAll : planAll;
const outcomes = await run([...webs, bigWeb, dockerCt, monitoring, nas], { log: true });
process.exitCode = outcomes.every((o) => o.ok) ? 0 : 1;

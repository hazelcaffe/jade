// The same kind of homelab in the object-oriented style: deployments are
// objects configured with fluent methods, and a Fleet runs them together.
//
//   node examples/ts/oop.ts plan
//   node examples/ts/oop.ts apply

import {
    configure,
    DockerProject,
    dockerHost,
    env,
    Fleet,
    file,
    guestSsh,
    Host,
    LinuxSystem,
    PveLxc,
    PveVm,
    pveApi,
    pveHost,
    ssh,
} from "@jade-iac/sdk/oop";

configure({ baseDir: new URL(".", import.meta.url).pathname });

const pve = pveApi(
    "https://192.168.0.5:8006",
    { id: "root@pam!jade", secret: env("PVE_TOKEN_SECRET") },
    { node: "pve", verify_tls: false },
);
const myKey = file("../json/keys/hazel.pub");

/** A hardened base every Linux machine starts from. */
function baseline(): LinuxSystem {
    return new LinuxSystem()
        .user("hazel", { admin: true, shell: "/bin/bash", ssh_keys: [myKey] })
        .sshServer({ password_auth: false, root_login: "prohibit-password" });
}

/** A web server VM: subclass a deployment to package your own defaults. */
class WebServer extends PveVm {
    constructor(id: number, name: string, ip: string) {
        super(pve, {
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
        });
        this.via(guestSsh({ user: "debian", private_key: "~/.ssh/id_ed25519" })).linux(
            baseline().install("nginx").service("nginx"),
        );
    }
}

const webs = [1, 2, 3].map((n) => new WebServer(120 + n, `web-0${n}`, `192.168.0.5${n}`));
const bigWeb = new WebServer(129, "web-big", "192.168.0.59").set({ cores: 8, memory: "16G" });

const dockerCt = new PveLxc(pveHost(ssh("192.168.0.5", { private_key: "~/.ssh/id_ed25519" })), {
    id: 201,
    hostname: "docker",
    template: "local:vztmpl/debian-13-standard_13.1-2_amd64.tar.zst",
    download_template: true,
    features: { nesting: true, keyctl: true },
    cores: 4,
    memory: "4G",
    rootfs: { storage: "local-lvm", size: "32G" },
    network: [{ bridge: "vmbr0", ip: "192.168.0.40/24", gateway: "192.168.0.1" }],
}).linux(baseline().exec({ run: "curl -fsSL https://get.docker.com | sh", creates: "/usr/bin/docker" }));

const monitoring = new DockerProject("monitoring", dockerHost(ssh("192.168.0.40", { user: "hazel" })))
    .volume("prometheus")
    .volume("grafana")
    .service("prometheus", "prom/prometheus:v3.5.0", {
        volumes: [{ type: "volume", source: "prometheus", target: "/prometheus" }],
    })
    .service("grafana", "grafana/grafana:12.1.0", {
        depends_on: ["prometheus"],
        ports: [{ container: 3000 }],
        env: { GF_SECURITY_ADMIN_PASSWORD: env("GRAFANA_ADMIN_PASSWORD") },
        volumes: [{ type: "volume", source: "grafana", target: "/var/lib/grafana" }],
    });

const nas = new Host(ssh("192.168.0.2", { user: "admin", sudo_password: env("NAS_SUDO_PASSWORD") })).linux(
    baseline().timezone("Europe/London").upgrade().install("smartmontools"),
);

const fleet = new Fleet(...webs, bigWeb, dockerCt, monitoring, nas);

const mode = process.argv[2] ?? "plan";
if (mode !== "plan" && mode !== "apply") throw new Error("usage: oop.ts plan|apply");

fleet.validate();
const outcomes = await (mode === "plan" ? fleet.plan({ concurrency: 3 }) : fleet.apply({ concurrency: 3 }));
for (const o of outcomes) {
    if (o.ok) console.log(`✓ ${o.target}: ${o.report.changed ? "changes" : "up to date"}`);
    else console.error(`✗ ${o.target}: ${o.error.message}`);
}
process.exitCode = outcomes.every((o) => o.ok) ? 0 : 1;

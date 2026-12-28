// The same homelab in the object-oriented style.
//
//   node examples/ts/oop.ts plan
//   node examples/ts/oop.ts apply

import {
    configure,
    DockerProject,
    env,
    Fleet,
    file,
    guestSsh,
    Host,
    linux,
    PveLxc,
    PveVm,
    pveApi,
    ssh,
} from "@jade-iac/sdk/oop";

configure({ baseDir: import.meta.dirname });

const pve = pveApi("192.168.0.5", { id: "root@pam!jade", secret: env("PVE_TOKEN_SECRET") }, { verify_tls: false });
const myKey = file("../json/keys/hazel.pub");

/** What every Linux machine starts from. */
const baseline = linux({
    users: { hazel: { admin: true, shell: "/bin/bash", ssh_keys: [myKey] } },
    ssh_server: { password_auth: false, root_login: "prohibit-password" },
});

/** Your own defaults go in a subclass. */
class WebServer extends PveVm {
    constructor(id: number, name: string, ip: string) {
        super(pve, {
            id,
            name,
            source: { type: "clone", template: 9000 },
            cores: 2,
            memory: "4G",
            disks: [{ storage: "local-lvm", size: "32G", ssd: true }],
            network: [{ bridge: "vmbr0", ip: `${ip}/24`, gateway: "192.168.0.1" }],
            cloud_init: { user: "debian", ssh_keys: [myKey] },
            connection: guestSsh({ user: "debian" }),
        });
        this.linux(baseline).install("nginx").service("nginx");
    }
}

const webs = [1, 2, 3].map((n) => new WebServer(120 + n, `web-0${n}`, `192.168.0.5${n}`));
const bigWeb = new WebServer(129, "web-big", "192.168.0.59").set({ cores: 8, memory: "16G" });

// Reaching Proxmox over SSH lets Jade set up containers from the outside.
const dockerCt = new PveLxc(ssh("root@192.168.0.5"), {
    id: 201,
    hostname: "docker",
    template: "local:vztmpl/debian-13-standard_13.1-2_amd64.tar.zst",
    download_template: true,
    features: { nesting: true, keyctl: true },
    cores: 4,
    memory: "4G",
    rootfs: { storage: "local-lvm", size: "32G" },
    network: [{ bridge: "vmbr0", ip: "192.168.0.40/24", gateway: "192.168.0.1" }],
})
    .linux(baseline)
    .exec({ run: "curl -fsSL https://get.docker.com | sh", creates: "/usr/bin/docker" });

const monitoring = new DockerProject("monitoring", ssh("hazel@192.168.0.40"))
    .service("prometheus", { image: "prom/prometheus:v3.5.0", volumes: ["prometheus:/prometheus"] })
    .service("grafana", {
        image: "grafana/grafana:12.1.0",
        depends_on: ["prometheus"],
        ports: [3000],
        env: { GF_SECURITY_ADMIN_PASSWORD: env("GRAFANA_ADMIN_PASSWORD") },
        volumes: ["grafana:/var/lib/grafana"],
    });

const nas = new Host("admin@192.168.0.2", { sudo_password: env("NAS_SUDO_PASSWORD") })
    .linux(baseline)
    .timezone("Europe/London")
    .upgrade()
    .install("smartmontools");

const fleet = new Fleet(...webs, bigWeb, dockerCt, monitoring, nas);
const outcomes = process.argv[2] === "apply" ? await fleet.apply({ log: true }) : await fleet.plan({ log: true });
process.exitCode = outcomes.every((o) => o.ok) ? 0 : 1;

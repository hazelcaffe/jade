// A Windows 11 VM that Jade installs by itself, then sets up. No VNC, no RDP.
// The install takes 15-30 minutes.
//
//   PVE_TOKEN_SECRET=... WIN_PASSWORD=... node examples/ts/windows-vm.ts

import { apply, env, pveApi, pveVm, windows, windowsInstall } from "@jade-iac/sdk";

const pve = pveApi("192.168.0.5", { id: "root@pam!jade", secret: env("PVE_TOKEN_SECRET") }, { verify_tls: false });

const desktop = pveVm(pve, {
    id: 150,
    name: "win11-dev",
    source: { type: "iso", file: "local:iso/Win11_24H2_English_x64.iso" },
    cores: 4,
    memory: "8G",
    disks: [{ storage: "local-lvm", size: "96G", ssd: true, discard: true }],
    network: [{ bridge: "vmbr0", ip: "192.168.0.50/24", gateway: "192.168.0.1" }],
    dns: { servers: ["192.168.0.1"] },
    // Windows 11 ISOs name their editions "Windows 10 ...".
    install: windowsInstall(
        "Windows 10 Pro",
        { user: "hazel", password: env("WIN_PASSWORD") },
        "local:iso/virtio-win.iso",
        { keyboard: "en-GB", timezone: "GMT Standard Time" },
    ),
    os: windows({
        hostname: "WIN11-DEV",
        install: ["Git.Git", "Microsoft.VisualStudioCode"],
        rdp: { enabled: true },
    }),
});

await apply(desktop, { log: true });

// A Windows 11 VM that Jade installs by itself, then configures. No VNC, no RDP.
//
//   PVE_TOKEN_SECRET=... WIN_PASSWORD=... node examples/ts/windows-vm.ts
//
// The install takes 15-30 minutes. Events show how it is going.

import { env, PveVm, pveApi, windowsInstall } from "@jade-iac/sdk/oop";

const pve = pveApi(
    "https://192.168.0.5:8006",
    { id: "root@pam!jade", secret: env("PVE_TOKEN_SECRET") },
    { verify_tls: false },
);

const desktop = new PveVm(pve, {
    id: 150,
    name: "win11-dev",
    source: { type: "iso", file: "local:iso/Win11_24H2_English_x64.iso" },
    cores: 4,
    memory: "8G",
    disks: [{ storage: "local-lvm", size: "96G", ssd: true, discard: true }],
    network: [{ bridge: "vmbr0", ip: "192.168.0.50/24", gateway: "192.168.0.1" }],
    dns: { servers: ["192.168.0.1"] },
})
    // Windows 11 ISOs name their editions "Windows 10 ...".
    .install(
        windowsInstall("Windows 10 Pro", { user: "hazel", password: env("WIN_PASSWORD") }, "local:iso/virtio-win.iso", {
            keyboard: "en-GB",
            timezone: "GMT Standard Time",
        }),
    )
    .windows((os) =>
        os.hostname("WIN11-DEV").packageManager("winget").install("Git.Git", "Microsoft.VisualStudioCode").rdp(),
    );

await desktop.apply({
    onEvent: (e) => {
        if (e.type === "info") console.log(e.message);
        if (e.type === "action" && e.action.status === "done") console.log(`✓ ${e.action.resource} ${e.action.op}`);
    },
});

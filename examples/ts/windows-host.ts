// Configure an existing Windows Server over WinRM, from TypeScript.
//
//   WIN_ADMIN_PASSWORD=... node examples/ts/windows-host.ts

import { defineConfig, env, Jade, JadeError, windows, winrm } from "@jade-iac/sdk";

const server = defineConfig({
    jade: 1,
    kind: "host",
    connection: winrm("192.168.0.20", "Administrator", env("WIN_ADMIN_PASSWORD"), { verify_tls: false }),
    os: windows({
        hostname: "WEB-01",
        timezone: "UTC",
        features: ["Web-Server", "Web-Asp-Net45"],
        packages: { manager: "choco", install: ["git", "dotnet-8.0-runtime"] },
        files: [{ path: "C:\\inetpub\\wwwroot\\index.html", content: "<h1>Hello from Jade</h1>\n" }],
        registry: [
            { key: "HKLM:\\SOFTWARE\\Jade", name: "Role", value: "web" },
            { key: "HKLM:\\SOFTWARE\\Jade", name: "Generation", value: 2 },
        ],
        services: { W3SVC: { enabled: true, state: "running" } },
        rdp: { enabled: true, nla: true },
        reboot: true,
    }),
});

const jade = new Jade();
try {
    const report = await jade.apply(server, {
        onEvent: (e) => {
            if (e.type === "action" && e.action.status === "done")
                console.log(`✓ ${e.action.resource}: ${(e.action.notes ?? []).join("; ")}`);
        },
    });
    console.log(report.reboot_required ? "Done; a reboot is pending." : "Done.");
} catch (e) {
    if (e instanceof JadeError) {
        console.error(`${e.code}: ${e.message}`);
        process.exitCode = 1;
    } else {
        throw e;
    }
}

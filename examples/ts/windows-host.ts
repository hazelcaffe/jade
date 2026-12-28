// Set up an existing Windows Server over WinRM.
//
//   WIN_PASSWORD=... node examples/ts/windows-host.ts

import { apply, env, winrm } from "@jade-iac/sdk";

const server = winrm("Administrator@192.168.0.20", { password: env("WIN_PASSWORD"), verify_tls: false });

const report = await apply(
    server,
    {
        hostname: "WEB-01",
        timezone: "UTC",
        features: ["Web-Server", "Web-Asp-Net45"],
        packages: { manager: "choco", install: ["git", "dotnet-8.0-runtime"] },
        files: { "C:\\inetpub\\wwwroot\\index.html": "<h1>Hello from Jade</h1>\n" },
        registry: [{ key: "HKLM:\\SOFTWARE\\Jade", name: "Role", value: "web" }],
        services: ["W3SVC"],
        rdp: { enabled: true, nla: true },
        reboot: true,
    },
    { log: true },
);
console.log(report.reboot_required ? "Done; a reboot is pending." : "Done.");

# Changelog

## Unreleased

- A busy VM whose guest agent answers late no longer stops an apply.
- Arch container images without a pacman keyring get one.
- Package steps wait for cloud-init (and Arch's keyring setup) on a VM's first
  boot.
- Installing packages on Arch also upgrades the system, as Arch requires.
  Partial upgrades failed or broke programs.
- apt waits up to 15 minutes for another package run, such as the automatic
  updates of a fresh Ubuntu cloud image, instead of failing on its lock.
- Windows installs accept a link-local IPv6 gateway such as `fe80::1`. Before,
  the VM ended up without IPv6 and without DNS servers.
- `ssh_server` works on a fresh Alpine, which has no SSH host keys yet.
- Packages install on Arch when the kernel has no Landlock, as in Proxmox
  containers.
- Windows installs work with current Windows 11 media again. Setup stopped with
  `0x80070103 - 0x40031` because the answer file listed the same VirtIO drivers
  more than once.
- `pve-lxc`: `lxc.devices` passes host devices into the container, e.g.
  `["/dev/net/tun"]` for a VPN.
- SSH `password` logins now work on servers that only offer
  `keyboard-interactive`, such as UniFi OS.
- **A simpler SDK.** Connect to a machine, then `run` a command or `apply` a
  setup: `await run(ssh("root@nas"), "uptime")`, or `new Host("root@nas").run("uptime")`.
  - `run` returns a command's whole output, and throws if it fails.
  - `apply` and `plan` take a machine and a setup, with no config around them.
  - Short forms: `"user@host:port"`, `install: ["nginx"]`, `services: ["nginx"]`,
    `files: { path: text }`, `"8080:80"` ports and `"data:/data"` volumes. The
    full forms still work.
  - `log: true` prints progress, and `env()` also reads `.env` files.
- **Breaking, SDK only** (JSON configs are unchanged):
  - `pveVm(pve, { id, ..., os })` and `pveLxc(pve, { ... })` replace the nested form.
  - `winrm("user@host", { password })` replaces three separate arguments.
  - `container(name)` replaces `dockerExec(name)`. `ssh(...)` replaces
    `pveHost(ssh(...))` and `dockerHost(ssh(...))`.
  - `Host`, `PveVm` and `PveLxc` have the setup methods themselves, so the
    `LinuxSystem` and `WindowsSystem` builders are gone. `DockerProject.service`
    takes the image inside the service.
  - Removed: `pipe`, `patch`, `partition`, `changes`, `failures`, `isValid`,
    `service`, `deployment`, `labelOf`, `dockerLocal`, `.using()` and the `jade` option.
  - Needs Node 20.12 or newer.

## 0.1.0

The first release.

- **Configs** in JSON (comments allowed) with a JSON Schema, or in TS/JS
  through the `@jade-iac/sdk` package. `${env:NAME}` and `${file:path}` keep
  secrets out of configs.
- **`host`**: configure existing Linux and Windows machines over SSH, WinRM,
  or locally. Packages, users, SSH keys, files, services, timezone, commands;
  on Windows also winget/choco, features, the registry and RDP.
- **`pve-vm`**: create and update Proxmox VE VMs from a template, a cloud
  image or an ISO, then configure the OS inside over SSH, WinRM or the QEMU
  guest agent. Windows 10/11 and Server 2016+ can be installed from the ISO
  with no one at the console (`vm.install`).
- **`pve-lxc`**: Proxmox VE containers, configured with `pct exec` when Jade
  talks to the host over SSH.
- **`docker`**: Compose-style projects on a local or remote Docker engine.
- **CLI**: `validate`, `plan`, `apply`, `destroy`, `schema`, `unattend`.
- **SDK**: a functional and an object-oriented API, both fully typed.

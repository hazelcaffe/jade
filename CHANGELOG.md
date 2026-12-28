# Changelog

## Unreleased

- SSH `password` logins now work on servers that only offer
  `keyboard-interactive`, such as UniFi OS.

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

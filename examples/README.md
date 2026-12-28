# Examples

- [`json/`](json): one JSONC config per kind (`host`, `pve-vm`, `pve-lxc`, `docker`).
- [`ts/`](ts): the TypeScript SDK.
  - `functional.ts`: a homelab built in the functional style (plain data, `merge`, `applyAll`).
  - `oop.ts`: the same homelab in the object-oriented style (classes, `Fleet`).
  - `docker.ts`: a Docker stack written both ways. It runs against the local Docker engine.
  - `windows-host.ts`: a Windows Server over WinRM.
  - `windows-vm.ts`: a Windows 11 VM on Proxmox that Jade installs unattended, then configures.
- [`js/`](js): plain JavaScript with `// @ts-check`.
  - `run.mjs`: run commands on a machine and use the output.
  - `apply.mjs`: set up this machine.

Build once from the repo root, then run any example with Node 23.6+, which runs `.ts` directly:

```sh
npm install && npm run build
node examples/ts/docker.ts plan
```

# JSON examples

| File | Deploys |
| --- | --- |
| `linux-host.jsonc` | An existing Linux machine over SSH |
| `windows-host.jsonc` | An existing Windows machine over WinRM |
| `pve-vm-linux_api.jsonc` | A Linux VM cloned from a cloud-init template, over the PVE API |
| `pve-vm-linux_host.jsonc` | A Linux VM from a cloud image, through the PVE host (SSH + pvesh) |
| `pve-vm-windows_api.jsonc` | A Windows 11 VM (UEFI, TPM, VirtIO) from an ISO, installed by hand at the console |
| `pve-vm-windows-install_api.jsonc` | A Windows Server VM that Jade installs by itself (unattended), then configures |
| `pve-lxc_api.jsonc` | An LXC container over the PVE API, configured over SSH |
| `pve-lxc_host.jsonc` | An LXC container through the PVE host, configured with `pct exec` |
| `docker-local.jsonc` | A Gitea + Postgres stack on the local Docker engine |
| `docker-remote.jsonc` | A Caddy proxy + app on a Docker host over SSH, with `os` applied by `docker exec` |

`keys/`, `files/` and `secrets/` hold placeholder files that the examples read
with `${file:...}`. Replace them with your own.

Validate without needing any of the secrets:

```sh
jade validate --no-interpolate examples/json/*.jsonc
```

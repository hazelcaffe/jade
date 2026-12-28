# Jade
Jade is an infrastructure as code/config system for Linux, Windows, Docker, and Proxmox!

It can manage:
- existing Linux and Windows machines (over SSH, WinRM, or locally)
- Proxmox VE VMs and LXC containers (through the API or over SSH to the host)
- Docker containers, Compose-style (locally or on another machine over SSH)

Configs are JSON (comments allowed), or TS/JS if you'd rather write code.

## Install
Grab a prebuilt `jade` from the [releases page](https://github.com/hazelcaffe/jade/releases)
(Linux x86_64 and arm64, macOS on Apple silicon, Windows x86_64), or build it
yourself. You need Rust for that. Node 20.12+ is only needed for the JS/TS package.
```sh
git clone https://github.com/hazelcaffe/jade
cd jade
cargo install --path crates/jade-cli
```
Jade runs on Linux and macOS. On Windows it works for remote targets (SSH,
WinRM, Proxmox); local mode and local Docker need a Unix shell.
## Example
`web.jsonc`:
```jsonc
{
  "$schema": "https://raw.githubusercontent.com/hazelcaffe/jade/main/schema/jade.schema.json",
  "jade": 1,
  "kind": "host",
  "connection": { "type": "ssh", "host": "192.168.0.10", "user": "root" },
  "os": {
    "family": "linux",
    "packages": { "install": ["nginx"] },
    "users": {
      "hazel": { "admin": true, "sudo_nopasswd": true, "ssh_keys": ["${file:~/.ssh/id_ed25519.pub}"] }
    },
    "services": { "nginx": { "enabled": true, "state": "running" } }
  }
}
```
```sh
jade plan web.jsonc     # show what would change
jade apply web.jsonc    # do it
```

The `$schema` line gives you autocomplete and error checking in VS Code and other editors.

Keep passwords and tokens out of your configs with `${env:NAME}` (an environment variable) or `${file:path}` (a file's contents).

There's an example of each kind in [examples/json](examples/json).

## Commands
```
jade validate <files>   check configs without connecting to anything
jade plan <file>        show what apply would change
jade apply <file>       make the changes (asks first; -y to skip)
jade destroy <file>     delete the VM, container or Docker project
jade unattend <file>    write a Windows answer file (for a USB stick)
jade schema             print the JSON Schema
```
Add `--json` to get machine-readable output.

## Kinds
**`host`**: a machine that already exists. Jade connects and configures the
OS: packages, users, SSH keys, files, services, timezone, and commands to run.
On Windows it also handles winget/choco, features, the registry and RDP.

**`pve-vm`**: a Proxmox VM. Jade can create one by cloning a template,
importing a cloud image, or booting an ISO. It can install Windows from the
ISO by itself too (no VNC or RDP needed). It updates CPU, memory, disks and
networking when the config changes, and can then configure the OS inside
(over SSH, WinRM, or the QEMU guest agent).

**`pve-lxc`**: a Proxmox container, plus its OS. When Jade talks to the
Proxmox host over SSH, it can configure the container with `pct exec`, so the
container doesn't need SSH.

**`docker`**: a set of containers, like a Compose file. Services can reach
each other by name. If you change a service, its container is replaced. If you
remove one, its container is deleted. Named volumes are always kept.

## JS / TS
The [`@jade-iac/sdk`](packages/jade) package runs the same engine. Connect to a
machine, then run commands on it or say what it should look like:
```ts
import { apply, env, run, ssh } from "@jade-iac/sdk";

const web = ssh("root@192.168.0.10", { password: env("WEB_PASSWORD") });

console.log(await run(web, "uptime"));

await apply(web, {
    install: ["nginx"],
    services: ["nginx"],
    files: { "/var/www/html/index.html": "<h1>hi</h1>\n" },
});
```
or with objects, if you prefer:
```ts
import { Host } from "@jade-iac/sdk";

const web = new Host("root@192.168.0.10");
console.log(await web.run("uptime"));
await web.install("nginx").service("nginx").apply();
```

- `run` returns what the command printed, and throws if it fails. It runs as
  the user you log in as; pass `{ sudo: true }` for root. `apply` always works
  as root, through `sudo` if needed.
- `plan` takes the same things as `apply` and shows what would change.
- Pass `{ log: true }` to `plan` or `apply` to see progress.
- `env("NAME")` reads an environment variable, or a `.env` file next to your
  script or in the current directory.
- Leave out the password to use your SSH agent or keys.

Docker projects take Compose-style ports and volumes:
```ts
import { apply, dockerProject } from "@jade-iac/sdk";

const blog = dockerProject("blog", {
    db: { image: "mysql:8", env: { MYSQL_ROOT_PASSWORD: "${env:DB_PASSWORD}" }, volumes: ["db:/var/lib/mysql"] },
    web: { image: "ghost:6", depends_on: ["db"], ports: ["8080:2368"] },
}); // on another machine: }, { docker: ssh("root@nas") });

await apply(blog, { log: true });
```
`pveVm` and `pveLxc` do the same for Proxmox. Anything you can write in a JSON
config works in the SDK too, and it is all typed, so mistakes show up in your
editor. More examples are in [examples/ts](examples/ts) and [examples/js](examples/js).

To build it from this repo:
```sh
npm install
npm run build
```

## Working on Jade
```sh
cargo test          # Rust tests
npm test            # SDK tests (needs `npm run build` first)
npm run check       # lint and format check (Biome)
npm run format      # fix formatting
```
The JSON Schema and the TypeScript types are generated from the Rust code. If
you change the spec, regenerate them:
```sh
cargo run -p jade-cli -- schema -o schema/jade.schema.json
cargo run -p jade-cli -- typescript -o packages/jade/src/spec.ts
```
The tests will tell you if you forget.

See [CONTRIBUTING.md](CONTRIBUTING.md) for more, and [CHANGELOG.md](CHANGELOG.md)
for what changed.

## License
MIT. See [LICENSE](LICENSE).

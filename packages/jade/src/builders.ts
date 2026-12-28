// Connections and the other small pieces of a config. Each function returns a
// plain object: nothing here talks to a machine.

import { dockerAccess } from "./setup.js";
import type {
    DockerAccess,
    DockerConnection,
    GuestSshConnection,
    LocalConnection,
    PveAccess,
    PveApiAccess,
    SshConnection,
    WindowsAdmin,
    WindowsImage,
    WindowsInstall,
    WinrmConnection,
} from "./spec.js";

// --- Machines ---------------------------------------------------------------

/** Split `user@host:port`; the user and port are optional. IPv6 with a port needs brackets. */
function parseTarget(target: string): { host: string; user?: string; port?: number } {
    const at = target.lastIndexOf("@");
    const user = target.slice(0, Math.max(at, 0));
    const address = target.slice(at + 1);
    // One colon is a port. More are a bare IPv6 address, and `${env:...}` is left for the engine.
    const match = address.startsWith("$") ? null : /^(?:\[([^\]]+)\]|([^:[\]]+))(?::(\d+))?$/.exec(address);
    const host = match?.[1] ?? match?.[2] ?? address;
    if (!host || at === 0) throw new TypeError(`expected "user@host" or "user@host:port", got "${target}"`);
    return { host, ...(user && { user }), ...(match?.[3] && { port: Number(match[3]) }) };
}

/**
 * A machine over SSH. Without a password or key, Jade tries your SSH agent
 * and the usual keys in `~/.ssh`. The user defaults to root.
 *
 * ```ts
 * ssh("root@192.168.0.10")
 * ssh("hazel@nas:2222", { password: env("NAS_PASSWORD") })
 * ```
 */
export function ssh(target: string, options: Omit<SshConnection, "type" | "host"> = {}): SshConnection {
    return { type: "ssh", ...parseTarget(target), ...options };
}

/**
 * A Windows machine over WinRM (HTTPS).
 *
 * ```ts
 * winrm("Administrator@192.168.0.20", { password: env("WIN_PASSWORD"), verify_tls: false })
 * ```
 */
export function winrm(
    target: string,
    options: Omit<WinrmConnection, "type" | "host" | "user"> & { user?: string },
): WinrmConnection {
    const { user = options.user, ...address } = parseTarget(target);
    if (!user) throw new TypeError(`winrm needs a user: "Administrator@${target}"`);
    return { type: "winrm", ...address, ...options, user: options.user ?? user };
}

/** This machine. */
export function local(options: Omit<LocalConnection, "type"> = {}): LocalConnection {
    return { type: "local", ...options };
}

/** A running Docker container, here or on another machine: `container("web", ssh("root@nas"))`. */
export function container(name: string, docker?: DockerInput): DockerConnection {
    return { type: "docker", container: name, ...(docker && { docker: dockerAccess(docker) }) };
}

/** SSH to a Proxmox guest. Leave out the address to use its static IP, or ask Proxmox for it. */
export function guestSsh(options: Omit<GuestSshConnection, "type"> = {}): GuestSshConnection {
    return { type: "ssh", ...options };
}

// --- Platforms --------------------------------------------------------------

/** Where Docker runs: `ssh(...)` for another machine. */
export type DockerInput = DockerAccess | SshConnection;

/** How to reach Proxmox VE: `pveApi(...)`, or `ssh(...)` to the host itself. */
export type PveInput = PveAccess | SshConnection;

/**
 * Proxmox VE through its API, with an API token. A bare address means
 * `https://<address>:8006`.
 */
export function pveApi(
    address: string,
    token: { id: string; secret: string },
    options: Omit<PveApiAccess, "via" | "url" | "auth"> = {},
): PveApiAccess {
    const url = /^(https?:\/\/|\$)/.test(address)
        ? address
        : `https://${address}${/^(\[.*\]|[^:]+)$/.test(address) ? ":8006" : ""}`;
    return { via: "api", url, auth: { type: "token", ...token }, ...options };
}

/**
 * An unattended Windows install, for a VM's `install`. `admin` is the built-in
 * Administrator's password, or `{ user, password }` for a new admin account.
 *
 * ```ts
 * windowsInstall("Windows Server 2025 ServerStandard", env("WIN_PASSWORD"), "local:iso/virtio-win.iso")
 * ```
 */
export function windowsInstall(
    image: WindowsImage,
    admin: string | WindowsAdmin,
    drivers: string,
    options: Omit<WindowsInstall, "type" | "image" | "admin" | "drivers"> = {},
): WindowsInstall {
    return {
        type: "windows",
        image,
        admin: typeof admin === "string" ? { password: admin } : admin,
        drivers,
        ...options,
    };
}

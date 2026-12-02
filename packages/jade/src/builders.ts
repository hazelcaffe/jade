// Small constructors for the pieces of a config, shared by both API styles.
// Each returns a plain spec object: nothing here talks to the engine.

import type {
    Config,
    DockerAccess,
    DockerConnection,
    DockerHostAccess,
    DockerLocalAccess,
    GuestSshConnection,
    LinuxOs,
    LocalConnection,
    PveApiAccess,
    PveHostAccess,
    SshConnection,
    WindowsAdmin,
    WindowsImage,
    WindowsInstall,
    WindowsOs,
    WinrmConnection,
} from "./spec.js";

// --- Configs ---------------------------------------------------------------

/**
 * Declare a config. It only checks types: the object comes back unchanged, so
 * it stays plain JSON you could also write to a `.jsonc` file.
 */
export function defineConfig<const T extends Config>(config: T): T {
    return config;
}

// --- OS ---------------------------------------------------------------------

/** A Linux `os` section. */
export function linux(os: Omit<LinuxOs, "family"> = {}): LinuxOs {
    return { family: "linux", ...os };
}

/** A Windows `os` section. */
export function windows(os: Omit<WindowsOs, "family"> = {}): WindowsOs {
    return { family: "windows", ...os };
}

/**
 * An unattended Windows install for `vm.install`. `admin` is the built-in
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

// --- Connections ------------------------------------------------------------

/** SSH to a host. */
export function ssh(host: string, options: Omit<SshConnection, "type" | "host"> = {}): SshConnection {
    return { type: "ssh", host, ...options };
}

/** SSH to a PVE guest; leave out `host` to use its static IP or ask PVE for it. */
export function guestSsh(options: Omit<GuestSshConnection, "type"> = {}): GuestSshConnection {
    return { type: "ssh", ...options };
}

/** WinRM over HTTPS with Basic auth. */
export function winrm(
    host: string,
    user: string,
    password: string,
    options: Omit<WinrmConnection, "type" | "host" | "user" | "password"> = {},
): WinrmConnection {
    return { type: "winrm", host, user, password, ...options };
}

/** The machine the SDK runs on. */
export function local(options: Omit<LocalConnection, "type"> = {}): LocalConnection {
    return { type: "local", ...options };
}

/** `docker exec` into an existing container. */
export function dockerExec(container: string, docker?: DockerAccess): DockerConnection {
    return docker ? { type: "docker", container, docker } : { type: "docker", container };
}

// --- Platforms --------------------------------------------------------------

/** Proxmox VE over its REST API with an API token. */
export function pveApi(
    url: string,
    token: { id: string; secret: string },
    options: Omit<PveApiAccess, "via" | "url" | "auth"> = {},
): PveApiAccess {
    return { via: "api", url, auth: { type: "token", ...token }, ...options };
}

/** Proxmox VE through the host itself (SSH + `pvesh`); enables `pct` for LXC `os`. */
export function pveHost(
    connection: SshConnection,
    options: Omit<PveHostAccess, "via" | "connection"> = {},
): PveHostAccess {
    return { via: "host", connection, ...options };
}

/** The Docker engine on this machine. */
export function dockerLocal(options: Omit<DockerLocalAccess, "via"> = {}): DockerLocalAccess {
    return { via: "local", ...options };
}

/** The Docker engine on another machine, over SSH. */
export function dockerHost(connection: SshConnection): DockerHostAccess {
    return { via: "host", connection };
}

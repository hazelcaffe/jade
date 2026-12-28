// The four kinds of config, as functions that return plain data.

import type { DockerInput, PveInput } from "./builders.js";
import {
    dockerAccess,
    type LinuxSetup,
    linux,
    namedVolumes,
    pveAccess,
    type ServiceInput,
    type Setup,
    toOs,
    toService,
    type WindowsSetup,
} from "./setup.js";
import type {
    Config,
    DockerConfig,
    HostConfig,
    HostConnection,
    Lxc,
    LxcGuestConnection,
    PveLxcConfig,
    PveVmConfig,
    Vm,
    VmGuestConnection,
    WinrmConnection,
} from "./spec.js";

/** Check a config's types. The object comes back unchanged. */
export function defineConfig<const T extends Config>(config: T): T {
    return config;
}

/** A machine that already exists, and what it should look like. */
export function host(connection: WinrmConnection, setup: WindowsSetup): HostConfig;
export function host(connection: HostConnection, setup: Setup): HostConfig;
export function host(connection: HostConnection, setup: LinuxSetup | WindowsSetup): HostConfig {
    const os = toOs(setup, connection.type === "winrm" ? "windows" : "linux");
    return { jade: 1, kind: "host", connection, os };
}

/** A VM's settings, plus how to reach the OS inside it and what that should look like. */
export type VmInput = Vm & {
    /** What the OS inside should look like. */
    os?: Setup;
    /** How to reach the OS inside. Default: the QEMU guest agent. */
    connection?: VmGuestConnection;
};

/** A Proxmox VE virtual machine. */
export function pveVm(pve: PveInput, { os, connection, ...vm }: VmInput): PveVmConfig {
    return {
        jade: 1,
        kind: "pve-vm",
        pve: pveAccess(pve),
        vm,
        ...(connection && { connection }),
        ...(os && { os: toOs(os) }),
    };
}

/** A container's settings, plus how to reach the OS inside it and what that should look like. */
export type LxcInput = Lxc & {
    /** What the OS inside should look like. */
    os?: LinuxSetup;
    /** How to reach the OS inside. Default: `pct exec`, when Proxmox is reached with `ssh(...)`. */
    connection?: LxcGuestConnection;
};

/** A Proxmox VE LXC container. */
export function pveLxc(pve: PveInput, { os, connection, ...lxc }: LxcInput): PveLxcConfig {
    return {
        jade: 1,
        kind: "pve-lxc",
        pve: pveAccess(pve),
        lxc,
        ...(connection && { connection }),
        ...(os && { os: linux(os) }),
    };
}

/** The rest of a Docker project. */
export type DockerOptions = Omit<DockerConfig, "kind" | "jade" | "$schema" | "project" | "services" | "docker"> & {
    /** Where Docker runs. Default: this machine. `ssh(...)` for another one. */
    docker?: DockerInput;
};

/**
 * A set of Docker containers, like a Compose file.
 *
 * ```ts
 * dockerProject("blog", {
 *     db: { image: "postgres:17", volumes: ["db:/var/lib/postgresql/data"] },
 *     web: { image: "ghost:6", depends_on: ["db"], ports: ["8080:2368"] },
 * })
 * ```
 */
export function dockerProject(
    project: string,
    services: Record<string, string | ServiceInput>,
    { docker, volumes, ...rest }: DockerOptions = {},
): DockerConfig {
    const named = Object.values(services).flatMap(namedVolumes);
    const allVolumes = { ...Object.fromEntries(named.map((name) => [name, {}])), ...volumes };
    return {
        jade: 1,
        kind: "docker",
        ...(docker && { docker: dockerAccess(docker) }),
        project,
        services: Object.fromEntries(Object.entries(services).map(([name, s]) => [name, toService(s)])),
        ...rest,
        ...((volumes || named.length > 0) && { volumes: allVolumes }),
    };
}

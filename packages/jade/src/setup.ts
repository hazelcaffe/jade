// What a machine or a Docker service should look like, with short forms for
// the common cases. Everything here is turned into the plain spec the engine
// takes, so the full JSON form always works too.

import type { DockerInput, PveInput } from "./builders.js";
import type {
    DockerAccess,
    DockerMount,
    DockerPort,
    DockerService,
    File,
    LinuxExec,
    LinuxOs,
    Os,
    PveAccess,
    Service,
    WindowsExec,
    WindowsOs,
} from "./spec.js";

// --- Machines ---------------------------------------------------------------

interface ShortForms<Exec> {
    /** Packages to install. Short for `packages.install`. */
    install?: string | string[];
    /** Packages to remove. Short for `packages.remove`. */
    remove?: string | string[];
    /** Upgrade every package. Short for `packages.upgrade`. */
    upgrade?: boolean;
    /** Files by path. A string is the file's text: `{ "/etc/motd": "hi\n" }`. */
    files?: Record<string, string | Omit<File, "path">> | File[];
    /** Names of services to start and enable, or settings by name. */
    services?: string[] | Record<string, Service>;
    /** Commands to run after everything else. */
    exec?: Exec | Exec[];
}

/** What a Linux machine should look like. */
export type LinuxSetup = Omit<LinuxOs, "family" | keyof ShortForms<never>> &
    ShortForms<LinuxExec> & { family?: "linux" };

/** What a Windows machine should look like. */
export type WindowsSetup = Omit<WindowsOs, "family" | keyof ShortForms<never>> &
    ShortForms<WindowsExec> & { family?: "windows" };

/** What a machine should look like. Linux, unless it comes from `windows(...)`. */
export type Setup = LinuxSetup | (WindowsSetup & { family: "windows" });

const list = <T>(value: T | T[] | undefined): T[] =>
    value === undefined ? [] : Array.isArray(value) ? value : [value];

/** The spec's `os` section for a setup. */
export function toOs(setup: LinuxSetup | WindowsSetup, family: Os["family"] = "linux"): Os {
    const { install, remove, upgrade, files, services, exec, packages, ...rest } = setup;
    const installs = [...(packages?.install ?? []), ...list(install)];
    const removes = [...(packages?.remove ?? []), ...list(remove)];
    const allPackages = {
        ...packages,
        ...(installs.length && { install: installs }),
        ...(removes.length && { remove: removes }),
        ...(upgrade !== undefined && { upgrade }),
    };
    return {
        family,
        ...rest,
        ...((packages || Object.keys(allPackages).length > 0) && { packages: allPackages }),
        ...(files && { files: Array.isArray(files) ? files : Object.entries(files).map(toFile) }),
        ...(services && { services: Array.isArray(services) ? running(services) : services }),
        ...(exec !== undefined && { exec: list<LinuxExec | WindowsExec>(exec) }),
    } as Os;
}

function toFile([path, file]: [string, string | Omit<File, "path">]): File {
    return typeof file === "string" ? { path, content: file } : { path, ...file };
}

function running(names: string[]): Record<string, Service> {
    return Object.fromEntries(names.map((name) => [name, { enabled: true, state: "running" }]));
}

/** A reusable Linux setup. The same object works for hosts, VMs, containers and Docker services. */
export function linux(setup: LinuxSetup = {}): LinuxOs {
    return toOs(setup, "linux") as LinuxOs;
}

/** A Windows setup. */
export function windows(setup: WindowsSetup = {}): WindowsOs {
    return toOs(setup, "windows") as WindowsOs;
}

// --- Docker services --------------------------------------------------------

/** A Docker service, with short forms for ports and volumes. */
export type ServiceInput = Omit<DockerService, "ports" | "volumes" | "os"> & {
    /** `80`, `"8080:80"`, `"127.0.0.1:8080:80"`, `"53:53/udp"`, or the full form. */
    ports?: (number | string | DockerPort)[];
    /** `"data:/data"` for a named volume, `"/srv/www:/www:ro"` for a host path, or the full form. */
    volumes?: (string | DockerMount)[];
    /** Changes to make inside the container once it is up. */
    os?: LinuxSetup;
};

/** The spec's service for an image name or a service with short forms. */
export function toService(input: string | ServiceInput): DockerService {
    if (typeof input === "string") return { image: input };
    const { ports, volumes, os, ...rest } = input;
    return {
        ...rest,
        ...(ports && { ports: ports.map(toPort) }),
        ...(volumes && { volumes: volumes.map(toMount) }),
        ...(os && { os: linux(os) }),
    };
}

/** Named volumes written as `"name:/path"`. They need no separate declaration. */
export function namedVolumes(input: string | ServiceInput): string[] {
    if (typeof input === "string") return [];
    return (input.volumes ?? [])
        .filter((v) => typeof v === "string")
        .map(toMount)
        .flatMap((m) => (m.type === "volume" ? [m.source] : []));
}

function toPort(port: number | string | DockerPort): DockerPort {
    if (typeof port === "number") return { container: port };
    if (typeof port !== "string") return port;
    const match = /^(?:(?:(?:\[([^\]]+)\]|([^:]+)):)?(\d+):)?(\d+)(?:\/(tcp|udp))?$/.exec(port);
    if (!match)
        throw new TypeError(`bad port "${port}": use "80", "8080:80" or "127.0.0.1:8080:80", plus "/udp" for UDP`);
    const [, ip6, ip4, host, inside, protocol] = match;
    const ip = ip6 ?? ip4;
    return {
        container: Number(inside),
        ...(host && { host: Number(host) }),
        ...(ip && { ip }),
        ...(protocol && { protocol: protocol as "tcp" | "udp" }),
    };
}

function toMount(mount: string | DockerMount): DockerMount {
    if (typeof mount !== "string") return mount;
    const match = /^(.+?):(\/[^:]*)(?::(ro|rw))?$/.exec(mount);
    const [, source = "", target = "", mode] = match ?? [];
    const type = /^(\/|\$\{|[A-Za-z]:[\\/])/.test(source) ? "bind" : "volume";
    if (!match || (type === "volume" && !/^[\w.-]*\w[\w.-]*$/.test(source))) {
        throw new TypeError(
            `bad volume "${mount}": use "name:/path" or "/absolute/host/path:/path", plus ":ro" for read-only`,
        );
    }
    return { type, source, target, ...(mode === "ro" && { read_only: true }) };
}

// --- Platforms --------------------------------------------------------------

/** The full form of a `DockerInput`. */
export function dockerAccess(docker: DockerInput): DockerAccess {
    return "type" in docker ? { via: "host", connection: docker } : docker;
}

/** The full form of a `PveInput`. */
export function pveAccess(pve: PveInput): PveAccess {
    return "type" in pve ? { via: "host", connection: pve } : pve;
}

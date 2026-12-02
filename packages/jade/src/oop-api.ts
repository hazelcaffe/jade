// The object-oriented API: a deployment is an object you configure with
// fluent methods and then validate, plan, apply or destroy.
//
//   import { PveVm, LinuxSystem, Fleet } from "@jade-iac/sdk/oop";
//
//   const web = new PveVm(pve, { id: 120, name: "web-01", ... })
//       .linux((os) => os.install("nginx").service("nginx"));
//   await web.apply({ onEvent: console.log });

import {
    type BatchOptions,
    type CallOptions,
    type DestroyOptions,
    defaultJade,
    type Jade,
    labelOf,
    type Outcome,
    type Report,
    type RunOptions,
    runBatch,
    type ValidateOptions,
    type Validation,
} from "./engine.js";
import type { DeepPartial } from "./functional-api.js";
import { merge } from "./functional-api.js";
import type {
    Config,
    DockerAccess,
    DockerConfig,
    DockerNetwork,
    DockerService,
    DockerVolume,
    File,
    HostConfig,
    HostConnection,
    LinuxExec,
    LinuxOs,
    LinuxPackageManager,
    LinuxSshServer,
    LinuxUser,
    Lxc,
    LxcGuestConnection,
    Os,
    PveAccess,
    PveLxcConfig,
    PveVmConfig,
    RegistryType,
    Service,
    Vm,
    VmGuestConnection,
    VmInstall,
    WindowsExec,
    WindowsOs,
    WindowsPackageManager,
    WindowsSshServer,
    WindowsUser,
} from "./spec.js";

// ---------------------------------------------------------------------------
// OS builders
// ---------------------------------------------------------------------------

/** Settings shared by both OS builders. */
abstract class SystemBuilder<O extends Os> {
    protected readonly os: O;

    protected constructor(os: O) {
        this.os = os;
    }

    hostname(name: string): this {
        this.os.hostname = name;
        return this;
    }

    timezone(tz: string): this {
        this.os.timezone = tz;
        return this;
    }

    /** Groups to create. */
    group(...names: string[]): this {
        this.os.groups = [...(this.os.groups ?? []), ...names];
        return this;
    }

    /** A managed file. `content` is the file's text; pass an object for more options. */
    file(path: string, content: string | Omit<File, "path">): this {
        const f: File = typeof content === "string" ? { path, content } : { path, ...content };
        this.os.files = [...(this.os.files ?? []), f];
        return this;
    }

    /** A managed directory. */
    directory(path: string, options: Omit<File, "path" | "type" | "content" | "source"> = {}): this {
        return this.file(path, { type: "directory", ...options });
    }

    /** A service; enabled and running unless told otherwise. */
    service(name: string, service: Service = { enabled: true, state: "running" }): this {
        this.os.services = { ...this.os.services, [name]: service };
        return this;
    }

    /** The `os` section. A copy: later changes to the builder don't affect it. */
    build(): O {
        return structuredClone(this.os);
    }

    toJSON(): O {
        return this.build();
    }
}

/** Builds a Linux `os` section. */
export class LinuxSystem extends SystemBuilder<LinuxOs> {
    constructor(os: Omit<LinuxOs, "family"> = {}) {
        super({ family: "linux", ...structuredClone(os) });
    }

    packageManager(manager: LinuxPackageManager): this {
        this.os.packages = { ...this.os.packages, manager };
        return this;
    }

    install(...packages: string[]): this {
        const p = this.os.packages ?? {};
        this.os.packages = { ...p, install: [...(p.install ?? []), ...packages] };
        return this;
    }

    uninstall(...packages: string[]): this {
        const p = this.os.packages ?? {};
        this.os.packages = { ...p, remove: [...(p.remove ?? []), ...packages] };
        return this;
    }

    /** Upgrade all packages on every apply. */
    upgrade(on = true): this {
        this.os.packages = { ...this.os.packages, upgrade: on };
        return this;
    }

    user(name: string, user: LinuxUser = {}): this {
        this.os.users = { ...this.os.users, [name]: user };
        return this;
    }

    sshServer(config: LinuxSshServer = {}): this {
        this.os.ssh_server = config;
        return this;
    }

    exec(...commands: LinuxExec[]): this {
        this.os.exec = [...(this.os.exec ?? []), ...commands];
        return this;
    }
}

/** Builds a Windows `os` section. */
export class WindowsSystem extends SystemBuilder<WindowsOs> {
    constructor(os: Omit<WindowsOs, "family"> = {}) {
        super({ family: "windows", ...structuredClone(os) });
    }

    packageManager(manager: WindowsPackageManager): this {
        this.os.packages = { ...this.os.packages, manager };
        return this;
    }

    install(...packages: string[]): this {
        const p = this.os.packages ?? {};
        this.os.packages = { ...p, install: [...(p.install ?? []), ...packages] };
        return this;
    }

    uninstall(...packages: string[]): this {
        const p = this.os.packages ?? {};
        this.os.packages = { ...p, remove: [...(p.remove ?? []), ...packages] };
        return this;
    }

    /** Windows features (Server) or optional features (client). */
    feature(...names: string[]): this {
        this.os.features = [...(this.os.features ?? []), ...names];
        return this;
    }

    /** Windows capabilities, e.g. `OpenSSH.Server~~~~0.0.1.0`. */
    capability(...names: string[]): this {
        this.os.capabilities = [...(this.os.capabilities ?? []), ...names];
        return this;
    }

    user(name: string, user: WindowsUser = {}): this {
        this.os.users = { ...this.os.users, [name]: user };
        return this;
    }

    /** A registry value; the type is inferred from `value` unless given. */
    registry(key: string, name: string, value: string | number | string[] | number[], type?: RegistryType): this {
        const entry = type ? { key, name, value, type } : { key, name, value };
        this.os.registry = [...(this.os.registry ?? []), entry];
        return this;
    }

    sshServer(config: WindowsSshServer = {}): this {
        this.os.ssh_server = config;
        return this;
    }

    rdp(enabled = true, options: { nla?: boolean; firewall?: boolean } = {}): this {
        this.os.rdp = { enabled, ...options };
        return this;
    }

    exec(...commands: WindowsExec[]): this {
        this.os.exec = [...(this.os.exec ?? []), ...commands];
        return this;
    }

    /** Reboot at the end of an apply when a change needs it. */
    rebootWhenNeeded(on = true): this {
        this.os.reboot = on;
        return this;
    }
}

/**
 * An `os` section in any form: a plain object (`family` optional), a builder,
 * or a function that configures a fresh builder.
 */
export type OsInput<O extends Os, B extends SystemBuilder<O>> =
    | Omit<O, "family">
    | O
    | B
    | ((builder: B) => B | undefined);

export type LinuxInput = OsInput<LinuxOs, LinuxSystem>;
export type WindowsInput = OsInput<WindowsOs, WindowsSystem>;

function buildOs<O extends Os, B extends SystemBuilder<O>>(input: OsInput<O, B>, fresh: () => B): O {
    if (input instanceof SystemBuilder) return input.build() as O;
    const builder = fresh();
    if (typeof input === "function") return (input(builder) ?? builder).build();
    return { ...builder.build(), ...structuredClone(input) } as O;
}

const linuxOs = (input: LinuxInput): LinuxOs => buildOs<LinuxOs, LinuxSystem>(input, () => new LinuxSystem());
const windowsOs = (input: WindowsInput): WindowsOs =>
    buildOs<WindowsOs, WindowsSystem>(input, () => new WindowsSystem());

// ---------------------------------------------------------------------------
// Deployments
// ---------------------------------------------------------------------------

/** Something Jade can deploy: one config, plus the client that runs it. */
export abstract class Deployment<C extends Config = Config> {
    protected spec: C;
    #client: Jade | undefined;

    protected constructor(spec: C) {
        this.spec = spec;
    }

    /** Run with this client instead of the default one. */
    using(jade: Jade): this {
        this.#client = jade;
        return this;
    }

    get client(): Jade {
        return this.#client ?? defaultJade();
    }

    get kind(): C["kind"] {
        return this.spec.kind;
    }

    /** e.g. `pve-vm/120 (web-01)`. */
    get label(): string {
        return labelOf(this.spec);
    }

    /** The config as plain data (a copy). */
    toConfig(): C {
        return structuredClone(this.spec);
    }

    toJSON(): C {
        return this.toConfig();
    }

    /** The config as pretty JSON, ready for a `.jsonc` file. */
    toString(): string {
        return JSON.stringify(this.spec, null, 4);
    }

    validate(options: ValidateOptions = {}): Validation {
        return this.client.validate(this.spec, options);
    }

    resolve(options: CallOptions = {}): C {
        return this.client.resolve(this.spec, options) as C;
    }

    plan(options: RunOptions = {}): Promise<Report> {
        return this.client.plan(this.spec, options);
    }

    apply(options: RunOptions = {}): Promise<Report> {
        return this.client.apply(this.spec, options);
    }

    destroy(options: DestroyOptions = {}): Promise<Report> {
        return this.client.destroy(this.spec, options);
    }
}

/** An existing Linux or Windows machine. */
export class Host extends Deployment<HostConfig> {
    /** Starts as Linux, or Windows for WinRM; change it with `.linux()` / `.windows()`. */
    constructor(connection: HostConnection, os?: Os) {
        super({
            jade: 1,
            kind: "host",
            connection,
            os: os ?? (connection.type === "winrm" ? { family: "windows" } : { family: "linux" }),
        });
    }

    linux(os: LinuxInput = {}): this {
        this.spec.os = linuxOs(os);
        return this;
    }

    windows(os: WindowsInput = {}): this {
        this.spec.os = windowsOs(os);
        return this;
    }

    connect(connection: HostConnection): this {
        this.spec.connection = connection;
        return this;
    }
}

/** A Proxmox VE virtual machine. */
export class PveVm extends Deployment<PveVmConfig> {
    constructor(pve: PveAccess, vm: Vm) {
        super({ jade: 1, kind: "pve-vm", pve, vm: structuredClone(vm) });
    }

    /** Change VM settings (deep merge; arrays are replaced). */
    set(patch: DeepPartial<Vm>): this {
        this.spec.vm = merge(this.spec.vm, patch);
        return this;
    }

    linux(os: LinuxInput = {}): this {
        this.spec.os = linuxOs(os);
        return this;
    }

    windows(os: WindowsInput = {}): this {
        this.spec.os = windowsOs(os);
        return this;
    }

    /**
     * Install the OS from the `source` ISO unattended when the VM is created
     * (see {@link windowsInstall}).
     */
    install(install: VmInstall): this {
        this.spec.vm.install = install;
        return this;
    }

    /** How to reach the guest OS. Default: the QEMU guest agent. */
    via(connection: VmGuestConnection): this {
        this.spec.connection = connection;
        return this;
    }
}

/** A Proxmox VE LXC container. */
export class PveLxc extends Deployment<PveLxcConfig> {
    constructor(pve: PveAccess, lxc: Lxc) {
        super({ jade: 1, kind: "pve-lxc", pve, lxc: structuredClone(lxc) });
    }

    /** Change container settings (deep merge; arrays are replaced). */
    set(patch: DeepPartial<Lxc>): this {
        this.spec.lxc = merge(this.spec.lxc, patch);
        return this;
    }

    linux(os: LinuxInput = {}): this {
        this.spec.os = linuxOs(os);
        return this;
    }

    /** How to reach the container's OS. Default: `pct exec` (needs `pve.via: "host"`). */
    via(connection: LxcGuestConnection): this {
        this.spec.connection = connection;
        return this;
    }
}

/** A service for {@link DockerProject.service}: `os` may be a builder. */
export type ServiceInput = Omit<DockerService, "os"> & { os?: LinuxInput };

/** A Docker project (Compose-style): services, networks and volumes. */
export class DockerProject extends Deployment<DockerConfig> {
    constructor(project: string, docker?: DockerAccess) {
        super(
            docker
                ? { jade: 1, kind: "docker", project, docker, services: {} }
                : { jade: 1, kind: "docker", project, services: {} },
        );
    }

    /** Where the Docker engine runs. Default: this machine. */
    on(docker: DockerAccess): this {
        this.spec.docker = docker;
        return this;
    }

    /** Add or replace a service. */
    service(name: string, image: string, options?: Omit<ServiceInput, "image">): this;
    service(name: string, service: ServiceInput): this;
    service(name: string, imageOrService: string | ServiceInput, options: Omit<ServiceInput, "image"> = {}): this {
        const input: ServiceInput =
            typeof imageOrService === "string" ? { image: imageOrService, ...options } : imageOrService;
        const { os, ...rest } = input;
        const svc: DockerService = structuredClone(rest);
        if (os !== undefined) svc.os = linuxOs(os);
        this.spec.services = { ...this.spec.services, [name]: svc };
        return this;
    }

    network(key: string, network: DockerNetwork = {}): this {
        this.spec.networks = { ...this.spec.networks, [key]: network };
        return this;
    }

    volume(key: string, volume: DockerVolume = {}): this {
        this.spec.volumes = { ...this.spec.volumes, [key]: volume };
        return this;
    }

    removeOrphans(on = true): this {
        this.spec.remove_orphans = on;
        return this;
    }
}

/** Wrap a plain config (from a `.jsonc` file, or the functional API) as a deployment. */
export function deployment<C extends Config>(config: C): Deployment<C> {
    return new Wrapped(config);
}

class Wrapped<C extends Config> extends Deployment<C> {
    constructor(config: C) {
        super(structuredClone(config));
    }
}

// ---------------------------------------------------------------------------
// Fleet
// ---------------------------------------------------------------------------

/** Many deployments, run together. Runs never reject: check each outcome's `ok`. */
export class Fleet {
    readonly #members: Deployment[] = [];

    constructor(...members: Deployment[]) {
        this.#members.push(...members);
    }

    add(...members: Deployment[]): this {
        this.#members.push(...members);
        return this;
    }

    get members(): readonly Deployment[] {
        return this.#members;
    }

    get size(): number {
        return this.#members.length;
    }

    /** Validate every member; throws the first `JadeError`. */
    validate(options: ValidateOptions = {}): Validation[] {
        return this.#members.map((m) => m.validate(options));
    }

    plan(options: BatchOptions = {}): Promise<Outcome<Deployment>[]> {
        return runBatch(
            this.#members,
            (m) => m.toConfig(),
            (m, _c, o) => m.plan(o),
            options,
        );
    }

    apply(options: BatchOptions = {}): Promise<Outcome<Deployment>[]> {
        return runBatch(
            this.#members,
            (m) => m.toConfig(),
            (m, _c, o) => m.apply(o),
            options,
        );
    }

    destroy(options: BatchOptions & { confirm?: boolean } = {}): Promise<Outcome<Deployment>[]> {
        const { confirm, ...rest } = options;
        return runBatch(
            this.#members,
            (m) => m.toConfig(),
            (m, _c, o) => m.destroy(confirm === undefined ? o : { ...o, confirm }),
            rest,
        );
    }

    [Symbol.iterator](): Iterator<Deployment> {
        return this.#members[Symbol.iterator]();
    }
}

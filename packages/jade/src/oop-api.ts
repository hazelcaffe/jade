// The object-oriented API: a machine, VM, container or Docker project is an
// object. Say what it should look like, then apply it.
//
//   import { Host } from "@jade-iac/sdk/oop";
//
//   const web = new Host("root@192.168.0.10");
//   console.log(await web.run("uptime"));
//   await web.install("nginx").service("nginx").apply();

import { type DockerInput, type PveInput, ssh } from "./builders.js";
import { dockerProject, type LxcInput, pveLxc, pveVm, type VmInput } from "./configs.js";
import {
    type BatchOptions,
    type CallOptions,
    type CommandOptions,
    type DestroyOptions,
    defaultJade,
    labelOf,
    type Outcome,
    type Report,
    type RunOptions,
    runBatch,
    type ValidateOptions,
    type Validation,
} from "./engine.js";
import { append, type DeepPartial, merge } from "./merge.js";
import { type LinuxSetup, type ServiceInput, toOs, type WindowsSetup } from "./setup.js";
import type {
    Config,
    DockerConfig,
    DockerNetwork,
    DockerVolume,
    File,
    HostConfig,
    HostConnection,
    LinuxExec,
    LinuxUser,
    Lxc,
    LxcGuestConnection,
    Os,
    PveLxcConfig,
    PveVmConfig,
    Service,
    SshConnection,
    Vm,
    VmGuestConnection,
    WindowsExec,
    WindowsUser,
} from "./spec.js";

// ---------------------------------------------------------------------------
// Deployments
// ---------------------------------------------------------------------------

/** Something Jade can deploy. */
export abstract class Deployment<C extends Config = Config> {
    protected spec: C;

    protected constructor(spec: C) {
        this.spec = structuredClone(spec);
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

    /** Check the config without connecting anywhere. Throws `JadeError` with `diagnostics`. */
    validate(options: ValidateOptions = {}): Validation {
        return defaultJade().validate(this.spec, options);
    }

    /** The config with references expanded and defaults filled in. Contains secrets. */
    resolve(options: CallOptions = {}): C {
        return defaultJade().resolve(this.spec, options) as C;
    }

    /** Show what `apply` would change, without changing anything. */
    plan(options: RunOptions = {}): Promise<Report> {
        return defaultJade().plan(this.spec, options);
    }

    /** Make it so. */
    apply(options: RunOptions = {}): Promise<Report> {
        return defaultJade().apply(this.spec, options);
    }

    /** Delete it. Only reports what it would delete without `confirm: true`. */
    destroy(options: DestroyOptions = {}): Promise<Report> {
        return defaultJade().destroy(this.spec, options);
    }
}

/** A deployment with an operating system to set up. Every method adds to what is already there. */
export abstract class Machine<C extends HostConfig | PveVmConfig | PveLxcConfig> extends Deployment<C> {
    /** Add a Linux setup, such as a baseline shared between machines. */
    linux(setup: LinuxSetup = {}): this {
        return this.add({ family: "linux", ...setup });
    }

    hostname(name: string): this {
        return this.add({ hostname: name });
    }

    timezone(tz: string): this {
        return this.add({ timezone: tz });
    }

    install(...packages: string[]): this {
        return this.add({ install: packages });
    }

    uninstall(...packages: string[]): this {
        return this.add({ remove: packages });
    }

    /** Upgrade every package on each apply. */
    upgrade(on = true): this {
        return this.add({ upgrade: on });
    }

    group(...names: string[]): this {
        return this.add({ groups: names });
    }

    user(name: string, user: LinuxUser | WindowsUser = {}): this {
        return this.add({ users: { [name]: user } } as LinuxSetup);
    }

    /** A file with this text, or with more options. */
    file(path: string, content: string | Omit<File, "path">): this {
        return this.add({ files: { [path]: content } });
    }

    directory(path: string, options: Omit<File, "path" | "type" | "content" | "source"> = {}): this {
        return this.file(path, { type: "directory", ...options });
    }

    /** A service: started and enabled unless told otherwise. */
    service(name: string, service?: Service): this {
        return this.add({ services: service ? { [name]: service } : [name] });
    }

    /** Commands to run on apply, after everything else. */
    exec(...commands: (LinuxExec | WindowsExec)[]): this {
        return this.add({ exec: commands } as LinuxSetup);
    }

    protected add(setup: LinuxSetup | WindowsSetup): this {
        const current: Os = this.spec.os ?? { family: "linux" };
        this.spec.os = structuredClone(append(current, toOs(setup, current.family)));
        return this;
    }
}

/** A machine that already exists. */
export class Host extends Machine<HostConfig> {
    /**
     * `"user@host"` connects over SSH; pass `winrm(...)`, `local()` or
     * `container(...)` for anything else.
     */
    constructor(target: string, options?: Omit<SshConnection, "type" | "host">);
    constructor(connection: HostConnection);
    constructor(target: string | HostConnection, options: Omit<SshConnection, "type" | "host"> = {}) {
        const connection = typeof target === "string" ? ssh(target, options) : target;
        const family = connection.type === "winrm" ? "windows" : "linux";
        super({ jade: 1, kind: "host", connection, os: { family } });
    }

    /** Add a Windows setup. */
    windows(setup: WindowsSetup = {}): this {
        return this.add({ family: "windows", ...setup });
    }

    /** Run a command now and return what it printed. Throws a `JadeError` if it fails. */
    run(command: string, options: CommandOptions = {}): Promise<string> {
        return defaultJade().run(this.spec.connection, command, { family: this.spec.os.family, ...options });
    }
}

/** A Proxmox VE virtual machine. */
export class PveVm extends Machine<PveVmConfig> {
    constructor(pve: PveInput, vm: VmInput) {
        super(pveVm(pve, vm));
    }

    /** Change VM settings. Arrays are replaced. */
    set(patch: DeepPartial<Vm>): this {
        this.spec.vm = merge(this.spec.vm, patch);
        return this;
    }

    /** Add a Windows setup. */
    windows(setup: WindowsSetup = {}): this {
        return this.add({ family: "windows", ...setup });
    }

    /** How to reach the OS inside. Default: the QEMU guest agent. */
    via(connection: VmGuestConnection): this {
        this.spec.connection = connection;
        return this;
    }
}

/** A Proxmox VE LXC container. */
export class PveLxc extends Machine<PveLxcConfig> {
    constructor(pve: PveInput, lxc: LxcInput) {
        super(pveLxc(pve, lxc));
    }

    /** Change container settings. Arrays are replaced. */
    set(patch: DeepPartial<Lxc>): this {
        this.spec.lxc = merge(this.spec.lxc, patch);
        return this;
    }

    /** How to reach the OS inside. Default: `pct exec`, when Proxmox is reached with `ssh(...)`. */
    via(connection: LxcGuestConnection): this {
        this.spec.connection = connection;
        return this;
    }
}

/** A set of Docker containers, like a Compose file. */
export class DockerProject extends Deployment<DockerConfig> {
    /** Runs on this machine; pass `ssh(...)` for another one. */
    constructor(project: string, docker?: DockerInput) {
        super(dockerProject(project, {}, docker ? { docker } : {}));
    }

    /** Add or replace a service. */
    service(name: string, service: string | ServiceInput): this {
        const { services, volumes } = dockerProject(this.spec.project, { [name]: service });
        this.spec.services = { ...this.spec.services, ...structuredClone(services) };
        if (volumes) this.spec.volumes = { ...volumes, ...this.spec.volumes };
        return this;
    }

    network(name: string, network: DockerNetwork = {}): this {
        this.spec.networks = { ...this.spec.networks, [name]: network };
        return this;
    }

    /** Settings for a named volume. Volumes written as `"name:/path"` need no declaration. */
    volume(name: string, volume: DockerVolume = {}): this {
        this.spec.volumes = { ...this.spec.volumes, [name]: volume };
        return this;
    }
}

// ---------------------------------------------------------------------------
// Fleet
// ---------------------------------------------------------------------------

/** Many deployments, run together. Runs never reject: check each outcome's `ok`. */
export class Fleet {
    readonly #members: Deployment[];

    constructor(...members: Deployment[]) {
        this.#members = members;
    }

    add(...members: Deployment[]): this {
        this.#members.push(...members);
        return this;
    }

    get members(): readonly Deployment[] {
        return this.#members;
    }

    /** Validate every member; throws the first `JadeError`. */
    validate(options: ValidateOptions = {}): Validation[] {
        return this.#members.map((m) => m.validate(options));
    }

    plan(options: BatchOptions = {}): Promise<Outcome<Deployment>[]> {
        return this.#each((m, o) => m.plan(o), options);
    }

    apply(options: BatchOptions = {}): Promise<Outcome<Deployment>[]> {
        return this.#each((m, o) => m.apply(o), options);
    }

    destroy(options: BatchOptions & { confirm?: boolean } = {}): Promise<Outcome<Deployment>[]> {
        const { confirm = false, ...rest } = options;
        return this.#each((m, o) => m.destroy({ ...o, confirm }), rest);
    }

    #each(run: (m: Deployment, o: RunOptions) => Promise<Report>, options: BatchOptions) {
        return runBatch(
            this.#members,
            (m) => m.toConfig(),
            (m, _config, o) => run(m, o),
            options,
        );
    }
}

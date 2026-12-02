// Loading libjade (the Rust engine) through koffi.

import { existsSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import koffi from "koffi";

const here = dirname(fileURLToPath(import.meta.url));

function libraryFileName(): string {
    switch (process.platform) {
        case "win32":
            return "jade.dll";
        case "darwin":
            return "libjade.dylib";
        default:
            return "libjade.so";
    }
}

/** Where Jade looks for the native library, in order. */
export function libraryCandidates(explicit?: string): string[] {
    const name = libraryFileName();
    const pkgRoot = resolve(here, "..");
    const repoRoot = resolve(pkgRoot, "../..");
    const list: string[] = [];
    if (explicit) list.push(explicit);
    if (process.env.JADE_LIBRARY) list.push(process.env.JADE_LIBRARY);
    list.push(join(pkgRoot, "native", `${process.platform}-${process.arch}`, name), join(pkgRoot, "native", name));
    // Inside the Jade repository, during development: the newer of the two builds.
    const builds = [join(repoRoot, "target", "release", name), join(repoRoot, "target", "debug", name)];
    builds.sort((a, b) => modified(b) - modified(a));
    list.push(...builds);
    return list;
}

function modified(path: string): number {
    try {
        return statSync(path).mtimeMs;
    } catch {
        return 0;
    }
}

export interface NativeBinding {
    readonly path: string;
    version(): string;
    callSync(request: string): string;
    call(request: string, onEvent?: (eventJson: string) => void): Promise<string>;
}

let cached: Map<string, NativeBinding> | undefined;

export function loadNative(explicit?: string): NativeBinding {
    const candidates = libraryCandidates(explicit);
    const path = candidates.find((p) => existsSync(p));
    if (!path) {
        throw new Error(
            `Jade's native library was not found. Looked in:\n  ${candidates.join("\n  ")}\n` +
                "Build it with `cargo build --release -p jade-ffi`, or set JADE_LIBRARY.",
        );
    }
    cached ??= new Map();
    const hit = cached.get(path);
    if (hit) return hit;

    const lib = koffi.load(path);
    const free = lib.func("void jade_string_free(void *s)");
    // A heap string Jade returns: koffi decodes it, then frees it with jade_string_free.
    const JadeString = koffi.disposable("JadeString", "str", free);
    const EventCallback = koffi.proto("void JadeEventCallback(const char *event, void *user)");
    const jadeVersion = lib.func("const char *jade_version()");
    const jadeCall = lib.func("jade_call", JadeString, ["str"]);
    const jadeCallWithEvents = lib.func("jade_call_with_events", JadeString, [
        "str",
        koffi.pointer(EventCallback),
        "void *",
    ]);

    const binding: NativeBinding = {
        path,
        version: () => jadeVersion() as string,
        callSync: (request) => jadeCall(request) as string,
        call: (request, onEvent) =>
            new Promise<string>((resolvePromise, reject) => {
                // Runs on a worker thread so long applies don't block the event loop.
                if (!onEvent) {
                    jadeCall.async(request, (err: unknown, res: string) => (err ? reject(err) : resolvePromise(res)));
                    return;
                }
                const cb = koffi.register((event: string) => {
                    try {
                        onEvent(event);
                    } catch {
                        // A throwing listener must not break the engine.
                    }
                }, koffi.pointer(EventCallback));
                jadeCallWithEvents.async(request, cb, null, (err: unknown, res: string) => {
                    koffi.unregister(cb);
                    if (err) reject(err);
                    else resolvePromise(res);
                });
            }),
    };
    cached.set(path, binding);
    return binding;
}

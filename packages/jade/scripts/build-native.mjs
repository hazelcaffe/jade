// Build libjade with cargo and copy it into native/<platform>-<arch>/.
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const pkg = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const repo = resolve(pkg, "../..");
const name = process.platform === "win32" ? "jade.dll" : process.platform === "darwin" ? "libjade.dylib" : "libjade.so";

execFileSync("cargo", ["build", "--release", "-p", "jade-ffi"], { cwd: repo, stdio: "inherit" });

const dest = join(pkg, "native", `${process.platform}-${process.arch}`);
mkdirSync(dest, { recursive: true });
copyFileSync(join(repo, "target", "release", name), join(dest, name));
mkdirSync(join(pkg, "schema"), { recursive: true });
copyFileSync(join(repo, "schema", "jade.schema.json"), join(pkg, "schema", "jade.schema.json"));
console.log(`copied ${name} to ${dest}`);

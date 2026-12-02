// A Docker stack, written both ways. Runs on the local Docker engine:
//
//   node examples/ts/docker.ts plan
//   node examples/ts/docker.ts apply
//   node examples/ts/docker.ts destroy

import { DockerProject, dockerProject, service } from "@jade-iac/sdk";

// Object-oriented: build it up with methods.
const stack = new DockerProject("hello")
    .network("backend", { internal: true })
    .volume("redis")
    .service("redis", "redis:7-alpine", {
        command: ["redis-server", "--appendonly", "yes"],
        networks: ["backend"],
        volumes: [{ type: "volume", source: "redis", target: "/data" }],
    })
    .service("web", "nginx:1.27-alpine", {
        depends_on: ["redis"],
        networks: ["default", "backend"],
        ports: [{ container: 80, host: 8080, ip: "127.0.0.1" }],
        // Applied inside the container with `docker exec`.
        os: (os) => os.file("/usr/share/nginx/html/index.html", "<h1>Hello from Jade</h1>\n"),
    });

// Functional: the same thing as one value.
const same = dockerProject(
    "hello",
    {
        redis: service("redis:7-alpine", {
            command: ["redis-server", "--appendonly", "yes"],
            networks: ["backend"],
            volumes: [{ type: "volume", source: "redis", target: "/data" }],
        }),
        web: service("nginx:1.27-alpine", {
            depends_on: ["redis"],
            networks: ["default", "backend"],
            ports: [{ container: 80, host: 8080, ip: "127.0.0.1" }],
            os: {
                family: "linux",
                files: [{ path: "/usr/share/nginx/html/index.html", content: "<h1>Hello from Jade</h1>\n" }],
            },
        }),
    },
    { networks: { backend: { internal: true } }, volumes: { redis: {} } },
);
console.assert(JSON.stringify(stack.toConfig()) === JSON.stringify(same), "both styles build the same config");

const mode = process.argv[2] ?? "plan";
const report =
    mode === "apply"
        ? await stack.apply({
              onEvent: (e) => e.type === "action" && console.log(`${e.action.status} ${e.action.resource}`),
          })
        : mode === "destroy"
          ? await stack.destroy({ confirm: true })
          : await stack.plan();
for (const a of report.actions) {
    console.log(`${a.status.padEnd(9)} ${a.op.padEnd(8)} ${a.resource}`);
    for (const c of a.changes ?? []) console.log(`          ${c.key}: ${c.from ?? "∅"} → ${c.to ?? "∅"}`);
}

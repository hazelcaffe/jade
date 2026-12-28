// A Docker stack on this machine, written both ways.
//
//   node examples/ts/docker.ts plan
//   node examples/ts/docker.ts apply
//   node examples/ts/docker.ts destroy

import { DockerProject, dockerProject } from "@jade-iac/sdk";

const page = { "/usr/share/nginx/html/index.html": "<h1>Hello from Jade</h1>\n" };

// With objects.
const stack = new DockerProject("hello")
    .network("backend", { internal: true })
    .service("redis", {
        image: "redis:7-alpine",
        command: ["redis-server", "--appendonly", "yes"],
        networks: ["backend"],
        volumes: ["redis:/data"],
    })
    .service("web", {
        image: "nginx:1.27-alpine",
        depends_on: ["redis"],
        networks: ["default", "backend"],
        ports: ["127.0.0.1:8080:80"],
        os: { files: page },
    });

// The same thing as one value, for `plan(same)` and `apply(same)`.
export const same = dockerProject(
    "hello",
    {
        redis: {
            image: "redis:7-alpine",
            command: ["redis-server", "--appendonly", "yes"],
            networks: ["backend"],
            volumes: ["redis:/data"],
        },
        web: {
            image: "nginx:1.27-alpine",
            depends_on: ["redis"],
            networks: ["default", "backend"],
            ports: ["127.0.0.1:8080:80"],
            os: { files: page },
        },
    },
    { networks: { backend: { internal: true } } },
);

const mode = process.argv[2] ?? "plan";
if (mode === "apply") await stack.apply({ log: true });
else if (mode === "destroy") await stack.destroy({ confirm: true, log: true });
else await stack.plan({ log: true });

// @jade-iac/sdk: set up machines, VMs and containers from code, run by the Jade engine (Rust).
//
//   import { apply, run, ssh } from "@jade-iac/sdk";
//
//   const web = ssh("root@192.168.0.10");
//   console.log(await run(web, "uptime"));
//   await apply(web, { install: ["nginx"], services: ["nginx"] });
//
// The same with objects: `new Host("root@192.168.0.10")`. This entry has both
// styles; `@jade-iac/sdk/functional` and `@jade-iac/sdk/oop` have one each.

export * from "./functional.js";
export * from "./oop-api.js";

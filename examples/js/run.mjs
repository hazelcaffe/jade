// @ts-check
// Run commands on a machine and use what they print.
//
//   node examples/js/run.mjs                 # this machine
//   node examples/js/run.mjs root@my-server  # over SSH

import { local, run, ssh } from "@jade-iac/sdk";

const target = process.argv[2];
const machine = target ? ssh(target) : local();

console.log(await run(machine, "uname -a"));

const users = (await run(machine, "cut -d: -f1 /etc/passwd")).split("\n");
console.log(`${users.length} users, starting with ${users[0]}`);

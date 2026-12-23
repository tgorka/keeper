#!/usr/bin/env node
// keeper's MCP server as the agent program starts it, with a copy of every line both ways in
// `~/logs/door.jsonl`: `[">", request]` to `keeper-cli mcp`, `["<", answer]` from it. It changes
// nothing on the way, so what is not in the file never reached keeper.
import { spawn } from "node:child_process";
import { appendFileSync } from "node:fs";
import { createInterface } from "node:readline";

const LOG = `${process.env.HOME}/logs/door.jsonl`;
const door = spawn(`${process.env.HOME}/bin/keeper-cli`, ["mcp"], {
  stdio: ["pipe", "pipe", "inherit"],
});
const copy = (from, to, way) => {
  createInterface({ input: from }).on("line", (line) => {
    appendFileSync(LOG, `${JSON.stringify([way, JSON.parse(line)])}\n`);
    to.write(`${line}\n`);
  });
};
copy(process.stdin, door.stdin, ">");
copy(door.stdout, process.stdout, "<");
process.stdin.on("end", () => door.stdin.end());
door.on("exit", (code) => process.exit(code ?? 1));
for (const signal of ["SIGTERM", "SIGINT"]) process.on(signal, () => door.kill(signal));

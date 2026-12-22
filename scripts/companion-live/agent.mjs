#!/usr/bin/env node
// A stand-in for a provider's agent in the companion window's live test: speaks
// ACP on standard input and output, contacts no model and no network, and says
// back what it was told after `SAY:`.
import readline from "node:readline";

const send = (message) =>
  process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);
let sessions = 0;

readline.createInterface({ input: process.stdin }).on("line", (line) => {
  if (line.trim() === "") return;
  const { id, method, params } = JSON.parse(line);
  if (method === "initialize") {
    const agentInfo = { name: "echo", version: "1.0.0" };
    send({ id, result: { protocolVersion: 1, agentCapabilities: {}, authMethods: [], agentInfo } });
  } else if (method === "session/new") {
    const models = { currentModelId: "echo", availableModels: [{ modelId: "echo", name: "Echo" }] };
    sessions += 1;
    send({ id, result: { sessionId: `echo-${process.pid}-${sessions}`, models } });
  } else if (method === "session/prompt") {
    const told = params.prompt.map((block) => (block.type === "text" ? block.text : "")).join("\n");
    const text = /SAY:\s*([\s\S]*?)\s*<\/user_request>/.exec(told)?.[1] ?? "Nothing to say.";
    const update = { sessionUpdate: "agent_message_chunk", content: { type: "text", text } };
    send({ method: "session/update", params: { sessionId: params.sessionId, update } });
    send({ id, result: { stopReason: "end_turn" } });
  } else if (id !== undefined && method !== undefined) {
    send({ id, error: { code: -32601, message: `no ${method}` } });
  }
});
process.stdin.on("end", () => process.exit(0));

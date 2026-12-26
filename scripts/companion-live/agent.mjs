#!/usr/bin/env node
// A stand-in for a provider's agent in the companion window's live test: speaks
// ACP on standard input and output, contacts no model and no network, and says
// back what it was told after `SAY:`, goes on saying something for as many seconds
// as `STREAM:` names, asks the person for leave as many seconds after `ASK:`, or a
// question after `QUESTION:`, or, after `BOTH:`, a question that many seconds later and
// leave 4 seconds after it, neither waiting for the other.
import readline from "node:readline";

const send = (message) =>
  process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);
let sessions = 0;
const say = (sessionId, text) => {
  const update = { sessionUpdate: "agent_message_chunk", content: { type: "text", text } };
  send({ method: "session/update", params: { sessionId, update } });
};
let asked = 0;
const waiting = new Map();
const ask = async (id, sessionId, seconds, ends = true) => {
  await new Promise((resolve) => setTimeout(resolve, seconds * 1000));
  const command = "ls the-garden";
  const toolCall = { toolCallId: `tool-${id}`, title: command, kind: "execute", status: "pending" };
  toolCall.rawInput = { command };
  send({
    method: "session/update",
    params: { sessionId, update: { sessionUpdate: "tool_call", ...toolCall } },
  });
  asked += 1;
  const options = [
    { optionId: "allow", name: "Allow once", kind: "allow_once" },
    { optionId: "reject", name: "Reject", kind: "reject_once" },
  ];
  const mine = `ask-${asked}`;
  send({
    id: mine,
    method: "session/request_permission",
    params: { sessionId, toolCall, options },
  });
  const answer = await new Promise((resolve) => waiting.set(mine, resolve));
  say(sessionId, `The person said: ${answer?.outcome?.optionId ?? "nothing"}.`);
  if (ends) send({ id, result: { stopReason: "end_turn" } });
};
const question = async (id, sessionId, seconds, ends = true) => {
  await new Promise((resolve) => setTimeout(resolve, seconds * 1000));
  asked += 1;
  const mine = `ask-${asked}`;
  const colour = { type: "string", title: "Colour", enum: ["green", "white"] };
  const requestedSchema = { type: "object", properties: { colour }, required: ["colour"] };
  const message = "Which colour for the north side?";
  send({
    id: mine,
    method: "elicitation/create",
    params: { sessionId, mode: "form", message, requestedSchema },
  });
  const answer = await new Promise((resolve) => waiting.set(mine, resolve));
  say(sessionId, `The person said: ${answer?.content?.colour ?? "nothing"}.`);
  if (ends) send({ id, result: { stopReason: "end_turn" } });
};
const stream = async (id, sessionId, seconds) => {
  const until = Date.now() + seconds * 1000;
  for (let part = 1; Date.now() < until; part++) {
    say(sessionId, `Part ${part}: the river goes on, and so does the answer. `);
    if (part % 12 === 0) say(sessionId, "\n\n");
    await new Promise((resolve) => setTimeout(resolve, 150));
  }
  send({ id, result: { stopReason: "end_turn" } });
};

readline.createInterface({ input: process.stdin }).on("line", (line) => {
  if (line.trim() === "") return;
  const { id, method, params, result } = JSON.parse(line);
  if (method === undefined) {
    waiting.get(id)?.(result);
    waiting.delete(id);
    return;
  }
  if (method === "initialize") {
    const agentInfo = { name: "echo", version: "1.0.0" };
    send({ id, result: { protocolVersion: 1, agentCapabilities: {}, authMethods: [], agentInfo } });
  } else if (method === "session/new") {
    const models = { currentModelId: "echo", availableModels: [{ modelId: "echo", name: "Echo" }] };
    sessions += 1;
    send({ id, result: { sessionId: `echo-${process.pid}-${sessions}`, models } });
  } else if (method === "session/prompt") {
    const told = params.prompt.map((block) => (block.type === "text" ? block.text : "")).join("\n");
    const seconds = /STREAM:\s*(\d+)/.exec(told)?.[1];
    if (seconds !== undefined) {
      void stream(id, params.sessionId, Number(seconds));
      return;
    }
    const patience = /ASK:\s*(\d+)/.exec(told)?.[1];
    if (patience !== undefined) {
      void ask(id, params.sessionId, Number(patience));
      return;
    }
    const both = /BOTH:\s*(\d+)/.exec(told)?.[1];
    if (both !== undefined) {
      const at = Number(both);
      const asks = [
        question(id, params.sessionId, at, false),
        ask(id, params.sessionId, at + 4, false),
      ];
      void Promise.all(asks).then(() => send({ id, result: { stopReason: "end_turn" } }));
      return;
    }
    const thinks = /QUESTION:\s*(\d+)/.exec(told)?.[1];
    if (thinks !== undefined) {
      void question(id, params.sessionId, Number(thinks));
      return;
    }
    const text = /SAY:\s*([\s\S]*?)\s*<\/user_request>/.exec(told)?.[1] ?? "Nothing to say.";
    say(params.sessionId, text);
    send({ id, result: { stopReason: "end_turn" } });
  } else if (id !== undefined && method !== undefined) {
    send({ id, error: { code: -32601, message: `no ${method}` } });
  }
});
process.stdin.on("end", () => process.exit(0));

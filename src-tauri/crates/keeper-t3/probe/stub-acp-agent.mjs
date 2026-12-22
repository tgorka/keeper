#!/usr/bin/env node
// A stand-in for a provider CLI: speaks ACP v1 on stdio, contacts no model and no network.
// The first of these words in what the person wrote now chooses the outcome, else in what was said
// before (a run a crash cut off goes on as it was): ASK, INPUT, FAIL, HANG, SLOW, LATE (works for a
// while, then asks as INPUT does), SAY (says back what follows it), or none of them.
import readline from "node:readline";

const send = (message) =>
  process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

let sessions = 0;
let calls = 0;
const waiting = new Map(); // our requests to the client, by id
const cancels = new Map(); // sessionId -> cancel callback

const ask = (method, params) => {
  const id = `stub-${++calls}`;
  send({ id, method, params });
  return new Promise((resolve) => waiting.set(id, resolve));
};

const say = (sessionId, text) =>
  send({
    method: "session/update",
    params: {
      sessionId,
      update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } },
    },
  });

/**
 * What the person wrote now. T3 wraps it in `<user_request>`, and for a new session of an old
 * conversation puts what was said before in front of it.
 */
function newest(text) {
  const asked = /<user_request>([\s\S]*?)<\/user_request>/.exec(text)?.[1] ?? text;
  const last = asked.lastIndexOf("\nUser message:\n");
  return asked.slice(last === -1 ? 0 : last + "\nUser message:\n".length).trim();
}

async function prompt(id, { sessionId, prompt: blocks }) {
  const whole = blocks.map((block) => (block.type === "text" ? block.text : "")).join("\n");
  const text = newest(whole);
  const words = /\b(ASK|INPUT|FAIL|HANG|SLOW|LATE|SAY)\b/;
  const word = (words.exec(text) ?? words.exec(whole))?.[1];
  let cancelled = false;
  const cancel = new Promise((resolve) =>
    cancels.set(sessionId, () => {
      cancelled = true;
      resolve();
    }),
  );
  if (word === "FAIL") {
    send({ id, error: { code: -32603, message: "stub agent was told to fail" } });
    return;
  }
  if (word === "HANG") {
    say(sessionId, "Working until stopped.");
    await cancel;
  } else if (word === "SLOW") {
    for (let part = 1; part <= 6 && !cancelled; part++) {
      say(sessionId, `Part ${part} of the answer.\n\n`);
      await Promise.race([sleep(400), cancel]);
    }
  } else if (word === "ASK") {
    const toolCall = {
      toolCallId: `tool-${id}`,
      title: "`ls`",
      kind: "execute",
      status: "pending",
      rawInput: { command: "ls" },
    };
    send({
      method: "session/update",
      params: { sessionId, update: { sessionUpdate: "tool_call", ...toolCall } },
    });
    const answer = await Promise.race([
      ask("session/request_permission", {
        sessionId,
        toolCall,
        options: [
          { optionId: "allow", name: "Allow once", kind: "allow_once" },
          { optionId: "reject", name: "Reject", kind: "reject_once" },
        ],
      }),
      cancel,
    ]);
    send({
      method: "session/update",
      params: {
        sessionId,
        update: {
          sessionUpdate: "tool_call_update",
          toolCallId: toolCall.toolCallId,
          status: "completed",
        },
      },
    });
    say(sessionId, `permission: ${JSON.stringify(answer?.outcome ?? null)}`);
  } else if (word === "SAY") {
    say(sessionId, /\bSAY\b:?\s*([\s\S]*)$/.exec(text)?.[1] ?? "");
  } else if (word === "INPUT" || word === "LATE") {
    if (word === "LATE") {
      say(sessionId, "Let me look first.\n\n");
      await Promise.race([sleep(1_500), cancel]);
    }
    const answer = await Promise.race([
      ask("elicitation/create", {
        sessionId,
        mode: "form",
        message: "Which colour?",
        requestedSchema: {
          type: "object",
          properties: { colour: { type: "string", title: "Colour", enum: ["red", "blue"] } },
          required: ["colour"],
        },
      }),
      cancel,
    ]);
    say(sessionId, `answer: ${JSON.stringify(answer ?? null)}`);
  } else {
    say(sessionId, "Hello from the stub agent.");
  }
  cancels.delete(sessionId);
  send({ id, result: { stopReason: cancelled ? "cancelled" : "end_turn" } });
}

readline.createInterface({ input: process.stdin }).on("line", (line) => {
  if (line.trim() === "") return;
  const { id, method, params, result, error } = JSON.parse(line);
  if (method === undefined) {
    waiting.get(id)?.(result ?? { error });
    waiting.delete(id);
    return;
  }
  switch (method) {
    case "initialize":
      send({
        id,
        result: {
          protocolVersion: 1,
          agentCapabilities: { loadSession: false },
          authMethods: [],
          agentInfo: { name: "stub-agent", version: "1.0.0" },
        },
      });
      return;
    case "session/new":
      send({
        id,
        result: {
          sessionId: `stub-session-${process.pid}-${++sessions}`,
          models: {
            currentModelId: "stub-model",
            availableModels: [{ modelId: "stub-model", name: "Stub model" }],
          },
        },
      });
      return;
    case "session/prompt":
      void prompt(id, params);
      return;
    case "session/cancel":
      cancels.get(params.sessionId)?.();
      return;
    default:
      if (id !== undefined) send({ id, error: { code: -32601, message: `no ${method}` } });
  }
});
process.stdin.on("end", () => process.exit(0));

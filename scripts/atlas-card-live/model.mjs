#!/usr/bin/env node
// A stand-in for the model behind a real agent program, on loopback: it thinks nothing and does what
// `~/plan.json` says, a list of `{when, show, reply}`. A message that holds `when` is answered with
// one call of `show_atlas` for the links `show`, and the call's result with the text `reply`; with no
// `show`, the message is answered with `reply` at once.
//
// It speaks what each program documents for a server of one's own: the Messages API for Claude Code
// (`ANTHROPIC_BASE_URL`) and the Responses API for Codex (`model_providers`). Every request is kept
// in `~/logs/model.jsonl`, so the run can say what the program sent its model.
import { appendFileSync, readFileSync } from "node:fs";
import { createServer } from "node:http";

const HOME = process.env.HOME;
const plan = () => JSON.parse(readFileSync(`${HOME}/plan.json`, "utf8"));
let made = 0;
const id = (kind) => `${kind}_${String(++made).padStart(8, "0")}`;

/**
 * The step of the plan that the newest of `texts` asks for, and that text's place among them. Another
 * text is the program's own question beside the conversation, such as what the person may write next.
 */
function stepFor(texts) {
  const at = texts.findLastIndex((text) => text !== "");
  return { at, step: plan().findLast(({ when }) => texts[at]?.includes(when)) };
}

const events = (response, list) => {
  response.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-store" });
  for (const event of list) {
    response.write(`event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`);
  }
  response.end();
};

/** The names of the tools the program offers, each with its namespace where it has one. */
const offered = (tools) =>
  (tools ?? []).flatMap((tool) =>
    Array.isArray(tool.tools)
      ? tool.tools.map(({ name }) => ({ name, namespace: tool.name }))
      : [{ name: tool.name ?? tool.type }],
  );
const SHOWS = /\bmcp__\w+__show_atlas\b/;

/**
 * What the plan wants now: a call, `{name, input}`, or a text. `made` are the names of the tools the
 * model called since the message `step` answers, `listed` a text that may name a tool the program
 * keeps back until its `ToolSearch` is asked for it, as Claude Code does.
 */
function next(step, made, tools, listed) {
  const say = { text: step?.reply ?? "Thank you." };
  if (step?.show === undefined || made.some((name) => name.endsWith("show_atlas"))) return say;
  const input = { links: step.show };
  const known = offered(tools).find(({ name }) => name?.endsWith("show_atlas"));
  if (known !== undefined) return { ...known, input };
  const [kept] = SHOWS.exec(listed) ?? [];
  if (kept === undefined) return say;
  return made.includes("ToolSearch")
    ? { name: kept, input }
    : { name: "ToolSearch", input: { query: `select:${kept}`, max_results: 1 } };
}

function messages(body, response) {
  const all = (body.messages ?? []).map(({ role, content }) => ({
    role,
    blocks: typeof content === "string" ? [{ type: "text", text: content }] : (content ?? []),
  }));
  const answers = (blocks) => blocks.some(({ type }) => type === "tool_result");
  const text = ({ role, blocks }) =>
    role === "user" && !answers(blocks) ? blocks.map((block) => block.text ?? "").join("\n") : "";
  const { step, at } = stepFor(all.map(text));
  const made = all
    .slice(at)
    .flatMap(({ role, blocks }) =>
      role === "assistant"
        ? blocks.flatMap(({ type, name }) => (type === "tool_use" ? [name] : []))
        : [],
    );
  const everything = all.flatMap(({ blocks }) => blocks.map((block) => block.text ?? ""));
  const wanted = next(step, made, body.tools, everything.join("\n"));
  const call = wanted.name !== undefined;
  const block = call
    ? { type: "tool_use", id: id("toolu"), name: wanted.name, input: {} }
    : { type: "text", text: "" };
  const delta = call
    ? { type: "input_json_delta", partial_json: JSON.stringify(wanted.input) }
    : { type: "text_delta", text: wanted.text };
  const usage = { input_tokens: 10, output_tokens: 10 };
  const message = { id: id("msg"), type: "message", role: "assistant", model: body.model, usage };
  const stop = { stop_reason: call ? "tool_use" : "end_turn", stop_sequence: null };
  if (body.stream !== true) {
    const whole = call ? { ...block, input: wanted.input } : { ...block, text: wanted.text };
    response.writeHead(200, { "content-type": "application/json" });
    response.end(JSON.stringify({ ...message, content: [whole], ...stop }));
    return;
  }
  const none = { content: [], stop_reason: null, stop_sequence: null };
  events(response, [
    { type: "message_start", message: { ...message, ...none } },
    { type: "content_block_start", index: 0, content_block: block },
    { type: "content_block_delta", index: 0, delta },
    { type: "content_block_stop", index: 0 },
    { type: "message_delta", delta: stop, usage },
    { type: "message_stop" },
  ]);
}

function responses(body, response) {
  const input = Array.isArray(body.input) ? body.input : [];
  const text = (item) =>
    item.type === "message" && item.role === "user"
      ? (item.content ?? []).map((part) => part.text ?? "").join("\n")
      : "";
  const { step, at } = stepFor(input.map(text));
  const made = input
    .slice(at)
    .flatMap(({ type, name }) => (type === "function_call" ? [name] : []));
  const wanted = next(step, made, body.tools, "");
  const { input: args, text: words, ...tool } = wanted;
  const item =
    tool.name !== undefined
      ? {
          ...{ type: "function_call", id: id("fc"), call_id: id("call"), status: "completed" },
          ...{ ...tool, arguments: JSON.stringify(args) },
        }
      : {
          ...{ type: "message", id: id("msg"), role: "assistant", status: "completed" },
          content: [{ type: "output_text", text: words, annotations: [] }],
        };
  const usage = { input_tokens: 10, output_tokens: 10, total_tokens: 20 };
  const answer = { id: id("resp"), object: "response", model: body.model };
  events(response, [
    { type: "response.created", response: { ...answer, status: "in_progress", output: [] } },
    { type: "response.output_item.added", output_index: 0, item },
    { type: "response.output_item.done", output_index: 0, item },
    {
      type: "response.completed",
      response: { ...answer, status: "completed", output: [item], usage },
    },
  ]);
}

const server = createServer((request, response) => {
  const parts = [];
  request.on("data", (part) => parts.push(part));
  request.on("end", () => {
    const path = new URL(request.url, "http://localhost").pathname;
    const text = Buffer.concat(parts).toString("utf8");
    let body = {};
    try {
      body = text === "" ? {} : JSON.parse(text);
    } catch {
      body = { unread: text.slice(0, 200) };
    }
    appendFileSync(
      `${HOME}/logs/model.jsonl`,
      `${JSON.stringify({ method: request.method, path, body })}\n`,
    );
    if (request.method === "POST" && path.endsWith("/messages")) messages(body, response);
    else if (request.method === "POST" && path.endsWith("/responses")) responses(body, response);
    else {
      const known = request.method === "POST" && path.endsWith("/count_tokens");
      const models = request.method === "GET" && path.endsWith("/models");
      response.writeHead(known || models ? 200 : 404, { "content-type": "application/json" });
      response.end(
        JSON.stringify(known ? { input_tokens: 10 } : models ? { data: [], models: [] } : {}),
      );
    }
  });
});
server.listen(Number(process.argv[2]), "127.0.0.1");

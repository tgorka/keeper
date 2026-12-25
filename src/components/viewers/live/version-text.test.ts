/**
 * A version and its text belong together (C6-REQ-14): where the core names a version without the text of it, the page asks
 * for that text and never counts on in another one.
 */
import { ChangeSet } from "@codemirror/state";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import { LiveFileSession } from "./live-session";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

type Bag = Record<string, unknown>;
interface Edit {
  readonly splices: { from: number; to: number; insert: string }[];
  readonly base_version: number;
  readonly client_edit_id: number;
}

let text: string;
let version: number;
let edits: Edit[];
/** Done to an answer before it goes out. */
let spoil: (operation: string, answer: Bag) => Bag;
/** Somebody else writes just before the edit is done. */
let before: (() => void) | null;
let gate: Promise<void> | null;
let tell: (event: Bag) => void;

const about = () => ({
  doc_version: version,
  dirty: true,
  can_undo: false,
  can_redo: false,
  base_revision: "1",
  outbox_pending: 0,
});
const ofPeer = (insert: string) => {
  text = insert + text;
  version += 1;
};

const client = {
  call: async (operation: string, input: Edit) => {
    let answer: Bag = {};
    if (operation === "files.live_checkpoint") {
      answer = { ...about(), checkpointed: true, text, no_eligible_writer: false };
    } else if (operation === "files.live_edit") {
      if (input.base_version < 1) {
        const refused_code = "files_live.resync";
        return { ...about(), accepted: false, text, flushed: false, refused_code };
      }
      edits.push(input);
      before?.();
      before = null;
      // Every edit here is on the newest version, or its answer brings the text.
      for (const { from, to, insert } of input.splices) {
        text = text.slice(0, from) + insert + text.slice(to);
      }
      if (input.splices.length > 0) version += 1;
      const { client_edit_id } = input;
      const rest = { accepted: true, text: null, flushed: true };
      answer = { ...about(), ...rest, last_applied_edit_id: client_edit_id };
    }
    answer = spoil(operation, answer);
    if (operation === "files.live_edit") await gate;
    return answer;
  },
  watch: (_operation: string, _input: unknown, { onEvent }: { onEvent: typeof tell }) => {
    tell = onEvent;
    return { started: Promise.resolve(), stop: () => {} };
  },
  describe: async () => ({}),
} as unknown as CoreClient;

function open(writer: string | undefined, role: "editor" | "reader" = "editor"): LiveFileSession {
  const { session } = LiveFileSession.attach(
    client,
    { server: "s", domain: "d" },
    "e",
    {
      ...about(),
      status: role === "editor" ? "live" : "read_only",
      role,
      live_key: "k",
      text,
      no_eligible_writer: false,
      link_state: "connected",
      peers: [],
    },
    { onState: () => {} },
    { writer },
  );
  if (session === null) throw new Error("not live");
  return session;
}
const type = (session: LiveFileSession, insert: string) => {
  const { length } = session.viewText();
  session.bridge().onEditChange(ChangeSet.of({ from: length, insert }, length));
};
const event = (more: Bag = {}) =>
  tell({
    ...about(),
    kind: "sync",
    text: null,
    role: "editor",
    no_eligible_writer: false,
    link_state: "connected",
    peers: [],
    ...more,
  });
const pass = (ms: number) => vi.advanceTimersByTimeAsync(ms);

beforeEach(() => {
  vi.useFakeTimers();
  [text, version, edits, before, gate] = ["one", 1, [], null, null];
  spoil = (_, answer) => answer;
});
afterEach(() => {
  vi.useRealTimers();
});

const HOSTS = [
  ["an ordinary file", undefined],
  ["a page", "w"],
] as const;

it.each(HOSTS)("asks for the text of a version that is told without it (%s)", async (_, writer) => {
  const session = open(writer);
  ofPeer("far ");
  event();
  await pass(0);
  expect(session.viewText()).toBe("far one");
  type(session, " two");
  await pass(300);
  expect(text).toBe("far one two");
  expect(session.viewText()).toBe(text);
});

it("a reader asks too", async () => {
  const session = open(undefined, "reader");
  ofPeer("far ");
  event({ role: "reader" });
  await pass(0);
  expect(session.viewText()).toBe("far one");
  expect(edits).toEqual([]);
});

it.each(HOSTS)("an answer that skips a version is not counted on (%s)", async (_, writer) => {
  const session = open(writer);
  // At the end of the text, so that the edit itself lands alike.
  before = () => {
    text = `${text} far`;
    version += 1;
  };
  type(session, " two");
  await pass(300);
  expect(session.viewText()).toBe(text);
  type(session, " end");
  await pass(300);
  expect(session.viewText()).toBe(text);
  expect(text.endsWith(" end")).toBe(true);
});

it.each([
  "files_live.resync",
  "files_live.invalid_request",
])("a refusal without the text (%s)", async (refused_code) => {
  const session = open(undefined);
  let once = true;
  before = () => ofPeer("far ");
  spoil = (operation, answer) => {
    if (operation !== "files.live_edit" || !once) return answer;
    once = false;
    text = "far one";
    return { ...answer, accepted: false, refused_code, doc_version: version, text: null };
  };
  type(session, " two");
  await pass(300);
  // Written on after a refusal, it goes with that.
  type(session, "!");
  await pass(300);
  expect(session.viewText()).toBe("far one two!");
  expect(text).toBe("far one two!");
});

it("a checkpoint's answer while an edit of a page is out does not bring that edit in twice", async () => {
  const session = open("w");
  let answerCheckpoint = () => {};
  const held = new Promise<void>((resolve) => {
    answerCheckpoint = resolve;
  });
  const { call } = client;
  let answered: Bag | null = null;
  const slow = vi.spyOn(client, "call").mockImplementation((async (
    operation: string,
    input: never,
  ) => {
    if (operation !== "files.live_checkpoint") {
      return (call as (o: string, i: unknown) => Promise<unknown>)(operation, input);
    }
    await held;
    answered = { ...about(), checkpointed: true, text, no_eligible_writer: false };
    return answered;
  }) as never);
  const saved = session.checkpoint();
  await pass(0);
  let release = () => {};
  gate = new Promise((resolve) => {
    release = resolve;
  });
  type(session, " two");
  await pass(300);
  expect(text).toBe("one two");
  answerCheckpoint();
  await saved;
  release();
  await pass(0);
  expect(session.viewText()).toBe("one two");
  slow.mockRestore();
});

/** What is written while the core still answers a flush goes too, in every live text file (C6-REQ-14). */
import { ChangeSet } from "@codemirror/state";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import { LiveFileSession } from "./live-session";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

interface Edit {
  readonly splices: { from: number; to: number; insert: string }[];
  readonly base_version: number;
  readonly client_edit_id: number;
  readonly flush: boolean;
}

let text: string;
let version: number;
let edits: Edit[];
/** Lets the answer of the oldest call out. */
let answers: (() => void)[];

const client = {
  call: async (operation: string, input: Edit) => {
    if (operation !== "files.live_edit") return {};
    edits.push(input);
    for (const { from, to, insert } of input.splices) {
      text = text.slice(0, from) + insert + text.slice(to);
    }
    if (input.splices.length > 0) version += 1;
    const answer = {
      doc_version: version,
      last_applied_edit_id: input.client_edit_id,
      accepted: true,
      text: null,
      dirty: true,
      can_undo: false,
      can_redo: false,
      flushed: true,
      outbox_pending: 0,
    };
    await new Promise<void>((resolve) => answers.push(resolve));
    return answer;
  },
  watch: () => ({ started: Promise.resolve(), stop: () => {} }),
  describe: async () => ({}),
} as unknown as CoreClient;

function open(writer?: string): LiveFileSession {
  const { session } = LiveFileSession.attach(
    client,
    { server: "s", domain: "d" },
    "e",
    {
      status: "live",
      role: "editor",
      live_key: "k",
      text,
      base_revision: "1",
      dirty: false,
      can_undo: false,
      can_redo: false,
      no_eligible_writer: false,
      link_state: "connected",
      peers: [],
      doc_version: version,
    },
    { onState: () => {} },
    { writer },
  );
  if (session === null) throw new Error("not live");
  return session;
}
const type = (session: LiveFileSession, at: number, insert: string) =>
  session.bridge().onEditChange(ChangeSet.of({ from: at, insert }, session.viewText().length));
const answer = async () => {
  answers.shift()?.();
  await vi.advanceTimersByTimeAsync(0);
};

beforeEach(() => {
  vi.useFakeTimers();
  [text, version, edits, answers] = ["one", 1, [], []];
});
afterEach(() => {
  vi.useRealTimers();
});

it.each([
  ["an ordinary file", undefined],
  ["a page", "w"],
])("sends what was written while an empty flush waits for its answer (%s)", async (_, writer) => {
  const session = open(writer);
  void session.flushNow();
  await vi.advanceTimersByTimeAsync(0);
  expect(edits.map(({ splices }) => splices)).toEqual([[]]);
  type(session, 3, " two");
  // The timer of these letters runs out while the answer is still on its way.
  await vi.advanceTimersByTimeAsync(300);
  expect(edits).toHaveLength(1);
  await answer();
  expect(edits[edits.length - 1]?.splices).toEqual([{ from: 3, to: 3, insert: " two" }]);
  await answer();
  expect(text).toBe("one two");
  expect(session.hasLocalPending()).toBe(false);
});

it("a flush settles only when what was there when it was asked has gone", async () => {
  const session = open();
  void session.flushNow();
  await vi.advanceTimersByTimeAsync(0);
  type(session, 3, " two");
  let settled = false;
  void session.flushNow().then(() => {
    settled = true;
  });
  await answer();
  expect(settled).toBe(false);
  expect(text).toBe("one two");
  while (answers.length > 0) await answer();
  expect(settled).toBe(true);
  expect(edits[edits.length - 1]?.flush).toBe(true);
});

/**
 * Whose edit is where: each window counts its own, whoever else has the file open over the same core, and nothing is said to
 * have left this device that the core did not say so of (review of the journal, F5, F6 and F12).
 */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import { splicesToChangeSet } from "./collab-state";
import { LiveFileSession } from "./live-session";
import type { LiveFileState } from "./types";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

interface Edit {
  readonly client_edit_id: number;
  readonly writer?: string;
  readonly splices: readonly { from: number; to: number; insert: string }[];
}
const ABOUT = { dirty: true, can_undo: true, can_redo: false, message: null, peers: [] };
const LINK = { link_state: "connected", no_eligible_writer: false, base_revision: "1" };

let edits: Edit[];
let answer: (edit: Edit) => unknown;
let tell: (event: object) => void;
let state: LiveFileState;

async function join(writer?: string) {
  const client = {
    call: async (operation: string, input: unknown) => {
      if (operation === "files.live_join") {
        const doc = { text: "note", doc_version: 1, applied: {}, live_key: "alpha/p1" };
        return { ...ABOUT, ...LINK, ...doc, status: "live", role: "editor" };
      }
      if (operation !== "files.live_edit") return {};
      edits.push(input as Edit);
      return answer(input as Edit);
    },
    watch: (_operation: string, _input: unknown, { onEvent }: { onEvent: typeof tell }) => {
      tell = (event) => onEvent({ ...ABOUT, ...LINK, kind: "sync", role: "editor", ...event });
      return { started: Promise.resolve(), stop: () => {} };
    },
  } as unknown as CoreClient;
  const target = { server: "https://hq.example", domain: "alpha" };
  const onState = (next: LiveFileState) => {
    state = next;
  };
  const options = { coalesceMs: 0, ...(writer === undefined ? {} : { writer }) };
  const joined = await LiveFileSession.join(client, target, "p1", null, { onState }, options);
  if (joined.session === null) throw new Error("not live");
  const { session } = joined;
  const put = (insert: string) => {
    const { length } = session.viewText();
    const at = [{ from: length, to: length, insert }];
    session.bridge().onEditChange(splicesToChangeSet(length, at));
  };
  return { session, put };
}
/** What a core answers that took the edit and let it go. */
const taken = (edit: Edit, more: object = {}) => ({
  ...ABOUT,
  accepted: true,
  doc_version: 1 + edits.filter(({ splices }) => splices.length > 0).length,
  applied: { [edit.writer ?? ""]: edit.client_edit_id },
  text: null,
  flushed: true,
  outbox_pending: 0,
  ...more,
});

beforeEach(() => {
  vi.useFakeTimers();
  edits = [];
  answer = taken;
});
afterEach(() => {
  vi.useRealTimers();
});

it("F6: another window's first edit is not this one's, whose answer is lost", async () => {
  let fail: (error: unknown) => void = () => {};
  answer = () => new Promise((_, reject) => (fail = reject));
  const { session, put } = await join();
  put(" LOCAL");
  await vi.advanceTimersByTimeAsync(1);
  // Both count from 1; the core tells what the other one wrote.
  tell({
    doc_version: 2,
    text: "note A",
    last_applied_edit_id: 1,
    applied: { other: 1 },
    outbox_pending: 0,
  });
  fail({ code: "UNAVAILABLE", reason: "unanswered", message: "", retryable: true });
  await vi.advanceTimersByTimeAsync(1);
  expect(session.viewText()).toContain("LOCAL");
  expect(session.hasLocalPending()).toBe(true);
  answer = taken;
  await session.flushNow();
  const [last] = edits.slice(-1);
  expect(last.splices.map(({ insert }) => insert).join("")).toContain("LOCAL");
});

it("F6: its own edit is known by its own number, though the answer is lost", async () => {
  let fail: (error: unknown) => void = () => {};
  answer = () => new Promise((_, reject) => (fail = reject));
  const { session, put } = await join();
  put(" LOCAL");
  await vi.advanceTimersByTimeAsync(1);
  const { writer = "", client_edit_id } = edits[0];
  tell({
    doc_version: 2,
    text: "note LOCAL",
    last_applied_edit_id: 0,
    applied: { [writer]: client_edit_id },
    outbox_pending: 0,
  });
  fail(new Error("lost"));
  await vi.advanceTimersByTimeAsync(1);
  expect(session.viewText()).toBe("note LOCAL");
  expect(session.hasLocalPending()).toBe(false);
});

it.each([
  ["refused", { accepted: false, flushed: false, refused_code: "files_live.not_editor" }],
  ["refused with a code alone", { accepted: undefined, refused_code: "files_live.too_large" }],
  ["not let go", { flushed: true, outbox_pending: 1 }],
])("F5: a flush that is %s has let nothing go", async (_, more) => {
  const { session, put } = await join("w");
  put("s");
  await vi.advanceTimersByTimeAsync(1);
  expect(await session.letGo()).toBe(true);
  answer = (edit) => taken(edit, edit.splices.length === 0 ? more : {});
  expect(await session.letGo()).toBe(false);
});

it("F5: nor has one while the core tells that something waits again", async () => {
  const { session, put } = await join("w");
  put("s");
  await vi.advanceTimersByTimeAsync(1);
  answer = (edit) => {
    tell({ doc_version: 2, text: null, applied: { w: 1 }, outbox_pending: 1 });
    return taken(edit);
  };
  expect(await session.letGo()).toBe(false);
});

it("F12: a host waits a while for an answer, hears at once that it may not write, and keeps no endless list", async () => {
  answer = () => new Promise(() => {});
  const { session, put } = await join("w");
  put("s");
  await vi.advanceTimersByTimeAsync(1);
  for (let version = 2; version < 300; version += 1) {
    tell({ doc_version: version, text: `note${version}`, applied: {}, outbox_pending: 0 });
  }
  tell({ kind: "role_lost", doc_version: 300, text: null, applied: {}, outbox_pending: 0 });
  expect(state.roleLost).toBe(true);
  expect(session.bridge().canWrite).toBe(false);
  await vi.advanceTimersByTimeAsync(10_000);
  expect(state.closed).toBe(true);
  // The bound is the class's own business, and the only way to see that it holds.
  expect((session as unknown as { heldEvents: unknown[] }).heldEvents.length).toBeLessThan(70);
});

it.each([
  ["a host's", "w"],
  ["an ordinary", undefined],
])("an edit on a file that was closed just then ends %s session, and says nothing of the role", async (_, writer) => {
  answer = (edit) =>
    taken(edit, { accepted: false, flushed: false, refused_code: "files_live.not_open" });
  const { session, put } = await join(writer);
  put(" LOCAL");
  await vi.advanceTimersByTimeAsync(1);
  expect(state).toMatchObject({
    closed: true,
    roleLost: false,
    role: "editor",
    refusedPending: false,
  });
  expect(session.viewText()).toBe("note LOCAL");
  expect(session.hasLocalPending()).toBe(true);
});

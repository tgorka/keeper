/**
 * What the core tells while an edit waits for its answer is held and taken after it. Two events held one after the other are
 * two states: the text of the first is not the text of the second's version (found on a real core, OKR-2).
 */
import { expect, it, vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import { splicesToChangeSet } from "./collab-state";
import { LiveFileSession } from "./live-session";

interface Edit {
  readonly base_version: number;
  readonly client_edit_id: number;
  readonly splices: readonly { from: number; to: number; insert: string }[];
}

it("does not take an older event's text for the newest version", async () => {
  const edits: Edit[] = [];
  const answers: ((answer: unknown) => void)[] = [];
  let tell: (event: unknown) => void = () => {};
  const about = { dirty: true, can_undo: true, can_redo: false, message: null };
  const client = {
    call: async (operation: string, input: unknown) => {
      if (operation === "files.live_join") {
        return {
          ...about,
          status: "live",
          role: "editor",
          live_key: "alpha/p1",
          text: "0123456789",
          base_revision: "1",
          no_eligible_writer: false,
          link_state: "connected",
          peers: [],
          doc_version: 1,
          applied: {},
        };
      }
      if (operation !== "files.live_edit") return {};
      edits.push(input as Edit);
      return new Promise((resolve) => answers.push(resolve));
    },
    watch: (_operation: string, _input: unknown, { onEvent }: { onEvent: typeof tell }) => {
      tell = onEvent;
      return { started: Promise.resolve(), stop: () => {} };
    },
  } as unknown as CoreClient;
  const target = { server: "https://hq.example", domain: "alpha" };
  const callbacks = { onState: () => {} };
  const options = { writer: "w", coalesceMs: 0 };
  const { session } = await LiveFileSession.join(client, target, "p1", null, callbacks, options);
  if (session === null) throw new Error("not live");
  const put = (insert: string) => {
    const { length } = session.viewText();
    session.bridge().onEditChange(splicesToChangeSet(length, [{ from: 0, to: 0, insert }]));
  };
  const answer = async (n: number, version: number) => {
    await vi.waitFor(() => expect(answers.length).toBe(n));
    answers[n - 1]({
      ...about,
      doc_version: version,
      accepted: true,
      applied: { w: n },
      text: null,
      flushed: true,
      outbox_pending: 0,
    });
  };
  const event = (version: number, applied: number, text: string | null) =>
    tell({
      ...about,
      kind: "sync",
      doc_version: version,
      applied: { w: applied },
      text,
      base_revision: "1",
      role: "editor",
      no_eligible_writer: false,
      link_state: "connected",
      outbox_pending: 0,
      peers: [],
    });

  put("a");
  await answer(1, 2);
  put("b");
  await vi.waitFor(() => expect(edits.length).toBe(2));
  // The follow stream is behind: the text of version 2, then version 3, whose text the page wrote itself.
  event(2, 1, "a0123456789");
  event(3, 2, null);
  await answer(2, 3);
  await vi.waitFor(() => expect(session.hasLocalPending()).toBe(false));

  expect(session.shadowText()).toBe("ba0123456789");
  expect(session.viewText()).toBe("ba0123456789");
});

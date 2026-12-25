/** Where the others are in a live file, while the text changes around them. */
import { ChangeSet } from "@codemirror/state";
import { expect, it, vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import { LiveFileSession, type RawLiveJoinAnswer } from "./live-session";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const TEXT = "one\ntwo\nthree\n";
const at = TEXT.indexOf("three");
const peer = (anchor: number, updated_at_ms: number) => ({
  actor_id: "ada",
  client_id: "c",
  display_name: "Ada",
  anchor,
  head: anchor + 5,
  updated_at_ms,
});

function open() {
  let version = 1;
  let emit: (event: unknown) => void = () => {};
  const client = {
    call: async (_op: string, input: { client_edit_id?: number }) => {
      version += 1;
      const last_applied_edit_id = input.client_edit_id;
      return { doc_version: version, accepted: true, text: null, last_applied_edit_id };
    },
    watch: (_op: string, _input: unknown, handlers: { onEvent(event: unknown): void }) => {
      emit = handlers.onEvent;
      return { started: Promise.resolve(), stop() {} };
    },
  } as unknown as CoreClient;
  const raw = {
    status: "live",
    role: "editor",
    live_key: "k",
    text: TEXT,
    link_state: "connected",
    peers: [peer(at, 1)],
    doc_version: 1,
  } as unknown as RawLiveJoinAnswer;
  const target = { server: "s", domain: "d" };
  const callbacks = { onState() {} };
  const { session } = LiveFileSession.attach(client, target, "e", raw, callbacks);
  if (session === null) throw new Error("not live");
  /** What Ada's place spans on this screen. */
  const spans = () => {
    const [{ anchor, head }] = session.currentState.peers;
    return session.viewText().slice(anchor ?? 0, head ?? 0);
  };
  const follow = (more: object) => {
    version += 1;
    emit({ kind: "sync", role: "editor", link_state: "connected", doc_version: version, ...more });
  };
  const type = (insert: string, from: number) =>
    session.bridge().onEditChange(ChangeSet.of({ from, insert }, session.viewText().length));
  return { session, spans, follow, type };
}

it("a place moves with the text, also once the core has taken what moved it", async () => {
  const { session, spans, follow, type } = open();
  expect(spans()).toBe("three");
  // In front of everything, and right where Ada is.
  type("zero\n", 0);
  type("near\n", at + 5);
  expect(spans()).toBe("three");
  await session.flushNow();
  expect(session.hasLocalPending()).toBe(false);
  expect(spans()).toBe("three");
  // The core says the old number again, with somebody else's line before it.
  follow({ peers: [peer(at, 1)], text: `other\n${session.viewText()}` });
  expect(spans()).toBe("three");
  follow({ peers: [peer(at, 1)], text: null });
  expect(spans()).toBe("three");
});

it("a place told anew counts as told, the same number too", async () => {
  const { session, spans, follow, type } = open();
  type("zero\n", 0);
  await session.flushNow();
  follow({ peers: [peer(at, 2)], text: null });
  expect(spans()).toBe(session.viewText().slice(at, at + 5));
  follow({ peers: [], text: null });
  expect(session.currentState.peers).toEqual([]);
});

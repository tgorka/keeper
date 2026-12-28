/**
 * Other programs' drafts without keeper's core (Companion E05 S5): the person's three operations over
 * a list held in memory, for the rig and the tests. The rules are Rust's (`keeper-messages`).
 *
 * The mock shell reads `?drafts=some`: two for the rig's one room and one for a room nobody is in, and
 * four the person wrote and did not send. Without it none waits.
 */
import type { ApprovalDraftVm } from "@/lib/ipc/client";
import type { CoreError } from "@/lib/ipc/gen/CoreError";
import type { MessagesDraftsVm } from "@/lib/ipc/gen/MessagesDraftsVm";
import type { MessagesDraftVm } from "@/lib/ipc/gen/MessagesDraftVm";
import type { MessagesSettledVm } from "@/lib/ipc/gen/MessagesSettledVm";
import type { MessagesSettleInput } from "@/lib/ipc/gen/MessagesSettleInput";

const HOUR = 60 * 60_000;

/** One draft as a program leaves it. */
export function draftFixture(id: string, over: Partial<MessagesDraftVm> = {}): MessagesDraftVm {
  return {
    id,
    room: "matrix:roomid/marta:example.org",
    text: "The build is green.",
    session: null,
    from: null,
    door: "mcp",
    atMs: Date.now() - HOUR,
    state: "waiting",
    ...over,
  };
}

const SOME = (): MessagesDraftVm[] => [
  draftFixture("d1", {
    from: "release-bot",
    session: "keeper://d/harbor/path/60-sessions/active/2026-12-22-release/README.md",
    text: "Hi Marta,\n\nthe release is ready. The notes are at https://example.org/releases/14 and the build is green on both machines.\n\n@room please try it before Friday.",
  }),
  draftFixture("d2", {
    door: "cli",
    room: "matrix:roomid/harbor-crew:example.org",
    text: "The harbor plan moved to Thursday.",
    atMs: Date.now() - 3 * HOUR,
  }),
  draftFixture("d3", {
    text: "I pushed the last fix; the pictures load again.",
    atMs: Date.now() - 26 * HOUR,
    state: "maybe_sent",
  }),
];

const refusal = (code: string, reason: string, message: string): CoreError => ({
  code,
  reason,
  message,
  retryable: false,
});
export const UNKNOWN_DRAFT = refusal(
  "NOT_FOUND",
  "unknown_draft",
  "No such draft waits in keeper.",
);

/**
 * `messages.*` over `list`, by Rust's rules (`keeper-messages/src/lib.rs`): what was done with each
 * draft, a program that leaves one more, and a beginning nobody ended. A step wakes whoever waits for the
 * next list, and nothing orders the two answers: with `settlesAfterMs` its own comes so much later.
 */
export function draftsFake(list: MessagesDraftVm[], { settlesAfterMs = 0 } = {}) {
  let drafts = list;
  let revision = 1;
  let waiting: (() => void)[] = [];
  const steps: string[] = [];
  const answer = (): MessagesDraftsVm => ({ revision, drafts });
  const change = (next: MessagesDraftVm[]) => {
    drafts = next;
    revision += 1;
    const wake = waiting;
    waiting = [];
    for (const one of wake) one();
  };
  /** The hold on each draft somebody began to send, and whether it may have gone before. */
  const begun = new Map<string, { hold: string; doubted: boolean }>();
  let holds = 0;
  /** `Messages::settle`, step by step: a step that does not follow meets no such draft. */
  const settle = ({ draft: id, step, hold }: MessagesSettleInput): MessagesSettledVm => {
    const draft = drafts.find((one) => one.id === id);
    if (draft === undefined) throw UNKNOWN_DRAFT;
    const beginning = begun.get(id);
    const free = draft.state !== "sending";
    const live = beginning !== undefined && beginning.hold === hold;
    if (!(step === "sending" || step === "discarded" ? free : live)) throw UNKNOWN_DRAFT;
    steps.push(`${id} ${step}`);
    begun.delete(id);
    if (step === "sending") {
      holds += 1;
      begun.set(id, { hold: `hold-${holds}`, doubted: draft.state === "maybe_sent" });
    }
    const state: MessagesDraftVm["state"] | null =
      step === "sending"
        ? "sending"
        : step === "failed"
          ? beginning?.doubted
            ? "maybe_sent"
            : "waiting"
          : null;
    change(
      drafts.flatMap((one) => (one !== draft ? [one] : state === null ? [] : [{ ...one, state }])),
    );
    return { revision, hold: begun.get(id)?.hold ?? null };
  };
  /** Nobody ended `id` in the time there is for it (`SENDING_LASTS`): the hold is over. */
  const lapse = (id: string) => {
    begun.delete(id);
    change(
      drafts.map((one) =>
        one.id === id && one.state === "sending" ? { ...one, state: "maybe_sent" } : one,
      ),
    );
  };
  const operations: Record<string, (input: unknown) => Promise<unknown>> = {
    // A program's own operation is refused to every window (`window_gate::admit_effect`).
    "messages.draft": () =>
      Promise.reject(
        refusal("REFUSED", "core_window_refused", "this window does not reach keeper's Core API"),
      ),
    "messages.drafts": async () => answer(),
    "messages.next": async (input) => {
      if ((input as { revision: number }).revision === revision) {
        await new Promise<void>((resolve) => waiting.push(resolve));
      }
      return answer();
    },
    "messages.settle": async (input) => {
      const settled = settle(input as MessagesSettleInput);
      if (settlesAfterMs > 0) await new Promise((resolve) => setTimeout(resolve, settlesAfterMs));
      return settled;
    },
  };
  const leave = (draft: MessagesDraftVm) => change([...drafts, draft]);
  return { operations, steps, leave, lapse };
}

const asked = new URLSearchParams(globalThis.location?.search ?? "").get("drafts");

export const draftOperations = draftsFake(asked === "some" ? SOME() : []).operations;

/** The person's own unsent text, as `list_pending_drafts` gives it and the composer's commands change it. */
export function ownDraftsFake(list: ApprovalDraftVm[]) {
  let drafts = list;
  /** A room is called the same when its draft comes back (`Undo`). */
  const rooms = [...list];
  type Room = { accountId: string; roomId: string };
  const isOf =
    ({ accountId, roomId }: Room) =>
    (one: ApprovalDraftVm) =>
      one.accountId === accountId && one.roomId === roomId;
  return {
    list: () => drafts,
    get: (room: Room) => drafts.find(isOf(room))?.body ?? null,
    set: ({ body, whereNone, ...room }: Room & { body: string; whereNone?: boolean }) => {
      const known = drafts.find(isOf(room));
      if (known !== undefined && whereNone === true) return null;
      const named = known ?? rooms.find(isOf(room)) ?? { ...ownDraft(room.roomId, ""), ...room };
      drafts = [
        ...drafts.filter((one) => one !== known),
        { ...named, body, updatedTs: Date.now() },
      ];
      return null;
    },
    /** Whether one stays: with `own` only a draft that reads as one of them goes. */
    remove: ({ own, ...room }: Room & { own?: readonly string[] }) => {
      const known = drafts.find(isOf(room));
      if (known !== undefined && own?.includes(known.body) === false) return true;
      drafts = drafts.filter((one) => one !== known);
      return false;
    },
  };
}

const ownDraft = (roomId: string, body: string, over: Partial<ApprovalDraftVm> = {}) => ({
  accountId: "01J8ACCOUNTMOCKAAAAAAAAAAA",
  accountUserId: "@harness:example.org",
  hueIndex: 3,
  roomId,
  displayName: roomId,
  network: null,
  body,
  updatedTs: Date.now() - HOUR / 2,
  ...over,
});

const LONG = Array.from(
  { length: 24 },
  (_, at) =>
    `${at + 1}. The harbor crew meets at the north pier, brings its own ropes and looks at every mooring before noon.`,
).join("\n");

export const ownDrafts = ownDraftsFake(
  asked === "some"
    ? [
        ownDraft("!marta:example.org", "See you on Friday, and bring the", {
          displayName: "Marta",
        }),
        ownDraft("!harbor-crew:example.org", LONG, {
          displayName: "Harbor crew",
          network: "Slack",
          updatedTs: Date.now() - 5 * HOUR,
        }),
        ownDraft("!reading:example.org", "What about the second chapter?", {
          displayName: "Reading group",
          updatedTs: Date.now() - 30 * HOUR,
        }),
        // Its account is not up yet, so nobody knows what it is called.
        ownDraft("!unknown:example.org", "Are you there?", { updatedTs: Date.now() - 50 * HOUR }),
      ]
    : [],
);

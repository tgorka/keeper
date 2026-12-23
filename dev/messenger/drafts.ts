/**
 * Other programs' drafts without keeper's core (Companion E05 S5): the person's three operations over
 * a list held in memory, for the rig and the tests. The rules are Rust's (`keeper-messages`).
 *
 * The mock shell reads `?drafts=some`: two for the rig's one room and one for a room nobody is in.
 * Without it none waits.
 */
import type { CoreError } from "@/lib/ipc/gen/CoreError";
import type { MessagesDraftsVm } from "@/lib/ipc/gen/MessagesDraftsVm";
import type { MessagesDraftVm } from "@/lib/ipc/gen/MessagesDraftVm";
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
 * draft, a program that leaves one more, and a beginning nobody ended.
 */
export function draftsFake(list: MessagesDraftVm[]) {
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
  /** Who began to send or take which draft, and whether it may have gone before (`Beginning`). */
  const begun = new Map<string, { doubted: boolean }>();
  /** `Messages::settle`, step by step: a step that does not follow meets no such draft. */
  const settle = ({ draft: id, step }: MessagesSettleInput) => {
    const draft = drafts.find((one) => one.id === id);
    if (draft === undefined) throw UNKNOWN_DRAFT;
    const beginning = begun.get(id);
    const follows = {
      sending: draft.state !== "sending",
      discarded: draft.state !== "sending",
      sent: beginning !== undefined,
      taken: beginning !== undefined,
      failed: beginning !== undefined,
    }[step];
    if (!follows) throw UNKNOWN_DRAFT;
    steps.push(`${id} ${step}`);
    begun.delete(id);
    if (step === "sending") begun.set(id, { doubted: draft.state === "maybe_sent" });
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
    return { revision };
  };
  /** Nobody ended `id` in the time there is for it (`SENDING_LASTS`). */
  const lapse = (id: string) =>
    change(
      drafts.map((one) =>
        one.id === id && one.state === "sending" ? { ...one, state: "maybe_sent" } : one,
      ),
    );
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
    "messages.settle": async (input) => settle(input as MessagesSettleInput),
  };
  const leave = (draft: MessagesDraftVm) => change([...drafts, draft]);
  return { operations, steps, leave, lapse };
}

const asked = new URLSearchParams(globalThis.location?.search ?? "").get("drafts");

export const draftOperations = draftsFake(asked === "some" ? SOME() : []).operations;

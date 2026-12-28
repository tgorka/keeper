/**
 * The changes programs on this computer propose, as this window decides them (all-in-river story 4.5): the one way a yes or a no
 * goes to keeper, for the stone of the map and for Settings. The list itself is the shell's stream (`signals.ts`).
 *
 * A decision is of one change, by its id and the revision that stood on the screen, and one goes at a time: until it has its
 * answer no other is sent, however often and wherever it is pressed.
 *
 * What came of it is kept here by the change's key, so that it is told also to a person who went on meanwhile.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { plain, read, ruleTextsUnknown, takenFrom } from "@/lib/changes/words";
import { logFailure } from "@/lib/failure";
import {
  type WireOperationVm,
  type WireProposalsVm,
  type WireProposalVm,
  wireProposalDecide,
} from "@/lib/ipc/client";

export type Decision = "approve" | "reject";
/** A change by what stood on the screen: another revision of it is another change. */
export type Shown = Pick<WireProposalVm, "proposalId" | "revision">;

export interface Decided {
  decision: Decision;
  /**
   * `yes`: it is decided. `coming`: keeper-hq has not said so yet, and nothing is sent a second time. `silent`: it has not for
   * {@link NEWS_MS}, and the change may be answered again.
   */
  confirmed: "yes" | "coming" | "silent";
}

export interface ProposedChangesState {
  /** What is on its way now. */
  sending: { key: string; decision: Decision } | null;
  /** What this window decided and the list may not say yet. */
  decided: Readonly<Record<string, Decided>>;
  /** Why the last answer to a change came to nothing, in the words a person reads. */
  refused: Readonly<Record<string, string>>;
}

/** For so long a decision nobody confirmed is taken to be on its way. */
export const NEWS_MS = 30_000;

/** What a person reads of their answer. Rust has its own sentences for it, in the words of whoever wrote the protocol. */
export const NOT_SENT = "keeper could not send your answer. The change still waits.";
export const CHANGED_NOTHING =
  "Your answer changed nothing. The change is no longer as you saw it, or its time ran out.";
export const AGAIN_CHANGED_NOTHING =
  "This answer changed nothing. The one you gave before may have counted.";
export const SENDING = "Sending your answer…";
export const ANOTHER_SENDING = "Your answer to another change is on its way.";
export const NOT_CONFIRMED = "Your answer is on its way. Nobody has confirmed it yet.";
export const NO_NEWS =
  "There is no news of your answer. It may still count, and you can answer again.";
/** The answer Rust gives where keeper-hq was never reached (`wire_list.rs`); its other refusals are keeper-hq's own. */
export const UNREACHED = "keeper could not reach the agents server; nothing was applied";

export const keyOf = ({ proposalId, revision }: Shown): string => `${proposalId}/${revision}`;

export const proposedChangesStore = createStore<ProposedChangesState>()(() => ({
  sending: null,
  decided: {},
  refused: {},
}));

export const useProposedChanges = <T>(select: (state: ProposedChangesState) => T): T =>
  useStore(proposedChangesStore, select);

/** Whether anything on it says that keeper-hq would refuse it now: what it names changed since it was proposed. */
export const changedSince = ({ operations }: Pick<WireProposalVm, "operations">): boolean =>
  operations.some(({ changedSinceProposed }) => changedSinceProposed);

const missingMergeEdge = ({ kind, values, edges = [] }: WireOperationVm): boolean => {
  if (kind !== "merge_nodes") return false;
  const raw = values.find(({ field }) => field === "edges")?.new;
  const list = raw === undefined ? null : read(raw);
  if (!Array.isArray(list)) return false;
  const known = new Set(edges.map(({ id }) => id));
  return list.some((one) => {
    const id =
      typeof one === "object" && one !== null && !Array.isArray(one) && "id" in one
        ? plain((one as { id: unknown }).id)
        : "";
    return id === "" || !known.has(id);
  });
};

/**
 * What the change is about and this device cannot name: also an end of a tie (or an edge operation / merge edge without its
 * endpoints) and the file a text would be taken from, which `approvable` does not ask.
 */
export const notNamed = ({ operations, handIn }: WireProposalVm): boolean =>
  operations.some(
    (op) =>
      (op.kind.endsWith("_edge") && (op.edges === undefined || op.edges.length === 0)) ||
      missingMergeEdge(op),
  ) ||
  [
    ...operations.flatMap(({ names, edges = [] }) => [
      ...names,
      ...edges.flatMap(({ from, to }) => [from, to]),
    ]),
    ...operations.flatMap(({ values, mentions = [] }) => {
      const body = values.find(({ field }) => field === "body");
      const id = body === undefined ? null : takenFrom(read(body.new));
      return id === null ? [] : [mentions.find((name) => name.id === id) ?? { id, title: null }];
    }),
    ...(handIn === undefined ? [] : [...handIn.sources, ...(handIn.place ? [handIn.place] : [])]),
  ].some(({ title }) => title === null);

/** Whether a person may say yes to it as it stands here. Whether it still can be is only a question while it is open. */
export const canApprove = (proposal: WireProposalVm): boolean =>
  proposal.status === "open" &&
  proposal.approvable &&
  proposal.leftOut !== true &&
  !changedSince(proposal) &&
  !notNamed(proposal) &&
  !ruleTextsUnknown(proposal);
export const canReject = ({ status }: Pick<WireProposalVm, "status">): boolean =>
  status === "open" || status === "expired";

type Answers = Pick<ProposedChangesState, "decided">;
/** Whether an answer to it was given here that may still count, so that no other is sent. */
export const isAnswered = (proposal: Shown, { decided }: Answers): boolean => {
  const { confirmed = "silent" } = decided[keyOf(proposal)] ?? {};
  return confirmed !== "silent";
};
/** What still waits: open, and not known to be decided here a moment ago. One whose answer nobody confirmed may wait yet. */
export const waits = (proposal: WireProposalVm, { decided }: Answers): boolean =>
  proposal.status === "open" && decided[keyOf(proposal)]?.confirmed !== "yes";

/** `list` with the changes that wait alone: Notifications and the Changes stone say one number. */
export const onlyWaiting = (list: WireProposalsVm, answers: Answers): WireProposalsVm => ({
  ...list,
  entries: list.entries.filter((one) => waits(one, answers)),
});

const without = <T>(all: Readonly<Record<string, T>>, key: string): Record<string, T> => {
  const { [key]: _gone, ...rest } = all;
  return rest;
};

/** What came of an answer; `null`: none was sent. */
export type Came = "decided" | "coming" | "refused" | null;

/** Send the answer to `proposal` as it stood on the screen. */
export async function decideChange(proposal: WireProposalVm, decision: Decision): Promise<Came> {
  const key = keyOf(proposal);
  const { getState, setState } = proposedChangesStore;
  if (getState().sending !== null || isAnswered(proposal, getState())) return null;
  if (!(decision === "approve" ? canApprove(proposal) : canReject(proposal))) return null;
  const isAgain = getState().decided[key] !== undefined;
  setState(({ refused }) => ({ sending: { key, decision }, refused: without(refused, key) }));
  const refuse = (why: string): Came => {
    setState(({ refused }) => ({ refused: { ...refused, [key]: why } }));
    return "refused";
  };
  try {
    const { ok, sentence } = await wireProposalDecide(
      proposal.proposalId,
      proposal.revision,
      decision,
    );
    if (!ok) {
      if (sentence === UNREACHED) return refuse(NOT_SENT);
      return refuse(isAgain ? AGAIN_CHANGED_NOTHING : CHANGED_NOTHING);
    }
    const now: Decided = { decision, confirmed: sentence === null ? "yes" : "coming" };
    const say = (one: Decided) =>
      setState(({ decided }) => ({ decided: { ...decided, [key]: one } }));
    say(now);
    if (now.confirmed === "yes") return "decided";
    setTimeout(() => {
      if (getState().decided[key] === now) say({ decision, confirmed: "silent" });
    }, NEWS_MS);
    return "coming";
  } catch (raw: unknown) {
    logFailure("wire_proposal_decide")(raw);
    return refuse(NOT_SENT);
  } finally {
    setState({ sending: null });
  }
}

/** Test-only: as a window that has decided nothing. */
export const resetChangesForTest = (): void =>
  proposedChangesStore.setState({ sending: null, decided: {}, refused: {} });

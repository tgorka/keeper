/**
 * The changes programs on this computer propose, as this window decides them (all-in-river story 4.5): the one way a yes or a no
 * goes to keeper, for the stone of the map and for Settings. The list itself is the shell's stream (`signals.ts`).
 *
 * A decision is of one change, by its id and the revision that stood on the screen, and one goes at a time: until it has its
 * answer no other is sent, however often and wherever it is pressed.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { read, takenFrom } from "@/lib/changes/words";
import { type WireProposalVm, wireProposalDecide } from "@/lib/ipc/client";
import { syncErrorMessage } from "@/lib/stores/sync";

export type Decision = "approve" | "reject";
/** A change by what stood on the screen: another revision of it is another change. */
export type Shown = Pick<WireProposalVm, "proposalId" | "revision">;

export interface Decided {
  decision: Decision;
  /** keeper-hq has not answered yet: it may still land, and nothing is sent a second time. */
  pending: string | null;
}

interface ProposedChangesState {
  /** What is on its way now. */
  sending: { key: string; decision: Decision } | null;
  /** What this window decided and the list may not say yet. */
  decided: Readonly<Record<string, Decided>>;
}

export const NOT_DECIDED = "keeper could not send your answer, so nothing was decided.";

export const keyOf = ({ proposalId, revision }: Shown): string => `${proposalId}/${revision}`;

export const proposedChangesStore = createStore<ProposedChangesState>()(() => ({
  sending: null,
  decided: {},
}));

export const useProposedChanges = <T>(select: (state: ProposedChangesState) => T): T =>
  useStore(proposedChangesStore, select);

/** Whether anything on it says that keeper-hq would refuse it now: what it names changed since it was proposed. */
export const changedSince = ({ operations }: Pick<WireProposalVm, "operations">): boolean =>
  operations.some(({ changedSinceProposed }) => changedSinceProposed);

/**
 * What the change is about and this device cannot name: also an end of a tie and the file a text would be taken from, which
 * `approvable` does not ask.
 */
export const notNamed = ({ operations, handIn }: WireProposalVm): boolean =>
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
  !notNamed(proposal);
export const canReject = ({ status }: Pick<WireProposalVm, "status">): boolean =>
  status === "open" || status === "expired";

/** What still waits for an answer from this window: open, and not decided here a moment ago. */
export const waits = (proposal: WireProposalVm, decided: ProposedChangesState["decided"]) =>
  proposal.status === "open" && decided[keyOf(proposal)] === undefined;

/**
 * Send the answer to `proposal` as it stood on the screen. `null`: it is decided. A sentence: why it is not, or that the answer
 * may still land; then {@link Decided.pending} says so.
 */
export async function decideChange(
  proposal: WireProposalVm,
  decision: Decision,
): Promise<string | null> {
  const key = keyOf(proposal);
  const { sending, decided } = proposedChangesStore.getState();
  if (sending !== null || decided[key] !== undefined) return null;
  if (!(decision === "approve" ? canApprove(proposal) : canReject(proposal))) return null;
  proposedChangesStore.setState({ sending: { key, decision } });
  try {
    const { ok, sentence } = await wireProposalDecide(
      proposal.proposalId,
      proposal.revision,
      decision,
    );
    if (!ok) return sentence ?? NOT_DECIDED;
    const now = proposedChangesStore.getState().decided;
    proposedChangesStore.setState({
      decided: { ...now, [key]: { decision, pending: sentence } },
    });
    return sentence;
  } catch (raw: unknown) {
    return syncErrorMessage(raw, NOT_DECIDED);
  } finally {
    proposedChangesStore.setState({ sending: null });
  }
}

/** Test-only: as a window that has decided nothing. */
export const resetChangesForTest = (): void =>
  proposedChangesStore.setState({ sending: null, decided: {} });

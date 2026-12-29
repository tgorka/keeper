/**
 * Changes on the river map (all-in-river story 4.5): what programs on this computer propose to change in the person's drives. A
 * row says in one sentence what a change would do, who proposed it, for which drive and since when. A press opens it whole
 * (`changes-stone-body.tsx`), and only there is it approved or rejected: no row, flag or notice does either.
 *
 * {@link changesVm} is the whole of what the place says, over plain values.
 */
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useStore } from "zustand";
import type { PlaceReturn, PlaceRow, PlaceVm } from "@/components/graph-journey/places/contract";
import {
  changeSaid,
  DELETES,
  ENDS_PRIVATE,
  ENDS_RULES,
  ENDS_VERIFIED,
  KIND_NOT_KNOWN,
  KIND_OF_CHANGE_NOT_KNOWN,
  MERGES,
  MOVES_RULES,
  owns,
  RULE_TEXTS_NOT_KNOWN,
  STARTS_RULES,
  spoken,
  TAKEN_TEXT,
  TOLD_TO_AGENTS,
  TOUCHES_RULES,
  TOUCHES_VOCABULARY,
  TWO_TEXTS,
} from "@/lib/changes/words";
import { countLabel } from "@/lib/count-label";
import type { WireProposalsVm, WireProposalVm } from "@/lib/ipc/client";
import type { ProposedFoldersVm } from "@/lib/ipc/gen/ProposedFoldersVm";
import {
  changesDrill,
  CHANGES_PLACE_ID as ID,
  lastDecidedStore,
  sayDecided,
} from "@/lib/stores/changes-stone";
import {
  keyOf,
  type ProposedChangesState,
  useProposedChanges,
  waits,
} from "@/lib/stores/proposed-changes";
import { useDrill } from "./drill";
import { CHANGES_SIGN } from "./later";
import { leadTo } from "./leads";
import { textsWait } from "./notices";
import { publishPlace } from "./published";
import { requestedPlaceStore } from "./requested-place";
import { type Heard, proposalsSignal, readProposalsAgain, textsSignal, useSignal } from "./signals";

/** The map is on its way here for so long, after it took the request. */
const COMING_MS = 1_000;

/** The one change that is open, whole: loaded by the press, never with the map. */
export const loadChangesStoneBody = () =>
  import("@/components/settings/changes-stone-body").then((module) => module.ChangesStoneBody);

export interface ChangesState {
  proposals: Heard<WireProposalsVm>;
  /** The folders with texts a model proposed: they are decided there, and listed here with their way. */
  texts: Heard<ProposedFoldersVm>;
  /** What this window answered, and what came of it. */
  answers: ProposedChangesState;
  /** The id of the change that is open. */
  open: string | null;
  returnTo: PlaceReturn | null;
  /** What was decided here last. */
  last: string | null;
  go: ChangesGo;
}

export interface ChangesGo {
  open(id: string): void;
  back(): void;
  leave(): void;
  again(): null;
}

/** The changes that wait, the newest first, as Rust lists them. */
export const waiting = ({ proposals, answers }: Pick<ChangesState, "proposals" | "answers">) =>
  (proposals.value?.entries ?? []).filter((one) => waits(one, answers));

/** What came of the person's answer, of a change that waits all the same. The card has it in whole sentences. */
export const ANSWERED = {
  coming: "Your answer is on its way",
  silent: "No news of your answer yet",
  refused: "Your answer changed nothing",
};
function answered(proposal: WireProposalVm, answers: ProposedChangesState): string[] {
  const key = keyOf(proposal);
  if (answers.sending?.key === key) return [ANSWERED.coming];
  if (answers.refused[key] !== undefined) return [ANSWERED.refused];
  const { confirmed = "yes" } = answers.decided[key] ?? {};
  return confirmed === "yes" ? [] : [ANSWERED[confirmed]];
}

/** What weighs, in the few words a row has. */
const WEIGHS: readonly (readonly [string, string])[] = [
  [TOUCHES_RULES, "Changes rules for agents"],
  [TWO_TEXTS, "Silences a rule for agents"],
  [TAKEN_TEXT, "Silences a rule for agents"],
  [RULE_TEXTS_NOT_KNOWN, "May silence a rule for agents"],
  [TOUCHES_VOCABULARY, "Changes the vocabulary"],
  [ENDS_VERIFIED, "Ends a verification"],
  [ENDS_PRIVATE, "May end that it is private"],
  [TOLD_TO_AGENTS, "Changes what agents are told"],
  [ENDS_RULES, "Rules stop counting"],
  [STARTS_RULES, "Rules count again"],
  [MOVES_RULES, "Changes which rules count"],
  [DELETES, "Cannot be undone here"],
  [MERGES, "Cannot be undone here"],
  [KIND_OF_CHANGE_NOT_KNOWN, "Partly without words"],
  [KIND_NOT_KNOWN, "keeper cannot tell what it touches"],
];

/** Which way it came, as the program itself said: nobody checks that. */
const DOOR: Readonly<Record<string, string>> = {
  mcp: "From an agent on this computer",
  cli: "From a program on this computer",
  web: "From keeper's browser extension",
};
export const doorSays = (door: string): string =>
  owns(DOOR, door) ? DOOR[door] : "From a program on this computer";

function changeRow(
  proposal: WireProposalVm,
  { answers, go }: Pick<ChangesState, "answers" | "go">,
): PlaceRow {
  const { head, more, first } = changeSaid(proposal);
  const weighs = [
    ...new Set(WEIGHS.flatMap(([sentence, short]) => (first.includes(sentence) ? [short] : []))),
  ];
  // In the line that is shown whole: a long sentence is cut, and that there is more must not go with it.
  const and = more === 0 ? [] : [more === 1 ? "And one more change" : `And ${more} more changes`];
  return {
    id: proposal.proposalId,
    title: spoken(head),
    // The drive is named here: beside the title it takes a narrow stone's sentence away.
    detail: [
      ...answered(proposal, answers),
      ...weighs,
      ...and,
      proposal.domain,
      doorSays(proposal.door),
    ].join(" · "),
    icon: weighs.length > 0 ? "warning" : "pencil",
    tone: "warn",
    drive: { domain: proposal.domain, server: proposal.server },
    atMs: proposal.madeAtMs,
    opens: true,
    target: { to: "elsewhere", run: () => go.open(proposal.proposalId) },
  };
}

export function changeRows(
  state: Pick<ChangesState, "proposals" | "texts" | "answers" | "go">,
): PlaceRow[] {
  return [
    ...waiting(state).map((proposal) => changeRow(proposal, state)),
    ...(state.texts.value?.folders ?? []).map(
      ({ id, server, domain, link, title, count, newestAtMs }): PlaceRow => ({
        id: `texts:${server} ${id}`,
        title: spoken([`${textsWait(count)} in `, { quote: title }]),
        detail: "A model wrote them. They are decided on their folder",
        icon: "file",
        tone: "warn",
        drive: { domain, server },
        namesDrive: true,
        atMs: newestAtMs,
        opens: true,
        target: leadTo({ to: "texts", folder: id, domain, server, link, title }),
      }),
    ),
  ];
}

/** How much there is to decide: the changes, and by themselves the folders whose texts are decided there. */
function toDecide(changes: number, folders: number): string {
  const texts = `exts in ${countLabel(folders, { one: "folder", many: "folders" })}`;
  if (changes === 0) return `T${texts} to decide`;
  const said = `${countLabel(changes, { one: "change", many: "changes" })} to decide`;
  return folders === 0 ? said : `${said}, t${texts}`;
}

/** What Changes is on the map now. Whether it is there at all is the feed's to say. */
export function changesVm(state: ChangesState): PlaceVm {
  const { proposals, texts, open, returnTo, last, go } = state;
  const rows = changeRows(state);
  const failed = [proposals.failed, texts.failed].filter((one) => one !== null);
  const isKnown = proposals.value !== null && texts.value !== null;
  const reading: PlaceVm["reading"] =
    rows.length > 0
      ? {
          tone: "warn",
          text: toDecide(waiting(state).length, texts.value?.folders.length ?? 0),
          icon: "pencil",
        }
      : failed.length > 0
        ? { tone: "warn", text: "Not checked", icon: "warning", unknown: "now" }
        : isKnown
          ? { tone: "quiet", text: "Nothing waits", icon: "pencil" }
          : { tone: "quiet", text: "Not read yet", icon: "pencil", unknown: "yet" };
  const place = { ...CHANGES_SIGN, folders: [], reading, ties: [] };
  const note = failed.length === 0 ? null : failed.join(" ");
  if (open !== null) {
    return {
      ...place,
      face: {
        crumb: "A change",
        acts: [],
        cancel: go.back,
        cancelLabel: "All changes",
        body: loadChangesStoneBody,
        bodyKey: open,
        rows: [],
        empty: "",
        links: [],
        note,
        onLeave: go.leave,
      },
    };
  }
  return {
    ...place,
    face: {
      lead: rows.length === 0 ? null : "Nothing changes before you open it and press Approve.",
      heard: last,
      acts:
        proposals.failed === null
          ? []
          : [{ id: "again", label: "Try again", icon: "sync", run: go.again }],
      rows,
      empty:
        failed.length > 0
          ? "What waits for your answer is not known now."
          : isKnown
            ? "Nothing waits for your answer."
            : "Reading what waits for your answer.",
      links: [],
      note: [last, note].filter((one) => one !== null).join(" ") || null,
      returnTo,
      onLeave: go.leave,
    },
  };
}

const go: ChangesGo = {
  open: (id) => changesDrill.open(id, id),
  back: () => changesDrill.back(),
  leave() {
    changesDrill.leave();
    sayDecided(null);
  },
  again() {
    readProposalsAgain();
    return null;
  },
};

const isStanding = () => document.querySelector(`[data-place-stone="${ID}"]`) !== null;

/** Whether the map was asked to come here: the place stands for it, though the last change was just decided. */
function useComing(): boolean {
  const asked = useStore(requestedPlaceStore, ({ placeId }) => placeId === ID);
  const [coming, setComing] = useState(asked);
  useEffect(() => {
    if (asked) {
      setComing(true);
      return;
    }
    const timer = setTimeout(() => setComing(false), COMING_MS);
    return () => clearTimeout(timer);
  }, [asked]);
  return asked || coming;
}

/** Publishes Changes while something waits, or a person stands there. */
export function ChangesPlace() {
  const proposals = useSignal(proposalsSignal);
  const texts = useSignal(textsSignal);
  const answers = useProposedChanges((state) => state);
  const { at: open, returnTo } = useDrill(changesDrill);
  const last = useStore(lastDecidedStore, ({ says }) => says);
  const coming = useComing();
  // Said of an unconfirmed answer: once its change no longer waits, or 30 s pass with no news, that word is over.
  useEffect(() => {
    const { of } = lastDecidedStore.getState();
    if (of === undefined) return;
    const match = proposals.value?.entries.find((one) => keyOf(one) === of.key);
    const stillWaits =
      of.whileStatus !== undefined
        ? match?.status === of.whileStatus
        : match?.status !== "approved" && match?.status !== "rejected";
    const stillComing = answers.decided[of.key]?.confirmed === "coming";
    if (!stillWaits || !stillComing) sayDecided(null);
  }, [proposals, answers.decided]);
  // The place goes with its last change, but not from under a person.
  const [left, setLeft] = useState(0);
  const here = useMemo<ChangesGo>(
    () => ({
      ...go,
      leave() {
        go.leave();
        setLeft((times) => times + 1);
      },
    }),
    [],
  );
  const vm = useMemo(
    () => changesVm({ proposals, texts, answers, open, returnTo, last, go: here }),
    [proposals, texts, answers, open, returnTo, last, here],
  );
  // Texts alone have their row in Notifications and on their folder: the flag is for what is decided here.
  const isWanted = waiting({ proposals, answers }).length > 0 || proposals.failed !== null;
  useLayoutEffect(() => {
    void left;
    publishPlace(ID, isWanted || coming || open !== null || isStanding() ? vm : null);
  }, [vm, isWanted, coming, open, left]);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      queueMicrotask(() => {
        if (!mounted.current) publishPlace(ID, null);
      });
    };
  }, []);
  return null;
}

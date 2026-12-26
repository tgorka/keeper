/**
 * The texts of files nobody saved, as keeper keeps them on this device (`keeper/src/kept_texts.rs`):
 * which of this page's are to be told to Rust, and which wait there for the person who works here.
 *
 * - **This page does not know who works here.** Rust gives it a number, the turn
 *   (`keeper/src/authors.rs`). Whatever is typed takes the turn it began in and carries that to its end:
 *   nothing here asks whose words are, and nothing gives words of one turn to another.
 * - In another turn every editor begins anew (`use-turn.ts`), and what was typed in the one before is told
 *   to Rust still, as that turn's.
 * - A text has an id of its own and a version that grows with every change, so what Rust hears may come
 *   late or twice and still ends the same. A save or a discard ends exactly the version it was said of:
 *   `leafDraftsStore.clearDraft` and {@link noteSaved} are what says it, and nothing else does.
 * - What waits is **offered** and never put back by itself: beside the file it belongs to
 *   (`kept-offer.tsx`) and in the list of unsaved texts (`kept-text.tsx`). One window has an offered text at
 *   a time: Rust says which (`close-report.ts`'s `claimText`), and only then it is put into an editor
 *   ({@link putBack}).
 */
import { createStore } from "zustand/vanilla";
import type { KeptTextVm } from "@/lib/ipc/gen/KeptTextVm";
import type { OpenedEditsVm } from "@/lib/ipc/gen/OpenedEditsVm";
import type { TextEndVm } from "@/lib/ipc/gen/TextEndVm";
import { purgeDrafts } from "@/lib/kept-drafts";
import { type KeptLeafDraft, leafDraftKey, leafDraftsStore } from "@/lib/stores/leaf-drafts";

export type Turn = number;

/** The turn of words nobody can vouch for: this page had none yet, and somebody may have come since. */
export const UNKNOWN: Turn = 0;

interface KeptTextsState {
  /** Whose turn it is; `null` until Rust said it once. */
  turn: Turn | null;
  /** Grows when every editor has to begin anew: what is in them is of another turn (`use-turn.ts`). */
  editors: number;
  /** What waits on this device for whoever works here, in no editor. */
  offers: readonly KeptTextVm[];
  /** Why the disk does not take what is typed, in a sentence for the person. */
  failure: string | null;
}

const NOBODY_YET: KeptTextsState = { turn: null, editors: 0, offers: [], failure: null };

export const keptTextsStore = createStore<KeptTextsState>()(() => NOBODY_YET);

/** The turn it is, for what begins now. */
export const turnNow = (): Turn => keptTextsStore.getState().turn ?? UNKNOWN;

interface Told {
  turn: Turn;
  text: KeptTextVm;
}
interface Tracked extends Told {
  /** Put back from the disk, and nobody wrote on it since. */
  untouched: boolean;
}

/** The unsaved texts of this page, by turn and file: also those of a turn that is over. */
const tracked = new Map<string, Tracked>();
const trackKey = (turn: Turn, file: string) => `${turn}\0${file}`;
/** What Rust has not confirmed yet, by the text's id: no two texts of a page have the same. */
const texts = new Map<string, Told>();
const ended = new Map<string, { turn: Turn; end: TextEndVm }>();
/** The same of texts that were offered, and that this page never wrote. */
const refused = new Map<string, { turn: Turn; end: TextEndVm }>();
let seen = leafDraftsStore.getState().drafts;

/** What changed in the files since this was asked last: their texts alone, or which they are. */
export function lookAtTexts(): "nothing" | "words" | "files" {
  let changed: "nothing" | "words" | "files" = handOver() ? "files" : "nothing";
  const { drafts } = leafDraftsStore.getState();
  if (drafts === seen) return changed;
  seen = drafts;
  const now = turnNow();
  for (const [key, { turn, text }] of tracked) {
    if (turn !== now || drafts[key.slice(trackKey(turn, "").length)] !== undefined) continue;
    tracked.delete(key);
    end(turn, text);
    changed = "files";
  }
  for (const [file, draft] of Object.entries(drafts)) {
    // Others wrote what is there, live: their words are in the file's own document.
    if (draft.others === true) continue;
    const before = tracked.get(trackKey(now, file));
    if (before === undefined) changed = "files";
    else if (before.text.text === draft.draft && before.text.name === draft.name) continue;
    else if (before.untouched) changed = "files";
    else if (changed === "nothing") changed = "words";
    keep(now, file, draft);
  }
  return changed;
}

function keep(turn: Turn, file: string, draft: KeptLeafDraft) {
  const key = trackKey(turn, file);
  const before = tracked.get(key)?.text;
  const { domain, entryId, nodeId, name, draft: text, baseText } = draft;
  const vm: KeptTextVm = {
    id: before?.id ?? crypto.randomUUID(),
    version: (before?.version ?? 0) + 1,
    domain,
    entryId,
    nodeId,
    name,
    text,
    baseText,
  };
  tracked.set(key, { turn, text: vm, untouched: false });
  texts.set(vm.id, { turn, text: vm });
}

/** An editor may speak once more after its turn: its words are that turn's, and stay in no window. */
function handOver(): boolean {
  const { drafts } = leafDraftsStore.getState();
  const now = turnNow();
  const late = Object.entries(drafts).filter(([, { turn }]) => (turn ?? now) !== now);
  if (late.length === 0) return false;
  for (const [file, draft] of late) {
    const turn = draft.turn as Turn;
    const before = tracked.get(trackKey(turn, file));
    if (draft.others !== true && before?.text.text !== draft.draft) keep(turn, file, draft);
  }
  const gone = new Set(late.map(([file]) => file));
  leafDraftsStore.setState({
    drafts: Object.fromEntries(Object.entries(drafts).filter(([file]) => !gone.has(file))),
  });
  return true;
}

/** The turn of an editor's words: it is set as they begin, and stays. */
export function turnOf(began: { current: Turn | null }): Turn {
  began.current ??= turnNow();
  return began.current;
}

/** What this window kept of a file, unless it is an earlier turn's that is still on its way out. */
export function draftOfNow(domain: string, entryId: string): KeptLeafDraft | null {
  const kept = leafDraftsStore.getState().getDraft(domain, entryId);
  return kept !== null && (kept.turn ?? turnNow()) === turnNow() ? kept : null;
}

/** A text of this page's own was saved or discarded. */
function end(turn: Turn, { id, version }: KeptTextVm) {
  texts.delete(id);
  ended.set(id, { turn, end: { id, version } });
}

/** What Rust has to hear of one turn: a report is of one alone. */
export interface Untold {
  turn: Turn;
  texts: KeptTextVm[];
  ended: TextEndVm[];
  refused: TextEndVm[];
}

/** What Rust has to hear, as it is now, turn by turn; {@link heard} takes it off once it did. */
export function untold(): Untold[] {
  const turns = new Map<Turn, Untold>();
  const of = (turn: Turn) => {
    const known = turns.get(turn) ?? { turn, texts: [], ended: [], refused: [] };
    turns.set(turn, known);
    return known;
  };
  for (const { turn, text } of texts.values()) of(turn).texts.push(text);
  for (const { turn, end } of ended.values()) of(turn).ended.push(end);
  for (const { turn, end } of refused.values()) of(turn).refused.push(end);
  return [...turns.values()];
}

export function heard(told: Untold) {
  for (const text of told.texts) if (texts.get(text.id)?.text === text) texts.delete(text.id);
  // An ended text has no later end: what is typed in its file next is another one.
  for (const { id } of told.ended) ended.delete(id);
  for (const { id } of told.refused) refused.delete(id);
}

/** Whether the unsaved text of this file is as an earlier run left it: the disk has all of it. */
export function isUntouched(file: string): boolean {
  return tracked.get(trackKey(turnNow(), file))?.untouched === true;
}

/**
 * Rust's answer: whose turn it is, and what waits for them. In another turn this page lets go of all that
 * was typed in it: Rust hears of it still, and nobody said that it was saved or discarded.
 */
export function setOffers({ turn, texts: offers }: Pick<OpenedEditsVm, "turn" | "texts">) {
  const { turn: before, editors } = keptTextsStore.getState();
  if (before !== turn) {
    // Before the first answer the turn is {@link UNKNOWN}, and what was typed by then stays that.
    const wrote = before !== null || Object.keys(leafDraftsStore.getState().drafts).length > 0;
    if (wrote) {
      lookAtTexts();
      leafDraftsStore.setState({ drafts: {}, comments: {}, openLeaf: null });
      seen = leafDraftsStore.getState().drafts;
      purgeDrafts();
    }
    keptTextsStore.setState({ turn, editors: editors + Number(wrote), offers: [] });
  }
  // One that is on its way to its end, or in an editor of this page, is offered no more.
  const here = new Set<string>();
  for (const { turn: of, text } of tracked.values()) if (of === turn) here.add(text.id);
  const over = (id: string, version: number) => {
    const told = refused.get(id) ?? ended.get(id);
    return told !== undefined && told.end.version >= version;
  };
  keptTextsStore.setState({
    offers: offers.filter(({ id, version }) => !here.has(id) && !over(id, version)),
  });
}

function withdraw({ id }: KeptTextVm) {
  keptTextsStore.setState(({ offers }) => ({ offers: offers.filter((one) => one.id !== id) }));
}

/**
 * The person puts an offered text back, which is this window's alone by now: it is the draft of its file
 * from now on, under its own id. `turn` is that of the editor it goes into.
 */
export function putBack(offer: KeptTextVm, turn: Turn) {
  withdraw(offer);
  tracked.set(trackKey(turn, leafDraftKey(offer.domain, offer.entryId)), {
    turn,
    text: offer,
    untouched: true,
  });
  const { domain, entryId, nodeId, name, text: draft, baseText } = offer;
  leafDraftsStore.getState().setDraft({ domain, entryId, nodeId, name, draft, baseText, turn });
}

/** The person needs an offered text no more. */
export function letGo(offer: KeptTextVm) {
  const { id, version } = offer;
  // An offer is of the present turn: the next one's begin with none ({@link setOffers}).
  refused.set(id, { turn: turnNow(), end: { id, version } });
  withdraw(offer);
}

/** The words of notes that could not be written, by turn and note, and the edit each is of. */
const notes = new Map<string, Told & { edit: number }>();
const noteKey = (turn: Turn, vault: string, note: string) => `${turn}\0${vault}\0${note}`;

/**
 * keeper ends, or another turn begins, and the note does not take its newest words: they are kept as that
 * turn's, and offered in the list. `edit` counts the changes of its buffer.
 */
export function keepNote(turn: Turn, vault: string, note: string, text: string, edit: number) {
  const key = noteKey(turn, vault, note);
  const before = notes.get(key);
  if (before !== undefined && before.edit >= edit) return;
  const first = text
    .split("\n", 1)[0]
    .replace(/^#+\s*/, "")
    .trim()
    .slice(0, 80);
  const kept: KeptTextVm = {
    id: before?.text.id ?? crypto.randomUUID(),
    version: (before?.text.version ?? 0) + 1,
    domain: `note:${vault}`,
    entryId: note,
    nodeId: note,
    name: first === "" ? "A note" : `Note: ${first}`,
    text,
    baseText: "",
  };
  notes.set(key, { turn, text: kept, edit });
  texts.set(kept.id, { turn, text: kept });
  follow();
}

/** The note has every word up to `edit`: what is newer stays kept. */
export function noteSaved(turn: Turn, vault: string, note: string, edit: number) {
  const key = noteKey(turn, vault, note);
  const kept = notes.get(key);
  if (kept === undefined || kept.edit > edit) return;
  notes.delete(key);
  end(turn, kept.text);
  follow();
}

/** Whoever follows the offers tells Rust of what there is to tell. */
function follow() {
  keptTextsStore.setState(({ offers }) => ({ offers: [...offers] }));
}

/** Test-only. */
export function resetKeptTextsForTest() {
  for (const map of [tracked, texts, ended, refused, notes]) map.clear();
  seen = leafDraftsStore.getState().drafts;
  keptTextsStore.setState(NOBODY_YET, true);
}

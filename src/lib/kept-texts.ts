/**
 * The texts nobody saved, as keeper keeps them on this device (`keeper/src/kept_texts.rs`): which of this
 * page's are to be told to Rust, and which wait there for the person who works here.
 *
 * - **A text belongs to one value**, which an editor makes as it takes the text ({@link holdFile},
 *   {@link HeldWords}): with an id of its own, the turn it began in, and a version that grows with every
 *   change of the words. Writing, saved, discarded, moved and the comments beside it are calls on that
 *   value and exist nowhere else (`src/test/one-value.test.ts`). Whoever comes late with an older one
 *   settles, replaces and clears nothing of anybody else's: late words are a text of their own.
 * - **Only saved or discarded ends a text**, and whoever did it says so. That one is missing somewhere
 *   says nothing.
 * - **This page does not know who works here.** Rust gives it a number, the turn (`keeper/src/authors.rs`).
 *   In another turn every editor begins anew (`use-turn.ts`), and what was typed in the one before is told
 *   to Rust still, as that turn's.
 * - What Rust hears may come late or twice and still ends the same, by the id and the version.
 * - What waits is **offered** and never put back by itself: beside the file it belongs to
 *   (`kept-offer.tsx`) and in the list of unsaved texts (`kept-text.tsx`). One window has an offered text at
 *   a time: Rust says which (`close-report.ts`'s `claimText`), and only then it is put into an editor
 *   ({@link HeldFile.putBack}).
 */
import { createStore } from "zustand/vanilla";
import type { FailedDraftVm } from "@/lib/ipc/gen/FailedDraftVm";
import type { KeptTextVm } from "@/lib/ipc/gen/KeptTextVm";
import type { OpenedEditsVm } from "@/lib/ipc/gen/OpenedEditsVm";
import type { TextEndVm } from "@/lib/ipc/gen/TextEndVm";
import { followEnds, isEnded } from "@/lib/kept-accounts";
import { hasKeptDrafts, turnIsOver } from "@/lib/kept-drafts";
import { type KeptLeafDraft, leafDraftKey, leafDraftsStore } from "@/lib/stores/leaf-drafts";
import type { PassageComment } from "@/lib/viewers/comment-types";
import { type NotOnDisk, saysWhatItHolds } from "@/lib/work-at-close";

export type Turn = number;

/** What was typed into a form or a message and never saved or sent: it is of no file that could be opened again. */
export const TYPED = "typed";

/** The turn of words nobody can vouch for: this page had none yet, and somebody may have come since. */
export const UNKNOWN: Turn = 0;

interface KeptTextsState {
  /** Whose turn it is; `null` until Rust said it once. */
  turn: Turn | null;
  /** Grows when every editor has to begin anew: what is in them is of another turn (`use-turn.ts`). */
  editors: number;
  /** What waits on this device for whoever works here, in no editor. */
  offers: readonly KeptTextVm[];
  /** Nobody is signed in: what is offered was typed here by somebody keeper does not know. */
  ofNobody: boolean;
  /** Why the disk does not take what is typed, in a sentence for the person. */
  failure: string | null;
  /** Exact drafts whose write to disk failed and that remain in memory for retry (E01-REQ-24). */
  failedDrafts: readonly FailedDraftVm[];
}

const NOBODY_YET: KeptTextsState = {
  turn: null,
  editors: 0,
  offers: [],
  ofNobody: false,
  failure: null,
  failedDrafts: [],
};

export const keptTextsStore = createStore<KeptTextsState>()(() => NOBODY_YET);

/** The turn it is, for what begins now. */
export const turnNow = (): Turn => keptTextsStore.getState().turn ?? UNKNOWN;

/** Whether any text holder locked a turn or saw a dirty edit before Rust's first answer arrived. */
let typedBeforeAnswer = false;

/** Mark that a mounted editor became dirty before Rust's first identity answer arrived. */
export function markPreAnswerEdit(): void {
  if (keptTextsStore.getState().turn === null) {
    typedBeforeAnswer = true;
  }
}

/**
 * The turn of what begins here and now, whenever it is asked for. Before Rust's first answer it is decided
 * by the first word: the editors stand through that answer where nothing was typed.
 */
export function turnFromHere(): () => Turn {
  const { turn, editors } = keptTextsStore.getState();
  let mine = turn;
  return () => {
    if (mine === null) {
      const state = keptTextsStore.getState();
      if (state.turn === null) {
        typedBeforeAnswer = true;
        mine = UNKNOWN;
      } else {
        mine = state.editors === editors ? state.turn : UNKNOWN;
      }
    }
    return mine;
  };
}

interface Told {
  turn: Turn;
  text: KeptTextVm;
}
interface Over {
  turn: Turn;
  end: TextEndVm;
}

/** What Rust has not confirmed yet, by the text's id: no two texts of a page have the same. */
const texts = new Map<string, Told>();
const ended = new Map<string, Over>();
/** The same of texts that were offered, and that this page never wrote. */
const refused = new Map<string, Over>();
/** Those that no editor holds any more, though this page wrote them. */
const loosened = new Map<string, Turn>();
/** The texts of the present turn that are in an editor of this page: they are offered to nobody. */
const inEditors = new Set<string>();

type News = "nothing" | "words" | "files";
let news: News = "nothing";
const followers = new Set<() => void>();

function told(what: News) {
  if (news !== "files") news = what;
  for (const follower of followers) follower();
}

/** `follower` hears that there is something to tell Rust. */
export function followTexts(follower: () => void): () => void {
  followers.add(follower);
  return () => {
    followers.delete(follower);
  };
}

/** What changed since this was asked last: the words of texts alone, or which texts there are. */
export function lookAtTexts(): News {
  const since = news;
  news = "nothing";
  return since;
}

type Words = Omit<KeptTextVm, "id" | "at">;

/** The one value that has a text, by the text's id: whoever had it before writes another one from then on. */
const holders = new Map<string, OneText>();

// It is told to Rust as it is typed, and is on the disk once Rust says so.
saysWhatItHolds(() => [...texts.keys()].map((id) => holders.get(id)?.counts ?? { key: id }));

/** The keys of the texts of which this disk has the words that were handed over last. */
export const onDisk = (): unknown[] =>
  [...holders].flatMap(([id, { counts }]) => (texts.has(id) ? [] : [counts.key]));

/** One text from its first word on, until it is saved or given up: what every value here has. */
abstract class OneText {
  /** What it is counted as while the disk has it not: once, whoever else speaks of it. */
  abstract get counts(): NotOnDisk;

  readonly #turn = turnFromHere();
  #kept: KeptTextVm | null = null;
  /** Put back from the disk, and nobody wrote on it since. */
  untouched = false;

  /** The turn its words are of: decided with the first of them, and for good. */
  get turn(): Turn {
    return this.#turn();
  }
  protected get kept(): KeptTextVm | null {
    return this.#kept;
  }

  /** These are the words now. `held`: they stand in an editor, and do not only wait. */
  protected keep(words: Words, held: boolean) {
    // Its account signed out with all that was theirs: what an editor still has of it is over as well.
    if (isEnded(words.nodeId)) return;
    const before = this.#kept;
    const text = { ...words, id: before?.id ?? crypto.randomUUID(), at: Date.now() };
    const isNew = before === null || this.untouched;
    this.#kept = text;
    this.untouched = false;
    holders.set(text.id, this);
    texts.set(text.id, { turn: this.turn, text });
    if (held && this.turn === turnNow()) inEditors.add(text.id);
    else this.loosen();
    told(isNew ? "files" : "words");
  }

  /** It is in no editor any more, and waits with the others. */
  loosen() {
    if (this.#kept === null) return;
    const { id } = this.#kept;
    inEditors.delete(id);
    if (this.turn === turnNow()) loosened.set(id, this.turn);
    offer(keptTextsStore.getState().offers);
    told("files");
  }

  /** What was said of it is said of its present words: they were saved, or are not wanted. */
  protected end() {
    const over = this.#kept;
    if (over === null) return;
    this.#kept = null;
    this.untouched = false;
    const { id, version } = over;
    holders.delete(id);
    texts.delete(id);
    loosened.delete(id);
    inEditors.delete(id);
    ended.set(id, { turn: this.turn, end: { id, version } });
    withdraw(id);
    told("files");
  }

  /** The words of this one go on in `next`, and this one has none. */
  protected handTo(next: OneText) {
    if (this.#kept === null) return;
    next.#kept = this.#kept;
    next.untouched = this.untouched;
    holders.set(this.#kept.id, next);
    this.#kept = null;
  }

  protected adopt(text: KeptTextVm) {
    this.#kept = text;
    this.untouched = true;
    holders.set(text.id, this);
    inEditors.add(text.id);
  }

  /** Transfer an owned text between two instances inside this module. */
  protected static transfer(from: OneText, to: OneText) {
    from.handTo(to);
  }

  /** End what is of an account that is over ({@link isEnded}), whoever typed it and whatever has it. */
  static endOfAccounts() {
    for (const holder of [...holders.values()]) {
      if (holder.#kept !== null && isEnded(holder.#kept.nodeId)) holder.end();
    }
  }

  /** Whoever has the text of this id has it no more: the person put it elsewhere, or gave it up. */
  static takeAway(id: string) {
    const holder = holders.get(id);
    if (holder !== undefined && holders.delete(id)) holder.#kept = null;
  }
}

/** Which value has a file now: the last one that was made for it. */
const present = new Map<string, HeldFile>();

type Draft = KeptLeafDraft | null;
const changeDraft = (key: string, draft: Draft) =>
  leafDraftsStore.setState(({ drafts }) => {
    if (draft !== null) return { drafts: { ...drafts, [key]: draft } };
    if (!(key in drafts)) return {};
    const { [key]: _, ...others } = drafts;
    return { drafts: others };
  });
const changeComments = (key: string, of: HeldFile, items: readonly PassageComment[]) =>
  leafDraftsStore.setState(({ comments }) => {
    if (items.length === 0 && !(key in comments)) return {};
    const { [key]: _, ...others } = comments;
    if (items.length === 0) return { comments: others };
    const { domain, entryId, nodeId } = of;
    return { comments: { ...others, [key]: { domain, entryId, nodeId, items } } };
  });

/** Plain-text summary of passage comments persisted to Rust recovery storage. */
function formatKeptComments(items: readonly PassageComment[]): string {
  return items
    .map(({ quote, anchor, note }) => {
      const where =
        anchor.kind === "line"
          ? anchor.endLine && anchor.endLine !== anchor.line
            ? `Lines ${anchor.line}-${anchor.endLine}`
            : `Line ${anchor.line}`
          : anchor.selector;
      return `${where}: "${quote}"\n${note}`;
    })
    .join("\n\n");
}

/** One editor's text of a file. */
export class HeldFile extends OneText {
  /** The person wrote here since it was last saved: what others write in a live file is not theirs to save. */
  wrote = false;
  /** Set when the editor unmounts or switches away: a closed value may never put a claimed text back. */
  #closed = false;
  /** Owned recovery value for passage comments waiting beside this file. */
  #comments: HeldWords;
  #commentVersion = 0;

  constructor(
    readonly domain: string,
    public entryId: string,
    public nodeId: string,
    public name: string,
  ) {
    super();
    this.#comments = new HeldWords(
      `comments:${domain}`,
      entryId,
      () => `Comments on ${this.name}`,
      nodeId,
      this.#key,
    );
    // What was left unsaved in this file goes on here, and whoever had it has it no more.
    const previous = present.get(this.#key);
    if (previous !== undefined) {
      previous.handTo(this);
      OneText.transfer(previous.#comments, this.#comments);
      this.#commentVersion = previous.#commentVersion;
    }
    present.set(this.#key, this);
    this.wrote = this.draft !== null && this.draft.others !== true;
  }

  get #key() {
    return leafDraftKey(this.domain, this.entryId);
  }
  get #isPresent() {
    return present.get(this.#key) === this;
  }

  get counts(): NotOnDisk {
    return { key: this.#key, kind: "file" };
  }

  /** This editor unmounted or moved to another file: refuse any late claim/putBack from it. */
  close() {
    this.#closed = true;
  }

  /** The unsaved words of the file in this window, if it has any. */
  get draft(): Draft {
    return this.#isPresent ? (leafDraftsStore.getState().drafts[this.#key] ?? null) : null;
  }

  /**
   * These are the unsaved words now, over a file that held `baseText`. Said late, when another editor has
   * the file or somebody else works here, they are kept beside what is there.
   */
  write(draft: string, baseText: string) {
    const { domain, entryId, nodeId, name, wrote } = this;
    // Fixes the turn too: these are its words.
    const isNow = this.turn === turnNow();
    if (this.#isPresent && isNow) {
      const others = !wrote;
      changeDraft(this.#key, { domain, entryId, nodeId, name, draft, baseText, others });
    }
    // Others wrote what is there, live: their words are in the file's own document.
    if (!wrote) return;
    const { kept } = this;
    const words = { domain, entryId, nodeId, name, text: draft, baseText };
    const isSame = (Object.keys(words) as (keyof typeof words)[]).every(
      (part) => kept?.[part] === words[part],
    );
    if (isSame) return;
    this.keep({ ...words, version: (kept?.version ?? 0) + 1 }, this.#isPresent && isNow);
  }

  /** The file has exactly `text` now. What was typed since is another text, and stays. */
  saved(text: string) {
    if (this.kept?.text === text) this.end();
    if (this.draft?.draft === text) changeDraft(this.#key, null);
  }

  /** The person wants none of the words that stand here. */
  discard() {
    this.end();
    if (this.#isPresent) changeDraft(this.#key, null);
  }

  /** The file is another entry from now on: it was gone, and saving made it again. */
  moved(entryId: string, nodeId: string) {
    const { draft, comments } = this;
    const wasPresent = this.#isPresent;
    if (wasPresent) {
      changeComments(this.#key, this, []);
      changeDraft(this.#key, null);
      present.delete(this.#key);
    }
    [this.entryId, this.nodeId] = [entryId, nodeId];
    this.#comments.entryId = entryId;
    this.#comments.countedAs = this.#key;
    this.#comments.nodeId = nodeId;
    if (!wasPresent) return;
    if (!present.has(this.#key)) present.set(this.#key, this);
    if (comments.length > 0) this.comments = comments;
    if (draft !== null) this.write(draft.draft, draft.baseText);
  }

  renamed(name: string) {
    this.name = name;
    const { draft, comments } = this;
    if (draft !== null) this.write(draft.draft, draft.baseText);
    if (comments.length > 0) this.comments = comments;
  }

  get comments(): readonly PassageComment[] {
    return this.#isPresent ? leafDraftsStore.getState().getComments(this.domain, this.entryId) : [];
  }
  /** A late word of an editor that is no more says nothing of the comments that are there now. */
  set comments(items: readonly PassageComment[]) {
    const isNow = this.turn === turnNow();
    if (this.#isPresent && isNow) changeComments(this.#key, this, items);
    if (items.length === 0) {
      if (this.#isPresent && isNow) {
        this.#commentVersion += 1;
        this.#comments.saved(this.#commentVersion);
      }
      return;
    }
    this.#commentVersion += 1;
    this.#comments.rescue(
      formatKeptComments(items),
      this.#commentVersion,
      this.#isPresent && isNow,
    );
  }

  /** The person goes on with an offered text here, which is this window's alone by now. Whether it is still as it was offered. */
  putBack(text: KeptTextVm, expectedBase?: string): boolean {
    if (
      this.#closed ||
      !this.#isPresent ||
      this.turn !== turnNow() ||
      this.draft !== null ||
      this.kept !== null ||
      this.domain !== text.domain ||
      this.entryId !== text.entryId ||
      (expectedBase !== undefined && text.baseText !== expectedBase) ||
      isOld(text)
    ) {
      return false;
    }
    withdraw(text.id);
    OneText.takeAway(text.id);
    // Rust gave it to this window: it is on the disk as it is here.
    texts.delete(text.id);
    loosened.delete(text.id);
    this.adopt(text);
    this.wrote = true;
    const { domain, entryId, nodeId, name, text: draft, baseText } = text;
    changeDraft(this.#key, { domain, entryId, nodeId, name, draft, baseText, others: false });
    return true;
  }
}

/** An editor takes the text of a file: from here on it speaks of it through this value alone. */
export const holdFile = (domain: string, entryId: string, nodeId: string, name: string) =>
  new HeldFile(domain, entryId, nodeId, name);

/** Whether the unsaved text of this file is as an earlier run left it: the disk has all of it. */
export const isUntouched = (file: string): boolean => present.get(file)?.untouched === true;

/**
 * Words that are written where they belong as they are typed, and kept here only where that failed: one
 * opened note, an embedded text file, passage comments, or what was typed beside a recording.
 * `version` counts the changes of those words.
 */
export class HeldWords extends OneText {
  constructor(
    readonly domain: string,
    public entryId: string,
    readonly nameOf: (text: string) => string,
    public nodeId: string = entryId,
    /** The key by which its editor counts it, where that is not `entryId`. */
    public countedAs?: string,
  ) {
    super();
  }

  get counts(): NotOnDisk {
    const isOfAFile = /^(?:note|comments|file|recording|node)\b/.test(this.domain);
    return { key: this.countedAs ?? this.entryId, kind: isOfAFile ? "file" : undefined };
  }

  /** These could not be written. `held`: an editor has them still. */
  rescue(text: string, version: number, held: boolean, baseText = "") {
    if (this.kept !== null && this.kept.version >= version) {
      if (!held) this.loosen();
      return;
    }
    const { domain, entryId, nodeId } = this;
    const name = this.nameOf(text);
    this.keep({ version, domain, entryId, nodeId, name, text, baseText }, held);
  }

  /** Whether this disk has what was typed up to `version`, and offers it again after a start. */
  isOnDisk(version: number): boolean {
    return this.kept !== null && this.kept.version >= version && !texts.has(this.kept.id);
  }

  /** What was typed up to `version` is written after all; what is newer stays kept. */
  saved(version: number) {
    if (this.kept !== null && this.kept.version <= version) this.end();
  }
}

/** What Rust has to hear of one turn: a report is of one alone. */
export interface Untold {
  turn: Turn;
  texts: KeptTextVm[];
  ended: TextEndVm[];
  refused: TextEndVm[];
  loose: string[];
}

/** What Rust has to hear, as it is now, turn by turn; {@link heard} takes it off once it did. */
export function untold(): Untold[] {
  const turns = new Map<Turn, Untold>();
  const of = (turn: Turn) => {
    const known = turns.get(turn) ?? { turn, texts: [], ended: [], refused: [], loose: [] };
    turns.set(turn, known);
    return known;
  };
  for (const { turn, text } of texts.values()) of(turn).texts.push(text);
  for (const { turn, end } of ended.values()) of(turn).ended.push(end);
  for (const { turn, end } of refused.values()) of(turn).refused.push(end);
  for (const [id, turn] of loosened) of(turn).loose.push(id);
  return [...turns.values()];
}

export function heard(told: Untold) {
  for (const text of told.texts) if (texts.get(text.id)?.text === text) texts.delete(text.id);
  // An ended text has no later end: what is typed in its file next is another one.
  for (const end of told.ended) if (ended.get(end.id)?.end === end) ended.delete(end.id);
  for (const end of told.refused) if (refused.get(end.id)?.end === end) refused.delete(end.id);
  for (const id of told.loose) if (!inEditors.has(id)) loosened.delete(id);
}

/**
 * Clear only the texts Rust durably confirmed on disk; any text whose write failed remains in
 * memory and in {@link untold} so it is retried and never silently lost (E01-REQ-24).
 */
export function heardConfirmed(
  told: Untold,
  confirmedIds: ReadonlySet<string>,
  removalsOk: boolean,
) {
  for (const text of told.texts) {
    if (confirmedIds.has(text.id) && texts.get(text.id)?.text === text) {
      texts.delete(text.id);
    }
  }
  if (removalsOk) {
    for (const end of told.ended) {
      if (ended.get(end.id)?.end === end) ended.delete(end.id);
    }
    for (const end of told.refused) {
      if (refused.get(end.id)?.end === end) refused.delete(end.id);
    }
  }
  for (const id of told.loose) {
    if (!inEditors.has(id) && (confirmedIds.has(id) || !texts.has(id))) {
      loosened.delete(id);
    }
  }
}

/**
 * Of an earlier turn of the same person this page may have later words still to tell. The older ones are not
 * offered in their place, nor put back: Rust offers the text once it has heard them.
 */
const isOld = ({ id, version }: KeptTextVm) => (texts.get(id)?.text.version ?? 0) > version;

/** Show what waits: of `offers`, and of what this page has still to tell. */
function offer(offers: readonly KeptTextVm[]) {
  // Let go of by another window only now, or kept here since before a crash: it is over all the same.
  const over = offers.filter(({ id, nodeId }) => !refused.has(id) && isEnded(nodeId));
  for (const { id, version } of over) refused.set(id, { turn: turnNow(), end: { id, version } });
  if (over.length > 0) told("files");
  const isOver = ({ id, version }: KeptTextVm) => {
    const over = refused.get(id) ?? ended.get(id);
    return over !== undefined && over.end.version >= version;
  };
  // One that is on its way to its end, or in an editor of this page, is offered no more.
  const shown = new Map(
    offers
      .filter((one) => !inEditors.has(one.id) && !isOver(one) && !isOld(one))
      .map((one) => [one.id, one]),
  );
  for (const { turn, text } of texts.values()) {
    if (turn === turnNow() && !inEditors.has(text.id)) shown.set(text.id, text);
  }
  keptTextsStore.setState({ offers: [...shown.values()] });
}

/**
 * Rust's answer: whose turn it is, and what waits for them. In another turn this page lets go of all that
 * was typed in it: Rust hears of it still, and nobody said that it was saved or discarded.
 */
export function setOffers({
  turn,
  texts: offers,
  ofNobody = false,
  resetEditors = false,
}: Pick<OpenedEditsVm, "turn" | "texts"> &
  Partial<Pick<OpenedEditsVm, "ofNobody">> & { resetEditors?: boolean }) {
  const { turn: before, editors } = keptTextsStore.getState();
  if (before !== turn) {
    // Before the first answer the turn is {@link UNKNOWN}, and anything typed or kept in any
    // holder by then stays that and must not survive into the first confirmed turn.
    const { drafts, comments } = leafDraftsStore.getState();
    const wrote =
      before !== null ||
      resetEditors ||
      typedBeforeAnswer ||
      texts.size > 0 ||
      Object.keys(drafts).length > 0 ||
      Object.keys(comments).length > 0 ||
      hasKeptDrafts();
    typedBeforeAnswer = false;
    if (wrote) {
      // Rescue mounted & kept drafts while `turnNow()` is still `before`, so no un-bound mounted
      // editor can lazily latch the incoming turn.
      turnIsOver();
      present.clear();
      inEditors.clear();
      leafDraftsStore.setState({ drafts: {}, comments: {}, openLeaf: null });
    }
    keptTextsStore.setState({
      turn,
      editors: editors + Number(wrote),
      offers: [],
      failure: null,
      failedDrafts: [],
    });
  }
  keptTextsStore.setState({ ofNobody });
  offer(offers);
}

function withdraw(id: string) {
  const { offers } = keptTextsStore.getState();
  if (offers.some((one) => one.id === id)) {
    keptTextsStore.setState({ offers: offers.filter((one) => one.id !== id) });
  }
}

/** When its words were typed, for the person to tell two texts apart; what is newer it does not decide. */
export const typedAt = ({ at }: KeptTextVm) =>
  at === 0 ? "earlier" : new Date(at).toLocaleString();

/** The person needs an offered text no more. */
export function letGo({ id, version }: KeptTextVm) {
  OneText.takeAway(id);
  // One of this page's own that Rust has not heard of yet: there is nothing to delete but this.
  texts.delete(id);
  loosened.delete(id);
  // An offer is of the present turn: the next one's begin with none ({@link setOffers}).
  refused.set(id, { turn: turnNow(), end: { id, version } });
  withdraw(id);
  told("files");
}

followEnds(() => {
  OneText.endOfAccounts();
  offer(keptTextsStore.getState().offers);
});

/** Test-only. */
export function resetKeptTextsForTest() {
  for (const all of [texts, ended, refused, loosened, inEditors, holders, present, followers])
    all.clear();
  news = "nothing";
  typedBeforeAnswer = false;
  keptTextsStore.setState(NOBODY_YET, true);
}

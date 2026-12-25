/**
 * The one place that decides whether a person's work on a page is safe (INV-1, K1-REQ-05). An act is written
 * down the moment it is done and stays until {@link Journal.confirmed} says that it arrived; nothing else shortens
 * a journal, and nothing else may say "saved on this device" than {@link Journal.kept}.
 */
import { logFailure } from "@/lib/failure";
import { type Erased, type PageAct, revisionOf } from "../acts";
import {
  type Handed,
  type JournalAct,
  type JournalChange,
  type JournalHead,
  type JournalLocks,
  type JournalStore,
  type KeptJournal,
  ownerOf,
  type Stand,
} from "./journal-store";

const logJournal = logFailure("keeperbook.journal");

export type Unsent = Pick<JournalAct, "g" | "by" | "act">;

/** A page's journal that no window has in hand any more. */
export interface Orphan extends KeptJournal {
  release(): void;
}

export type JournalStart = Omit<
  JournalHead,
  "id" | "owner" | "handed" | "live" | "within" | "erased" | "strays" | "changedMs"
>;

export class Journal {
  private now: JournalHead;
  private acts: Unsent[] = [];
  private last = 0;
  /** Every act up to this one is on the disk. */
  private durable = 0;
  private broken = false;
  /** Raised when a write failed: what was under way then counts for nothing. */
  private round = 0;
  /** The try before the present one, if nobody answered it. */
  private unanswered: Handed | null = null;
  private headKept = false;
  private textKept = false;
  private writes: Promise<unknown> = Promise.resolve();
  /** What the next whole write takes away with it: journals this one replaces, and what waits for that. */
  private owed: {
    gone: readonly string[];
    move: { from: string; to: string } | null;
    written: readonly (() => void)[];
  } = { gone: [], move: null, written: [] };

  constructor(
    private readonly store: JournalStore,
    start: JournalStart,
    /** Told whenever {@link kept} or {@link failed} may have changed. */
    private readonly changed: () => void,
  ) {
    const owner = ownerOf(start.principal, start.server, start.domain, start.entryId);
    this.now = {
      handed: [],
      live: 0,
      within: 0,
      erased: {},
      strays: [],
      ...start,
      owner,
      id: `${owner}\n${start.writer}`,
      changedMs: Date.now(),
    };
  }

  get head(): JournalHead {
    return this.now;
  }

  /** What nobody confirmed yet, oldest first. */
  get unsent(): readonly Unsent[] {
    return this.acts;
  }

  /** The newest act's generation. */
  get latest(): number {
    return this.last;
  }

  /** Whether everything the drive may lack is on this device's disk. */
  get kept(): boolean {
    return !this.holdsWork || (!this.broken && this.durable >= this.last);
  }

  get failed(): boolean {
    return this.broken;
  }

  /** Whether act `g` may have been taken by somebody already. */
  mayBeThere(g: number): boolean {
    return wasGiven(this.now, g);
  }

  /** Where pictures of the page wait: under its present name, and under the one it had until the move is written. */
  get owners(): readonly string[] {
    const { move } = this.owed;
    return move === null ? [this.now.owner] : [this.now.owner, move.from];
  }

  /** Settles when what was written so far is on the disk, or failed. */
  settled(): Promise<unknown> {
    return this.writes;
  }

  private commit(change: JournalChange, upTo: number | null): Promise<boolean> {
    const { round } = this;
    const written = this.store.write(change).then(
      () => {
        if (round !== this.round) return false;
        if (upTo !== null) {
          this.durable = Math.max(this.durable, upTo);
          this.broken = false;
        }
        this.changed();
        return true;
      },
      (error: unknown) => {
        logJournal(error);
        this.headKept = false;
        if (round === this.round && upTo !== null) {
          this.round += 1;
          this.broken = true;
          this.textKept = false;
        }
        this.changed();
        return false;
      },
    );
    this.writes = written;
    return written;
  }

  /** Whether the drive may lack anything of the page. */
  get holdsWork(): boolean {
    return this.acts.length > 0 || this.now.unborn || this.now.gone;
  }

  /** All that is unsent, for a disk that may have none or a part of it. */
  private everything(stand: Stand | null): JournalChange {
    const journal = this.now.id;
    const { gone, move } = this.owed;
    const owed: JournalChange = { gone, ...(move === null ? {} : { picturesMove: move }) };
    if (!this.holdsWork) {
      this.headKept = false;
      this.textKept = false;
      return { ...owed, gone: [...gone, journal] };
    }
    this.headKept = true;
    const change: { -readonly [K in keyof JournalChange]: JournalChange[K] } = {
      ...owed,
      heads: [this.now],
      acts: this.acts.map((one) => ({ journal, ...one })),
    };
    if (stand === null) return change;
    this.textKept = true;
    this.now = { ...this.now, erased: {}, within: this.last };
    change.heads = [this.now];
    return { ...change, texts: [{ ...stand, id: journal }] };
  }

  /** The person did something; `before` is the page without it. */
  act(act: PageAct, before: Stand): void {
    const typed = this.typedOn(act);
    if (typed !== null) this.acts.pop();
    this.last += 1;
    const g = this.last;
    const one: Unsent = { g, by: this.now.writer, act: typed?.act ?? act };
    this.acts.push(one);
    const journal = this.now.id;
    let change: JournalChange = { acts: [{ journal, ...one }] };
    if (typed !== null) {
      change = { ...change, arrived: { journal, since: typed.g - 1, g: typed.g } };
    }
    if (this.broken) {
      // The text without this act, and all acts again: whichever the disk lacks.
      void this.whole(this.textKept ? null : before);
      return;
    }
    if (!this.headKept) {
      this.now = { ...this.now, changedMs: Date.now() };
      this.headKept = true;
      change = { ...change, heads: [this.now] };
    }
    if (!this.textKept) {
      this.textKept = true;
      this.now = { ...this.now, erased: {}, within: g - 1 };
      change = { ...change, heads: [this.now], texts: [{ ...before, id: journal }] };
    }
    void this.commit(change, g);
  }

  /**
   * Letters typed on in one box are one act, or a page typed offline for an hour would hold it once for every letter.
   * Not where the last one was given to somebody already, or is in the kept page: it may be there by itself.
   */
  private typedOn({ elements, rows, meta }: PageAct): Unsent | null {
    const last = this.acts[this.acts.length - 1];
    const plain = (one: Pick<PageAct, "elements" | "rows" | "meta">) =>
      one.rows === undefined && one.meta === undefined && one.elements.length === 1;
    if (last === undefined || !plain(last.act) || !plain({ elements, rows, meta })) return null;
    const [[was], [now]] = [last.act.elements, elements];
    const box = was.id === now.id && was.after !== null && was.after.line.startsWith("<div");
    if (!box || was.before === null || was.after?.line !== now.before?.line) return null;
    if (now.after === null || this.mayBeThere(last.g) || last.g <= this.now.within) return null;
    return { ...last, act: { elements: [{ ...now, before: was.before }] } };
  }

  /** The whole page as it is now: where a page without a file, or with a deleted one, is found again. */
  keepText(stand: Stand): Promise<boolean> {
    return this.whole(stand);
  }

  /** Writes everything, and with it does what an earlier step still owes. */
  private async whole(stand: Stand | null): Promise<boolean> {
    const { owed } = this;
    const written = await this.commit(this.everything(stand), this.last);
    if (!written || owed !== this.owed) return written;
    this.owed = { gone: [], move: null, written: [] };
    for (const tell of owed.written) tell();
    return written;
  }

  /** Writes down once more what the disk did not take. */
  again(stand: Stand): Promise<boolean> {
    return this.broken ? this.keepText(stand) : Promise.resolve(true);
  }

  /** Changes what is known of the page beside its acts. */
  update(more: Partial<Pick<JournalHead, "title" | "place" | "unborn" | "gone">>): void {
    const same = Object.entries(more).every(
      ([key, value]) =>
        JSON.stringify(this.now[key as keyof JournalHead]) === JSON.stringify(value),
    );
    if (same) return;
    const had = this.holdsWork;
    this.now = { ...this.now, ...more };
    if (had && !this.holdsWork) void this.whole(null);
    else void this.writeHead();
  }

  private writeHead(): Promise<boolean> {
    // Nothing of this page has to be on the disk: the next act writes it.
    if (!this.holdsWork) {
      this.headKept = false;
      return Promise.resolve(true);
    }
    this.headKept = true;
    return this.commit({ heads: [this.now] }, null);
  }

  /**
   * Everything up to `g` is about to be given away. Written before the bytes go: whoever finds this
   * journal later knows that they may have arrived.
   */
  hand(g: number): Promise<boolean> {
    // Of bytes without an answer only the newest count: they hold what the others held.
    const handed = this.now.handed.filter(({ contentId }) => contentId !== null);
    this.unanswered = this.now.handed.find(({ contentId }) => contentId === null) ?? null;
    this.now = {
      ...this.now,
      handed: [...handed, { g, since: 0, contentId: null, how: "sending" } as Handed],
    };
    return this.writeHead();
  }

  /**
   * The page is to be live: every act, those from before too, is given to the live file until {@link leftLive}.
   * Settles once that is written: whoever finds this journal later has to know that they may have arrived.
   */
  goLive(): Promise<boolean> {
    this.now = { ...this.now, live: Number.MAX_SAFE_INTEGER };
    return this.writeHead();
  }

  leftLive(): void {
    this.now = { ...this.now, live: this.last };
    void this.writeHead();
  }

  /** These were seen to go from the page, each at its revision. */
  saw(erased: Erased): void {
    if (!this.holdsWork) return;
    this.now = { ...this.now, erased: { ...this.now.erased, ...erased } };
    void this.writeHead();
  }

  /** What the drive answered about the bytes of `g`; `null`: it did not take them. */
  handed(g: number, answer: Pick<Handed, "contentId" | "how"> | null): void {
    // Bytes given earlier are still out there, of the same acts too: that these were refused says nothing of a try whose
    // answer was lost. It may be what they were refused for.
    const rest = this.now.handed.filter(
      ({ contentId }) => contentId !== null && contentId !== answer?.contentId,
    );
    if (this.unanswered !== null) rest.push(this.unanswered);
    this.now = {
      ...this.now,
      handed: answer === null ? rest : [...rest, { g, since: 0, ...answer }],
    };
    void this.writeHead();
  }

  /** The bytes called `contentId` lie, or will lie, in a file of their own beside the page. */
  stray(contentId: string): void {
    if (this.now.strays.includes(contentId)) return;
    this.now = { ...this.now, strays: [...this.now.strays, contentId] };
    void this.writeHead();
  }

  strayGone(contentId: string): void {
    this.now = { ...this.now, strays: this.now.strays.filter((one) => one !== contentId) };
    void this.writeHead();
  }

  /**
   * THE door for "it arrived": every act after `since`, up to and with `g`, is in the drive's file, which was read
   * and holds it, or in the live file, which let it go to the server. Nobody else shortens a journal.
   */
  confirmed(g: number, since = 0): void {
    const left = (one: { g: number }) => one.g <= since || one.g > g;
    const acts = this.acts.filter(left);
    // The kept page is from before them, and stays on the disk until the next act brings another.
    const erased: Record<string, number> = { ...this.now.erased };
    for (const { act } of this.acts.filter((one) => !left(one))) {
      for (const { id, before, after } of act.elements) {
        if (after !== null) delete erased[id];
        else if (before !== null) erased[id] = revisionOf(before.line);
      }
    }
    const handed = this.now.handed.filter((one) => one.g > g || one.since < since);
    if (acts.length === this.acts.length && handed.length === this.now.handed.length) return;
    this.acts = acts;
    this.now = { ...this.now, handed, erased };
    if (this.unanswered !== null && this.unanswered.g <= g) this.unanswered = null;
    // The next act brings the page as it is then: one from before would hold what was erased since.
    this.textKept = false;
    // Failing, it leaves acts there that arrived: doing them again changes nothing.
    if (!this.holdsWork) {
      this.broken = false;
      void this.whole(null);
    } else if (this.headKept || this.durable > 0) {
      void this.commit({ heads: [this.now], arrived: { journal: this.now.id, since, g } }, null);
    }
    this.changed();
  }

  /**
   * The drive gave the page its entry: the journal and the pictures move there in one step, or stay.
   */
  async moveTo(entryId: string, stand: Stand): Promise<boolean> {
    const was = this.now;
    const owner = ownerOf(was.principal, was.server, was.domain, entryId);
    this.now = { ...was, entryId, owner, id: `${owner}\n${was.writer}` };
    const from = this.owed.move?.from ?? was.owner;
    this.owed = { ...this.owed, gone: [...this.owed.gone, was.id], move: { from, to: owner } };
    return this.keepText(stand);
  }

  /** Takes over the work of windows that are no more; their journals go in the step that keeps it here. */
  async adopt(orphans: readonly Orphan[], stand: Stand): Promise<void> {
    const taken = new Map<Orphan, number>();
    for (const orphan of orphans) {
      const shift = this.last;
      const most = orphan.acts.reduce((g, one) => Math.max(g, one.g), 0);
      for (const { g, by, act } of orphan.acts) this.acts.push({ g: shift + g, by, act });
      this.last = shift + most;
      taken.set(orphan, shift);
      const { handed, strays, live } = orphan.head;
      const given = live === 0 ? 0 : shift + Math.min(live, most);
      this.now = {
        ...this.now,
        live: Math.max(this.now.live, given),
        handed: [
          ...this.now.handed,
          ...handed.map((one) => ({ ...one, g: shift + one.g, since: shift + one.since })),
        ],
        strays: [...new Set([...this.now.strays, ...strays])],
      };
    }
    this.changed();
    // Until it is kept here, theirs is the only one on the disk, and stays there.
    this.owed = {
      ...this.owed,
      gone: [...this.owed.gone, ...orphans.map(({ head }) => head.id)],
      written: [...this.owed.written, ...orphans.map(({ release }) => release)],
    };
    await this.keepText(stand);
  }

  /** Nothing of it is needed any more: all arrived, or the person threw it away. */
  forget(): Promise<unknown> {
    this.acts = [];
    this.broken = false;
    this.now = { ...this.now, unborn: false, gone: false, handed: [], strays: [] };
    return this.whole(null);
  }
}

/** Whether act `g` of a journal was given away: to a live file, or in bytes. */
export const wasGiven = ({ handed, live }: JournalHead, g: number): boolean =>
  g <= live || handed.some((one) => g > one.since && g <= one.g);

/** Whether a journal holds anything the drive may lack. */
export const holdsWork = ({ head, acts }: KeptJournal): boolean =>
  acts.length > 0 || head.unborn || head.gone;

/**
 * The journals of a page whose windows are gone: closed with work left, crashed or killed. Each is this
 * window's alone from here on.
 */
export async function orphansOf(
  store: JournalStore,
  locks: JournalLocks,
  owner: string,
  principal: string,
): Promise<Orphan[]> {
  const heads = (await store.heads(principal)).filter((head) => head.owner === owner);
  const found: Orphan[] = [];
  for (const head of heads.sort((a, b) => a.changedMs - b.changedMs)) {
    const release = await locks.take(head.writer);
    if (release === null) continue;
    // Read only now: until the lock was ours, its window could still write.
    const kept = await store.read(head.id);
    if (kept !== null && holdsWork(kept)) found.push({ ...kept, release });
    else {
      if (kept !== null) await store.write({ gone: [head.id] }).catch(logJournal);
      release();
    }
  }
  return found;
}

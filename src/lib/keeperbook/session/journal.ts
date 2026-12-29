/**
 * The one place that decides whether a person's work on a page is safe (INV-1, K1-REQ-05). An act is written
 * down the moment it is done and stays until {@link Journal.confirmed} says that it arrived; nothing else shortens
 * a journal, and nothing else may say "saved on this device" than {@link Journal.kept}.
 */
import { logFailure } from "@/lib/failure";
import { type Erased, type PageAct, revisionOf } from "../acts";
import {
  type Given,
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

export type Unsent = Pick<JournalAct, "g" | "by" | "n" | "said" | "act">;

/** What the core answered to a join of the acts its text holds: for each writer the number of its last one. */
export interface Told {
  readonly holds: Readonly<Record<string, number>> | null;
  readonly opening: string | null;
}

/** What is known of an act in a text; `"unsure"`: nobody can say, and the text itself is asked. */
export type Known = "there" | "not" | "unsure";

/** A page's journal that no window has in hand any more. */
export interface Orphan extends KeptJournal {
  /** Ancestor journal ids still awaiting deletion from disk when an in-memory handoff replaced them. */
  readonly gone?: readonly string[];
  /** Pending picture-owner move inherited across an in-memory handoff while the disk could not be written. */
  readonly move?: { readonly from: string; readonly to: string } | null;
  release(): void;
}

export type JournalStart = Omit<
  JournalHead,
  | "id"
  | "owner"
  | "handed"
  | "live"
  | "openings"
  | "sure"
  | "within"
  | "erased"
  | "strays"
  | "changedMs"
>;

export class Journal {
  private now: JournalHead;
  private acts: Unsent[] = [];
  private last = 0;
  /** Every act up to this one is on the disk. */
  private durable = 0;
  private broken = false;
  /** Something arrived and could not be taken from the disk: found there it would be done again, over whatever came since. */
  private littered = false;
  /** Raised when a write failed: what was under way then counts for nothing. */
  private round = 0;
  /** The try before the present one, if nobody answered it. */
  private unanswered: Handed | null = null;
  private headKept = false;
  private textKept = false;
  private writes: Promise<unknown> = Promise.resolve();
  /** How many writes are under way. */
  private under = 0;
  /** The writers that the live file was told of. */
  private readonly named = new Set<string>();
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
      openings: [],
      sure: 0,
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

  /** Whether everything the drive may lack is on this device's disk and all superseded journals are removed. */
  get kept(): boolean {
    return (
      this.owed.gone.length === 0 &&
      this.owed.move === null &&
      (!this.holdsWork || (!this.broken && this.durable >= this.last))
    );
  }

  /** Cleanup still owed to disk (superseded journals, picture moves, and lock releases) for in-memory handoff. */
  get pendingCleanup(): {
    readonly gone: readonly string[];
    readonly move: { readonly from: string; readonly to: string } | null;
    readonly written: readonly (() => void)[];
  } {
    return {
      gone: [...this.owed.gone],
      move: this.owed.move,
      written: [...this.owed.written],
    };
  }

  get failed(): boolean {
    return this.broken;
  }

  /** Whether act `g` may have been taken by somebody already. */
  mayBeThere(g: number): boolean {
    return wasGiven(this.now, g);
  }

  /** What `told` says of an act in the live text it came with. */
  known(one: Unsent, told: Told): Known {
    return knownOf(this.now, one, told);
  }

  /**
   * What the text holds of the acts somebody may still ask for: for each writer its last one, and 0 for a writer nobody asks
   * for any more, once no journal on the disk names an act of it.
   */
  holds(ending = false): Readonly<Record<string, number>> {
    const all: Record<string, number> = {};
    for (const one of this.acts) {
      const name = nameOf(one);
      if (one.n !== undefined) all[name] = Math.max(all[name] ?? 0, one.n);
    }
    // Not while a journal on the disk may still name them; this window itself goes on, until it says that it ends.
    const quiet = this.under === 0 && !this.broken && this.owed.gone.length === 0;
    const gone = [...this.named].filter(
      (by) => all[by] === undefined && quiet && (ending || by !== this.now.writer),
    );
    for (const by of Object.keys(all)) this.named.add(by);
    for (const by of gone) {
      all[by] = 0;
      this.named.delete(by);
    }
    return all;
  }

  /**
   * Gives the acts that `told` names, and that are not known to be in its text, another name: the core would take what is said
   * again for what it has. Those are the ones of `missing`, and what was given to another opening.
   */
  sayAnew(told: Told, missing: ReadonlySet<number>): void {
    const { holds } = told;
    if (holds === null) return;
    const said = crypto.randomUUID().slice(-8);
    const again = (one: Unsent) =>
      claims(one, holds) && (missing.has(one.g) || this.known(one, told) !== "there");
    if (this.acts.some(again)) {
      this.acts = this.acts.map((one) => (again(one) ? { ...one, said } : one));
    }
  }

  /** The server has every act up to `g` in its live text. */
  arrivedLive(g: number): void {
    // Written with the next change: found without it the text is asked, which costs nobody a word.
    this.now = { ...this.now, sure: Math.max(this.now.sure ?? 0, g) };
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
    this.under += 1;
    const written = this.store.write(change).then(
      () => {
        this.under -= 1;
        if (round !== this.round) return false;
        if (upTo !== null) {
          this.durable = Math.max(this.durable, upTo);
          this.broken = false;
        }
        this.changed();
        return true;
      },
      (error: unknown) => {
        this.under -= 1;
        logJournal(error);
        this.headKept = false;
        if (change.arrived !== undefined || (change.gone?.length ?? 0) > 0) this.littered = true;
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

  /** All that is unsent, for a disk that may have none or a part of it; `stand` has the acts up to `within`. */
  private everything(stand: Stand | null, within: number): JournalChange {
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
    this.now = { ...this.now, erased: {}, within };
    change.heads = [this.now];
    // In place of all it had: an act from before that this one took into itself would be done a second time.
    return { ...change, gone: [...gone, journal], texts: [{ ...stand, id: journal }] };
  }

  /** The person did something; `before` is the page without it. */
  act(act: PageAct, before: Stand): void {
    const typed = this.typedOn(act);
    if (typed !== null) this.acts.pop();
    this.last += 1;
    const g = this.last;
    const one: Unsent = { g, by: this.now.writer, n: g, act: typed?.act ?? act };
    this.acts.push(one);
    const journal = this.now.id;
    let change: JournalChange = { acts: [{ journal, ...one }] };
    if (typed !== null) {
      change = { ...change, arrived: { journal, since: typed.g - 1, g: typed.g } };
    }
    if (this.broken) {
      // The text without this act, and all acts again: whichever the disk lacks.
      void this.whole(before, g - 1);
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
  private typedOn(act: PageAct): Unsent | null {
    // The text that is kept with this act would have a part of what it is made of.
    if (!this.textKept || this.broken) return null;
    const last = this.acts[this.acts.length - 1];
    if (last === undefined || !typedAfter(last.act, act)) return null;
    const [[was], [now]] = [last.act.elements, act.elements];
    if (this.mayBeThere(last.g) || last.g <= this.now.within) return null;
    return { ...last, act: { elements: [{ ...now, before: was.before }] } };
  }

  /** The whole page as it is now: where a page without a file, or with a deleted one, is found again. */
  keepText(stand: Stand): Promise<boolean> {
    return this.whole(stand);
  }

  /** Writes everything, and with it does what an earlier step still owes. */
  private async whole(stand: Stand | null, within = this.last): Promise<boolean> {
    const { owed } = this;
    const written = await this.commit(this.everything(stand, within), this.last);
    if (!written || owed !== this.owed) return written;
    this.owed = { gone: [], move: null, written: [] };
    for (const tell of owed.written) tell();
    return written;
  }

  /** Whether the disk has to be written once more: it lacks something, or has something too much. */
  get owes(): boolean {
    return this.broken || this.littered || this.owed.gone.length > 0 || this.owed.move !== null;
  }

  /** Writes down once more what the disk did not take. */
  async again(stand: Stand): Promise<boolean> {
    if (!this.owes) return true;
    const written = await this.keepText(stand);
    if (written) this.littered = false;
    return written;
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

  /**
   * Makes one act of a run of letters typed into one box, once the core has it whole: `held` is what its text holds now. Until
   * then each edit's end is needed to tell what arrived. So a run never keeps more than {@link RUN} acts and those on their
   * way, however long somebody types without a connection.
   */
  compact(held: Readonly<Record<string, number>>): void {
    const { acts } = this;
    if (acts.length <= RUN || !this.headKept || this.owes) return;
    // Where something else is known of the acts before than of those after, they stay two.
    const ends = new Set([this.now.sure ?? 0, this.now.within]);
    for (const { g, since } of [...openingsOf(this.now), ...this.now.handed])
      ends.add(g).add(since);
    let [from, to] = [0, 0];
    for (let start = 0, at = 1; at <= acts.length; at += 1) {
      const [was, one] = [acts[at - 1], acts[at]];
      const goesOn =
        one !== undefined &&
        nameOf(one) === nameOf(was) &&
        (one.n ?? Number.POSITIVE_INFINITY) <= (held[nameOf(one)] ?? 0) &&
        !between(ends, was.g, one.g) &&
        typedAfter(was.act, one.act);
      if (goesOn) continue;
      if (at - start > to - from) [from, to] = [start, at];
      start = at;
    }
    if (to - from <= RUN) return;
    const [first, last] = [acts[from], acts[to - 1]];
    const [[was], [now]] = [first.act.elements, last.act.elements];
    const one: Unsent = { ...last, act: { elements: [{ ...now, before: was.before }] } };
    this.acts = [...acts.slice(0, from), one, ...acts.slice(to)];
    const journal = this.now.id;
    void this.commit(
      { acts: [{ journal, ...one }], arrived: { journal, since: first.g - 1, g: last.g - 1 } },
      null,
    );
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
  hand(g: number, digest: string | null = null): Promise<boolean> {
    // Of bytes without an answer only the newest count: they hold what the others held.
    const handed = this.now.handed.filter(({ contentId }) => contentId !== null);
    this.unanswered = this.now.handed.find(({ contentId }) => contentId === null) ?? null;
    this.now = {
      ...this.now,
      handed: [...handed, { g, since: 0, contentId: null, digest, how: "sending" } as Handed],
    };
    return this.writeHead();
  }

  /**
   * The page is to be live: every act, those from before too, is given to the live file until {@link leftLive}.
   * Settles once that is written: whoever finds this journal later has to know that they may have arrived.
   */
  goLive(opening: string | null): Promise<boolean> {
    const openings = [
      ...this.ended().filter((one) => one.opening !== opening || one.g < EVER),
      { opening, since: 0, g: EVER },
    ];
    this.now = { ...this.now, live: EVER, openings };
    return this.writeHead();
  }

  /** The openings that acts were given to, each with the last act it can have. */
  private ended(): Given[] {
    const first = this.acts[0]?.g ?? this.last + 1;
    return openingsOf(this.now)
      .map((one) => ({ ...one, g: Math.min(one.g, this.last) }))
      .filter((one) => one.g >= first);
  }

  leftLive(): void {
    this.now = { ...this.now, live: this.last, openings: this.ended() };
    void this.writeHead();
  }

  /**
   * These were seen to go from the page, each at its revision, and `here` is what is on it now. It says what is not to be put
   * there again, and never that anything be taken away: a text may show less for a moment.
   */
  saw(gone: Erased, here: { has(id: string): boolean }): void {
    if (!this.holdsWork) return;
    const { erased } = this.now;
    const back = Object.keys(erased).some((id) => here.has(id));
    if (!back && Object.keys(gone).length === 0) return;
    const still = Object.entries({ ...erased, ...gone }).filter(([id]) => !here.has(id));
    this.now = { ...this.now, erased: Object.fromEntries(still) };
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
      handed: answer === null ? rest : [...rest, { g, since: 0, digest: null, ...answer }],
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
      for (const one of orphan.acts) {
        const { by, n, said, act } = one;
        const name = { ...(n === undefined ? {} : { n }), ...(said === undefined ? {} : { said }) };
        this.acts.push({ g: shift + one.g, by, ...name, act });
      }
      this.last = shift + most;
      taken.set(orphan, shift);
      const { handed, strays, live } = orphan.head;
      // It says something of every act up to one: theirs count on where nothing before them is unsure.
      const known = this.now.sure ?? 0;
      const sure = known === shift ? shift + Math.min(orphan.head.sure ?? 0, most) : known;
      const given = live === 0 ? 0 : shift + Math.min(live, most);
      const openings = openingsOf(orphan.head).map((one) => ({
        opening: one.opening,
        since: shift + one.since,
        g: shift + Math.min(one.g, most),
      }));
      this.now = {
        ...this.now,
        openings: [...openingsOf(this.now), ...openings],
        live: Math.max(this.now.live, given),
        sure,
        handed: [
          ...this.now.handed,
          ...handed.map((one) => ({ ...one, g: shift + one.g, since: shift + one.since })),
        ],
        strays: [...new Set([...this.now.strays, ...strays])],
      };
    }
    this.changed();
    // Until it is kept here, theirs (and any ancestor journals they inherited) are the only ones on disk, and stay there.
    const inheritedMove = orphans.find((one) => one.move != null)?.move ?? null;
    this.owed = {
      move: this.owed.move ?? inheritedMove,
      gone: [
        ...new Set([
          ...this.owed.gone,
          ...orphans.flatMap(({ head, gone }) => [head.id, ...(gone ?? [])]),
        ]),
      ],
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

/** The most acts one run of typing keeps, beside those on their way. */
export const RUN = 32;

const between = (ends: ReadonlySet<number>, before: number, after: number): boolean => {
  for (let at = before; at < after; at += 1) if (ends.has(at)) return true;
  return false;
};

/** Whether `next` is typing that goes on in the very box, and from the very words, that `act` left. */
function typedAfter(act: PageAct, next: PageAct): boolean {
  const plain = (one: PageAct) =>
    one.rows === undefined &&
    one.meta === undefined &&
    one.moved === undefined &&
    one.movedFrom === undefined &&
    one.elements.length === 1;
  if (!plain(act) || !plain(next)) return false;
  const [[was], [now]] = [act.elements, next.elements];
  const box = was.id === now.id && was.after?.line.startsWith("<div") === true;
  return box && was.before !== null && was.after?.line === now.before?.line && now.after !== null;
}

/** Whether act `g` of a journal was given away: to a live file, or in bytes. */
export const wasGiven = ({ handed, live }: JournalHead, g: number): boolean =>
  g <= live || handed.some((one) => g > one.since && g <= one.g);

/** What a live text calls the writer of an act. */
const nameOf = ({ by, said }: Unsent): string => (said === undefined ? by : `${by}~${said}`);

/** What a join says of an act of the journal `head`: in the opening the acts were given to it is a fact. */
export function knownOf(head: JournalHead, one: Unsent, { holds, opening }: Told): Known {
  if (holds === null || one.n === undefined) return "unsure";
  // In bytes, or in another opening, it may have come by way of the file.
  const has = ({ g, since }: { g: number; since: number }) => one.g > since && one.g <= g;
  // Given to another opening too: what this one names is only what a core carried over, and may not have found a place in it.
  const elsewhere = openingsOf(head).some(
    (given) => has(given) && (given.opening === null || given.opening !== opening),
  );
  if (elsewhere) return "unsure";
  if (claims(one, holds)) return "there";
  return head.handed.some(has) ? "unsure" : "not";
}

const claims = (one: Unsent, holds: Readonly<Record<string, number>>): boolean =>
  one.n !== undefined && one.n <= (holds[nameOf(one)] ?? 0);

/** Of a journal from before openings were named nobody knows which it was. */
const openingsOf = ({ openings, live }: JournalHead): readonly Given[] =>
  openings ?? (live === 0 ? [] : [{ opening: null, since: 0, g: live }]);

const EVER = Number.MAX_SAFE_INTEGER;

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
  const place = (head: JournalHead) => head.order ?? 0;
  for (const head of heads.sort((a, b) => place(a) - place(b))) {
    const release = await locks.take(head.writer);
    if (release === null) continue;
    // Read only now: until the lock was ours, its window could still write.
    const kept = await store.read(head.id).catch((error: unknown) => {
      // Not to be read now is not empty: whoever asks next has to find it, so nothing of the page stays in hand.
      release();
      for (const one of found) one.release();
      throw error;
    });
    if (kept !== null && holdsWork(kept)) found.push({ ...kept, release });
    else {
      if (kept !== null) await store.write({ gone: [head.id] }).catch(logJournal);
      release();
    }
  }
  return found;
}

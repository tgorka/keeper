/**
 * Test-only: a journal store in memory that behaves as a disk does. A write counts when it completes, not
 * when it is asked; a kill loses what had not completed, and the locks of the windows that were killed.
 */
import { inOrder } from "./journal-order";
import type {
  JournalAct,
  JournalChange,
  JournalHead,
  JournalLocks,
  JournalPicture,
  JournalStore,
  JournalText,
  KeptJournal,
} from "./journal-store";

/** Keep `memory-store.ts` free of runtime imports from `journal-store.ts` (tests mock `journal-store` with `MemoryDisk`). */
const LEGACY_HEADS_CHANGED = "legacy journal heads changed";

/** The window that wrote is no more. */
const GONE = new Error("the window ended");

export class MemoryDisk implements JournalStore {
  readonly headsKept = new Map<string, JournalHead>();
  readonly texts = new Map<string, JournalText>();
  readonly acts = new Map<string, JournalAct>();
  readonly picturesKept = new Map<string, JournalPicture>();
  /** Every write fails, as on a full disk. */
  broken = false;
  /** How long a write takes; 0 for the end of the task. */
  slowMs = 0;
  private lives = 0;
  private last: Promise<unknown> = Promise.resolve();

  /** Everything under way is lost, as when the process ends. */
  kill(): void {
    this.lives += 1;
  }

  /** `lives`: whether the window that writes still lives when the write would complete. */
  write(change: JournalChange, lives: () => boolean = () => true): Promise<void> {
    const life = this.lives;
    const copy = {
      ...structuredClone({ ...change, pictures: undefined }),
      pictures: change.pictures,
    };
    const done = this.last.then(async () => {
      if (this.slowMs > 0) await new Promise((resolve) => setTimeout(resolve, this.slowMs));
      if (life !== this.lives || !lives()) throw GONE;
      if (this.broken) throw new Error("the disk is full");
      this.apply(copy);
    });
    this.last = Promise.allSettled([done]);
    // Nobody is left to be told.
    return done.catch((error: unknown) =>
      error === GONE ? new Promise<void>(() => {}) : Promise.reject(error),
    );
  }

  private apply(change: JournalChange): void {
    const drop = (journal: string, since: number, g: number) => {
      for (const [key, act] of this.acts) {
        if (act.journal === journal && act.g > since && act.g <= g) this.acts.delete(key);
      }
    };
    const heads = inOrder(change.heads ?? [], [...this.headsKept.values()]);
    for (const id of change.gone ?? []) {
      this.headsKept.delete(id);
      this.texts.delete(id);
      drop(id, 0, Number.MAX_SAFE_INTEGER);
    }
    for (const head of heads) this.headsKept.set(head.id, head);
    for (const text of change.texts ?? []) this.texts.set(text.id, text);
    for (const act of change.acts ?? []) this.acts.set(`${act.journal}\n${act.g}`, act);
    if (change.arrived !== undefined) {
      const { journal, since, g } = change.arrived;
      drop(journal, since, g);
    }
    for (const one of change.pictures ?? []) this.picturesKept.set(`${one.owner}|${one.src}`, one);
    for (const { owner, src } of change.picturesGone ?? []) {
      this.picturesKept.delete(`${owner}|${src}`);
    }
    if (change.picturesMove !== undefined) {
      const { from, to } = change.picturesMove;
      for (const [key, one] of [...this.picturesKept]) {
        if (one.owner !== from) continue;
        this.picturesKept.delete(key);
        this.picturesKept.set(`${to}|${one.src}`, { ...one, owner: to });
      }
    }
    const sameIds = (matching: readonly JournalHead[], expected: readonly string[]): boolean => {
      if (matching.length !== expected.length) return false;
      const want = new Set(expected);
      return want.size === expected.length && matching.every((head) => want.has(head.id));
    };
    if (change.adoptOwner !== undefined) {
      const { from, to, principal, headIds } = change.adoptOwner;
      const matching = [...this.headsKept.values()].filter((head) => head.owner === from);
      if (!sameIds(matching, headIds)) throw new Error(LEGACY_HEADS_CHANGED);
      for (const head of matching) {
        this.headsKept.set(head.id, { ...head, owner: to, principal });
      }
      for (const [key, one] of [...this.picturesKept]) {
        if (one.owner !== from) continue;
        this.picturesKept.delete(key);
        const dest = `${to}|${one.src}`;
        if (!this.picturesKept.has(dest)) {
          this.picturesKept.set(dest, { ...one, owner: to });
        }
      }
    }
    if (change.discardOwner !== undefined) {
      const { owner, headIds } = change.discardOwner;
      const matching = [...this.headsKept.values()].filter((head) => head.owner === owner);
      if (!sameIds(matching, headIds)) throw new Error(LEGACY_HEADS_CHANGED);
      for (const head of matching) {
        this.headsKept.delete(head.id);
        this.texts.delete(head.id);
        drop(head.id, 0, Number.MAX_SAFE_INTEGER);
      }
      for (const [key, one] of [...this.picturesKept]) {
        if (one.owner !== owner) continue;
        this.picturesKept.delete(key);
      }
    }
  }

  async heads(principal: string): Promise<readonly JournalHead[]> {
    await this.last;
    return structuredClone(
      [...this.headsKept.values()].filter((head) => head.principal === principal),
    );
  }

  async allHeads(): Promise<readonly JournalHead[]> {
    await this.last;
    return structuredClone([...this.headsKept.values()]);
  }

  async read(id: string) {
    await this.last;
    return structuredClone(this.kept.find(({ head }) => head.id === id) ?? null);
  }

  /** Every journal as it is on the disk now. */
  get kept(): KeptJournal[] {
    return [...this.headsKept.values()].map((head) => {
      const acts = [...this.acts.values()].filter((act) => act.journal === head.id);
      return { head, text: this.texts.get(head.id) ?? null, acts: acts.sort((a, b) => a.g - b.g) };
    });
  }

  async pictures(owner: string): Promise<readonly JournalPicture[]> {
    await this.last;
    return [...this.picturesKept.values()].filter((one) => one.owner === owner);
  }

  async pictureOwners(principal: string): Promise<readonly string[]> {
    await this.last;
    const owners = [...this.picturesKept.values()].map(({ owner }) => owner);
    return [...new Set(owners)].filter((owner) => owner.startsWith(`${principal}\n`));
  }

  async allPictureOwners(): Promise<readonly string[]> {
    await this.last;
    return [...new Set([...this.picturesKept.values()].map(({ owner }) => owner))];
  }

  /** How much of any page is on the disk: acts, pages without a file, pages whose file is gone. */
  get work(): number {
    const whole = [...this.headsKept.values()].filter((head) => head.unborn || head.gone);
    return this.acts.size + whole.length;
  }

  /** The strokes and boxes the unsent acts put in, by id. */
  get elements(): string[] {
    return [...this.acts.values()].flatMap(({ act }) =>
      act.elements.filter(({ after }) => after !== null).map(({ id }) => id),
    );
  }
}

/** Locks of windows a test opens and kills. */
export class MemoryLocks implements JournalLocks {
  private readonly held = new Set<string>();

  async hold(writer: string): Promise<() => void> {
    this.held.add(writer);
    return () => this.held.delete(writer);
  }

  async take(writer: string): Promise<(() => void) | null> {
    if (this.held.has(writer)) return null;
    return this.hold(writer);
  }

  lives(writer: string): boolean {
    return this.held.has(writer);
  }

  /** The windows of these writers are gone; without them, all windows. */
  kill(writers?: readonly string[]): void {
    for (const one of writers ?? [...this.held]) this.held.delete(one);
  }
}

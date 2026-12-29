import type { PageModel } from "@/lib/keeperbook/types";

/** Letters typed closer together than this are taken back together. */
export const TYPING_PAUSE_MS = 1200;

/**
 * Undo as a person counts it. The model takes back one act at a time, and every letter is an act, because it is sent as
 * it is typed; here a run of typing in one box is one step. Everything else stays one step for each act.
 */
export class PageHistory {
  private readonly undos: number[] = [];
  private redos: number[] = [];
  private typing: { readonly id: string; readonly at: number } | null = null;
  private letters: string | null = null;

  constructor(
    private readonly model: PageModel,
    private readonly now: () => number = () => performance.now(),
  ) {}

  /** Counts the acts from now on; the answer stops it. It can be followed again: Strict Mode does so at once. */
  follow(): () => void {
    let { meta } = this.model.doc;
    return this.model.subscribe((change) => {
      const before = meta;
      ({ meta } = change.doc);
      if (change.origin !== "local") return;
      // Moving rescued letters into a box of their own is not an undoable user step and must not wipe redo.
      if (change.moved !== undefined) return;
      // A name belongs to the file too: undo leaves it alone, and it is no step of what was written.
      const named = before.title !== meta.title && change.touched?.size === 0;
      const same = before.template === meta.template && before.width === meta.width;
      if (named && same && !change.bandsChanged) return;
      this.redos = [];
      const at = this.now();
      const goesOn =
        this.letters !== null &&
        this.typing?.id === this.letters &&
        at - this.typing.at < TYPING_PAUSE_MS &&
        this.undos.length > 0;
      if (goesOn) this.undos[this.undos.length - 1] += 1;
      else this.undos.push(1);
      this.typing = this.letters === null ? null : { id: this.letters, at };
    });
  }

  /** Runs `act`, which sends letters of the box `id`. */
  typed(id: string, act: () => void): void {
    this.letters = id;
    try {
      act();
    } finally {
      this.letters = null;
    }
  }

  /** The next letter begins a step of its own. */
  pause(): void {
    this.typing = null;
  }

  /** `false`: somebody changed it since, so nothing was taken back. */
  undo(): boolean {
    return this.step(this.undos, this.redos, () => this.model.undo());
  }

  redo(): boolean {
    return this.step(this.redos, this.undos, () => this.model.redo());
  }

  private step(from: number[], to: number[], act: () => readonly unknown[]): boolean {
    this.pause();
    // Acts from before this page was shown count one by one.
    const count = from.pop() ?? 1;
    let done = 0;
    for (let i = 0; i < count; i += 1) if (act().length > 0) done += 1;
    if (done > 0) to.push(done);
    return done > 0;
  }
}

/**
 * This window's hold of one document that Rust keeps for the person on this device: what is pinned
 * and saved (`kept.ts`), and where they were (`history.ts`). Every window of keeper shows the same one,
 * so this mirrors it: it reads once when somebody first looks, again when Rust says it changed, and
 * sends one change at a time instead of the whole.
 *
 * A change shows at once and is taken back when Rust refuses it. Every call goes in its turn, never
 * two at a time, so an answer can never be older than the one before it.
 */
import type { Live } from "@/components/graph-journey/places/contract";
import { logFailure } from "@/lib/failure";

export interface Keeping<Doc, Change, Vm> {
  /** What a failure is logged under. */
  scope: string;
  get(): Promise<Vm>;
  send(change: Change): Promise<Vm>;
  watch(changed: () => void): Promise<void>;
  /** `vm` as this window holds it; throws where it does not read. */
  read(vm: Vm): Doc;
  /** `doc` after `change`, as Rust makes it: what shows for the moment its answer takes. */
  applied(doc: Doc, change: Change): Doc;
}

export interface Kept<Doc, Change> {
  doc: Live<Doc | null>;
  change(change: Change): Promise<void>;
}

export function keep<Doc, Change, Vm>(how: Keeping<Doc, Change, Vm>): Kept<Doc, Change> {
  const heard = new Set<() => void>();
  /** What Rust last answered. */
  let kept: Doc | null = null;
  /** Changes on their way to it, in order. */
  let sent: readonly Change[] = [];
  /** What the window shows: `kept` with what was `sent`. */
  let shown: Doc | null = null;
  let turn: Promise<unknown> = Promise.resolve();
  let watching = false;
  /** A read stands in the queue and has not begun. */
  let queued = false;
  /** The last read failed. */
  let missed = false;

  const inTurn = <T>(work: () => Promise<T>): Promise<T> => {
    const mine = turn.then(work, work);
    turn = mine;
    return mine;
  };

  const show = () => {
    const next = kept === null ? null : sent.reduce(how.applied, kept);
    // The same words are the same value: an echo of this window's own change draws nothing again.
    if (next === shown || JSON.stringify(next) === JSON.stringify(shown)) return;
    shown = next;
    for (const changed of [...heard]) changed();
  };

  const read = () => {
    // One read that has not begun answers for every change said before it does.
    if (queued) return;
    queued = true;
    inTurn(() => {
      queued = false;
      return how.get();
    })
      .then((vm) => {
        kept = how.read(vm);
        missed = false;
        show();
      })
      .catch((error: unknown) => {
        // The last good document stays; the next change, or the next to look, reads again.
        missed = true;
        logFailure(how.scope)(error);
      });
  };

  return {
    doc: {
      get: () => shown,
      subscribe(changed) {
        heard.add(changed);
        if (!watching) {
          watching = true;
          // First the ear, then the read: nothing said between them is missed.
          how
            .watch(read)
            .catch(logFailure(`${how.scope}.watch`))
            .then(read);
        } else if (missed) {
          read();
        }
        return () => heard.delete(changed);
      },
    },
    async change(change) {
      sent = [...sent, change];
      show();
      try {
        const vm = await inTurn(() => how.send(change));
        kept = how.read(vm);
      } finally {
        sent = sent.filter((one) => one !== change);
        show();
      }
    },
  };
}

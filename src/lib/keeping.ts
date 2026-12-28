/**
 * One thing that Rust keeps and something here shows. The newest press counts: an answer that was asked for before it, or while it was
 * on its way, says nothing of now. What was refused is not gone back from by memory, for what was shown before it may never have been
 * kept either: it is read again, once nothing more is on its way.
 */
export interface Keeping<T> {
  /** Shows what is kept now. */
  read(): Promise<void>;
  /** Rejects where `next` was not kept, and what is kept is shown again by then. */
  write(next: T): Promise<void>;
}

export function keeping<T>({
  get,
  set,
  show,
  unread,
  again = false,
}: {
  get(): Promise<T>;
  set(next: T): Promise<void>;
  show(now: T): void;
  /** It could not be read: nobody knows how it stands. */
  unread(raw: unknown): void;
  /** Read it after what was kept too: something else may decide it all the same. */
  again?: boolean;
}): Keeping<T> {
  /** It goes on as a write begins and as it ends. */
  let turn = 0;
  let writing = 0;
  let refused = false;
  const read = async () => {
    const asked = turn;
    const isOfNow = () => asked === turn && writing === 0;
    try {
      const now = await get();
      if (isOfNow()) show(now);
    } catch (raw) {
      if (isOfNow()) unread(raw);
    }
  };
  const write = async (next: T) => {
    turn += 1;
    writing += 1;
    try {
      await set(next);
    } catch (raw) {
      refused = true;
      throw raw;
    } finally {
      turn += 1;
      writing -= 1;
      if (writing === 0 && (refused || again)) {
        refused = false;
        await read();
      }
    }
  };
  return { read, write };
}

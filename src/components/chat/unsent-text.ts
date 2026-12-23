/**
 * What a composer knows of the one row its room's unsent text is kept in, where two windows keep
 * theirs in the same one (D-52). Each saves over the other, and a message sent from either takes the
 * row away. So a composer sets aside what it finds there and did not write, and puts it back once it
 * needs the row no more; and when it goes it puts back what was typed in it and not sent.
 *
 * What was sent never comes back: a text the other window read from the row and sent is known by the
 * message that then shows in the room, or waits there for Undo.
 */
import type { HeldSendVm } from "@/lib/ipc/gen/HeldSendVm";
import type { TimelineItemVm } from "@/lib/ipc/gen/TimelineItemVm";
import { accountsStore } from "@/lib/stores/accounts";

/** A message older than a text by more than this is not that text, sent: two clocks may differ. */
const CLOCKS_DIFFER_MS = 60_000;
/** Rust keeps so many characters of a text in the row, and says so after them (`cap_draft_body`). */
const ROW_KEEPS = 16_384;
const CLIPPED = "\n\n[keeper: draft clipped here";
/** A message that begins with so much of a text is that text gone on with, even inside a word. */
const SURELY_THE_SAME = 12;

interface Kept {
  text: string;
  atMs: number;
}

/** One of the person's own messages, in the timeline or held for Undo. */
interface Said {
  key: string;
  body: string;
  atMs: number;
}

/**
 * The other window's text of each room, which a save from here took out of the row. It outlives the
 * composer that set it aside: the next one on the room gives it back. An account that signs out takes
 * its own along.
 */
const asides = new Map<string, Kept>();
accountsStore.subscribe(({ hydrated, accounts }) => {
  if (!hydrated) return;
  for (const room of [...asides.keys()]) {
    if (!accounts.some(({ accountId }) => room.startsWith(`${accountId} `))) asides.delete(room);
  }
});

/** What is being written into each room's row from this page, also by a composer that went. */
const writing = new Map<string, Promise<unknown>>();

/** `write` is under way for `room`: the next composer on it reads the row after it. */
export function isWriting(room: string, write: Promise<unknown>): void {
  writing.set(room, write);
  const over = () => {
    if (writing.get(room) === write) writing.delete(room);
  };
  write.then(over, over);
}

/** Test-only: as a page that set nothing aside and writes nothing. */
export function forgetRowsForTest(): void {
  asides.clear();
  writing.clear();
}

/** Answers `read` once nothing is being written for `room`: at once where nothing is. */
export function afterWriting<T>(room: string, read: () => Promise<T>): Promise<T> {
  const write = writing.get(room);
  return write === undefined ? read() : write.then(read, read);
}

/** A text by a short mark of the whole of it: every save of a long session is remembered. */
function markOf(text: string): string {
  let [a, b] = [0xdeadbeef, 0x41c6ce57];
  for (let at = 0; at < text.length; at += 1) {
    const unit = text.charCodeAt(at);
    a = Math.imul(a ^ unit, 2654435761);
    b = Math.imul(b ^ unit, 1597334677);
  }
  return `${text.length}:${a >>> 0}:${b >>> 0}`;
}

/** What Rust keeps of `text` in the row, without its note. */
function asKept(text: string): string {
  const note = text.lastIndexOf(CLIPPED);
  if (note > 0) return text.slice(0, note);
  return text.length > ROW_KEEPS ? [...text].slice(0, ROW_KEEPS).join("") : text;
}

export class UnsentText {
  /** Typed here, neither sent nor emptied; `null` where there is none. */
  private typed: Kept | null = null;
  /** The texts read from the row or written to it here since this composer last left it. */
  private readonly known = new Set<string>();
  /** The last messages sent from here: they may show long after, once Undo let them go. */
  private sent: string[] = [];

  /** `room` is the account and the room, as the drafts' store has them. */
  constructor(private readonly room: string) {}

  /** The text to put back where the row holds nothing of another's. */
  get text(): string | null {
    return this.typed?.text ?? null;
  }

  /** Whether there is a text whose sending from the other window matters here. */
  get minds(): boolean {
    return this.typed !== null || asides.has(this.room);
  }

  /** The field holds `body` by what the person did here. */
  wrote(body: string): void {
    const text = body.trim();
    this.typed = text === "" ? null : { text, atMs: Date.now() };
  }

  /** What stands in the field is no text to put back: it goes, went, or is another device's. */
  spent(): void {
    this.typed = null;
  }

  /** `body` is being sent from here. */
  sends(body: string): void {
    this.sent = [...this.sent.slice(-4), body];
  }

  /** The row was read into the field, or is being written, as `body`. */
  row(body: string | null): void {
    if (body !== null) this.known.add(markOf(asKept(body)));
  }

  /** Whether the row that reads `body` holds a text that did not come from here. */
  isAnothers(body: string | null): body is string {
    return body !== null && body !== "" && !this.known.has(markOf(asKept(body)));
  }

  /** The row reads `body`, and is about to be written from here. */
  found(body: string | null): void {
    if (this.isAnothers(body)) asides.set(this.room, { text: body, atMs: Date.now() });
  }

  /**
   * This composer needs the row, which reads `body`, no more. What it should read then: another's text
   * that stands in it, or was set aside; `null` for none.
   */
  leaves(body: string | null): string | null {
    const aside = asides.get(this.room)?.text ?? null;
    const left = this.isAnothers(body) ? body : aside;
    asides.delete(this.room);
    // The same words written there later are another's.
    this.known.clear();
    return left;
  }

  /** Whether the row, once this composer goes, has a text to get back. */
  get setAside(): boolean {
    return asides.has(this.room);
  }

  /**
   * `after` is what the person's own messages are now, and `before` what they were. Whether the text
   * typed here is among what came, and so was sent from the other window.
   */
  sentAmong(before: readonly Said[], after: readonly Said[]): boolean {
    const had = new Set(before.map(({ key }) => key));
    const came = after.filter(({ key, body }) => !had.has(key) && !this.sent.includes(body));
    const since = ({ atMs }: Kept) =>
      came.filter((message) => message.atMs >= atMs - CLOCKS_DIFFER_MS);
    // Set aside in the middle of a word, it may have been gone on with there.
    const aside = asides.get(this.room);
    if (
      aside !== undefined &&
      since(aside).some(({ body }) => body.startsWith(aside.text) || says(body, aside.text))
    ) {
      asides.delete(this.room);
    }
    const { typed } = this;
    if (typed === null || !since(typed).some(({ body }) => says(body, typed.text))) return false;
    this.typed = null;
    return true;
  }
}

/** Whether a message that reads `body` is `text`, sent as it was typed or gone on with. */
function says(body: string, text: string): boolean {
  if (text.startsWith("/") && !text.startsWith("//") && !text.includes("\n")) {
    // A command that sends says its words, with more of its own before them at most.
    const words = text.replace(/^\/\S*\s*/, "");
    return words !== "" && (body === words || body.endsWith(` ${words}`));
  }
  // The second slash only says that the line is no command.
  const line = text.startsWith("//") && !text.includes("\n") ? text.slice(1) : text;
  if (!body.startsWith(line)) return false;
  const next = body.slice(line.length, line.length + 1);
  return line.length >= SURELY_THE_SAME || !/[\p{L}\p{N}]/u.test(next);
}

export const saidIn = (items: readonly TimelineItemVm[]): Said[] =>
  items.flatMap((item) =>
    item.kind === "message" && item.isOwn
      ? [{ key: item.key, body: item.body, atMs: item.timestamp }]
      : [],
  );

export const heldIn = (rows: readonly HeldSendVm[] | undefined): Said[] =>
  (rows ?? []).map(({ id, body, heldAtMs }) => ({ key: id, body, atMs: heldAtMs }));

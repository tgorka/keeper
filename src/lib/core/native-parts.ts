/**
 * The browser side of keeper-web-host's parts (KD/AD-6, story E04 S1): a
 * `keeper.wire.v1` line longer than the browser's host-to-browser limit (1 MiB)
 * reaches the extension as numbered `part` messages, sent in order and never
 * interleaved with anything. The reassembler joins them back into the line's
 * JSON text and refuses any other sequence.
 */

/** One part of a long line, as keeper-web-host sends it. */
export type NativePart = {
  type: "part";
  /** The host's number for the line the part belongs to. */
  id: number;
  /** 0-based, in order. */
  index: number;
  count: number;
  /** A slice of the line's JSON text. */
  data: string;
};

/** The longest line keeper sends: `keeper.wire.v1`'s `MAX_LINE_BYTES` (4 MiB, UTF-8). */
export const MAX_LINE_BYTES = 4 * 1024 * 1024;

/**
 * The most parts one line may take. The host cuts a line into slices of up to half of its 1 MiB
 * message limit, so a 4 MiB line takes 9; anything far past that is no line of keeper's.
 */
export const MAX_PARTS = 64;

/** A message from the host: a part, or a whole frame. */
export type NativeMessage = NativePart | { type: string; [field: string]: unknown };

/** Takes each message from the host in order; see {@link createReassembler}. */
export type Reassembler = (message: unknown) => string | null;

function isObject(message: unknown): message is NativeMessage {
  return typeof message === "object" && message !== null && !Array.isArray(message);
}

function isPart(message: NativeMessage): message is NativePart {
  return message.type === "part";
}

function wellFormed(part: NativePart): boolean {
  return (
    Number.isSafeInteger(part.id) &&
    Number.isSafeInteger(part.index) &&
    Number.isSafeInteger(part.count) &&
    part.index >= 0 &&
    part.count >= 1 &&
    part.count <= MAX_PARTS &&
    part.index < part.count &&
    typeof part.data === "string"
  );
}

/**
 * A reassembler for one native port: give it every message the port delivers, in order. It
 * answers a whole frame's JSON text (a message that is no part, or a line's last part), or `null`
 * while a line's parts are still coming. A message that is no object, a part out of order,
 * missing, repeated, of another line before its line ended, a whole frame in the middle of a line,
 * more than {@link MAX_PARTS} parts or more than {@link MAX_LINE_BYTES} of text throws: the port
 * must be closed, nothing of that line is delivered, and the reassembler stays broken — every
 * later message throws too.
 */
export function createReassembler(): Reassembler {
  const encoder = new TextEncoder();
  let pending: { id: number; count: number; data: string[]; bytes: number } | null = null;
  let broken: string | null = null;
  const fail = (reason: string): never => {
    broken = reason;
    pending = null;
    throw new Error(reason);
  };
  return (message: unknown) => {
    if (broken !== null) {
      throw new Error(`the reassembler is broken (${broken}); close the port`);
    }
    if (!isObject(message)) {
      return fail("a message from keeper is not an object");
    }
    if (!isPart(message)) {
      if (pending !== null) {
        return fail(`keeper's line ${pending.id} ended before its parts did`);
      }
      return JSON.stringify(message);
    }
    if (!wellFormed(message)) {
      return fail("a part from keeper is not well formed");
    }
    if (pending === null) {
      if (message.index !== 0) {
        return fail(`keeper's line ${message.id} began at part ${message.index}`);
      }
      pending = { id: message.id, count: message.count, data: [], bytes: 0 };
    } else if (message.id !== pending.id || message.count !== pending.count) {
      return fail(`a part of keeper's line ${message.id} came inside line ${pending.id}`);
    } else if (message.index !== pending.data.length) {
      return fail(
        `keeper's line ${pending.id}: part ${message.index} came where ${pending.data.length} was due`,
      );
    }
    // Every UTF-16 unit is at least one UTF-8 byte: a slice longer in units
    // than the room left is refused before it is encoded.
    if (message.data.length > MAX_LINE_BYTES - pending.bytes) {
      return fail(`keeper's line ${pending.id} is longer than ${MAX_LINE_BYTES} bytes`);
    }
    pending.bytes += encoder.encode(message.data).length;
    if (pending.bytes > MAX_LINE_BYTES) {
      return fail(`keeper's line ${pending.id} is longer than ${MAX_LINE_BYTES} bytes`);
    }
    pending.data.push(message.data);
    if (pending.data.length < pending.count) {
      return null;
    }
    const whole = pending.data.join("");
    pending = null;
    return whole;
  };
}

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

/** A message from the host: a part, or a whole frame. */
export type NativeMessage = NativePart | { type: string; [field: string]: unknown };

/** Takes each message from the host in order; see {@link createReassembler}. */
export type Reassembler = (message: NativeMessage) => string | null;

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
    part.index < part.count &&
    typeof part.data === "string"
  );
}

/**
 * A reassembler for one native port: give it every message the port delivers, in order. It
 * answers a whole frame's JSON text (a message that is no part, or a line's last part), or `null`
 * while a line's parts are still coming. A part out of order, missing, repeated, of another line
 * before its line ended, or a whole frame in the middle of a line, throws: the port must be closed,
 * and nothing of that line is delivered.
 */
export function createReassembler(): Reassembler {
  let pending: { id: number; count: number; data: string[] } | null = null;
  return (message) => {
    if (!isPart(message)) {
      if (pending !== null) {
        throw new Error(`keeper's line ${pending.id} ended before its parts did`);
      }
      return JSON.stringify(message);
    }
    if (!wellFormed(message)) {
      throw new Error("a part from keeper is not well formed");
    }
    if (pending === null) {
      if (message.index !== 0) {
        throw new Error(`keeper's line ${message.id} began at part ${message.index}`);
      }
      pending = { id: message.id, count: message.count, data: [] };
    } else if (message.id !== pending.id || message.count !== pending.count) {
      throw new Error(`a part of keeper's line ${message.id} came inside line ${pending.id}`);
    } else if (message.index !== pending.data.length) {
      throw new Error(
        `keeper's line ${pending.id}: part ${message.index} came where ${pending.data.length} was due`,
      );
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

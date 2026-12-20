/**
 * A `keeper.wire.v1` call id (`keeper_wire_api::is_call_id`): a ULID in its canonical spelling —
 * 26 characters of Crockford base32, upper case, the first at most `7` — from a 48-bit time in
 * milliseconds and 80 random bits.
 */

/** Crockford's base32: no `I`, `L`, `O` or `U`. */
const CROCKFORD = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/** The largest time a ULID holds: 2^48 - 1 milliseconds. */
const MAX_TIME = 2 ** 48 - 1;

/** Fills `bytes` with random bits; `crypto.getRandomValues` unless a test gives its own. */
export type RandomFill = (bytes: Uint8Array) => void;

const cryptoFill: RandomFill = (bytes) => {
  globalThis.crypto.getRandomValues(bytes);
};

/** A fresh call id at `now` (Unix milliseconds). */
export function newCallId(now: number = Date.now(), fill: RandomFill = cryptoFill): string {
  if (!Number.isSafeInteger(now) || now < 0 || now > MAX_TIME) {
    throw new RangeError(`a ULID's time is 0 to 2^48 - 1 milliseconds, not ${now}`);
  }
  const time: string[] = [];
  let rest = now;
  for (let i = 0; i < 10; i += 1) {
    time.unshift(CROCKFORD.charAt(rest % 32));
    rest = Math.floor(rest / 32);
  }
  const random = new Uint8Array(10);
  fill(random);
  let out = time.join("");
  // 80 bits as sixteen 5-bit groups, most significant first.
  let buffer = 0;
  let bits = 0;
  for (const byte of random) {
    buffer = (buffer << 8) | byte;
    bits += 8;
    while (bits >= 5) {
      bits -= 5;
      out += CROCKFORD.charAt((buffer >> bits) & 31);
    }
    buffer &= (1 << bits) - 1;
  }
  return out;
}

/** Whether `id` is a call id as `keeper_wire_api::is_call_id` reads one. */
export function isCallId(id: string): boolean {
  return /^[0-7][0-9A-HJKMNP-TV-Z]{25}$/.test(id);
}

/**
 * A web address as a person gives it (graph-modules E07 S1, D-83). What a node may have for one is Rust's to
 * say (`source_edits.rs`); here is only what comes before that: whether what was pasted is one address, and
 * its letters written the way an address writes them.
 */

/** `text`, when it is one web address and nothing else. */
export function oneWebAddress(text: string): string | null {
  const only = text.trim();
  return /^https?:\/\/[^\s/?#]\S*$/i.test(only) ? only : null;
}

const beyondAscii = /[^\p{ASCII}]+/gu;

/**
 * `text` without the space around it, and with the letters beyond ASCII encoded, as a browser sends them: a
 * host's in its own way (`xn--`), any other's as `%XX`. Nothing else is touched: no slash is added, and no
 * parameter goes.
 */
export function asciiAddress(text: string): string {
  const only = text.trim();
  const [, scheme = "", host = "", rest = only] = /^(https?:\/\/)([^/?#]*)(.*)$/is.exec(only) ?? [];
  return `${scheme}${asciiHost(host)}${rest.replace(beyondAscii, encoded)}`;
}

/** Half a character, which a broken paste may hold, has no encoding: it stays, and Rust refuses it. */
function encoded(letters: string): string {
  try {
    return encodeURIComponent(letters);
  } catch {
    return letters;
  }
}

function asciiHost(host: string): string {
  // One with a sign-in before it is refused as it is, with that reason.
  if (host.search(beyondAscii) < 0 || host.includes("@")) return host;
  try {
    return new URL(`https://${host}`).host;
  } catch {
    return host;
  }
}

/** Why handing `address` on failed, for the log: what refuses an address repeats it, and a log keeps none. */
export const withoutAddress = (raw: unknown, address: string): Error => {
  const { message } = (raw ?? {}) as { message?: unknown };
  const why = typeof message === "string" ? message : String(raw);
  return new Error(address === "" ? why : why.split(address).join("<address>"));
};

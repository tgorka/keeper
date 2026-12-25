const LETTERS = "abcdefghijklmnopqrstuvwxyz";
const SIGNS = `${LETTERS}0123456789`;

/** A new element id: 10 characters of `[a-z0-9]`, starting with a letter. */
export function newElementId(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(10));
  let id = LETTERS[bytes[0] % LETTERS.length];
  for (let i = 1; i < bytes.length; i += 1) {
    id += SIGNS[bytes[i] % SIGNS.length];
  }
  return id;
}

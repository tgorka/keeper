/**
 * What another program's text holds that a person should know before it goes to a room (D-52): where
 * its links lead and whom it calls. Hints for reading, never a rule: nothing here opens a link, and
 * the whole text stands beside them.
 */

/** Endings a chat program makes a link of though nothing before says it is one. */
const PLAIN_HOSTS =
  "com|org|net|edu|gov|io|dev|app|ai|co|me|info|biz|xyz|link|page|site|online|top|live|eu|uk|de|pl|fr|es|it|nl|us|ca|ru|cn";

const LINK = new RegExp(
  [
    // An address with its scheme, `//` or not.
    String.raw`\b[a-z][a-z0-9+.-]{0,30}:\/\/[^\s<>"]+`,
    String.raw`\b(?:mailto|matrix|tel|sms|javascript|data):[^\s<>"]+`,
    // One without: `www.…`, a host with a path, a host with a well-known ending.
    String.raw`(?<![\p{L}\p{N}@/._:-])(?:www\.[^\s<>"]+|(?:[\p{L}\p{N}-]+\.)+\p{L}{2,}\/[^\s<>"]*|(?:[\p{L}\p{N}-]+\.)+(?:${PLAIN_HOSTS})(?![\p{L}\p{N}_-])(?:[:?#][^\s<>"]*)?)`,
  ].join("|"),
  "giu",
);

/**
 * The words that call a whole room, wherever they stand; `@name` and a whole Matrix id, but no mail
 * address; and the marks Slack and Discord keep a call in.
 */
const MENTION =
  /<[!@#][^>\s]+>|@(?:room|here|channel|everyone|all)(?![\p{L}\p{N}_])|(?<![\p{L}\p{N}_])@[\p{L}\p{N}_](?:[\p{L}\p{N}._=/+:-]*[\p{L}\p{N}_])?/giu;
/** One of {@link MENTION} that calls everybody: a chat program looks at no capitals, nor at a label. */
const WHOLE_ROOM =
  /^(?:@(room|here|channel|everyone|all)|<!(room|here|channel|everyone)(?:\|[^>]*)?>)$/iu;

/** `link` without what ends a sentence and not an address. */
function trimmed(link: string): string {
  let end = link.length;
  while (end > 0 && ".,;:!?)]}'”’".includes(link[end - 1])) end -= 1;
  return link.slice(0, end);
}

/**
 * Where a link leads, as a browser reads it: past a name written before an `@`, and with letters of
 * another alphabet spelled out (`xn--…`), so that a host which only looks like another does not.
 */
function hostOf(link: string): string {
  const url = /^[a-z][a-z0-9+.-]*:/iu.test(link) ? link : `https://${link}`;
  try {
    const { hostname, protocol } = new URL(url);
    return hostname === "" ? protocol.slice(0, -1) : hostname;
  } catch {
    return link;
  }
}

/** The hosts the links in `text` lead to, each once, in the order they stand. */
export function linkHosts(text: string): string[] {
  const links = [...text.matchAll(LINK)].map(([link]) => trimmed(link));
  return [...new Set(links.map(hostOf))];
}

export interface Mentions {
  /** The words that call everybody in the room, each once: a handful at most. */
  everybody: string[];
  /** Whom else it calls, each once, in the order they stand. */
  others: string[];
}

/** Whom `text` calls. */
export function mentions(text: string): Mentions {
  const [everybody, others] = [new Set<string>(), new Set<string>()];
  for (const [mention] of text.matchAll(MENTION)) {
    const whole = WHOLE_ROOM.exec(mention);
    if (whole === null) others.add(mention);
    else everybody.add(`@${(whole[1] ?? whole[2]).toLowerCase()}`);
  }
  return { everybody: [...everybody], others: [...others] };
}

/**
 * `text` as the composer sends it and never runs it: a line that begins with `/` is a command there,
 * and a second `/` before it is the messenger's own way to say that it is not
 * (`keeper_core::chat::commands`). Only one line is ever a command.
 */
export const neverACommand = (text: string): string =>
  isACommand(text) ? `/${text.trim()}` : text;

/** Whether a composer would take `text` for a command, were it typed there. */
export function isACommand(text: string): boolean {
  const line = text.trim();
  return line.startsWith("/") && !line.includes("\n");
}

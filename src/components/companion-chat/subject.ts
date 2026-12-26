import { plain } from "@/lib/people/people";

/**
 * What a message is about: the stone or file a person has before them on the map. `companion.send`
 * carries text alone, so the subject goes in the text, as one line the person can read in the
 * conversation and the agent can follow: its name and its `keeper://` address.
 */
export interface ChatSubject {
  title: string;
  /** `keeper://d/<drive>/node/<id>`. */
  link: string;
}

/** A name comes from a drive, where others write too: one line of it, and no longer than it needs. */
const TITLE_MAX = 120;

function oneLine(title: string): string {
  let line = "";
  for (const ch of title) {
    const at = ch.codePointAt(0) ?? 0;
    // Controls, line ends, and the marks that turn the direction of writing.
    const unsafe =
      at < 0x20 ||
      (at >= 0x7f && at <= 0x9f) ||
      at === 0x2028 ||
      at === 0x2029 ||
      (at >= 0x202a && at <= 0x202e) ||
      (at >= 0x2066 && at <= 0x2069);
    // The name stands in quotes: one of its own must not end them.
    line += unsafe ? " " : ch === '"' ? "'" : ch;
  }
  // What else is not seen is drawn as a sign: nobody sends a mark they do not know of.
  const short = plain(line.replace(/\s+/g, " ").trim());
  return short.length > TITLE_MAX ? `${short.slice(0, TITLE_MAX - 1).trimEnd()}…` : short;
}

/** The line alone and room to write under it: a draft for the person to go on from. */
export const aboutSubject = ({ title, link }: ChatSubject): string =>
  `About "${oneLine(title)}" (${link}):\n\n`;

/** `text` as it is sent: below the line that says what it is about. */
export function withSubject(text: string, subject: ChatSubject | null | undefined): string {
  return subject == null || text === "" ? text : `${aboutSubject(subject)}${text}`;
}

const SAID = /^About "([^"\n]*)" \((keeper:\/\/[^\s()]+)\):\n\n/;

/** A sent message taken apart again, so a conversation shows its subject as a line of its own. */
export function readSubject(text: string): { subject: ChatSubject | null; text: string } {
  const found = SAID.exec(text);
  if (found === null) return { subject: null, text };
  return { subject: { title: found[1], link: found[2] }, text: text.slice(found[0].length) };
}

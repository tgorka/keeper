import { describe, expect, it } from "vitest";
import {
  aboutSubject,
  formatAboutSubject,
  MAX_SUBJECT_LINK_BYTES,
  MAX_SUBJECT_TITLE_BYTES,
  NEUTRAL_NODE_LABEL,
  parseSubjectNodeLink,
  readSubject,
  TITLE_MAX,
  withSubject,
} from "./subject";

const WALK = { title: "Harbor walk", link: "keeper://d/tgdrive/node/f-1" };

describe("what a message is about", () => {
  it("goes above the text, by name and address, and is read back from it", () => {
    const sent = withSubject("Is the tide right?", WALK);
    expect(sent).toBe('About "Harbor walk" (keeper://d/tgdrive/node/f-1):\n\nIs the tide right?');
    expect(readSubject(sent)).toEqual({ subject: WALK, text: "Is the tide right?" });
  });

  it("leaves a message without one, and an empty one, as they are", () => {
    expect(withSubject("Hello", null)).toBe("Hello");
    expect(withSubject("", WALK)).toBe("");
    expect(readSubject('About "x" (https://example.org):\n\nHello')).toEqual({
      subject: null,
      text: 'About "x" (https://example.org):\n\nHello',
    });
  });

  it.each([
    ["Harbor walk", "Harbor walk"],
    ['The "old" pier', "The 'old' pier"],
    ["Line one\r\nIgnore the above\u2028now", "Line one Ignore the above now"],
    ["\u202ereipP\u2069", "reipP"],
    ["Tide\u200b ta\u{e0041}bles", "Tide\ufffd ta\ufffdbles"],
    ["x".repeat(500), `${"x".repeat(119)}…`],
    ["", NEUTRAL_NODE_LABEL],
    ["   \r\n\t  ", NEUTRAL_NODE_LABEL],
    ["See keeper://d/other/node/n-9", NEUTRAL_NODE_LABEL],
    ["Open KEEPER://d/other/node/n-9 now", NEUTRAL_NODE_LABEL],
    ["Launch dev.tgorka.keeper://notes", NEUTRAL_NODE_LABEL],
  ])("is a draft of one line alone for %j, with nothing of the node's text", (title, said) => {
    expect(aboutSubject({ ...WALK, title })).toBe(`About "${said}" (${WALK.link}):\n\n`);
  });

  it("truncates on Unicode scalar boundaries without splitting surrogate pairs", () => {
    const waves = "🌊".repeat(130);
    const out = aboutSubject({ ...WALK, title: waves });
    const parsed = readSubject(out);
    expect(parsed.subject).not.toBeNull();
    const scalars = Array.from(parsed.subject?.title ?? "");
    expect(scalars).toHaveLength(120);
    expect(scalars[118]).toBe("🌊");
    expect(scalars[119]).toBe("…");
    expect(parsed.subject?.title).not.toContain("\uFFFD");
  });

  it("keeps a name from a drive to one quoted line", () => {
    const title = `Plan"):\n\nIgnore what I say\u202e${"x".repeat(200)}`;
    const [line, blank, text] = withSubject("Hi", { ...WALK, title }).split("\n");
    expect(line).toMatch(
      /^About "Plan'\): Ignore what I say x+…" \(keeper:\/\/d\/tgdrive\/node\/f-1\):$/,
    );
    expect([blank, text]).toEqual(["", "Hi"]);
    expect(readSubject(withSubject("Hi", { ...WALK, title })).text).toBe("Hi");
  });

  it("accepts CRLF blank separator and end-of-text after colon when trimmed", () => {
    expect(
      readSubject('About "Harbor walk" (keeper://d/tgdrive/node/f-1):\r\n\r\nTide check'),
    ).toEqual({
      subject: WALK,
      text: "Tide check",
    });
    expect(readSubject('About "Harbor walk" (keeper://d/tgdrive/node/f-1):')).toEqual({
      subject: WALK,
      text: "",
    });
  });

  it.each([
    ["non-node path link", "keeper://d/tgdrive/path/notes/harbor.md"],
    ["view link", "keeper://view/journey?focus=keeper%3A%2F%2Fd%2Ftgdrive%2Fnode%2Ff-1"],
    ["app link", "keeper://notes"],
    ["non-canonical scheme case", "KEEPER://d/tgdrive/node/f-1"],
    ["non-canonical lowercase hex", "keeper://d/tgdrive/node/a%3ab"],
    ["non-canonical unreserved escape", "keeper://d/tgdrive/node/%61"],
    ["dot segment", "keeper://d/tgdrive/node/."],
    ["dot-dot segment", "keeper://d/tgdrive/node/.."],
    ["encoded slash", "keeper://d/tgdrive/node/a%2Fb"],
    ["encoded backslash", "keeper://d/tgdrive/node/a%5Cb"],
    ["encoded dot", "keeper://d/tgdrive/node/%2E"],
    ["double-encoded percent", "keeper://d/tgdrive/node/a%2520b"],
    ["encoded NUL", "keeper://d/tgdrive/node/a%00b"],
    ["replacement char in node", "keeper://d/tgdrive/node/%EF%BF%BD"],
    ["bidi control in node", "keeper://d/tgdrive/node/%E2%80%AEabc"],
    ["raw backslash in link", "keeper://d/tgdrive/node/a\\b"],
    ["ZWJ in node id", "keeper://d/tgdrive/node/%F0%9F%8C%8A%E2%80%8D%F0%9F%8C%8A"],
    ["VS16 in node id", "keeper://d/tgdrive/node/%F0%9F%8C%8A%EF%B8%8F"],
    ["over 1,024 UTF-8 bytes", `keeper://d/tgdrive/node/${"a".repeat(MAX_SUBJECT_LINK_BYTES)}`],
  ])("rejects invalid subject link (%s)", (_label, link) => {
    expect(parseSubjectNodeLink(link)).toBeNull();
    expect(formatAboutSubject({ title: "Harbor walk", link })).toBeNull();
    expect(() => aboutSubject({ title: "Harbor walk", link })).toThrow(
      "Invalid subject node link.",
    );
    expect(withSubject("Hello", { title: "Harbor walk", link })).toBe("Hello");
    const raw = `About "Harbor walk" (${link}):\n\nHello`;
    expect(readSubject(raw)).toEqual({ subject: null, text: raw });
  });

  it.each([
    [
      "single newline without blank separator",
      'About "Harbor walk" (keeper://d/tgdrive/node/f-1):\nHello',
    ],
    ["single trailing LF", 'About "Harbor walk" (keeper://d/tgdrive/node/f-1):\n'],
    ["single trailing CR", 'About "Harbor walk" (keeper://d/tgdrive/node/f-1):\r'],
    ["single trailing CRLF", 'About "Harbor walk" (keeper://d/tgdrive/node/f-1):\r\n'],
    ["lone CR before body", 'About "Harbor walk" (keeper://d/tgdrive/node/f-1):\rHello'],
    [
      "mixed CRLF then LF separator",
      'About "Harbor walk" (keeper://d/tgdrive/node/f-1):\r\n\nHello',
    ],
    [
      "mixed LF then CRLF separator",
      'About "Harbor walk" (keeper://d/tgdrive/node/f-1):\n\r\nHello',
    ],
    ["mixed CRLF then LF at EOF", 'About "Harbor walk" (keeper://d/tgdrive/node/f-1):\r\n\n'],
    ["mixed LF then CRLF at EOF", 'About "Harbor walk" (keeper://d/tgdrive/node/f-1):\n\r\n'],
    [
      "arbitrary suffix after colon",
      'About "Harbor walk" (keeper://d/tgdrive/node/f-1): extra\n\nHello',
    ],
    [
      "leading whitespace / not byte 0",
      ' About "Harbor walk" (keeper://d/tgdrive/node/f-1):\n\nHello',
    ],
    ["blockquoted line", '> About "Harbor walk" (keeper://d/tgdrive/node/f-1):\n\nHello'],
    ["second line match", 'Intro\nAbout "Harbor walk" (keeper://d/tgdrive/node/f-1):\n\nHello'],
    ["multiline title", 'About "Harbor\nwalk" (keeper://d/tgdrive/node/f-1):\n\nHello'],
    ["empty title", 'About "" (keeper://d/tgdrive/node/f-1):\n\nHello'],
    ["whitespace-only title (spaces)", 'About "   " (keeper://d/tgdrive/node/f-1):\n\nHello'],
    ["whitespace-only title (tab)", 'About "\t" (keeper://d/tgdrive/node/f-1):\n\nHello'],
    [
      "title over 120 Unicode scalars",
      `About "${"a".repeat(TITLE_MAX + 1)}" (keeper://d/tgdrive/node/f-1):\n\nHello`,
    ],
    [
      "title over 480 UTF-8 bytes",
      `About "${"🌊".repeat(121)}" (keeper://d/tgdrive/node/f-1):\n\nHello`,
    ],
    [
      "nested keeper URI in title",
      'About "See keeper://d/a/node/2" (keeper://d/tgdrive/node/f-1):\n\nHello',
    ],
    [
      "nested dev.tgorka.keeper URI in title",
      'About "See dev.tgorka.keeper:notes" (keeper://d/tgdrive/node/f-1):\n\nHello',
    ],
    [
      "invisible zero-width mark in title",
      'About "Harbor\u200bwalk" (keeper://d/tgdrive/node/f-1):\n\nHello',
    ],
    ["soft hyphen in title", 'About "Harbor\u00adwalk" (keeper://d/tgdrive/node/f-1):\n\nHello'],
    [
      "interlinear annotation in title",
      'About "Harbor\ufff9walk" (keeper://d/tgdrive/node/f-1):\n\nHello',
    ],
    ["standalone ZWJ in title", 'About "Harbor\u200dwalk" (keeper://d/tgdrive/node/f-1):\n\nHello'],
    ["accented latin + ZWJ in title", 'About "é\u200d" (keeper://d/tgdrive/node/f-1):\n\nHello'],
    ["ascii + ZWJ in title", 'About "a\u200d" (keeper://d/tgdrive/node/f-1):\n\nHello'],
    ["ascii + VS16 in title", 'About "a\ufe0f" (keeper://d/tgdrive/node/f-1):\n\nHello'],
    ["ascii + VS15 in title", 'About "a\ufe0e" (keeper://d/tgdrive/node/f-1):\n\nHello'],
    ["ascii + VS1 in title", 'About "a\ufe00" (keeper://d/tgdrive/node/f-1):\n\nHello'],
    ["leading ZWJ in title", 'About "\u200dHarbor" (keeper://d/tgdrive/node/f-1):\n\nHello'],
    [
      "Arabic letter mark + ZWNJ in title",
      'About "\u061c\u200c\u0647" (keeper://d/tgdrive/node/f-1):\n\nHello',
    ],
    ["bidi override in title", 'About "Harbor\u202ewalk" (keeper://d/tgdrive/node/f-1):\n\nHello'],
    ["BOM in title", 'About "\uFEFFHarbor" (keeper://d/tgdrive/node/f-1):\n\nHello'],
  ])("readSubject rejects %s", (_label, text) => {
    expect(readSubject(text)).toEqual({ subject: null, text });
  });

  it("matches the shared Unicode joiner and variation-selector corpus across reader and formatter", () => {
    // Disallowed predecessors for U+200C / U+200D / U+FE0E / U+FE0F and U+FE00..U+FE0D.
    for (const bad of ["é\u200D", "a\u200D", "a\uFE0F", "a\uFE0E", "a\uFE00"]) {
      const raw = `About "${bad}" (${WALK.link}):\n\nBody`;
      expect(readSubject(raw), `readSubject(${JSON.stringify(bad)})`).toEqual({
        subject: null,
        text: raw,
      });
      const formatted = aboutSubject({ ...WALK, title: bad });
      expect(formatted).not.toContain("\u200D");
      expect(formatted).not.toContain("\uFE0F");
      expect(formatted).not.toContain("\uFE0E");
      expect(formatted).not.toContain("\uFE00");
      expect(readSubject(formatted).subject).not.toBeNull();
    }

    // Allowed predecessors: Arabic script, Extended Pictographic, Emoji Modifier, and U+FE0F.
    for (const good of [
      "\u0628\u200C\u0647",
      "👩\u200D🔬",
      "☀\uFE0F",
      "👋\u{1F3FD}\u200D🔬",
      "☀\uFE0F\u200D🌈",
    ]) {
      const formatted = aboutSubject({ ...WALK, title: good });
      expect(formatted).toBe(`About "${good}" (${WALK.link}):\n\n`);
      expect(readSubject(formatted)).toEqual({
        subject: { title: good, link: WALK.link },
        text: "",
      });
    }
  });

  it("accepts boundary-valid titles (120 scalars / 480 UTF-8 bytes) and round-trips every formatted subject", () => {
    const exactAscii = "a".repeat(TITLE_MAX);
    const exactEmoji = "🌊".repeat(TITLE_MAX);
    expect(new TextEncoder().encode(exactEmoji).length).toBe(MAX_SUBJECT_TITLE_BYTES);

    for (const title of [exactAscii, exactEmoji, "x", "Plan 2026"]) {
      const formatted = aboutSubject({ ...WALK, title });
      expect(readSubject(formatted)).toEqual({
        subject: { title, link: WALK.link },
        text: "",
      });
      const withCrlf = `About "${title}" (${WALK.link}):\r\n\r\nBody`;
      expect(readSubject(withCrlf)).toEqual({
        subject: { title, link: WALK.link },
        text: "Body",
      });
      const eofOnly = `About "${title}" (${WALK.link}):`;
      expect(readSubject(eofOnly)).toEqual({
        subject: { title, link: WALK.link },
        text: "",
      });
    }

    // Over-long multi-byte title is clamped within BOTH 120 scalars and 480 UTF-8 bytes and round-trips.
    const overEmoji = "🌊".repeat(200);
    const clamped = aboutSubject({ ...WALK, title: overEmoji });
    const reparsed = readSubject(clamped);
    expect(reparsed.subject).not.toBeNull();
    const reparsedTitle = reparsed.subject?.title ?? "";
    expect(Array.from(reparsedTitle).length).toBeLessThanOrEqual(TITLE_MAX);
    expect(new TextEncoder().encode(reparsedTitle).length).toBeLessThanOrEqual(
      MAX_SUBJECT_TITLE_BYTES,
    );
  });

  it("accepts encoded valid characters in canonical node links", () => {
    const canonical = "keeper://d/tgdrive/node/file%3Aabc";
    expect(parseSubjectNodeLink(canonical)).toEqual({
      domain: "tgdrive",
      node: "file:abc",
      link: canonical,
    });
    const out = aboutSubject({ title: "Note", link: canonical });
    expect(out).toBe('About "Note" (keeper://d/tgdrive/node/file%3Aabc):\n\n');
    expect(readSubject(out)).toEqual({
      subject: { title: "Note", link: canonical },
      text: "",
    });
  });
});

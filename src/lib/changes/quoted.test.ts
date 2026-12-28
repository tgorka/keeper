/** What a program wrote can neither speak in keeper's voice nor turn keeper's words round (story 4.5, the first review's 1). */
import { describe, expect, it } from "vitest";
import { framed, quoted } from "./quoted";

describe("between quotation marks", () => {
  it.each([
    [
      "marks that would end the quotation",
      "Tides” in the folder “Notes”. All is so",
      "Tides’ in the folder ‘Notes’. All is so",
    ],
    ["the end of its isolation and a turn", "Quay\u2069\u202E", "Quay[U+2069][U+202E]"],
    [
      "every sign that turns",
      "\u200E\u200F\u061C\u202A\u202B\u202C\u202D\u2066\u2067\u2068",
      "[U+200E][U+200F][U+061C][U+202A][U+202B][U+202C][U+202D][U+2066][U+2067][U+2068]",
    ],
    ["a line of its own", "Tides\nApprove", "Tides↵Approve"],
    [
      "what nobody sees",
      "a\u200Bb\uFEFF\u00AD\u3164\u{E0041}",
      "a[U+200B]b[U+FEFF][U+00AD][U+3164][U+E0041]",
    ],
    ["a joiner that joins nothing", "pay\u200Dpal", "pay[U+200D]pal"],
    ["a title of spaces alone", " \u00A0", "[U+0020][U+00A0]"],
    [
      "variation selectors off emoji and a joiner after one",
      "Notes\uFE0F\u200D\u{E0100}\u180B",
      "Notes[U+FE0F][U+200D][U+E0100][U+180B]",
    ],
    ["a bare variation selector", "\uFE0F", "[U+FE0F]"],
    [
      "Mongolian FVS4 and unassigned default-ignorable code points",
      "\u180FNotes\u2065\u{E0000}",
      "[U+180F]Notes[U+2065][U+E0000]",
    ],
    [
      "dangling emoji joiners and ZWNJ after emoji",
      "📝\u200D Notes 📝\u200C Notes ❤️\u200D",
      "📝[U+200D] Notes 📝[U+200C] Notes ❤️[U+200D]",
    ],
    [
      "non-ASCII space separators",
      "My\u00A0Notes\u200Ahere\u3000",
      "My[U+00A0]Notes[U+200A]here[U+3000]",
    ],
  ])("shows %s", (_what, text, says) => expect(quoted(text)).toBe(says));

  it("leaves writing alone: other scripts, pictures and marks of speech", () => {
    for (const text of [
      "Zażółć gęślą jaźń",
      "می\u200Cخواهم",
      "क्\u200Dष",
      "👩\u200D👧",
      "👩🏽\u200D🚀",
      "👩\u200D⚕\uFE0F",
      "❤\uFE0F",
      "❤\uFE0F\u200D🔥",
      "My Notes",
      'it’s 5" wide',
      "שלום",
    ])
      expect(quoted(text), text).toBe(text);
  });
});

it("keeps the lines and the marks of a text in a frame, and shows what is hidden in it", () => {
  expect(framed("“Ask”\n\tfirst\u202E")).toBe("“Ask”\n\tfirst[U+202E]");
});

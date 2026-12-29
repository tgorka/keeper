/**
 * What a program wrote, as it is shown between keeper's words (all-in-river story 4.5): so that it can neither speak in keeper's
 * voice nor turn keeper's words round. Everything quoted on a card, in a row and in Settings goes through here.
 */

/** Blank or nothing at all to the eye, and no sign of formatting to Unicode. */
const EMPTY = /[\u034F\u115F\u1160\u17B4\u17B5\u2800\u3164\uFFA0]/u;
/** Control and formatting: what turns the direction of writing, joins, parts and hides. */
const UNSEEN = /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u;
/** Default-ignorable code points (variation selectors, Mongolian FVS4, unassigned ignorables, …). */
const IGNORABLE = /\p{Default_Ignorable_Code_Point}/u;
/** Non-ASCII space separators (NBSP, hair space, …): visually identical to a plain space. */
const ODD_SPACE = /(?=\p{Zs})[^\u0020]/u;
const EMOJI = /\p{Extended_Pictographic}/u;
const EMOJI_BASE = /[\p{Extended_Pictographic}\p{Emoji_Modifier}]/u;
/** Scripts in which a joiner belongs to the writing. */
const JOINED_SCRIPT =
  /[\p{Script=Arabic}\p{Script=Syriac}\p{Script=Devanagari}\p{Script=Bengali}\p{Script=Gurmukhi}\p{Script=Gujarati}\p{Script=Oriya}\p{Script=Tamil}\p{Script=Telugu}\p{Script=Kannada}\p{Script=Malayalam}\p{Script=Sinhala}\p{Script=Khmer}\p{Script=Mongolian}]/u;
const isJoiner = (sign: string) => sign === "\u200C" || sign === "\u200D";

/** A sign nobody sees, by its number, as those who look it up write it. */
const shown = (sign: string): string =>
  `[U+${(sign.codePointAt(0) ?? 0).toString(16).toUpperCase().padStart(4, "0")}]`;

/** Marks like those keeper puts around a quotation would end it. */
const INNER: Readonly<Record<string, string>> = {
  "“": "‘",
  "„": "‘",
  "‟": "‘",
  "〝": "‘",
  "❝": "‘",
  "«": "‘",
  "”": "’",
  "〞": "’",
  "〟": "’",
  "❞": "’",
  "»": "’",
  "＂": "’",
};

function signs(text: string, keeps: (sign: string) => string | undefined): string {
  const cps = [...text];
  let before = "";
  let keptEmojiVs = false;
  let out = "";
  for (let i = 0; i < cps.length; i += 1) {
    const sign = cps[i];
    const next = cps[i + 1] ?? "";
    const kept = keeps(sign);
    if (kept !== undefined) {
      out += kept;
      keptEmojiVs = false;
    } else if ((sign === "\uFE0E" || sign === "\uFE0F") && EMOJI.test(before)) {
      out += sign;
      keptEmojiVs = sign === "\uFE0F";
    } else if (
      (isJoiner(sign) && JOINED_SCRIPT.test(before)) ||
      (sign === "\u200D" && (EMOJI_BASE.test(before) || keptEmojiVs) && EMOJI.test(next))
    ) {
      out += sign;
      keptEmojiVs = false;
    } else {
      out +=
        UNSEEN.test(sign) || EMPTY.test(sign) || IGNORABLE.test(sign) || ODD_SPACE.test(sign)
          ? shown(sign)
          : sign;
      keptEmojiVs = false;
    }
    before = sign;
  }
  return out;
}

/** `text` between quotation marks, in one line: a title, a tag, a name. */
export function quoted(text: string): string {
  // Spaces alone are a title too, and nobody would see it.
  if (text !== "" && text.trim() === "") return [...text].map(shown).join("");
  return signs(text, (sign) => (sign === "\n" ? "↵" : INNER[sign]));
}

/** `text` in a frame of its own, whole and in its lines: marks end nothing there. */
export const framed = (text: string): string =>
  signs(text, (sign) => (sign === "\n" || sign === "\t" ? sign : undefined));

/**
 * Who answers for the words of a field, said on the field itself or on what it stands in (`typed-fields.ts`). It imports nothing:
 * the window that unlocks keeper has a field too, and nothing else of keeper's.
 */
export type Says = "kept" | "nothing" | "secret" | "saved" | "unsaved" | "on-leaving";
/** The mark, as props of a field or of what it stands in. */
export type FieldMark = Readonly<{ "data-typed": Says }>;
const mark = (says: Says): FieldMark => ({ "data-typed": says });

/** Its editor keeps the words and is asked for them. */
export const KEPT = mark("kept");
/** A question, a filter, a word typed to confirm: there is nothing to keep. */
export const NOTHING_TO_KEEP = mark("nothing");
/** A password, a key, a code: neither read nor kept. */
export const SECRET = mark("secret");
/** What is typed is saved as the person leaves the field, and shown on. */
export const SAVED_ON_LEAVING = mark("on-leaving");
/** The field shows what is saved, or what is not yet: its form knows which. */
export const savedWhen = (isSaved: boolean): FieldMark => mark(isSaved ? "saved" : "unsaved");

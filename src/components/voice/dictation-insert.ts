/**
 * Cursor-aware draft insertion for local dictation (story 2.7, C2-REQ-20).
 *
 * Pure function: inserts dictated text at the active cursor or selection
 * without erasing anything the person typed before or during dictation, and
 * never submits the draft.
 */

export interface SelectionRange {
  start: number;
  end: number;
}

export interface InsertionResult {
  value: string;
  cursor: number;
}

const NO_LEADING_SPACE_BEFORE = /^[,.;:!?)}\]]/;

/**
 * Insert `dictated` into `current` at `selection` (or at the end when
 * `selection` is `null`), adding a single space before or after when needed so
 * adjacent words stay separated (e.g. `"/nixi"` + `"check build"` becomes
 * `"/nixi check build"`).
 */
export function insertDictatedText(
  current: string,
  dictated: string,
  selection: SelectionRange | null,
): InsertionResult {
  const clean = dictated.trim();
  const len = current.length;
  const start = selection === null ? len : Math.max(0, Math.min(selection.start, len));
  const end = selection === null ? len : Math.max(start, Math.min(selection.end, len));
  if (clean.length === 0) {
    return { value: current, cursor: end };
  }
  const before = current.slice(0, start);
  const after = current.slice(end);
  const needLead = before.length > 0 && !/\s$/.test(before) && !NO_LEADING_SPACE_BEFORE.test(clean);
  const needTrail = after.length > 0 && !/^\s/.test(after);
  const lead = needLead ? " " : "";
  const trail = needTrail ? " " : "";
  const value = `${before}${lead}${clean}${trail}${after}`;
  const cursor = before.length + lead.length + clean.length;
  return { value, cursor };
}

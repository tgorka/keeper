/**
 * The stone `History` (MW/AD-5), pure: what it says of what is kept, and what the person can do with it.
 * It lives on this device alone. Its rows are `history-rows.ts`.
 */
import type { HistoryChange, HistoryDoc, PlaceRow, PlaceVm } from "./contract";

export const HISTORY_PLACE = "history";

export interface HistoryPlaceInput {
  /** `null` until it was read. */
  doc: HistoryDoc | null;
  /** None before the stone was loaded that shows them. */
  rows: PlaceRow[];
  /** Rejects when keeper refused it. */
  change(change: HistoryChange): Promise<void>;
  /** Empty it, or say what is asked first. */
  empty(): Promise<string | null>;
}

export const count = (n: number) => `${n} ${n === 1 ? "visit" : "visits"}`;

export function historyPlace({ doc, rows, change, empty }: HistoryPlaceInput): PlaceVm {
  const visits = doc?.visits.length ?? 0;
  const says =
    doc === null
      ? { text: "Not read yet", empty: "The history is not read yet." }
      : doc.off
        ? { text: "Off", empty: "The history is off. Where you go is not kept." }
        : visits === 0
          ? { text: "Nothing yet", empty: "Nothing yet. Where you go on the map is listed here." }
          : { text: count(visits), empty: "" };
  return {
    id: HISTORY_PLACE,
    title: "History",
    icon: "clock",
    cloth: "plum",
    folders: [],
    reading: {
      tone: "quiet",
      text: says.text,
      icon: "clock",
      ...(doc === null ? { unknown: "yet" as const } : {}),
    },
    face: {
      lead: "Where you were on the map. It stays on this device.",
      ...(doc === null
        ? {}
        : {
            settings: [
              {
                id: "remember",
                label: "Remember where I was",
                value: doc.off ? "Off" : "On",
                control: {
                  kind: "switch",
                  on: !doc.off,
                  turn: async (on) => {
                    await change({ kind: "turn", off: !on });
                    return null;
                  },
                },
                layer: "this device",
              },
            ],
          }),
      acts: visits === 0 ? [] : [{ id: "empty", label: "Empty the history", run: empty }],
      rows,
      empty: says.empty,
      links: [],
      note: doc === null || doc.off ? null : "Turning it off empties the history.",
    },
    ties: [],
  };
}

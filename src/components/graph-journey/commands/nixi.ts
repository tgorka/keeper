/**
 * Opening Nixi from `/nixi <text>` in the river bar (epic-commands, C3-REQ-04, INV-2).
 *
 * Uses the existing prompt-only `companion_open` and never sends the draft by itself.
 * Which thread Nixi is comes with story 2.3: replace this single function once 2.3 lands.
 */

export type OpenCompanion = (options: { threadId?: string; prompt?: string }) => Promise<boolean>;

/**
 * Open a Nixi conversation with `draft` filled in and never sent.
 * Returns `null` on success or a refusal sentence when the companion could not be opened.
 */
export async function openNixi(draft: string, open: OpenCompanion): Promise<string | null> {
  const trimmed = draft.trim();
  try {
    // Empty draft opens companion home rather than `{ prompt: "" }`, avoiding T3 0.1.17's `/new`
    // rejection on empty prompts until story 2.3 binds Nixi's pinned thread id.
    const opened = await open(trimmed === "" ? {} : { prompt: trimmed });
    return opened ? null : "keeper could not open Nixi just now.";
  } catch (raw: unknown) {
    if (
      typeof raw === "object" &&
      raw !== null &&
      "message" in raw &&
      typeof raw.message === "string" &&
      raw.message.trim() !== ""
    ) {
      return raw.message;
    }
    if (raw instanceof Error && raw.message.trim() !== "") return raw.message;
    return "keeper could not open Nixi.";
  }
}

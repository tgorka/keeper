/**
 * The field of an open conversation's composer, for whoever would type a text there for the person
 * (D-52). The composer alone knows what stands in it, and says it as it changes. Each conversation is
 * known by its composer store, for a room may be open in two at once.
 */
import { useStore } from "zustand";
import { createStore, type StoreApi } from "zustand/vanilla";
import type { ComposerState } from "@/lib/stores/composer";

/**
 * - `free`: nothing of the person's is there.
 * - `text`: a text is, here or offered from another of their devices.
 * - `files`: files are, not sent yet.
 * - `answering`: a message is being edited or answered.
 * - `elsewhere`: the field is empty, and a text is kept for this room that it does not show.
 * - `unread`: whether one is could not be read.
 * - `busy`: the room, or its text, is still being opened, or a message is being sent.
 */
export type ComposerStands =
  | "free"
  | "text"
  | "files"
  | "answering"
  | "elsewhere"
  | "unread"
  | "busy";

export interface ComposerField {
  stands: ComposerStands;
  /** What is kept for this room now that the field does not show: another window may have written it. */
  kept(): Promise<"free" | "elsewhere" | "unread">;
  /**
   * Type `text` there as the person would, where it is `free` now; whether it is there and kept as
   * their unsent text.
   */
  type(text: string): Promise<boolean>;
}

const fieldsStore = createStore<{
  fields: ReadonlyMap<StoreApi<ComposerState>, ComposerField>;
}>()(() => ({ fields: new Map() }));

function put(composer: StoreApi<ComposerState>, field: ComposerField | null): void {
  const fields = new Map(fieldsStore.getState().fields);
  if (field === null) fields.delete(composer);
  else fields.set(composer, field);
  fieldsStore.setState({ fields });
}

/** The composer over `composer` offers its field until the answer is called. */
export function offerField(composer: StoreApi<ComposerState>, field: ComposerField): () => void {
  put(composer, field);
  return () => {
    if (fieldOf(composer) === field) put(composer, null);
  };
}

/** The field of `composer` now, while a composer is there. */
export const fieldOf = (composer: StoreApi<ComposerState>): ComposerField | undefined =>
  fieldsStore.getState().fields.get(composer);

/** What stands in the field of `composer`, as it changes. */
export const useStands = (composer: StoreApi<ComposerState>): ComposerStands =>
  useStore(fieldsStore, ({ fields }) => fields.get(composer)?.stands ?? "busy");

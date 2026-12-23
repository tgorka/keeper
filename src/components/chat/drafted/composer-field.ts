/**
 * The field of an open conversation's composer, for whoever would put a text there (D-52). The composer
 * alone knows what stands in it: the marker of a kept draft says neither that an earlier draft is still
 * being read, nor that a message is being edited, nor what another window wrote. Each conversation is
 * known by its composer store, for a room may be open in two at once.
 */
import type { StoreApi } from "zustand/vanilla";
import type { ComposerState } from "@/lib/stores/composer";

/**
 * - `free`: nothing of the person's is there.
 * - `text`: something is, or may be: here, in another window, on another of their devices, or unread.
 * - `editing`: a message of theirs is being edited, and the field is that message's.
 * - `busy`: the room, or its draft, is still being opened, or a message is being sent.
 */
export type ComposerStands = "free" | "text" | "editing" | "busy";

export interface ComposerField {
  /** What stands there now. */
  stands(): Promise<ComposerStands>;
  /**
   * Put `text` there, in place of what stands: the person said so, or nothing did. It is kept as their
   * unsent text first, and shown then. Whether it is there: where it could not be kept, or the person
   * went on writing or away meanwhile, the field and the row are as if nobody had asked.
   */
  put(text: string): Promise<boolean>;
}

const fields = new WeakMap<StoreApi<ComposerState>, ComposerField>();

/** The composer over `composer` offers its field until the answer is called. */
export function offerField(composer: StoreApi<ComposerState>, field: ComposerField): () => void {
  fields.set(composer, field);
  return () => {
    if (fields.get(composer) === field) fields.delete(composer);
  };
}

/** The field of `composer` while a composer is there to take a text. */
export const fieldOf = (composer: StoreApi<ComposerState>): ComposerField | undefined =>
  fields.get(composer);

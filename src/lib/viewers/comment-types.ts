/**
 * Pure types for passage comments (epic-open-and-read, story 1.4, CV/AD-9; C1-REQ-13..15).
 *
 * Type-only module (zero runtime bytes) shared by `leafDraftsStore`, `RawRenderedView`,
 * `LeafViewer`, and the lazily loaded `src/components/viewers/comments/` chunk so none of the
 * viewers or stores pull comment code into their static bundles.
 */

/** Where a quoted passage sits in its file: 1-based line(s) for Source/Markdown, or a short selector path for HTML. */
export type PassageAnchor =
  | { readonly kind: "line"; readonly line: number; readonly endLine?: number }
  | { readonly kind: "selector"; readonly selector: string };

/** A non-empty selection taken from the rendered HTML page, Source, or Markdown preview. */
export interface PassageSelection {
  /** Verbatim text selected from the file. */
  readonly quote: string;
  /** Line number/range (Source, Markdown) or short selector path (HTML). */
  readonly anchor: PassageAnchor;
  /** Which viewer surface the selection came from. */
  readonly surface: "html" | "source" | "markdown";
}

/** One collected comment waiting beside the file before being placed as a draft in the chat. */
export interface PassageComment {
  readonly id: string;
  /** The file's `keeper://` link. */
  readonly fileLink: string;
  /** Display name of the file (e.g. `Winter light.html`). */
  readonly fileName: string;
  /** Verbatim quoted text from the file. */
  readonly quote: string;
  /** Where in the file the passage sits. */
  readonly anchor: PassageAnchor;
  /** The person's own comment on this passage. */
  readonly note: string;
}

/**
 * Takes the finished comments draft (at most 8,000 characters) and places it as an unsent draft
 * in the chat (story 1.4: `companion_open`; story 1.5: the docked chat composer).
 *
 * Resolves to `true` ONLY once the chat confirmed it opened / accepted the draft; returning `false`
 * or rejecting leaves the collected comments intact.
 */
export type PutCommentsInChat = (draft: string) => Promise<boolean>;

/**
 * Lazy-loaded entry point for passage comments (epic-open-and-read, story 1.4, CV/AD-9).
 */
export { CommentsPanel, type CommentsPanelProps } from "./comments-panel";
export {
  COMMENT_DRAFT_MAX_CHARS,
  type FormattedCommentsDraft,
  formatCommentsDraft,
  quoteFromFile,
  utf8ByteLength,
} from "./format-draft";
export {
  formatAnchor,
  readCodeMirrorSelection,
  readHtmlShadowSelection,
  readTextareaSelection,
  shortSelectorPath,
} from "./selection";

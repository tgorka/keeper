/** The door to a page's session and the shelf's data. Loaded lazily: it brings CodeMirror's state. */
export { onOutrun } from "./journal-store";
export { mayGo, openPageSession } from "./open-page";
export type { OpenedPage, PageSessionOptions } from "./page-session";
export { createSender } from "./send-waiting";
export { lampWords, NOTICE_SENTENCE, PageOpenFailure } from "./sentences";
export { createShelf } from "./shelf-data";

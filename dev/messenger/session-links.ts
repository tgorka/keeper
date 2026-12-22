/** A session's rooms and people in the browser rig (Companion E05 S7). */
import { type Handlers, sayingSo, type Unbuilt } from "./shape";

export const unbuilt: readonly Unbuilt[] = [
  {
    rust: "keeper/src/session_links_ipc.rs",
    sentence: "Linking a session to rooms and people is not available in this version of keeper.",
    commands: ["session_links_edit"],
  },
];

export const sessionLinkHandlers: Handlers = sayingSo(unbuilt);

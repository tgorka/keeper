/** A session's rooms and people in the browser rig (Companion E05 S7). */
import { type Handlers, sayingSo, type Unbuilt } from "./shape";

export const unbuilt: readonly Unbuilt[] = [
  {
    rust: "keeper/src/session_links_ipc.rs",
    sentence: "Linking a session to rooms and people is not available in this version of keeper.",
    commands: ["session_links_edit"],
    // The room's address, the sessions in the graph that list it, and their stones on the map.
    window: ["core_call", "journey_open_window", "rooms_at"],
  },
];

export const sessionLinkHandlers: Handlers = sayingSo(unbuilt);

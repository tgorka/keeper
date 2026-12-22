/** The messages window in the browser rig (Companion E05 S2). */
import { type Handlers, sayingSo, type Unbuilt } from "./shape";

export const unbuilt: readonly Unbuilt[] = [
  {
    rust: "keeper/src/messages_window.rs",
    sentence: "The messages window is not available in this version of keeper.",
    commands: ["messages_open"],
  },
  {
    rust: "keeper-core/src/account/one_room.rs",
    sentence: "A room's own window is not available in this version of keeper.",
    commands: ["conversation_room"],
  },
];

export const windowHandlers: Handlers = sayingSo(unbuilt);

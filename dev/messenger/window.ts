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
    // Its head, the way to another room by its name, and the room's drafts from other devices.
    window: ["conversation_room", "palette_query", "room_drafts_subscribe"],
  },
];

export const windowHandlers: Handlers = {
  ...sayingSo(unbuilt),
  // Built, and silent: no other device drafts in the rig.
  room_drafts_subscribe: () => 1,
};

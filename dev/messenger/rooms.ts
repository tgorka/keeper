/** Group rooms and their people in the browser rig (Companion E05 S4). */
import { type Handlers, sayingSo, type Unbuilt } from "./shape";

export const unbuilt: readonly Unbuilt[] = [
  {
    rust: "keeper-core/src/account/rooms.rs",
    sentence: "Group rooms and their people are not available in this version of keeper.",
    commands: ["room_create", "room_people", "room_person_remove", "room_rename"],
  },
];

export const roomHandlers: Handlers = sayingSo(unbuilt);

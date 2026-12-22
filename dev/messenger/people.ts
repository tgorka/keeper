/** A person's rooms in the browser rig (Companion E05 S6). */
import { type Handlers, sayingSo, type Unbuilt } from "./shape";

export const unbuilt: readonly Unbuilt[] = [
  {
    rust: "keeper-core/src/account/people.rs",
    sentence: "The rooms of a person are not available in this version of keeper.",
    commands: ["people_rooms"],
  },
];

export const peopleHandlers: Handlers = sayingSo(unbuilt);

/** A room's threads in the browser rig (Companion E05 S3). */
import { type Handlers, sayingSo, type Unbuilt } from "./shape";

export const unbuilt: readonly Unbuilt[] = [
  {
    rust: "keeper-core/src/account/threads.rs",
    sentence: "Threads are not available in this version of keeper.",
    commands: ["thread_subscribe"],
    window: ["thread_subscribe"],
  },
];

export const threadHandlers: Handlers = sayingSo(unbuilt);

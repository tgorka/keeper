/** What a fixture of the messenger is: its commands by name, and how one that is not built answers. */
import type { IpcError } from "@/lib/ipc/client";

export type Handlers = Record<string, (payload: Record<string, unknown>) => unknown>;

/**
 * The commands of a story that has not landed: each rejects with `sentence`, which `rust`, a file
 * under `src-tauri/crates/`, says too (`messenger.test.ts`). The story replaces its call of this with
 * handlers of its own, in its own file; no other file names what is built.
 */
export interface Unbuilt {
  rust: string;
  sentence: string;
  commands: readonly string[];
  /**
   * What the messages window will invoke once this part is there, its own commands and keeper's
   * others alike: `MESSAGES_COMMANDS` grants it already, so no story but the window's edits the gate.
   * It goes with the list, and then the window's code has to invoke each itself
   * (`src/test/window-commands.test.ts`).
   */
  window?: readonly string[];
}

/** Handlers that say what `parts` say. */
export function sayingSo(parts: readonly Unbuilt[]): Handlers {
  const say = (sentence: string) => () =>
    Promise.reject({
      code: "unsupported",
      message: sentence,
      accountId: null,
      retriable: false,
    } satisfies IpcError);
  return Object.fromEntries(
    parts.flatMap(({ commands, sentence }) => commands.map((name) => [name, say(sentence)])),
  );
}

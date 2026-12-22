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

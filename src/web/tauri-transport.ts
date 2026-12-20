/**
 * `@/lib/core/tauri-transport` in the keeper web extension's build (`vite.web-extension.config.ts`):
 * the page has no shell, so no shell transport. `src/web/main.tsx` installs the native client before
 * anything asks for `coreClient()` (INV-4); were the shell's transport ever asked for here, every
 * call would say so instead of reaching for a command.
 */

import type { CoreTransport } from "@/lib/core/client";
import type { CoreError } from "@/lib/ipc/gen/CoreError";

const NO_SHELL: CoreError = {
  code: "UNAVAILABLE",
  reason: "no_shell",
  message: "keeper web reaches keeper only through native messaging",
  retryable: false,
};

/** A transport that refuses everything: this page has no shell. */
export function createTauriCoreTransport(_document: string): CoreTransport {
  return {
    call: () => Promise.reject(NO_SHELL),
    watch: () => Promise.reject(NO_SHELL),
    cancel: () => Promise.resolve(),
    describe: () => Promise.reject(NO_SHELL),
  };
}

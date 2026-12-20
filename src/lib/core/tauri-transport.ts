/**
 * The {@link CoreTransport} over the shell's four generic commands (KD/AD-2): `core_call`,
 * `core_watch`, `core_cancel` and `core_describe`, through `@/lib/ipc/client` (the one file that
 * invokes a command). The shell dispatches to the live runtime as the person and decides nothing.
 *
 * `document` names this page to the shell: a watch from a new document of a webview (it reloaded)
 * ends that webview's watches from the old one, whose channels nobody reads any more.
 */
import { coreCall, coreCancel, coreDescribe, coreWatch } from "@/lib/ipc/client";
import type { CoreTransport } from "./client";

/** The shell's commands, injected by tests. */
export interface CoreTauriIpc {
  coreCall: typeof coreCall;
  coreWatch: typeof coreWatch;
  coreCancel: typeof coreCancel;
  coreDescribe: typeof coreDescribe;
}

/** The shell's, read when called rather than at import, so a module that mocks the client loads. */
const SHELL: CoreTauriIpc = {
  coreCall: (operation, input) => coreCall(operation, input),
  coreWatch: (operation, input, document, onFrame) =>
    coreWatch(operation, input, document, onFrame),
  coreCancel: (watch) => coreCancel(watch),
  coreDescribe: () => coreDescribe(),
};

/** The transport for `document` (an id the page mints once). */
export function createTauriCoreTransport(
  document: string,
  ipc: CoreTauriIpc = SHELL,
): CoreTransport {
  return {
    call: (operation, input) => ipc.coreCall(operation, input),
    watch: (operation, input, onFrame) => ipc.coreWatch(operation, input, document, onFrame),
    cancel: (watch) => ipc.coreCancel(watch),
    describe: () => ipc.coreDescribe(),
  };
}

/**
 * Thin IPC bridge for the standalone unlock window (`unlock_mode`, Story 2.5).
 *
 * Deliberately isolated from `@/lib/ipc/client` and every app store: the unlock
 * process registers ONLY `unlock_state`, `unlock_submit`, and `unlock_retry`.
 *
 * Secret material is encoded into a raw `Uint8Array` sent over Tauri's raw
 * binary IPC body (`ArrayBuffer` / `Uint8Array`) with `X-Keeper-Unlock-Method`
 * header — never JSON-serialized into a string argument — and zeroed in
 * `finally` before returning (`INV-3`, `INV-7`).
 */
import { invoke } from "@tauri-apps/api/core";
import type { UnlockStateVm } from "@/lib/ipc/gen/UnlockStateVm";
import type { UnlockSubmitVm } from "@/lib/ipc/gen/UnlockSubmitVm";

export type { UnlockOutcomeKind } from "@/lib/ipc/gen/UnlockOutcomeKind";
export type { UnlockScreenKind } from "@/lib/ipc/gen/UnlockScreenKind";
export type { UnlockStateVm, UnlockSubmitVm };

export type UnlockMethod = "entry" | "recovery";

export const UNLOCK_METHOD_HEADER = "x-keeper-unlock-method";

/** Read the initial or current unlock screen state. */
export async function unlockState(): Promise<UnlockStateVm> {
  return invoke<UnlockStateVm>("unlock_state");
}

/**
 * Submit a key as raw UTF-8 bytes and wipe the byte buffer in `finally`.
 * Never logs or throws the secret value.
 */
export async function unlockSubmit(method: UnlockMethod, secret: string): Promise<UnlockSubmitVm> {
  const bytes = new TextEncoder().encode(secret);
  try {
    return await invoke<UnlockSubmitVm>("unlock_submit", bytes, {
      headers: { [UNLOCK_METHOD_HEADER]: method },
    });
  } finally {
    bytes.fill(0);
  }
}

/**
 * Probe the service (Screen 07) or re-inspect disk read-only (diagnostic
 * recovery screens) without mutating disk or starting any service.
 */
export async function unlockRetry(): Promise<UnlockStateVm> {
  return invoke<UnlockStateVm>("unlock_retry");
}

/** Bytes on their way to a command of the shell. */
import { ANDROID_FACTS } from "@/lib/stores/platform";

export function toBase64(bytes: Uint8Array): string {
  let binary = "";
  for (let at = 0; at < bytes.length; at += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(at, at + 0x8000));
  }
  return btoa(binary);
}

/**
 * `bytes` as the payload of an `invoke`: a raw body, at their own size. Tauri has none on Android and would make a list of numbers
 * of them, several times as long, so there, and there alone, they go as base64 (`AGENTS.md`). Rust reads that on Android and refuses
 * it everywhere else (`keeper/src/ipc/binary_body.rs`).
 */
export function binaryBody(bytes: ArrayBuffer): ArrayBuffer | { base64: string } {
  return ANDROID_FACTS === null ? bytes : { base64: toBase64(new Uint8Array(bytes)) };
}

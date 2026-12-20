/**
 * A Chromium extension's id from its public key, as Chromium derives it (and as
 * `keeper_wire_api::browser`'s test recomputes `web-extension/extension-id`): the first 16 bytes of
 * the SHA-256 of the key's SubjectPublicKeyInfo DER, written in hex with the digits `0`-`f` mapped
 * to the letters `a`-`p`.
 */
import { createHash } from "node:crypto";

/** The 16 bytes a CRX3 file names as its `crx_id`. */
export function crxId(spkiDer: Uint8Array): Buffer {
  return createHash("sha256").update(spkiDer).digest().subarray(0, 16);
}

/** The extension id of `spkiDer`. */
export function extensionId(spkiDer: Uint8Array): string {
  return [...crxId(spkiDer).toString("hex")]
    .map((nibble) => String.fromCharCode(97 + Number.parseInt(nibble, 16)))
    .join("");
}

/** The extension id of a manifest's `key` (the public key, base64 DER). */
export function extensionIdOfKey(base64Der: string): string {
  return extensionId(Buffer.from(base64Der.trim(), "base64"));
}

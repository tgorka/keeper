#!/usr/bin/env bun
/**
 * Packs the built keeper web extension (`dist-web-extension/`) into a signed CRX3 file,
 * `dist-web-extension/keeper-web-<version>.crx` (KD/AD-6, E04-REQ-15), in this process: no browser,
 * no `openssl`, no key on disk.
 *
 * The signing key is an RSA private key in PEM, read only from the environment variable
 * `KEEPER_WEB_EXTENSION_KEY`, which `op run` fills from 1Password for this one command:
 *
 *     op run --env-file=.env.1p -- bun run pack:web-extension
 *
 * It is never written anywhere or logged. The key's public half must derive the pinned id,
 * `web-extension/extension-id`: a key for another id is refused and nothing is written, so a pack
 * cannot ship an extension the host manifests do not admit.
 *
 * CRX3: `"Cr24"`, u32le 3, u32le header length, the `CrxFileHeader` protobuf, then the zip.
 * - `CrxFileHeader`: `sha256_with_rsa` (field 2) = `AsymmetricKeyProof{public_key (1), signature (2)}`;
 *   `signed_header_data` (field 10000) = `SignedData{crx_id (1)}`.
 * - `crx_id` is the first 16 bytes of the SHA-256 of the public key's SPKI DER.
 * - The signature is RSASSA-PKCS1-v1_5 with SHA-256 over
 *   `"CRX3 SignedData\x00"` + u32le(len(signed_header_data)) + signed_header_data + zip.
 */
import { createPrivateKey, createPublicKey, type KeyObject, sign } from "node:crypto";
import { existsSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import path from "node:path";
import { deflateRawSync } from "node:zlib";
import { crxId, extensionId } from "./lib/extension-id";

/** The environment variable that holds the signing key's PEM. */
export const KEY_VARIABLE = "KEEPER_WEB_EXTENSION_KEY";

/** A refusal with its sentence; it names no key bytes. */
export class PackError extends Error {}

// --- zip -----------------------------------------------------------------------------------------

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n += 1) {
    let c = n;
    for (let k = 0; k < 8; k += 1) {
      c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    }
    table[n] = c >>> 0;
  }
  return table;
})();

export function crc32(bytes: Uint8Array): number {
  let crc = 0xffffffff;
  for (const byte of bytes) {
    crc = (CRC_TABLE[(crc ^ byte) & 0xff] ?? 0) ^ (crc >>> 8);
  }
  return (crc ^ 0xffffffff) >>> 0;
}

/** One file of the zip: its path inside (`/`-separated) and its bytes. */
export interface ZipEntry {
  name: string;
  data: Uint8Array;
}

/** A zip of `entries`, each deflated, with a fixed time so the same files make the same bytes. */
export function zip(entries: readonly ZipEntry[]): Buffer {
  const locals: Buffer[] = [];
  const centrals: Buffer[] = [];
  let offset = 0;
  // 1980-01-01 00:00, the DOS epoch.
  const time = 0;
  const date = (0 << 9) | (1 << 5) | 1;
  for (const entry of entries) {
    const name = Buffer.from(entry.name, "utf8");
    const compressed = deflateRawSync(entry.data, { level: 9 });
    const crc = crc32(entry.data);
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(0x0800, 6); // UTF-8 names
    local.writeUInt16LE(8, 8); // deflate
    local.writeUInt16LE(time, 10);
    local.writeUInt16LE(date, 12);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(compressed.length, 18);
    local.writeUInt32LE(entry.data.length, 22);
    local.writeUInt16LE(name.length, 26);
    local.writeUInt16LE(0, 28);
    locals.push(local, name, compressed);

    const central = Buffer.alloc(46);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE(20, 4);
    central.writeUInt16LE(20, 6);
    central.writeUInt16LE(0x0800, 8);
    central.writeUInt16LE(8, 10);
    central.writeUInt16LE(time, 12);
    central.writeUInt16LE(date, 14);
    central.writeUInt32LE(crc, 16);
    central.writeUInt32LE(compressed.length, 20);
    central.writeUInt32LE(entry.data.length, 24);
    central.writeUInt16LE(name.length, 28);
    central.writeUInt32LE(offset, 42);
    centrals.push(central, name);
    offset += local.length + name.length + compressed.length;
  }
  const directory = Buffer.concat(centrals);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(entries.length, 8);
  end.writeUInt16LE(entries.length, 10);
  end.writeUInt32LE(directory.length, 12);
  end.writeUInt32LE(offset, 16);
  return Buffer.concat([...locals, directory, end]);
}

/** The files of `dir` as zip entries, in name order, leaving out packed `.crx` files. */
export function entriesOf(dir: string): ZipEntry[] {
  const walk = (at: string): string[] =>
    readdirSync(at)
      .sort()
      .flatMap((name) => {
        const full = path.join(at, name);
        return statSync(full).isDirectory() ? walk(full) : [full];
      });
  return walk(dir)
    .filter((file) => !file.endsWith(".crx"))
    .map((file) => ({
      name: path.relative(dir, file).split(path.sep).join("/"),
      data: readFileSync(file),
    }));
}

// --- protobuf ------------------------------------------------------------------------------------

function varint(value: number): Buffer {
  const bytes: number[] = [];
  let rest = value;
  while (rest >= 0x80) {
    bytes.push((rest % 0x80) | 0x80);
    rest = Math.floor(rest / 0x80);
  }
  bytes.push(rest);
  return Buffer.from(bytes);
}

/** A length-delimited protobuf field. */
function field(number: number, bytes: Uint8Array): Buffer {
  return Buffer.concat([varint(number * 8 + 2), varint(bytes.length), bytes]);
}

const SIGNED_DATA_PREFIX = Buffer.from("CRX3 SignedData\x00", "latin1");

function u32le(value: number): Buffer {
  const bytes = Buffer.alloc(4);
  bytes.writeUInt32LE(value, 0);
  return bytes;
}

/** A signing key: the private key, and its public half's SPKI DER. */
export interface SigningKey {
  key: KeyObject;
  spki: Buffer;
}

/** The private key in `pem` and its public half, refused unless it is RSA. */
export function signingKey(pem: string | undefined): SigningKey {
  if (pem === undefined || pem.trim() === "") {
    throw new PackError(
      `${KEY_VARIABLE} is not set: run op run --env-file=.env.1p -- bun run pack:web-extension`,
    );
  }
  let key: KeyObject;
  try {
    key = createPrivateKey(pem);
  } catch {
    throw new PackError(`${KEY_VARIABLE} is not a private key in PEM`);
  }
  if (key.asymmetricKeyType !== "rsa") {
    throw new PackError(`${KEY_VARIABLE} is not an RSA key; a CRX3 here is signed with RSA`);
  }
  // The public half, derived from the same PEM in memory.
  const spki = createPublicKey(pem).export({ type: "spki", format: "der" });
  return { key, spki };
}

/** A CRX3 of `zipBytes` signed with `key`, and the id the key derives. */
export function crx3(zipBytes: Buffer, { key, spki }: SigningKey): { crx: Buffer; id: string } {
  const signedHeaderData = field(1, crxId(spki));
  const signature = sign(
    "sha256",
    Buffer.concat([SIGNED_DATA_PREFIX, u32le(signedHeaderData.length), signedHeaderData, zipBytes]),
    key,
  );
  const header = Buffer.concat([
    field(2, Buffer.concat([field(1, spki), field(2, signature)])),
    field(10000, signedHeaderData),
  ]);
  return {
    crx: Buffer.concat([
      Buffer.from("Cr24", "latin1"),
      u32le(3),
      u32le(header.length),
      header,
      zipBytes,
    ]),
    id: extensionId(spki),
  };
}

export interface PackOptions {
  /** The built extension. */
  dir: string;
  /** The signing key's PEM (the environment variable's value). */
  pem: string | undefined;
  /** The pinned extension id. */
  expectedId: string;
}

/** Packs `dir`; refuses, before anything is written, a missing key or one for another id. */
export function pack({ dir, pem, expectedId }: PackOptions): {
  file: string;
  id: string;
  version: string;
} {
  const key = signingKey(pem);
  const id = extensionId(key.spki);
  if (id !== expectedId) {
    throw new PackError(
      `the signing key derives the extension id ${id}, not the pinned ${expectedId} (web-extension/extension-id)`,
    );
  }
  const manifestPath = path.join(dir, "manifest.json");
  if (!existsSync(manifestPath)) {
    throw new PackError(`no manifest.json in ${dir}: run bun run build:web-extension`);
  }
  const manifest = JSON.parse(readFileSync(manifestPath, "utf8")) as {
    version: string;
    key?: unknown;
  };
  // The manifest's `key` decides the id of an unpacked copy: it must be this key, or the packed
  // and the unpacked extension are two extensions.
  if (manifest.key !== key.spki.toString("base64")) {
    throw new PackError(
      `${path.join(dir, "manifest.json")}'s key is not the signing key's public half: build with the matching web-extension/extension-key.txt`,
    );
  }
  const { version } = manifest;
  const { crx } = crx3(zip(entriesOf(dir)), key);
  const file = path.join(dir, `keeper-web-${version}.crx`);
  writeFileSync(file, crx);
  return { file, id, version };
}

/** File-system errors whose code and path may be printed. */
const FILE_ERRORS = new Set(["ENOENT", "EACCES", "EISDIR", "ENOTDIR", "EROFS", "ENOSPC", "EEXIST"]);

/**
 * What a failure prints: a refusal's sentence; a known file-system error's code and path only; for
 * anything else (a crypto error's text may describe the key) "packing failed".
 */
export function failure(error: unknown): string {
  if (error instanceof PackError) {
    return error.message;
  }
  if (typeof error === "object" && error !== null) {
    const { code, path: at } = error as { code?: unknown; path?: unknown };
    if (typeof code === "string" && FILE_ERRORS.has(code)) {
      return typeof at === "string" ? `${code} ${at}` : code;
    }
  }
  return "packing failed";
}

if (import.meta.main) {
  const root = path.resolve(import.meta.dirname, "..");
  try {
    const { file, id, version } = pack({
      dir: path.join(root, "dist-web-extension"),
      pem: process.env[KEY_VARIABLE],
      expectedId: readFileSync(path.join(root, "web-extension/extension-id"), "utf8").trim(),
    });
    console.log(`pack:web-extension: ${path.relative(root, file)}`);
    console.log(`  id      ${id}`);
    console.log(`  version ${version}`);
  } catch (error) {
    console.error(`pack:web-extension: ${failure(error)}`);
    process.exit(1);
  }
}

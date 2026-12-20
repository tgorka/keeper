/**
 * The CRX3 packer, with keys generated in memory for each test and never written anywhere.
 */
import { spawnSync } from "node:child_process";
import { createPublicKey, generateKeyPairSync, verify } from "node:crypto";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { inflateRawSync } from "node:zlib";
import { afterEach, describe, expect, it } from "vitest";
import { crxId, extensionId } from "./lib/extension-id";
import { crc32, failure, KEY_VARIABLE, PackError, pack } from "./pack-web-extension";

const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) {
    rmSync(dir, { recursive: true, force: true });
  }
});

function rsaPem(): { pem: string; id: string; spki: Buffer } {
  const { privateKey } = generateKeyPairSync("rsa", { modulusLength: 2048 });
  const pem = privateKey.export({ type: "pkcs8", format: "pem" }).toString();
  const spki = createPublicKey(pem).export({ type: "spki", format: "der" });
  return {
    pem,
    id: extensionId(spki),
    spki,
  };
}

/** A built extension's files, its manifest carrying `spki` as its `key`. */
function filesFor(spki: Buffer | null): Record<string, string> {
  return {
    "manifest.json": JSON.stringify({
      manifest_version: 3,
      name: "keeper web",
      version: "1.2.3",
      ...(spki === null ? {} : { key: spki.toString("base64") }),
    }),
    "index.html": "<!doctype html><div id=root></div>",
    "assets/index-abc.js": `console.log(${JSON.stringify("é".repeat(500))});`,
    "background.js": "",
  };
}

function extension(spki: Buffer | null = null): string {
  const dir = mkdtempSync(path.join(tmpdir(), "keeper-web-pack-"));
  dirs.push(dir);
  for (const [name, text] of Object.entries(filesFor(spki))) {
    mkdirSync(path.dirname(path.join(dir, name)), { recursive: true });
    writeFileSync(path.join(dir, name), text);
  }
  return dir;
}

/** The fields of one protobuf message: field number → its length-delimited values. */
function fields(bytes: Buffer): Map<number, Buffer[]> {
  const out = new Map<number, Buffer[]>();
  let at = 0;
  const varint = () => {
    let value = 0;
    let scale = 1;
    for (;;) {
      const byte = bytes[at];
      at += 1;
      if (byte === undefined) {
        throw new Error("truncated varint");
      }
      value += (byte & 0x7f) * scale;
      scale *= 0x80;
      if (byte < 0x80) {
        return value;
      }
    }
  };
  while (at < bytes.length) {
    const tag = varint();
    expect(tag % 8).toBe(2);
    const length = varint();
    const value = bytes.subarray(at, at + length);
    at += length;
    out.set(Math.floor(tag / 8), [...(out.get(Math.floor(tag / 8)) ?? []), value]);
  }
  return out;
}

function one(map: Map<number, Buffer[]>, number: number): Buffer {
  const values = map.get(number) ?? [];
  expect(values).toHaveLength(1);
  return values[0] as Buffer;
}

/** The entries of a zip, read through its central directory. */
function unzip(bytes: Buffer): Record<string, string> {
  const end = bytes.lastIndexOf(Buffer.from([0x50, 0x4b, 0x05, 0x06]));
  const count = bytes.readUInt16LE(end + 10);
  let at = bytes.readUInt32LE(end + 16);
  const out: Record<string, string> = {};
  for (let i = 0; i < count; i += 1) {
    expect(bytes.readUInt32LE(at)).toBe(0x02014b50);
    const method = bytes.readUInt16LE(at + 10);
    const crc = bytes.readUInt32LE(at + 16);
    const size = bytes.readUInt32LE(at + 20);
    const nameLength = bytes.readUInt16LE(at + 28);
    const extra = bytes.readUInt16LE(at + 30);
    const comment = bytes.readUInt16LE(at + 32);
    const local = bytes.readUInt32LE(at + 42);
    const name = bytes.subarray(at + 46, at + 46 + nameLength).toString("utf8");
    expect(bytes.readUInt32LE(local)).toBe(0x04034b50);
    const dataAt = local + 30 + bytes.readUInt16LE(local + 26) + bytes.readUInt16LE(local + 28);
    expect(method).toBe(8);
    const data = inflateRawSync(bytes.subarray(dataAt, dataAt + size));
    expect(crc32(data)).toBe(crc);
    out[name] = data.toString("utf8");
    at += 46 + nameLength + extra + comment;
  }
  return out;
}

describe("pack:web-extension", () => {
  it("packs a CRX3 whose signature verifies, whose crx_id is the id, and whose zip round-trips", () => {
    const key = rsaPem();
    const dir = extension(key.spki);
    const { file, id, version } = pack({ dir, pem: key.pem, expectedId: key.id });
    expect(file).toBe(path.join(dir, "keeper-web-1.2.3.crx"));
    expect(id).toBe(key.id);
    expect(version).toBe("1.2.3");

    const crx = readFileSync(file);
    expect(crx.subarray(0, 4).toString("latin1")).toBe("Cr24");
    expect(crx.readUInt32LE(4)).toBe(3);
    const headerLength = crx.readUInt32LE(8);
    const header = fields(crx.subarray(12, 12 + headerLength));
    const archive = crx.subarray(12 + headerLength);

    const proof = fields(one(header, 2));
    const publicKey = one(proof, 1);
    const signature = one(proof, 2);
    expect(publicKey.equals(key.spki)).toBe(true);
    const signedHeaderData = one(header, 10000);
    expect(one(fields(signedHeaderData), 1).equals(crxId(key.spki))).toBe(true);
    expect(extensionId(publicKey)).toBe(key.id);

    const length = Buffer.alloc(4);
    length.writeUInt32LE(signedHeaderData.length, 0);
    const signed = Buffer.concat([
      Buffer.from("CRX3 SignedData\x00", "latin1"),
      length,
      signedHeaderData,
      archive,
    ]);
    const spki = createPublicKey({ key: publicKey, format: "der", type: "spki" });
    expect(verify("sha256", signed, spki, signature)).toBe(true);
    expect(verify("sha256", Buffer.concat([signed, Buffer.from([0])]), spki, signature)).toBe(
      false,
    );

    expect(unzip(archive)).toEqual(filesFor(key.spki));
  });

  it("leaves an earlier .crx out of the next pack", () => {
    const key = rsaPem();
    const dir = extension(key.spki);
    pack({ dir, pem: key.pem, expectedId: key.id });
    const { file } = pack({ dir, pem: key.pem, expectedId: key.id });
    const bytes = readFileSync(file);
    const archive = bytes.subarray(12 + bytes.readUInt32LE(8));
    expect(Object.keys(unzip(archive)).sort()).toEqual(Object.keys(filesFor(null)).sort());
  });

  it("refuses a key for another id, naming both ids, and writes nothing", () => {
    const key = rsaPem();
    const dir = extension(key.spki);
    const before = readdirSync(dir).sort();
    expect(() =>
      pack({ dir, pem: key.pem, expectedId: "lebdgneckmnncgjalmcdhkpcncbmjfhh" }),
    ).toThrow(
      new PackError(
        `the signing key derives the extension id ${key.id}, not the pinned lebdgneckmnncgjalmcdhkpcncbmjfhh (web-extension/extension-id)`,
      ),
    );
    expect(readdirSync(dir).sort()).toEqual(before);
  });

  it("packs the same directory with the same key into the same bytes", () => {
    const key = rsaPem();
    const dir = extension(key.spki);
    const first = readFileSync(pack({ dir, pem: key.pem, expectedId: key.id }).file);
    const second = readFileSync(pack({ dir, pem: key.pem, expectedId: key.id }).file);
    expect(second.equals(first)).toBe(true);
  });

  it("refuses a manifest whose key is not the signing key's, and writes nothing", () => {
    const key = rsaPem();
    for (const dir of [extension(rsaPem().spki), extension(null)]) {
      const before = readdirSync(dir).sort();
      expect(() => pack({ dir, pem: key.pem, expectedId: key.id })).toThrow(
        /key is not the signing key's public half/,
      );
      expect(readdirSync(dir).sort()).toEqual(before);
    }
  });

  it("prints a refusal, a file error's code and path, and nothing of any other error", () => {
    expect(failure(new PackError("the sentence"))).toBe("the sentence");
    expect(
      failure(
        Object.assign(new Error("ENOENT: no such file"), { code: "ENOENT", path: "/x/m.json" }),
      ),
    ).toBe("ENOENT /x/m.json");
    expect(
      failure(
        Object.assign(new Error("error:1E08010C:DECODER routines::unsupported"), {
          code: "ERR_OSSL_UNSUPPORTED",
        }),
      ),
    ).toBe("packing failed");
    expect(failure(Object.assign(new Error("EPERM: x"), { code: "EPERM", path: "/x" }))).toBe(
      "packing failed",
    );
    expect(failure("text")).toBe("packing failed");
  });

  it("refuses an unset or empty variable and a key that is not RSA, and writes nothing", () => {
    const dir = extension();
    const before = readdirSync(dir).sort();
    expect(() => pack({ dir, pem: undefined, expectedId: "x" })).toThrow(/is not set/);
    expect(() => pack({ dir, pem: "  ", expectedId: "x" })).toThrow(/is not set/);
    expect(() => pack({ dir, pem: "not a key", expectedId: "x" })).toThrow(/not a private key/);
    const { privateKey } = generateKeyPairSync("ec", { namedCurve: "P-256" });
    const ec = privateKey.export({ type: "pkcs8", format: "pem" }).toString();
    expect(() => pack({ dir, pem: ec, expectedId: "x" })).toThrow(/not an RSA key/);
    expect(readdirSync(dir).sort()).toEqual(before);
  });

  it("as a command: refuses an unset variable or another id's key, prints no key, writes no .crx", () => {
    const root = path.resolve(__dirname, "..");
    const out = path.join(root, "dist-web-extension");
    const listing = () => (existsSync(out) ? readdirSync(out).sort() : []);
    const before = listing();
    const run = (value: string | undefined) => {
      const env = { ...process.env };
      delete env[KEY_VARIABLE];
      if (value !== undefined) {
        env[KEY_VARIABLE] = value;
      }
      return spawnSync("bun", ["run", path.join(root, "scripts/pack-web-extension.ts")], {
        cwd: root,
        env,
        encoding: "utf8",
      });
    };

    const unset = run(undefined);
    expect(unset.status).toBe(1);
    expect(unset.stderr).toContain(`${KEY_VARIABLE} is not set`);

    const key = rsaPem();
    const other = run(key.pem);
    expect(other.status).toBe(1);
    expect(other.stderr).toContain(`derives the extension id ${key.id}`);
    expect(other.stderr).toContain("lebdgneckmnncgjalmcdhkpcncbmjfhh");
    const body = key.pem.split("\n")[1] ?? "";
    expect(body.length).toBeGreaterThan(20);
    expect(other.stdout + other.stderr).not.toContain(body);
    expect(other.stdout + other.stderr).not.toContain("PRIVATE KEY");
    expect(listing()).toEqual(before);
  });
});

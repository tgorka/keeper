import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  chmodSync,
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import {
  ASSET_DIR,
  alphaBounds,
  type Cutout,
  deriveCutouts,
  expectedAssets,
  half,
  haloPixels,
  imageSize,
  LANDSCAPE_WIDTHS,
  MANIFEST,
  type Manifest,
  PROVENANCE,
  provenanceHashes,
  resize,
  SHEETS,
  SOURCE_DIR,
  sliceGrid,
  trim,
} from "./lib/journey-art";
import { decodePng, encodeRgbaPng, type Png, readPng } from "./lib/png-alpha";

// These run against the COMMITTED sources and derived files: the derivation checks its own output
// while it runs, so what can rot is the bytes in the repository.

/** The story's table (journey E02 S1): the thread's seven files, byte for byte. */
const STORY_HASHES: Record<string, string> = {
  "bend.png": "da68712e917f57d99b0b1292dc0d9ab034ef3b53f797dfdd6e131d9da0c0ea4a",
  "bridge.png": "a6a4f4f74db873e4206fac19086cc105f9b8e5bc892d4940bfbfd8f4a7e22b2d",
  "falls.png": "8511da528712120dcc5aadf78fcbdd5d79dad8987a53f28d869bc40b9d0867ac",
  "river-rocks.png": "cfde1a2cda7c94ab47af8485a6c7f0b1c7d0108b75c7d73468e6b7c931361f41",
  "outcrops.png": "b162444bcfd56d0dbdac5dc250a16300379635851db39a4dcb8a2786329d5446",
  "forest-floor.png": "3543f846a6f229841cb383c6e2b9b3a93640effbf3a9f454faeb78058dc7270a",
  "calico.png": "71c3eee020f5a541b86cbbcad46c9117876c01fed3d4ffc71bcbcf21b6eb1c26",
  "spike-poses.png": "c7f7af7a48406d2228f4b23624177586480334768bf4e0ac6fd7a0f6c4e2dff7",
  "spike-walk.png": "d143994224edc5b73ebdc15ad9ec0ec6379b61a0197e0f10d8a9fa64209b68d1",
  "spike-leap.png": "760afb110dec1673220abcb130f163c4d3e6e71633aa3d274de66ff02496d18f",
  "spike-pine.png": "97c40ea1991165961e9ce1c2d38dd854c28534a304b4ec4f6d44b6260cb951e0",
};

const sha256 = (bytes: Uint8Array) => createHash("sha256").update(bytes).digest("hex");
const manifest = (): Manifest =>
  JSON.parse(readFileSync(join(ASSET_DIR, MANIFEST), "utf8")) as Manifest;

let cutouts: Cutout[] = [];
beforeAll(() => {
  cutouts = SHEETS.flatMap((sheet) =>
    deriveCutouts(readPng(join(SOURCE_DIR, sheet.source)), sheet),
  );
}, 120_000);

describe("the sources (E02-REQ-01, E02-REQ-06)", () => {
  it("are the thread's seven files at the story's sha256, and PROVENANCE.md records exactly those", () => {
    const pngs = readdirSync(SOURCE_DIR).filter((file) => file.endsWith(".png"));
    expect(pngs.sort()).toEqual(Object.keys(STORY_HASHES).sort());
    for (const file of pngs) {
      expect(sha256(new Uint8Array(readFileSync(join(SOURCE_DIR, file)))), file).toBe(
        STORY_HASHES[file],
      );
    }
    const recorded = provenanceHashes(readFileSync(join(SOURCE_DIR, PROVENANCE), "utf8"));
    expect(Object.fromEntries(recorded)).toEqual(STORY_HASHES);
  });

  it("PROVENANCE.md names the generator, dates, prompts, inputs, Osaka Jade, terms and licence; NOTICE points at it", () => {
    const text = readFileSync(join(SOURCE_DIR, PROVENANCE), "utf8");
    for (const needle of [
      "Codex built-in image generator",
      "OpenAI Media Service API",
      "2026-12-18/19",
      "prompts-riverlight.md",
      "prompts-journey.md",
      "## Reference inputs",
      "Osaka Jade",
      "https://openai.com/policies/eu-terms-of-use/",
      "https://openai.com/policies/row-terms-of-use/",
      "read 2026-12-19",
      "Apache License, Version 2.0",
    ]) {
      expect(text, needle).toContain(needle);
    }
    expect(existsSync(join(SOURCE_DIR, "prompts-riverlight.md"))).toBe(true);
    expect(existsSync(join(SOURCE_DIR, "prompts-journey.md"))).toBe(true);
    expect(readFileSync("NOTICE", "utf8")).toContain("design/art/graph-journey/PROVENANCE.md");
  });

  it("a source whose sha256 differs stops the derivation before it writes anything, naming the file", () => {
    const root = mkdtempSync(join(tmpdir(), "journey-art-refuse-"));
    try {
      cpSync(SOURCE_DIR, join(root, SOURCE_DIR), { recursive: true });
      const altered = join(root, SOURCE_DIR, "calico.png");
      const bytes = new Uint8Array(readFileSync(altered));
      bytes[bytes.length - 20] ^= 1;
      writeFileSync(altered, bytes);
      mkdirSync(join(root, ASSET_DIR), { recursive: true });
      writeFileSync(join(root, ASSET_DIR, "sentinel"), "untouched");

      const run = spawnSync("bun", [resolve("scripts/journey-art.ts")], {
        cwd: root,
        encoding: "utf8",
      });
      expect(run.status).toBe(1);
      expect(run.stderr).toContain(`${SOURCE_DIR}/calico.png`);
      expect(readdirSync(join(root, ASSET_DIR))).toEqual(["sentinel"]);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  it("refuses encoders other than the pinned releases, before writing anything", () => {
    const root = mkdtempSync(join(tmpdir(), "journey-art-encoders-"));
    try {
      cpSync(SOURCE_DIR, join(root, SOURCE_DIR), { recursive: true });
      const bin = join(root, "bin");
      mkdirSync(bin);
      writeFileSync(join(bin, "avifenc"), "#!/bin/sh\necho 'Version: 1.5.0 (aom)'\n");
      writeFileSync(join(bin, "cwebp"), "#!/bin/sh\necho '1.6.0'\n");
      chmodSync(join(bin, "avifenc"), 0o755);
      chmodSync(join(bin, "cwebp"), 0o755);
      mkdirSync(join(root, ASSET_DIR), { recursive: true });
      writeFileSync(join(root, ASSET_DIR, "sentinel"), "untouched");

      const run = spawnSync("bun", [resolve("scripts/journey-art.ts")], {
        cwd: root,
        encoding: "utf8",
        env: { ...process.env, PATH: `${bin}:${process.env.PATH ?? ""}` },
      });
      expect(run.status).toBe(1);
      expect(run.stderr).toContain("avifenc is 1.5.0, the pinned release is 1.4.2");
      expect(run.stderr).not.toContain("cwebp is");
      expect(readdirSync(join(root, ASSET_DIR))).toEqual(["sentinel"]);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});

describe("slicing (E02-REQ-02)", () => {
  it("cuts 8 boulders, 4 floor strips and 3 calico poses, each trimmed to a visible pixel on all four borders", () => {
    const count = (kind: Cutout["kind"]) => cutouts.filter((cutout) => cutout.kind === kind).length;
    expect([count("boulder"), count("floor"), count("calico")]).toEqual([8, 4, 3]);
    for (const { name, png } of cutouts) {
      expect(alphaBounds(png), name).toEqual({
        x0: 0,
        y0: 0,
        x1: png.width - 1,
        y1: png.height - 1,
      });
    }
  });

  it("throws, naming the sheet and the line, when a cut line crosses art", () => {
    const sheet: Png = { width: 4, height: 2, pixels: new Uint8Array(4 * 2 * 4), colourType: 6 };
    sheet.pixels[(1 * 4 + 2) * 4 + 3] = 255;
    expect(() =>
      sliceGrid(sheet, {
        source: "test.png",
        kind: "boulder",
        cols: 2,
        rows: 1,
        names: ["a", "b"],
      }),
    ).toThrow("test.png: the cut at x=2 crosses art at y=1");
  });
});

describe("defringe (E02-REQ-03)", () => {
  it("the river-rock cut-outs show halos when sliced without defringe and none with it", () => {
    const sheet = SHEETS[0];
    expect(sheet.source).toBe("river-rocks.png");
    const raw = sliceGrid(readPng(join(SOURCE_DIR, sheet.source)), sheet);
    for (const cell of raw) {
      expect(haloPixels(trim(cell.png, cell.name)).length, cell.name).toBeGreaterThan(0);
    }
    for (const name of sheet.names) {
      const cutout = cutouts.find((candidate) => candidate.name === name);
      expect(cutout, name).toBeDefined();
      expect(haloPixels((cutout as Cutout).png), name).toEqual([]);
    }
  });

  it("every cut-out and its half-size resample are free of halos", () => {
    for (const { name, png } of cutouts) {
      const size = half(png);
      expect(haloPixels(png), name).toEqual([]);
      expect(haloPixels(resize(png, size.width, size.height)), `${name} half`).toEqual([]);
    }
  });

  it("resampling weights colour by alpha, so transparency never darkens an edge", () => {
    const png: Png = {
      width: 2,
      height: 1,
      pixels: new Uint8Array([200, 100, 50, 255, 0, 0, 0, 0]),
      colourType: 6,
    };
    expect([...resize(png, 1, 1).pixels]).toEqual([200, 100, 50, 128]);
  });
});

describe("the derived folder and assets.json (E02-REQ-04)", () => {
  it("holds exactly the spine's variants, each a manifest row with its sizes and digests", () => {
    const { files } = manifest();
    const key = (row: { name: string; format: string; variant: string }) =>
      `${row.name} ${row.format} ${row.variant}`;
    expect(files.map(key).sort()).toEqual(expectedAssets().map(key).sort());
    expect(readdirSync(ASSET_DIR).sort()).toEqual(
      [MANIFEST, ...files.map((row) => row.file)].sort(),
    );
    for (const row of files) {
      const bytes = new Uint8Array(readFileSync(join(ASSET_DIR, row.file)));
      expect(row.bytes, row.file).toBe(bytes.length);
      expect(row.sha256, row.file).toBe(sha256(bytes));
      expect(imageSize(bytes), row.file).toEqual({ width: row.width, height: row.height });
      expect(row.sourceSha256, row.file).toBe(STORY_HASHES[row.source]);
    }
  });

  it("landscapes come at 1672 and 1024 wide, the PNG at 1672 being the source itself", () => {
    const { files } = manifest();
    for (const row of files.filter((candidate) => candidate.kind === "landscape")) {
      expect(LANDSCAPE_WIDTHS as readonly number[], row.file).toContain(row.width);
      if (row.format === "png") {
        expect(row.width).toBe(1672);
        expect(row.sha256, row.file).toBe(row.sourceSha256);
      }
    }
  });

  it("cut-out PNGs reproduce from the sources pixel for pixel, and halves are half their natural size", () => {
    const { files } = manifest();
    for (const cutout of cutouts) {
      const natural = files.find(
        (row) => row.name === cutout.name && row.format === "png" && row.variant === "natural",
      );
      expect(natural, cutout.name).toBeDefined();
      const committed = decodePng(
        new Uint8Array(readFileSync(join(ASSET_DIR, `${natural?.file}`))),
      );
      expect([committed.width, committed.height], cutout.name).toEqual([
        cutout.png.width,
        cutout.png.height,
      ]);
      expect(
        Buffer.from(committed.pixels).equals(Buffer.from(cutout.png.pixels)),
        cutout.name,
      ).toBe(true);
      for (const row of files.filter(
        (candidate) => candidate.name === cutout.name && candidate.variant === "half",
      )) {
        expect({ width: row.width, height: row.height }, row.file).toEqual(half(cutout.png));
      }
    }
  });

  it("encodeRgbaPng round-trips through decodePng", () => {
    const png: Png = {
      width: 3,
      height: 2,
      pixels: new Uint8Array(Array.from({ length: 24 }, (_, i) => (i * 37) & 255)),
      colourType: 6,
    };
    const back = decodePng(encodeRgbaPng(png));
    expect([back.width, back.height, back.colourType]).toEqual([3, 2, 6]);
    expect([...back.pixels]).toEqual([...png.pixels]);
  });
});

afterAll(() => {
  cutouts = [];
});

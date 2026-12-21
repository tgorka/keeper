import { createHash } from "node:crypto";
import { join } from "node:path";
import { beforeAll, describe, expect, it } from "vitest";
import { type ArtTree, checkArtProvenance, readArtTree } from "./check-art-provenance";
import {
  ASSET_DIR,
  firstSceneBytes,
  type Manifest,
  type ManifestRow,
  SHEETS,
  SOURCE_DIR,
  sliceGrid,
  trim,
} from "./lib/journey-art";
import { encodeRgbaPng, readPng } from "./lib/png-alpha";

const sha256 = (bytes: Uint8Array) => createHash("sha256").update(bytes).digest("hex");

let committed: ArtTree;
beforeAll(() => {
  committed = readArtTree(process.cwd());
});

const manifestOf = (tree: ArtTree) => JSON.parse(tree.manifest ?? "{}") as Manifest;

/** The committed tree with the manifest's rows changed. */
function withRows(tree: ArtTree, change: (rows: ManifestRow[]) => ManifestRow[]): ArtTree {
  const manifest = manifestOf(tree);
  return { ...tree, manifest: JSON.stringify({ ...manifest, files: change(manifest.files) }) };
}

describe("check:art-provenance", () => {
  it("passes the committed sources, PROVENANCE.md and derived folder", () => {
    const report = checkArtProvenance(committed);
    expect(report.problems).toEqual([]);
    expect(report.ok).toBe(true);
    expect(report.summary).toBe(
      "check:art-provenance — 11 sources match PROVENANCE.md; 102 derived files match assets.json; 19 cut-out PNGs trimmed and free of halos",
    );
  });

  it("fails naming the file when a manifest row is deleted", () => {
    const tree = withRows(committed, (rows) => rows.filter((row) => row.file !== "bend.1024.avif"));
    const report = checkArtProvenance(tree);
    expect(report.ok).toBe(false);
    expect(report.problems).toContain(`${ASSET_DIR}/bend.1024.avif: no row in assets.json`);
  });

  it("fails naming the file when a source byte is altered", () => {
    const sources = new Map(committed.sources);
    const bytes = new Uint8Array(sources.get("falls.png") ?? []);
    bytes[bytes.length - 20] ^= 1;
    sources.set("falls.png", bytes);
    const report = checkArtProvenance({ ...committed, sources });
    expect(report.ok).toBe(false);
    expect(report.problems.join("\n")).toContain(
      `${SOURCE_DIR}/falls.png: sha256 ${sha256(bytes)} differs from PROVENANCE.md`,
    );
  });

  it("fails naming the file when its bytes differ from its row", () => {
    const assets = new Map(committed.assets);
    const bytes = new Uint8Array(assets.get("rock-fern.377.webp") ?? []);
    expect(bytes.length).toBeGreaterThan(0);
    bytes[bytes.length - 1] ^= 1;
    assets.set("rock-fern.377.webp", bytes);
    const report = checkArtProvenance({ ...committed, assets });
    expect(report.problems).toEqual([
      `${ASSET_DIR}/rock-fern.377.webp: bytes differ from its assets.json row`,
    ]);
  });

  it("fails when a file is listed but missing, or a variant the spine names is absent", () => {
    const assets = new Map(committed.assets);
    assets.delete("falls.1672.png");
    expect(checkArtProvenance({ ...committed, assets }).problems).toEqual([
      `${ASSET_DIR}/falls.1672.png: listed in assets.json but missing`,
    ]);

    const tree = withRows({ ...committed, assets }, (rows) =>
      rows.filter((row) => row.file !== "falls.1672.png"),
    );
    expect(checkArtProvenance(tree).problems).toEqual([`${ASSET_DIR}: no png 1672 of falls`]);
  });

  it("fails when a row's source has no PROVENANCE.md entry, and when a source is missing", () => {
    const provenance = (committed.provenance ?? "")
      .split("\n")
      .filter((line) => !line.startsWith("| `calico.png`"))
      .join("\n");
    const report = checkArtProvenance({ ...committed, provenance });
    expect(report.problems).toContain(`${SOURCE_DIR}/calico.png: no sha256 row in PROVENANCE.md`);
    expect(report.problems).toContain(
      `${ASSET_DIR}/calico-back.418.png: its source calico.png has no entry in PROVENANCE.md`,
    );

    const sources = new Map(committed.sources);
    sources.delete("outcrops.png");
    expect(checkArtProvenance({ ...committed, sources }).problems).toEqual([
      `${SOURCE_DIR}/outcrops.png: missing`,
    ]);
  });

  it("fails naming the file when a cut-out's PNG carries halo pixels (river rocks sliced without defringe)", () => {
    const sheet = SHEETS[0];
    const cell = sliceGrid(readPng(join(SOURCE_DIR, sheet.source)), sheet)[0];
    expect(cell.name).toBe("rock-water");
    const undefringed = encodeRgbaPng(trim(cell.png, cell.name));
    const before = manifestOf(committed).files.find(
      (row) => row.name === "rock-water" && row.format === "png",
    );
    expect(before).toBeDefined();
    const file = `${before?.file}`;
    const assets = new Map(committed.assets);
    assets.set(file, undefringed);
    const png = trim(cell.png, cell.name);
    const tree = withRows({ ...committed, assets }, (rows) =>
      rows.map((row) =>
        row.file === file
          ? {
              ...row,
              width: png.width,
              height: png.height,
              bytes: undefringed.length,
              sha256: sha256(undefringed),
            }
          : row,
      ),
    );
    const report = checkArtProvenance(tree);
    expect(report.ok).toBe(false);
    expect(report.problems.some((problem) => problem.startsWith(`${ASSET_DIR}/${file}`))).toBe(
      true,
    );
    expect(report.problems.join("\n")).toMatch(/halo pixels past the bound/);
  });
  it("fails on two rows of one (name, format, variant), and the first scene refuses to pick one", () => {
    const assets = new Map(committed.assets);
    const bend = manifestOf(committed).files.find((row) => row.file === "bend.1672.avif");
    expect(bend).toBeDefined();
    const bytes = assets.get("bend.1672.avif") ?? new Uint8Array();
    assets.set("bend.100.avif", bytes);
    const tree = withRows({ ...committed, assets }, (rows) => [
      { ...(bend as ManifestRow), file: "bend.100.avif", width: 100 },
      ...rows,
    ]);
    const problems = checkArtProvenance(tree).problems.join("\n");
    expect(problems).toContain(
      `${ASSET_DIR}/bend.1672.avif: the same bend avif 1672 as bend.100.avif`,
    );
    expect(problems).toContain(`${ASSET_DIR}/bend.100.avif: 1672×941, assets.json says 100×941`);
    expect(() => firstSceneBytes(manifestOf(tree), "avif")).toThrow(
      "assets.json: 2 avif 1672 rows for bend, expected exactly one",
    );
  });

  it("fails when a row's size does not match its variant", () => {
    const tree = withRows(committed, (rows) =>
      rows.map((row) =>
        row.file === "rock-fern.377.webp"
          ? { ...row, width: 300, file: "rock-fern.300.webp" }
          : row,
      ),
    );
    const assets = new Map(committed.assets);
    assets.set("rock-fern.300.webp", assets.get("rock-fern.377.webp") ?? new Uint8Array());
    assets.delete("rock-fern.377.webp");
    const problems = checkArtProvenance({ ...tree, assets }).problems.join("\n");
    expect(problems).toContain(
      `${ASSET_DIR}/rock-fern.300.webp: 300×160 for variant half, expected 377×160`,
    );
  });

  it("fails naming the file when its container is not its format (a PNG named .avif)", () => {
    const assets = new Map(committed.assets);
    const png = assets.get("rock-fern.753.png") ?? new Uint8Array();
    assets.set("rock-fern.753.avif", png);
    const tree = withRows({ ...committed, assets }, (rows) =>
      rows.map((row) =>
        row.file === "rock-fern.753.avif"
          ? { ...row, bytes: png.length, sha256: sha256(png) }
          : row,
      ),
    );
    expect(checkArtProvenance(tree).problems).toContain(
      `${ASSET_DIR}/rock-fern.753.avif: its bytes are png, assets.json says avif`,
    );
  });
});

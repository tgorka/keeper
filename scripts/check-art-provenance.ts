#!/usr/bin/env bun
/**
 * The journey art's provenance check (RJ/AD-9, INV-17; journey E02-REQ-01, E02-REQ-03 … E02-REQ-05).
 *
 * Every shipped journey image traces to a source whose digest `PROVENANCE.md` records. It fails,
 * naming the file, when:
 *
 * - a source in `design/art/graph-journey/` has no sha256 row in `PROVENANCE.md`, its bytes differ
 *   from that row, or a row names a source that is not there;
 * - a file in `src/assets/graph-journey/` has no `assets.json` row, its bytes, digest or header size
 *   differ from its row, or a row names a file that is not there;
 * - a row's source is missing from `PROVENANCE.md` or its source digest differs from it;
 * - the derived set is not exactly the spine's variants (landscapes AVIF/WebP ×{1672, 1024} and PNG
 *   1672, which is the source itself; cut-outs AVIF/WebP ×{natural, half} and PNG natural);
 * - a cut-out's PNG fallback — exactly the pixels the encoders were given — has an edge pixel past
 *   the halo bound, or is not trimmed (no visible pixel on one of its borders).
 *
 * The lossy files are not decoded for the halo test: WebP's chroma subsampling pushes real scarlet
 * maple past the bound. The derivation checks the half-size intermediates before encoding.
 *
 * Run: bun run check:art-provenance
 */
import { createHash } from "node:crypto";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import {
  ASSET_DIR,
  alphaBounds,
  assetFile,
  expectedAssets,
  half,
  haloPixels,
  imageFormat,
  imageSize,
  MANIFEST,
  type Manifest,
  type ManifestRow,
  PROVENANCE,
  provenanceHashes,
  SOURCE_DIR,
  SOURCES,
} from "./lib/journey-art";
import { decodePng } from "./lib/png-alpha";

/** The two folders as the check reads them; the test builds altered copies in memory. */
export interface ArtTree {
  /** `design/art/graph-journey/*.png`, by file name. */
  sources: ReadonlyMap<string, Uint8Array>;
  /** `PROVENANCE.md`, or `null` when missing. */
  provenance: string | null;
  /** `src/assets/graph-journey/*` except `assets.json`, by file name. */
  assets: ReadonlyMap<string, Uint8Array>;
  /** `assets.json`, or `null` when missing. */
  manifest: string | null;
}

export interface ArtProvenanceReport {
  ok: boolean;
  problems: string[];
  summary: string;
}

const sha256 = (bytes: Uint8Array) => createHash("sha256").update(bytes).digest("hex");
const src = (file: string) => `${SOURCE_DIR}/${file}`;
const asset = (file: string) => `${ASSET_DIR}/${file}`;

function parseManifest(text: string, problems: string[]): Manifest | null {
  try {
    const parsed = JSON.parse(text) as Manifest;
    if (!Array.isArray(parsed.files)) {
      problems.push(`${asset(MANIFEST)}: no files array`);
      return null;
    }
    return parsed;
  } catch (error) {
    problems.push(`${asset(MANIFEST)}: not JSON (${(error as Error).message})`);
    return null;
  }
}

/** The halo and trim checks of one cut-out's PNG fallback. */
function checkCutoutPng(row: ManifestRow, bytes: Uint8Array, problems: string[]): void {
  let png: ReturnType<typeof decodePng>;
  try {
    png = decodePng(bytes);
  } catch (error) {
    problems.push(`${asset(row.file)}: not a decodable PNG (${(error as Error).message})`);
    return;
  }
  const halos = haloPixels(png);
  if (halos.length > 0) {
    const [first] = halos;
    problems.push(
      `${asset(row.file)}: ${halos.length} halo pixel${halos.length === 1 ? "" : "s"} past the bound, first at ${first.x},${first.y} (rgba ${first.rgba.join(",")})`,
    );
  }
  if (row.kind !== "sprite") {
    const bounds = alphaBounds(png);
    if (
      bounds === null ||
      bounds.x0 !== 0 ||
      bounds.y0 !== 0 ||
      bounds.x1 !== png.width - 1 ||
      bounds.y1 !== png.height - 1
    ) {
      problems.push(`${asset(row.file)}: not trimmed to its alpha bounds`);
    }
  }
}

export function checkArtProvenance(tree: ArtTree): ArtProvenanceReport {
  const problems: string[] = [];

  // Sources against PROVENANCE.md (E02-REQ-01, E02-REQ-05).
  let recorded = new Map<string, string>();
  if (tree.provenance === null) {
    problems.push(`${src(PROVENANCE)}: missing`);
  } else {
    try {
      recorded = provenanceHashes(tree.provenance);
    } catch (error) {
      problems.push(`${src(PROVENANCE)}: ${(error as Error).message}`);
    }
  }
  for (const [file, bytes] of tree.sources) {
    const expected = recorded.get(file);
    if (expected === undefined) {
      problems.push(`${src(file)}: no sha256 row in ${PROVENANCE}`);
    } else if (sha256(bytes) !== expected) {
      problems.push(
        `${src(file)}: sha256 ${sha256(bytes)} differs from ${PROVENANCE} (${expected})`,
      );
    }
  }
  for (const file of new Set([...recorded.keys(), ...SOURCES])) {
    if (!tree.sources.has(file)) {
      problems.push(`${src(file)}: missing`);
    }
  }

  // Derived files against assets.json, and assets.json against PROVENANCE.md.
  if (tree.manifest === null) problems.push(`${asset(MANIFEST)}: missing`);
  const manifest = tree.manifest === null ? null : parseManifest(tree.manifest, problems);
  const rows = manifest?.files ?? [];
  const byFile = new Map<string, ManifestRow>();
  for (const row of rows) {
    if (byFile.has(row.file)) problems.push(`${asset(row.file)}: listed twice in ${MANIFEST}`);
    byFile.set(row.file, row);
  }
  for (const [file, bytes] of tree.assets) {
    const row = byFile.get(file);
    if (row === undefined) {
      if (manifest !== null) problems.push(`${asset(file)}: no row in ${MANIFEST}`);
      continue;
    }
    if (bytes.length !== row.bytes || sha256(bytes) !== row.sha256) {
      problems.push(`${asset(file)}: bytes differ from its ${MANIFEST} row`);
      continue;
    }
    const container = imageFormat(bytes);
    if (container !== row.format) {
      problems.push(
        `${asset(file)}: its bytes are ${container ?? "no known image container"}, ${MANIFEST} says ${row.format}`,
      );
      continue;
    }
    const size = imageSize(bytes);
    if (size === null || size.width !== row.width || size.height !== row.height) {
      problems.push(
        `${asset(file)}: ${size === null ? "no readable size" : `${size.width}×${size.height}`}, ${MANIFEST} says ${row.width}×${row.height}`,
      );
    }
    if (row.kind === "landscape" && row.format === "png" && row.sha256 !== row.sourceSha256) {
      problems.push(`${asset(file)}: a landscape's PNG fallback must be its source's bytes`);
    }
    if (row.kind !== "landscape" && row.format === "png") {
      checkCutoutPng(row, bytes, problems);
    }
  }
  for (const row of rows) {
    if (!tree.assets.has(row.file)) {
      problems.push(`${asset(row.file)}: listed in ${MANIFEST} but missing`);
    }
    const expected = recorded.get(row.source);
    if (expected === undefined) {
      problems.push(`${asset(row.file)}: its source ${row.source} has no entry in ${PROVENANCE}`);
    } else if (row.sourceSha256 !== expected) {
      problems.push(
        `${asset(row.file)}: source sha256 ${row.sourceSha256} differs from ${PROVENANCE} (${expected})`,
      );
    }
    if (row.file !== assetFile(row.name, row.width, row.format)) {
      problems.push(`${asset(row.file)}: not named <name>.<width>.<format>`);
    }
  }

  // The derived set is exactly the spine's variants (E02-REQ-04).
  if (manifest !== null) {
    const key = (name: string, format: string, variant: string) => `${name} ${format} ${variant}`;
    const wanted = new Map(
      expectedAssets().map((want) => [key(want.name, want.format, want.variant), want]),
    );
    const seen = new Map<string, ManifestRow>();
    for (const row of rows) {
      const k = key(row.name, row.format, row.variant);
      const want = wanted.get(k);
      if (want === undefined) {
        problems.push(`${asset(row.file)}: not a variant the spine names`);
      } else if (want.kind !== row.kind || want.source !== row.source) {
        problems.push(`${asset(row.file)}: kind or source differs from its sheet`);
      }
      const other = seen.get(k);
      if (other !== undefined) {
        problems.push(`${asset(row.file)}: the same ${k} as ${other.file}`);
      } else {
        seen.set(k, row);
      }
    }
    // Width against variant: a landscape is as wide as its variant names, at the source's aspect;
    // a cut-out's AVIF and WebP at natural size match its PNG, and at half size are half of it.
    const natural = new Map(
      rows
        .filter((row) => row.kind !== "landscape" && row.format === "png")
        .map((row) => [row.name, row]),
    );
    const sourceSize = new Map<string, { width: number; height: number }>();
    for (const [file, bytes] of tree.sources) {
      const size = imageSize(bytes);
      if (size !== null) sourceSize.set(file, size);
    }
    for (const row of rows) {
      let want: { width: number; height: number } | undefined;
      if (row.kind === "landscape") {
        const source = sourceSize.get(row.source);
        const width = Number(row.variant);
        if (source !== undefined && Number.isInteger(width)) {
          want = { width, height: Math.max(1, Math.round((source.height * width) / source.width)) };
        }
      } else {
        const png = natural.get(row.name);
        if (png !== undefined) {
          want =
            row.variant === "half"
              ? half({ width: png.width, height: png.height })
              : { width: png.width, height: png.height };
        }
      }
      if (want !== undefined && (row.width !== want.width || row.height !== want.height)) {
        problems.push(
          `${asset(row.file)}: ${row.width}×${row.height} for variant ${row.variant}, expected ${want.width}×${want.height}`,
        );
      }
    }
    for (const [k, want] of wanted) {
      if (!seen.has(k)) {
        problems.push(`${ASSET_DIR}: no ${want.format} ${want.variant} of ${want.name}`);
      }
    }
  }

  const cutoutPngs = rows.filter((row) => row.kind !== "landscape" && row.format === "png").length;
  const ok = problems.length === 0;
  const summary = ok
    ? `check:art-provenance — ${tree.sources.size} sources match ${PROVENANCE}; ${rows.length} derived files match ${MANIFEST}; ${cutoutPngs} cut-out PNGs trimmed and free of halos`
    : `check:art-provenance — ${problems.length} problem${problems.length === 1 ? "" : "s"}`;
  return { ok, problems, summary };
}

/** Read the two folders from a checkout. */
export function readArtTree(root: string): ArtTree {
  const read = (dir: string, keep: (file: string) => boolean) => {
    const files = new Map<string, Uint8Array>();
    const path = join(root, dir);
    if (!existsSync(path)) return files;
    for (const file of readdirSync(path).sort()) {
      if (keep(file)) files.set(file, new Uint8Array(readFileSync(join(path, file))));
    }
    return files;
  };
  const text = (path: string) => (existsSync(path) ? readFileSync(path, "utf8") : null);
  return {
    sources: read(SOURCE_DIR, (file) => file.endsWith(".png")),
    provenance: text(join(root, SOURCE_DIR, PROVENANCE)),
    assets: read(ASSET_DIR, (file) => file !== MANIFEST),
    manifest: text(join(root, ASSET_DIR, MANIFEST)),
  };
}

if (import.meta.main) {
  const report = checkArtProvenance(readArtTree(process.cwd()));
  for (const problem of report.problems) console.error(problem);
  console.log(report.summary);
  process.exit(report.ok ? 0 : 1);
}

#!/usr/bin/env bun
/**
 * Derive the journey's shipped art from the thread's seven sources (RJ/AD-9; journey E02 S1,
 * E02-REQ-01 … E02-REQ-04).
 *
 * Run it through `scripts/journey-art.sh`, which puts `avifenc` (libavif) and `cwebp` (libwebp) of
 * keeper's flake-pinned nixpkgs on the PATH (`nix develop .#art`). No npm image dependency: the
 * pixel work is `scripts/lib/journey-art.ts` over `scripts/lib/png-alpha.ts`, the encoding is the
 * two command-line encoders.
 *
 * 1. Every source in `design/art/graph-journey/` must match the sha256 `PROVENANCE.md` records; on
 *    any mismatch or missing file it exits 1 naming the file, before writing anything.
 * 2. The four sheets are sliced on their grid (a cut line crossing art throws), defringed and
 *    trimmed; every cut-out and its half-size intermediate must be free of halo pixels.
 * 3. Landscapes: AVIF and WebP at 1672 and 1024 wide, PNG at 1672 (the source bytes themselves).
 *    Cut-outs: AVIF and WebP with alpha at natural and half size, PNG at natural size.
 * 4. `src/assets/graph-journey/` is replaced by exactly that set plus `assets.json`.
 *
 * The art is never repainted, recoloured or regenerated: only sliced, trimmed, defringed, resampled
 * and encoded. Encoders run single-threaded so a second run writes the same bytes.
 */
import { execFile, execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { availableParallelism, tmpdir } from "node:os";
import { join } from "node:path";
import { promisify } from "node:util";
import {
  ASSET_DIR,
  type AssetFormat,
  type AssetKind,
  type AssetVariant,
  assetFile,
  defringe,
  deriveCutouts,
  half,
  haloPixels,
  LANDSCAPE_WIDTHS,
  LANDSCAPES,
  MANIFEST,
  type Manifest,
  type ManifestRow,
  PROVENANCE,
  provenanceHashes,
  resize,
  SHEETS,
  SOURCE_DIR,
  SOURCES,
  SPRITES,
  scaledHeight,
} from "./lib/journey-art";
import { decodePng, encodeRgbaPng, encodeRgbPng, type Png } from "./lib/png-alpha";

const run = promisify(execFile);

/** AVIF: quality 55, speed 4, one thread, full-resolution chroma; cut-outs keep alpha at 80. */
const AVIF = ["-q", "55", "-s", "4", "-j", "1", "-y", "444"];
const AVIF_ALPHA = ["--qalpha", "80"];
/** WebP: quality 72, slowest method; cut-outs keep alpha at 90. */
const WEBP = ["-q", "72", "-m", "6", "-metadata", "none", "-quiet"];
const WEBP_ALPHA = ["-alpha_q", "90"];

const sha256 = (bytes: Uint8Array) => createHash("sha256").update(bytes).digest("hex");

/** One file to write: its pixels (or, for a landscape PNG, the source bytes) and its row facts. */
interface Job {
  name: string;
  kind: AssetKind;
  format: AssetFormat;
  variant: AssetVariant;
  source: string;
  png: Png;
  /** The bytes to ship as-is instead of encoding (the landscape PNG fallback). */
  verbatim?: Uint8Array;
  alpha: boolean;
}

/** Exit 1 naming every source that is missing or differs from `PROVENANCE.md`. */
function verifySources(root: string): Map<string, Uint8Array> {
  const provenancePath = join(root, SOURCE_DIR, PROVENANCE);
  if (!existsSync(provenancePath)) {
    console.error(`journey-art: ${SOURCE_DIR}/${PROVENANCE} is missing`);
    process.exit(1);
  }
  const recorded = provenanceHashes(readFileSync(provenancePath, "utf8"));
  const sources = new Map<string, Uint8Array>();
  const problems: string[] = [];
  for (const source of SOURCES) {
    const path = join(root, SOURCE_DIR, source);
    const expected = recorded.get(source);
    if (expected === undefined) {
      problems.push(`${SOURCE_DIR}/${source}: no sha256 in ${PROVENANCE}`);
      continue;
    }
    if (!existsSync(path)) {
      problems.push(`${SOURCE_DIR}/${source}: missing`);
      continue;
    }
    const bytes = new Uint8Array(readFileSync(path));
    const actual = sha256(bytes);
    if (actual !== expected) {
      problems.push(`${SOURCE_DIR}/${source}: sha256 ${actual}, ${PROVENANCE} records ${expected}`);
      continue;
    }
    sources.set(source, bytes);
  }
  if (problems.length > 0) {
    for (const problem of problems) console.error(`journey-art: ${problem}`);
    console.error(
      "journey-art: refusing to derive anything from sources that are not the thread's",
    );
    process.exit(1);
  }
  return sources;
}

function plan(sources: ReadonlyMap<string, Uint8Array>): Job[] {
  const bytesOf = (source: string) => {
    const bytes = sources.get(source);
    if (bytes === undefined) throw new Error(`journey-art: ${source} was not verified`);
    return bytes;
  };
  const jobs: Job[] = [];
  for (const { name, source } of LANDSCAPES) {
    const bytes = bytesOf(source);
    const png = decodePng(bytes);
    if (png.width !== LANDSCAPE_WIDTHS[0]) {
      throw new Error(`${source}: ${png.width} wide, expected ${LANDSCAPE_WIDTHS[0]}`);
    }
    const sizes = LANDSCAPE_WIDTHS.map((width) =>
      width === png.width ? png : resize(png, width, scaledHeight(png, width)),
    );
    for (const format of ["avif", "webp"] as const) {
      for (const sized of sizes) {
        const variant = `${sized.width}` as AssetVariant;
        jobs.push({ name, kind: "landscape", format, variant, source, png: sized, alpha: false });
      }
    }
    jobs.push({
      name,
      kind: "landscape",
      format: "png",
      variant: "1672",
      source,
      png,
      verbatim: bytes,
      alpha: false,
    });
  }
  for (const sheet of SHEETS) {
    const cutouts = deriveCutouts(decodePng(bytesOf(sheet.source)), sheet);
    for (const cutout of cutouts) {
      const halfSize = half(cutout.png);
      const small = resize(cutout.png, halfSize.width, halfSize.height);
      for (const [label, png] of [
        ["natural", cutout.png],
        ["half", small],
      ] as const) {
        const halos = haloPixels(png);
        if (halos.length > 0) {
          throw new Error(
            `${cutout.name} (${label}, ${png.width}×${png.height}): ${halos.length} halo pixels after defringe, first at ${halos[0].x},${halos[0].y}`,
          );
        }
      }
      const base = { name: cutout.name, kind: cutout.kind, source: sheet.source, alpha: true };
      for (const format of ["avif", "webp"] as const) {
        jobs.push({ ...base, format, variant: "natural", png: cutout.png });
        jobs.push({ ...base, format, variant: "half", png: small });
      }
      jobs.push({ ...base, format: "png", variant: "natural", png: cutout.png });
    }
  }
  for (const { name, source } of SPRITES) {
    const clean = defringe(decodePng(bytesOf(source)));
    const halos = haloPixels(clean);
    if (halos.length > 0) {
      throw new Error(
        `${name} (natural, ${clean.width}×${clean.height}): ${halos.length} halo pixels after defringe, first at ${halos[0].x},${halos[0].y}`,
      );
    }
    const base = { name, kind: "sprite" as const, source, alpha: true };
    for (const format of ["avif", "webp", "png"] as const) {
      jobs.push({ ...base, format, variant: "natural", png: clean });
    }
  }
  return jobs;
}

/** Encode one job into the staging folder and answer its bytes. */
async function encode(job: Job, staging: string): Promise<Uint8Array> {
  if (job.verbatim !== undefined) return job.verbatim;
  if (job.format === "png") return encodeRgbaPng(job.png);
  const stem = join(staging, `${job.name}.${job.variant}.${job.format}`);
  const input = `${stem}.in.png`;
  writeFileSync(input, job.alpha ? encodeRgbaPng(job.png) : encodeRgbPng(job.png));
  const output = `${stem}.out`;
  if (job.format === "avif") {
    await run("avifenc", [...AVIF, ...(job.alpha ? AVIF_ALPHA : []), input, output]);
  } else {
    await run("cwebp", [...WEBP, ...(job.alpha ? WEBP_ALPHA : []), input, "-o", output]);
  }
  return new Uint8Array(readFileSync(output));
}

/** Run every job, at most `limit` at a time, keeping the jobs' order in the answer. */
async function encodeAll(jobs: readonly Job[], staging: string): Promise<Uint8Array[]> {
  const results: Uint8Array[] = new Array(jobs.length);
  let next = 0;
  const limit = Math.max(1, availableParallelism());
  const worker = async () => {
    while (next < jobs.length) {
      const index = next++;
      results[index] = await encode(jobs[index], staging);
    }
  };
  await Promise.all(Array.from({ length: Math.min(limit, jobs.length) }, worker));
  return results;
}

const version = (command: string, args: string[]) =>
  execFileSync(command, args, { encoding: "utf8" }).split("\n")[0].trim();

/**
 * The encoder releases of the nixpkgs keeper's `flake.lock` pins (`nix develop .#art`). The derived
 * bytes depend on them, so any other release refuses to run: moving the pin means changing these
 * two lines and re-deriving in the same commit.
 */
export const PINNED_ENCODERS = { avifenc: "1.4.2", cwebp: "1.6.0" } as const;

/** The release number in an encoder's version line (`Version: 1.4.2 (dav1d …)`, `1.6.0`). */
export const releaseOf = (line: string) => /(\d+\.\d+\.\d+)/.exec(line)?.[1] ?? line;

async function main(): Promise<number> {
  const root = process.cwd();
  const sources = verifySources(root);
  const encoders = {
    avifenc: version("avifenc", ["--version"]),
    cwebp: version("cwebp", ["-version"]),
  };
  const wrong = (["avifenc", "cwebp"] as const).filter(
    (tool) => releaseOf(encoders[tool]) !== PINNED_ENCODERS[tool],
  );
  if (wrong.length > 0) {
    for (const tool of wrong) {
      console.error(
        `journey-art: ${tool} is ${releaseOf(encoders[tool])}, the pinned release is ${PINNED_ENCODERS[tool]}`,
      );
    }
    console.error(
      "journey-art: run it through scripts/journey-art.sh, which uses nix develop .#art; a moved flake.lock pin means updating PINNED_ENCODERS and re-deriving",
    );
    return 1;
  }
  const jobs = plan(sources);
  const staging = mkdtempSync(join(tmpdir(), "keeper-journey-art-"));
  let outputs: Uint8Array[];
  try {
    outputs = await encodeAll(jobs, staging);
  } finally {
    rmSync(staging, { recursive: true, force: true });
  }

  const rows: ManifestRow[] = jobs.map((job, index) => {
    const bytes = outputs[index];
    const sourceBytes = sources.get(job.source);
    if (sourceBytes === undefined) throw new Error(`journey-art: ${job.source} was not verified`);
    return {
      file: assetFile(job.name, job.png.width, job.format),
      name: job.name,
      kind: job.kind,
      format: job.format,
      variant: job.variant,
      width: job.png.width,
      height: job.png.height,
      bytes: bytes.length,
      sha256: sha256(bytes),
      source: job.source,
      sourceSha256: sha256(sourceBytes),
    };
  });
  const manifest: Manifest = {
    generator: "scripts/journey-art.sh",
    encoders,
    // Code-point order, not locale order: the manifest's bytes must not depend on the host's locale.
    files: [...rows].sort((a, b) => (a.file < b.file ? -1 : a.file > b.file ? 1 : 0)),
  };

  const dir = join(root, ASSET_DIR);
  mkdirSync(dir, { recursive: true });
  const keep = new Set([MANIFEST, ...rows.map((row) => row.file)]);
  if (keep.size !== rows.length + 1) throw new Error("journey-art: two variants share a file name");
  for (const entry of readdirSync(dir)) {
    if (!keep.has(entry)) unlinkSync(join(dir, entry));
  }
  rows.forEach((row, index) => {
    writeFileSync(join(dir, row.file), outputs[index]);
  });
  writeFileSync(join(dir, MANIFEST), `${JSON.stringify(manifest, null, 2)}\n`);

  const total = rows.reduce((sum, row) => sum + row.bytes, 0);
  console.log(
    `journey-art: ${rows.length} files from ${SOURCES.length} sources into ${ASSET_DIR} (${(total / 1024 / 1024).toFixed(2)} MB with PNG fallbacks); ${encoders.avifenc.replace(/^Version: /, "avifenc ")}, cwebp ${encoders.cwebp}`,
  );
  return 0;
}

if (import.meta.main) {
  process.exit(await main());
}

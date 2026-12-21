/**
 * Ships `pdfjs-dist`'s local decoder & font resources (`wasm`, `cmaps`, `standard_fonts`, `iccs`)
 * under `/pdfjs/` in both Vite dev and production builds (0.14.2 E04-REQ-03, review M3).
 *
 * Kept completely outside the JS module graph so zero bytes enter `main`, `capture`, `voice`,
 * `journey` or `graph-journey` chunks (`check:journey-chunks`); loaded strictly on demand from
 * same-origin `/pdfjs/...` only when a PDF requires JPX/JBIG2 WASM decoders, CJK CMaps, standard
 * fonts or ICC colour profiles, with zero remote network traffic.
 */
import { cpSync, existsSync, readFileSync, statSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import type { Plugin } from "vite";

const DIRS = ["cmaps", "standard_fonts", "iccs", "wasm"] as const;
const URL_PREFIX = "/pdfjs/";

const MIME_BY_EXT: Record<string, string> = {
  ".wasm": "application/wasm",
  ".mjs": "text/javascript; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".bcmap": "application/octet-stream",
  ".pfb": "application/octet-stream",
  ".ttf": "font/ttf",
  ".icc": "application/vnd.iccprofile",
};

function resolvePdfJsRoot(): string {
  const require = createRequire(import.meta.url);
  return path.dirname(require.resolve("pdfjs-dist/package.json"));
}

export function pdfjsAssetsPlugin(): Plugin {
  let outDir = "dist";
  return {
    name: "keeper-pdfjs-assets",
    configResolved(config) {
      outDir = path.resolve(config.root, config.build.outDir);
    },
    configureServer(server) {
      const pdfjsRoot = resolvePdfJsRoot();
      server.middlewares.use((req, res, next) => {
        const rawUrl = req.url?.split("?")[0] ?? "";
        if (!rawUrl.startsWith(URL_PREFIX)) {
          next();
          return;
        }
        const rel = rawUrl.slice(URL_PREFIX.length);
        const topDir = rel.split("/")[0] ?? "";
        if (!(DIRS as readonly string[]).includes(topDir)) {
          next();
          return;
        }
        const resolved = path.resolve(pdfjsRoot, rel);
        if (!resolved.startsWith(pdfjsRoot + path.sep) || !existsSync(resolved)) {
          next();
          return;
        }
        if (!statSync(resolved).isFile()) {
          next();
          return;
        }
        const ext = path.extname(resolved).toLowerCase();
        res.setHeader("Content-Type", MIME_BY_EXT[ext] ?? "application/octet-stream");
        res.end(readFileSync(resolved));
      });
    },
    closeBundle() {
      if (!existsSync(outDir)) return;
      const pdfjsRoot = resolvePdfJsRoot();
      for (const dir of DIRS) {
        const src = path.join(pdfjsRoot, dir);
        if (!existsSync(src)) continue;
        const dst = path.join(outDir, "pdfjs", dir);
        cpSync(src, dst, { recursive: true, force: true });
      }
    },
  };
}

/**
 * The keeper web extension's build (KD/AD-6, E04 S2): a second Vite build, apart from the desktop's
 * `vite.config.ts`, that writes a Manifest V3 extension to `dist-web-extension/`.
 *
 * - `index.html` (from `web-extension/index.html`) is the page; its script is `src/web/main.tsx`.
 * - `background.js` is the module service worker (`src/web/background.ts`), at a fixed name the
 *   manifest names.
 * - `manifest.json` is `web-extension/manifest.template.json` with `version` from `package.json`
 *   and `key` from `web-extension/extension-key.txt` verbatim, so the unpacked extension's id is
 *   `web-extension/extension-id`. The icons are the app's.
 * - Every script is a bundled file served from the extension itself: no inline script (the
 *   module-preload polyfill is off), no remote code. `bun run check:web-extension` proves it on the
 *   output.
 *
 * Run: bun run build:web-extension
 */
import { readFileSync } from "node:fs";
import path from "node:path";
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig, type Plugin } from "vite";
import { extensionManifest } from "./scripts/lib/web-extension-manifest";

const ROOT = __dirname;
const EXTENSION = path.resolve(ROOT, "web-extension");
const OUT_DIR = path.resolve(ROOT, "dist-web-extension");

/**
 * Desktop modules the page must not carry, and what it carries instead: the crash report's and the
 * Core API's shell paths both end in a Tauri command, and the page reaches keeper only through its
 * native Core API client (INV-4). `check:web-extension` fails a build that names a command path.
 */
const SUBSTITUTES: ReadonlyMap<string, string> = new Map([
  [path.resolve(ROOT, "src/lib/crash-report.ts"), path.resolve(ROOT, "src/web/crash-report.ts")],
  [
    path.resolve(ROOT, "src/lib/core/tauri-transport.ts"),
    path.resolve(ROOT, "src/web/tauri-transport.ts"),
  ],
  // The River panels share the desktop layout. Their agent surfaces and wire settings are native.
  [
    path.resolve(ROOT, "src/components/graph-journey/agent-slot.tsx"),
    path.resolve(ROOT, "src/web/journey-agent.ts"),
  ],
  [
    path.resolve(ROOT, "src/lib/stores/wire-reach.ts"),
    path.resolve(ROOT, "src/web/journey-agent.ts"),
  ],
]);

function webSubstitutes(): Plugin {
  return {
    name: "keeper-web-extension-substitutes",
    enforce: "pre",
    async resolveId(source, importer, options) {
      const resolved = await this.resolve(source, importer, { ...options, skipSelf: true });
      const substitute = resolved === null ? undefined : SUBSTITUTES.get(resolved.id);
      return substitute ?? null;
    },
  };
}

/** Writes `manifest.json` and the icons beside the bundle. */
function extensionFiles(): Plugin {
  return {
    name: "keeper-web-extension-files",
    apply: "build",
    generateBundle() {
      this.emitFile({
        type: "asset",
        fileName: "manifest.json",
        source: `${JSON.stringify(extensionManifest(ROOT), null, 2)}\n`,
      });
      const icons = path.resolve(ROOT, "src-tauri/crates/keeper/icons");
      for (const [size, file] of [
        ["32", "32x32.png"],
        ["128", "128x128.png"],
      ] as const) {
        this.emitFile({
          type: "asset",
          fileName: `icons/${size}.png`,
          source: readFileSync(path.join(icons, file)),
        });
      }
    },
  };
}

export default defineConfig({
  root: EXTENSION,
  base: "./",
  publicDir: false,
  plugins: [webSubstitutes(), react(), tailwindcss(), extensionFiles()],
  resolve: {
    alias: {
      "@": path.resolve(ROOT, "src"),
    },
  },
  build: {
    outDir: OUT_DIR,
    emptyOutDir: true,
    // An extension page runs no inline script, and the polyfill is one.
    modulePreload: { polyfill: false },
    // Every asset a file of the extension: an inlined `data:` font is refused by `font-src 'self'`.
    assetsInlineLimit: 0,
    rollupOptions: {
      input: {
        index: path.resolve(EXTENSION, "index.html"),
        background: path.resolve(ROOT, "src/web/background.ts"),
      },
      output: {
        entryFileNames: (chunk) =>
          chunk.name === "background" ? "background.js" : "assets/[name]-[hash].js",
      },
    },
  },
  clearScreen: false,
});

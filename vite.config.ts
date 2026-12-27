import path from "node:path";
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";
import { a2uiTrim } from "./scripts/vite-a2ui-trim";
import { journeyCspPlugin } from "./scripts/vite-journey-csp";
import { mobileCompanionTrim } from "./scripts/vite-mobile-companion-trim";
import { pdfjsAssetsPlugin } from "./scripts/vite-pdfjs-assets";
import { unlockCspPlugin } from "./scripts/vite-unlock-csp";

const host = process.env.TAURI_DEV_HOST;
const parsedVitePort = Number(process.env.VITE_PORT);
const devPort =
  Number.isInteger(parsedVitePort) && parsedVitePort > 0 && parsedVitePort <= 65534
    ? parsedVitePort
    : 1420;

// A viewing aid for the frontend, no Rust required — see `dev/mock-shell.ts`
// for what it serves and what it deliberately does not.
//
// This injects a fake IPC shell into the DEV SERVER ONLY (`apply: "serve"`), so
// it cannot reach a production bundle by any path. It lives outside `src/`
// deliberately: platform behaviour inside `src/` must come from the Rust
// capabilities handshake and never from a build flag, and the
// `no-user-agent-gating` guard enforces exactly that. The module itself also
// declines to install whenever a real shell is present, so `tauri dev` is never
// quietly served fixtures.
const mockShell = {
  name: "keeper-dev-mock-shell",
  apply: "serve" as const,
  transformIndexHtml: (_html: string, context: { path: string }) =>
    context.path === "/study.html" || context.path === "/unlock.html"
      ? []
      : [
          {
            tag: "script",
            attrs: { type: "module" },
            // `mock-desktop` first: it writes the Linux facts (`?platform=linux`)
            // where the real shell's initialization script would, before any
            // app module reads them.
            children:
              'import "/dev/mock-desktop.ts"; import { installMockShell } from "/dev/mock-shell.ts"; installMockShell();',
            injectTo: "head" as const,
          },
        ],
};

// https://vite.dev/config/
export default defineConfig(async () => ({
  // `a2uiTrim` stubs the parts of `@a2ui/web_core` the renderer never calls, in the production
  // build only (OKR-3): `bun run check:a2ui-trim` runs the renderer's suites under the same stubs,
  // and `bun run check:a2ui-chunks` measures what it leaves (see `scripts/vite-a2ui-trim.ts`).
  // `journeyCspPlugin` writes the detached journey window's Content-Security-Policy into the built
  // `journey.html` only (`scripts/vite-journey-csp.ts`).
  plugins: [
    react(),
    tailwindcss(),
    mockShell,
    a2uiTrim({ apply: "build" }),
    mobileCompanionTrim({ apply: "build" }),
    journeyCspPlugin(),
    unlockCspPlugin(),
    pdfjsAssetsPlugin(),
  ],

  resolve: {
    alias: {
      "@": path.resolve(__dirname, "./src"),
    },
  },

  // Seven entry points, not one (AD-60, AD-185; journey E02 S4; D-53). `index.html` is the app;
  // `capture.html` is the quick-capture panel's own document, loaded by the
  // statically declared `quick-capture` window; `voice.html` is the voice
  // pill's, loaded by the window `voice_window.rs` creates when voice is a
  // real answer. Keeping them separate is what keeps the NFR-27 budget honest:
  // the capture bundle imports neither the editor nor mermaid, so the panel
  // paints without touching either lazy chunk, and the pill imports one
  // component and one listener. `journey.html` is a node of the river map in its own window
  // (`journey_window.rs`): the theme and the River view's lazy wrapper, so its initial chunk holds no
  // journey module and none of the app's listeners (`check:journey-chunks`). `messages.html` is one
  // chat in its own window (`messages_window.rs`): Chats' conversation and none of the app's
  // subscriptions.
  build: {
    rollupOptions: {
      input: {
        main: path.resolve(__dirname, "index.html"),
        capture: path.resolve(__dirname, "capture.html"),
        print: path.resolve(__dirname, "print.html"),
        voice: path.resolve(__dirname, "voice.html"),
        journey: path.resolve(__dirname, "journey.html"),
        messages: path.resolve(__dirname, "messages.html"),
        study: path.resolve(__dirname, "study.html"),
        unlock: path.resolve(__dirname, "unlock.html"),
      },
    },
  },

  // Vite options tailored for Tauri development and only applied in `tauri dev` or `tauri build`
  //
  // 1. prevent Vite from obscuring rust errors
  clearScreen: false,
  // 2. tauri expects a fixed port, fail if that port is not available
  server: {
    port: devPort,
    strictPort: true,
    host: host || false,
    hmr: host
      ? {
          protocol: "ws",
          host,
          port: devPort + 1,
        }
      : undefined,
    watch: {
      // 3. tell Vite to ignore watching `src-tauri`
      ignored: ["**/src-tauri/**"],
    },
  },
}));

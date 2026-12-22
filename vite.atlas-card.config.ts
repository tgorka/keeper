/**
 * The atlas card's page (companion E04 S1, D-51): a build of its own that writes one file,
 * `src-tauri/crates/keeper-cli/assets/atlas-v1.html`, which `keeper-cli mcp` serves as
 * `ui://keeper/atlas/v1`.
 *
 * - One file: the script and the style are inline, and any other asset is a `data:` address. The
 *   host's policy for the page allows inline code and no origin, so a second file could not load.
 * - The same source gives the same bytes: the target and the TypeScript options are fixed here, not
 *   taken from the browser baseline of the day or a `tsconfig.json`, and no name carries a hash.
 *
 * The file is committed, because cargo builds `keeper-cli` without bun; `bun run check:atlas-card`
 * fails when it is not what this build writes.
 *
 * Run: bun run build:atlas-card
 */
import path from "node:path";
import type { InlineConfig, Plugin } from "vite";

const ROOT = __dirname;

/** The page's source, and where the built page is committed. */
export const ATLAS_CARD_SOURCE = path.resolve(ROOT, "src/atlas-card");
export const ATLAS_CARD_PAGE = path.resolve(
  ROOT,
  "src-tauri/crates/keeper-cli/assets/atlas-v1.html",
);

/**
 * `code` for an inline `<script>`: nothing in it can end the element or open a comment, which is what
 * would let a later `<script` change where it ends. esbuild writes both only inside a string, a
 * template or a regular expression, never between two operators, so the escape means the same.
 */
function inlineScript(code: string): string {
  return code.replace(/<(?=\/script|!--)/gi, "\\x3c").trim();
}

/** Puts the bundle's one script and one style into the page, and leaves the page alone in it. */
export function oneFile(fileName: string): Plugin {
  return {
    name: "keeper-atlas-card-one-file",
    enforce: "post",
    generateBundle(_options, bundle) {
      const files = Object.values(bundle);
      const page = files.find((file) => file.fileName === "index.html");
      if (page === undefined || page.type !== "asset") {
        this.error("the atlas card's build made no index.html");
      }
      const scripts: string[] = [];
      const styles: string[] = [];
      for (const file of files) {
        if (file === page) continue;
        if (file.type === "chunk") scripts.push(inlineScript(file.code));
        else if (file.fileName.endsWith(".css")) styles.push(String(file.source).trim());
        else this.error(`the atlas card is one file, and ${file.fileName} is another`);
        delete bundle[file.fileName];
      }
      if (scripts.length !== 1) {
        this.error(`the atlas card has one script, and this build made ${scripts.length}`);
      }
      if (styles.some((style) => /<\/style/i.test(style))) {
        this.error("the atlas card's style ends its own element");
      }
      // The tags the build wrote for the files just taken away.
      const html = String(page.source)
        .replace(/[ \t]*<script\b[^>]*\bsrc=[^>]*><\/script>\n?/g, "")
        .replace(/[ \t]*<link\b[^>]*\brel="stylesheet"[^>]*>\n?/g, "");
      const style = styles.length === 0 ? "" : `<style>${styles.join("\n")}</style>\n`;
      const script = `<script type="module">${scripts[0]}</script>\n`;
      if (!html.includes("</head>")) this.error("the atlas card's page has no </head>");
      // A function, so that a `$` in the code is not read as a pattern. A module runs once the
      // document is parsed, wherever it stands.
      const source = html.replace("</head>", () => `${style}${script}</head>`);
      delete bundle[page.fileName];
      this.emitFile({ type: "asset", fileName, source });
    },
  };
}

/** The build of the page in `source`; the default is the committed page's own. */
export function atlasCardConfig(source: string = ATLAS_CARD_SOURCE): InlineConfig {
  return {
    configFile: false,
    root: source,
    base: "./",
    publicDir: false,
    envFile: false,
    mode: "production",
    logLevel: "warn",
    plugins: [oneFile(path.basename(ATLAS_CARD_PAGE))],
    resolve: { alias: { "@": path.resolve(ROOT, "src") } },
    // Vite reads these from the caller's `NODE_ENV`; the page is the same whoever builds it.
    define: {
      "import.meta.env.DEV": "false",
      "import.meta.env.PROD": "true",
      "process.env.NODE_ENV": '"production"',
    },
    // No PostCSS configuration is looked for: the page's CSS is plain.
    css: { postcss: { plugins: [] } },
    esbuild: {
      tsconfigRaw: { compilerOptions: { target: "ES2022", useDefineForClassFields: true } },
    },
    build: {
      outDir: path.dirname(ATLAS_CARD_PAGE),
      emptyOutDir: false,
      target: "es2022",
      cssTarget: "es2022",
      minify: "esbuild",
      cssCodeSplit: false,
      modulePreload: false,
      reportCompressedSize: false,
      assetsInlineLimit: Number.MAX_SAFE_INTEGER,
      rollupOptions: { input: path.join(source, "index.html") },
    },
  };
}

export default atlasCardConfig();

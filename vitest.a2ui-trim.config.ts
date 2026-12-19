/**
 * `bun run check:a2ui-trim` (E03-REQ-41): the renderer's suites under the production build's A2UI
 * trim (`scripts/vite-a2ui-trim.ts`). Every trimmed module is a stub that throws when called, so a
 * suite that passes here exercises nothing the trim removed; `trim.trimmed-test.tsx` proves the
 * stubs are the ones resolved. `@a2ui/*` and `zod-to-json-schema` are inlined so their imports pass
 * through the plugin instead of Node's loader.
 */
import { mergeConfig } from "vitest/config";
import { a2uiTrim } from "./scripts/vite-a2ui-trim";
import base from "./vitest.config";

/** The renderer's suites, and the probe that only this run includes. */
export const A2UI_TRIM_SUITES = [
  "src/components/a2ui/**/*.test.{ts,tsx}",
  "src/components/a2ui/**/*.trimmed-test.{ts,tsx}",
  "src/lib/stores/a2ui-*.test.ts",
  "src/hooks/use-a2ui-surfaces.test.tsx",
];

const config = mergeConfig(base, {
  plugins: [a2uiTrim()],
  test: {
    server: { deps: { inline: [/@a2ui\//, /zod-to-json-schema/] } },
  },
});

// `mergeConfig` concatenates arrays; the trimmed run replaces the include list.
export default { ...config, test: { ...config.test, include: A2UI_TRIM_SUITES } };

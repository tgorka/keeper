import { resolve } from "node:path";
import { defineConfig } from "vitest/config";
export default defineConfig({
  resolve: { alias: { "@": resolve(process.cwd(), "src") } },
  test: { include: ["src/lib/keeperbook/*.count.ts"], environment: "node" },
});
